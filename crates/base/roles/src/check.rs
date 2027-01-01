// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base_core::clock::SharedClock;
use madops_base_core::db::{Database, Db, TxOptions};
use madops_base_core::error::{AccountStanding, Error, NO_SUCH_SUB_ACCOUNT};
use madops_base_core::memo::Memo;
use madops_base_core::permission::{
    AgentGrant, AgentGrantRef, AppInstall, ApprovalStatus, CheckedTool, Covered, DenyAs, GrantHolds, GrantSpend, PermissionCheck, PermissionDecision, PermissionRequest,
    PrincipalSources, PublisherGrant, RoleRef,
};
use madops_base_core::staff_mcp;
use madops_base_core::tenant::{Principal, PrincipalKind, RIGHTS_NOW, TenantContext, acting_user_of, acts_for_a_user, operator_on_duty, plan_signup};
use madops_base_core::tool::{ActionClass, OPERATOR_OWN_MODULES, RoleAction, SensitiveKind, Surface, may_wait, runs_at_once};
use madops_base_core::visibility::{PublishedLimits, RecordVisibility, sees_everything, sees_nothing};
use madops_base_core::words::right_in_words;
use regex::Regex;
use serde_json::Value;

use crate::memo::read_once;
use crate::rights::{BuiltInRole, Role, allows, allows_tool};
use crate::store::{
    AccountKind, Reach, Standing, Suspension, UserAccess, account_kind_in, find_role, find_role_in, linked_custom_records_in, place_standing_in,
    reachable_names_in, records_touched_in, user_access_across_in, user_access_in, user_reaches_in,
};

pub const STALE_PERMISSIONS: &str = "Your access has just changed. Try again.";

pub const LIVE_AGENT_NEVER: [RoleAction; 5] = [RoleAction::Export, RoleAction::Delete, RoleAction::Refund, RoleAction::Publish, RoleAction::ManageSettings];
pub const MEMBER_ACTIONS: [RoleAction; 4] = [RoleAction::View, RoleAction::Create, RoleAction::Edit, RoleAction::Delete];
pub const VISITOR_ACTIONS: [RoleAction; 2] = [RoleAction::View, RoleAction::Create];
pub const VISITOR_OWN_ACTIONS: [RoleAction; 1] = [RoleAction::Edit];
pub const VISITOR_PROVEN_ACTIONS: [RoleAction; 2] = [RoleAction::Edit, RoleAction::Delete];
pub const IMPORT_ACTIONS: [RoleAction; 3] = [RoleAction::View, RoleAction::Create, RoleAction::Edit];
pub const OPERATOR_ACTIONS: [(&str, &[RoleAction]); 2] =
    [("read", &[RoleAction::View]), ("change", &[RoleAction::View, RoleAction::Create, RoleAction::Edit, RoleAction::Delete])];

#[derive(Clone)]
pub struct PermissionCheckOptions {
    pub database: Database,
    pub sources: PrincipalSources,
    pub clock: SharedClock,
}

pub fn create_permission_check(options: PermissionCheckOptions) -> Arc<dyn PermissionCheck> {
    Arc::new(Checker { database: options.database, sources: options.sources, clock: options.clock, reads: None })
}

const SUSPENDED_STOP: [PrincipalKind; 9] = [
    PrincipalKind::User,
    PrincipalKind::ConnectedAssistant,
    PrincipalKind::InAppAssistant,
    PrincipalKind::Routine,
    PrincipalKind::App,
    PrincipalKind::Workflow,
    PrincipalKind::WorkflowAiStep,
    PrincipalKind::LiveAiAgent,
    PrincipalKind::Import,
];
const CLOSED_OWNER_TOOLS: [&str; 8] = ["accounts.state.get", "accounts.reopen", "accounts.close", "activity-log.undo", "data-exports.start", "data-exports.step", "data-exports.get", "data-exports.list"];
const CLOSED_OWNER_READS: [&str; 2] = ["billing.", "wallet."];
const CLOSED_STILL: &str = "ad-audiences.refresh";
const OWN_STOP: &str = "email.unsubscribe";
const BILLING_TOOLS: &str = "billing.";
const SUSPENDED_STILL: [&str; 11] = ["ad-campaigns.running", "partners.access", "partners.dashboard", "partners.update", "wallet.topups.create", "wallet.client-topups.create", "phone-numbers.release", "a2p-campaigns.delete", "client-plans.subscriptions.list", CLIENT_PLAN_CANCEL, HOOK_ENROL];
const CLIENT_PLAN_CANCEL: &str = "client-plans.cancel";
const HOOK_ENROL: &str = "workflows.inbound-webhooks.enrol";
const WORKFLOW_STEP: &str = "workflows.steps.run";
const AGAIN: &str = "A person must publish the workflow again.";
const SINGLE_BUSINESS_REFUSAL: &str = "This is for agencies, and this Account is a single business's own. To serve clients as an agency, its Owner switches the Account to an agency in Settings › Account and billing (accounts.agency.switch).";
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

static RECORD_TOOL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(contacts|companies|opportunities|tasks|projects|tickets|records|custom-objects\.records)\.").expect("record tool pattern"));
static UUID_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid pattern"));
static OUT_OF_REACH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"outside the reach|is not in this Account|does not exist").expect("reach pattern"));

fn closed_owner_may(request: &PermissionRequest) -> bool {
    if let Some(outer) = request.via.as_ref().and_then(|v| v.first()) {
        if CLOSED_OWNER_TOOLS.contains(&outer.as_str()) {
            return true;
        }
    }
    if CLOSED_OWNER_TOOLS.contains(&request.tool.name.as_str()) {
        return true;
    }
    request.tool.class() == ActionClass::Read && CLOSED_OWNER_READS.iter().any(|prefix| request.tool.name.starts_with(prefix))
}

fn client_plan_recovery(request: &PermissionRequest) -> bool {
    if request.tenant.principal.kind != PrincipalKind::User {
        return false;
    }
    let via = request.via.as_deref().unwrap_or_default();
    if via.is_empty() {
        return request.tool.name == "client-plans.subscription.get" || request.tool.name == "client-plans.restart";
    }
    let invoked = request.tool.invoked_name.as_deref().unwrap_or(&request.tool.name);
    via.len() == 1
        && via[0] == "client-plans.restart"
        && matches!(invoked, "brands.theme.get" | "payments.subscription-checkouts.start" | "payments.subscription-checkouts.expired" | "payments.subscription-checkouts.resume")
}

fn may_use(role: &Role, request: &PermissionRequest) -> bool {
    let tool = &request.tool;
    allows(role, tool.module(), tool.action()) || (!request.asked && allows_tool(role, &tool.name, tool.module(), tool.action()))
}

fn sees(role: &Role, viewer_id: Option<&str>) -> RecordVisibility {
    RecordVisibility { viewer_id: viewer_id.map(str::to_owned), only_assigned: role.only_assigned, hidden_fields: role.hidden_fields.clone(), ..sees_everything() }
}

fn sees_through(tool: &CheckedTool, role: &Role, viewer_id: Option<&str>) -> RecordVisibility {
    let off = (tool.any_role && !allows(role, tool.module(), RoleAction::View)).then(|| vec![tool.module().to_owned()]);
    RecordVisibility { modules_off: off, ..sees(role, viewer_id) }
}

fn allow() -> PermissionDecision {
    PermissionDecision::allow()
}

fn limited_to(decision: PermissionDecision, visibility: RecordVisibility) -> PermissionDecision {
    match decision {
        PermissionDecision::Allow { replay_only, .. } => {
            PermissionDecision::Allow { visibility: Some(visibility), replay_only, grant_id: None, agent_grant: None, spends: None }
        }
        other => other,
    }
}

fn with_visibility(decision: PermissionDecision, visibility: RecordVisibility) -> PermissionDecision {
    match decision {
        PermissionDecision::Allow { replay_only, grant_id, agent_grant, spends, .. } => {
            PermissionDecision::Allow { visibility: Some(visibility), replay_only, grant_id, agent_grant, spends }
        }
        other => other,
    }
}

fn with_limits(decision: PermissionDecision, limits: &Option<PublishedLimits>) -> PermissionDecision {
    let seen = decision.visibility().cloned().unwrap_or_else(sees_nothing);
    with_visibility(decision, RecordVisibility { published: limits.clone(), ..seen })
}

fn with_modules_off(decision: PermissionDecision, off: Vec<String>) -> PermissionDecision {
    let seen = decision.visibility().cloned().unwrap_or_else(sees_nothing);
    let visibility = RecordVisibility { modules_off: Some(union(&off, seen.modules_off.as_deref().unwrap_or_default())), ..seen };
    with_visibility(decision, visibility)
}

fn with_grant_id(decision: PermissionDecision, id: &str) -> PermissionDecision {
    match decision {
        PermissionDecision::Allow { visibility, replay_only, agent_grant, spends, .. } => {
            PermissionDecision::Allow { visibility, replay_only, grant_id: Some(id.to_owned()), agent_grant, spends }
        }
        other => other,
    }
}

fn refuse(reason: impl Into<String>) -> PermissionDecision {
    PermissionDecision::Deny { reason: reason.into(), as_: Some(DenyAs::Forbidden), standing: None }
}

fn refuse_standing(reason: impl Into<String>, standing: AccountStanding) -> PermissionDecision {
    PermissionDecision::Deny { reason: reason.into(), as_: Some(DenyAs::Forbidden), standing: Some(standing) }
}

const PAGE_AWAY: &str = "This page is not available right now.";

fn out_of_reach(reason: &str) -> PermissionDecision {
    PermissionDecision::Deny { reason: reason.to_owned(), as_: Some(DenyAs::NotFound), standing: None }
}

fn listed_name(request: &PermissionRequest) -> &String {
    request.started_with.as_ref().unwrap_or(&request.tool.name)
}

fn list_covers(tools: Option<&[String]>, request: &PermissionRequest) -> bool {
    let Some(tools) = tools else { return true };
    let tool = &request.tool;
    if tools.contains(listed_name(request)) {
        return true;
    }
    tool.class() == ActionClass::Read && tool.part_of.as_deref().unwrap_or_default().iter().any(|name| tools.contains(name))
}

fn covered(list: &Covered) -> Option<&[String]> {
    match list {
        Covered::All => None,
        Covered::Only(ids) => Some(ids),
    }
}

fn acting(request: &PermissionRequest) -> bool {
    request.via_len() > 0 || request.asked || request.queued
}

fn own_action(request: &PermissionRequest) -> bool {
    request.tool.part_of.as_ref().is_none_or(Vec::is_empty) && !request.via.as_deref().unwrap_or_default().contains(&request.tool.name)
}

pub fn ids_in(input: &Value) -> Vec<String> {
    fn walk(value: &Value, depth: usize, out: &mut Vec<String>) {
        if out.len() >= 500 || depth > 8 {
            return;
        }
        match value {
            Value::String(text) => {
                if UUID_TEXT.is_match(text) {
                    let lower = text.to_lowercase();
                    if !out.contains(&lower) {
                        out.push(lower);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, depth + 1, out);
                }
            }
            Value::Object(map) => {
                for item in map.values() {
                    walk(item, depth + 1, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(input, 0, &mut out);
    out
}

fn stale(request: &PermissionRequest, version: Option<i64>) -> bool {
    if request.queued || request.tenant.permission_version == RIGHTS_NOW {
        return version.is_none();
    }
    version != Some(request.tenant.permission_version)
}

fn right(request: &PermissionRequest) -> String {
    right_in_words(request.tool.module(), request.tool.action().as_str())
}

fn whole_module(module: &str) -> &str {
    if module.starts_with("object-") { "custom-objects" } else { module }
}

fn switched_off(module: &str) -> String {
    let mut chars = module.chars();
    let first: String = chars.next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    format!("{first}{} is switched off in this Sub-account. Its Account can switch it back on.", chars.as_str().replace('-', " "))
}

fn union(first: &[String], second: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for field in first.iter().chain(second) {
        if !out.contains(field) {
            out.push(field.clone());
        }
    }
    out
}

fn approved_by_person(request: &PermissionRequest, decision: &PermissionDecision) -> bool {
    request.approval_id.is_some() && matches!(decision, PermissionDecision::Allow { replay_only: false, .. })
}

fn waits_for_person(request: &PermissionRequest, acts_at_once: bool, cap: &GrantCap<'_>) -> bool {
    let in_app = request.tenant.principal.kind == PrincipalKind::InAppAssistant;
    let at_once = if in_app { request.auto && request.cost_estimate.is_none() } else { acts_at_once };
    let past_cap = request.covers.is_some() || (request.sensitive_kind == Some(SensitiveKind::MoneyAboveCap) && request.cost_estimate.is_none() && cap.left.is_some());
    request.sensitive && (!at_once || request.asks_person || past_cap || !runs_at_once(&request.tool.name, request.sensitive_kind, &request.input, in_app))
}

fn cost_on_cap(request: &PermissionRequest, grant_id: &str) -> Option<i64> {
    let cost = request.cost_estimate.as_ref()?;
    if request.within_hold.as_deref() == Some(grant_id) {
        return None;
    }
    Some(cost.amount_micros)
}

type Read<T> = Result<T, PermissionDecision>;

type Approved = Option<Option<i64>>;

struct GrantCap<'a> {
    id: String,
    left: Option<i64>,
    tools: &'a Covered,
    ends: bool,
}

fn spending(decision: PermissionDecision, request: &PermissionRequest, grant: &GrantCap<'_>, approved: Approved) -> PermissionDecision {
    match decision {
        PermissionDecision::Allow { visibility, replay_only: false, grant_id, agent_grant, .. } if request.tool.class() != ActionClass::Read => {
            let for_approval = request.for_approval.clone().or_else(|| if approved.is_some() { request.approval_id.clone() } else { None });
            PermissionDecision::Allow {
                visibility,
                replay_only: false,
                grant_id,
                agent_grant,
                spends: Some(GrantSpend {
                    grant_id: grant.id.clone(),
                    cap_micros: grant.left,
                    approved: approved.is_some(),
                    approved_micros: approved.flatten(),
                    for_approval,
                }),
            }
        }
        other => other,
    }
}

#[derive(Clone)]
struct Checker {
    database: Database,
    sources: PrincipalSources,
    clock: SharedClock,
    reads: Option<Arc<Memo>>,
}

impl Checker {
    fn expired(&self, at: Option<i64>) -> bool {
        at.is_some_and(|at| at <= self.clock.now())
    }

    async fn read<T, F>(&self, key: String, run: F) -> Result<T, Error>
    where
        T: Clone + Send + Sync + 'static,
        F: Future<Output = Result<T, Error>>,
    {
        match &self.reads {
            Some(memo) => memo.once(key, run).await,
            None => run.await,
        }
    }

    async fn in_tenant<T, F, Fut>(&self, tenant: &TenantContext, work: F) -> Result<Read<T>, Error>
    where
        F: FnOnce(Db) -> Fut,
        Fut: Future<Output = Result<T, Error>>,
    {
        match self.database.with_tenant(tenant, &TxOptions::default(), work).await {
            Ok(value) => Ok(Ok(value)),
            Err(Error::Db(error)) if error.is_tenant_access() => {
                let message = error.message();
                if OUT_OF_REACH.is_match(message) {
                    return Ok(Err(out_of_reach("Not found.")));
                }
                Ok(Err(refuse(format!("Refused for this tenant: {message}."))))
            }
            Err(error) => Err(error),
        }
    }

    async fn user_access(&self, request: &PermissionRequest, user_id: &str) -> Result<Read<UserAccess>, Error> {
        let sub = request.tenant.sub_account_id.as_deref();
        match &request.db {
            Some(db) => {
                let (key, row) = (format!("user_access({sub:?},{user_id:?})"), user_access_in(db, sub, user_id));
                Ok(Ok(match &request.rows {
                    Some(rows) => rows.once(key, row).await?,
                    None => self.read(key, row).await?,
                }))
            }
            None => self.in_tenant(&request.tenant, |db| async move { user_access_in(&db, sub, user_id).await }).await,
        }
    }

    fn standing_refusal(&self, request: &PermissionRequest, standing: Option<&Standing>) -> Option<PermissionDecision> {
        let standing = standing?;
        if own_stop(request) {
            return None;
        }
        let kind = request.tenant.principal.kind;
        let sub = if request.tenant.sub_account_id.is_none() { None } else { standing.sub_account.as_ref() };
        let event = kind == PrincipalKind::Provider;
        let settling = kind == PrincipalKind::System && request.tool.settles;
        let deleted = sub.is_some_and(|s| s.deleted) && !event && !settling;
        let signing_in = request.tool.signs_in && matches!(kind, PrincipalKind::User | PrincipalKind::Visitor) && !standing.closed_for_good;
        let closed = standing.closed && !signing_in;
        if matches!(kind, PrincipalKind::Visitor | PrincipalKind::Member) && (deleted || closed || sub.is_some_and(|s| s.paused)) {
            return Some(if deleted { out_of_reach(PAGE_AWAY) } else { refuse(PAGE_AWAY) });
        }
        if deleted {
            return Some(out_of_reach("Not found."));
        }
        let closed_account_job = kind == PrincipalKind::System && request.tenant.sub_account_id.is_none();
        let empties_audiences = settling && request.tool.name == CLOSED_STILL;
        if closed && !standing.account_owner && !closed_account_job && !empties_audiences {
            return Some(refuse_standing(
                format!("{} is closed. Its Owner can reopen it.", standing.account_name),
                AccountStanding::AccountClosed,
            ));
        }
        if closed && standing.account_owner && !closed_owner_may(request) {
            return Some(refuse_standing(
                format!(
                    "{} is closed: until it is reopened, its Owner can only reopen it, export its data and read its billing and Wallet.",
                    standing.account_name
                ),
                AccountStanding::AccountClosed,
            ));
        }
        let paused_purge = kind == PrincipalKind::System && request.tool.purges;
        if let Some(sub) = sub {
            if sub.paused && !standing.account_staff && !paused_purge && !event && !settling && !client_plan_recovery(request) {
                return Some(refuse_standing(
                    format!("{} is paused, so its staff are signed out until its Account resumes it.", sub.name),
                    AccountStanding::SubAccountPaused,
                ));
            }
        }
        if signing_in { None } else { suspended_refusal(request, standing) }
    }

    async fn place_refusal(&self, request: &PermissionRequest) -> Result<Option<PermissionDecision>, Error> {
        let sub = request.tenant.sub_account_id.as_deref();
        if let Some(db) = &request.db {
            let standing = self.read(format!("place_standing({sub:?})"), place_standing_in(db, sub)).await?;
            return Ok(self.standing_refusal(request, standing.as_ref()));
        }
        let read = self.in_tenant(&request.tenant, |db| async move { place_standing_in(&db, sub).await }).await?;
        Ok(match read {
            Ok(standing) => self.standing_refusal(request, standing.as_ref()),
            Err(_) => None,
        })
    }

    async fn out_of_their_reach(&self, request: &PermissionRequest, user_id: &str) -> Result<bool, Error> {
        let Some(here) = request.tenant.sub_account_id.as_deref() else { return Ok(false) };
        if !request.for_another {
            return Ok(false);
        }
        match &request.db {
            None => Ok(true),
            Some(db) => Ok(!self.read(format!("user_reaches({user_id:?},{here:?})"), user_reaches_in(db, user_id, here)).await?),
        }
    }

    async fn no_role(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let at_account = request.tenant.sub_account_id.is_none();
        let here = if at_account { "at Account level" } else { "in this Sub-account" };
        let reach = match (&request.db, at_account) {
            (Some(db), true) => self.read("reachable_names(10)".to_owned(), reachable_names_in(db, 10)).await?,
            _ => Reach { names: Vec::new(), more: false },
        };
        if reach.names.is_empty() {
            return Ok(refuse(format!("You have no Role {here}.")));
        }
        let list = if reach.more { format!("{} and others", reach.names.join(", ")) } else { reach.names.join(", ") };
        let which = if reach.names.len() == 1 { "it" } else { "one of them" };
        Ok(refuse(format!("You have no Role {here}. You can work in {list}: open {which} instead.")))
    }

    async fn role_access(&self, request: &PermissionRequest, role: &RoleRef) -> Result<Read<Option<Role>>, Error> {
        match &request.db {
            Some(db) => Ok(Ok(self.read(format!("find_role({role:?})"), find_role_in(db, role)).await?)),
            None => self.in_tenant(&request.tenant, |db| async move { find_role(&db, role).await }).await,
        }
    }

    async fn unapproved(&self, request: &PermissionRequest, approval_id: &str, status: ApprovalStatus) -> Result<Option<PermissionDecision>, Error> {
        Ok(match status {
            ApprovalStatus::Pending => Some(PermissionDecision::ApprovalRequired {
                approval_id: approval_id.to_owned(),
                url: None,
                reason: "A person has not decided yet.".to_owned(),
                kind: request.sensitive_kind,
            }),
            ApprovalStatus::Declined => {
                let decided = match &self.sources.approvals {
                    Some(approvals) => approvals.decision(approval_id, request).await?,
                    None => None,
                };
                let (by, why) = decided.unwrap_or((None, None));
                let by = by.unwrap_or_else(|| "A person".to_owned());
                let why = why.filter(|w| !w.is_empty()).map(|w| format!(": {w}")).unwrap_or_default();
                Some(refuse(format!("{by} declined approval {approval_id}{why}.")))
            }
            ApprovalStatus::Expired => Some(refuse(format!("Approval {approval_id} expired before anyone decided it."))),
            _ => None,
        })
    }

    async fn as_answered(&self, request: &PermissionRequest, decision: PermissionDecision) -> Result<PermissionDecision, Error> {
        let (Some(approval_id), Some(approvals)) = (&request.approval_id, &self.sources.approvals) else { return Ok(decision) };
        if !decision.is_allow() {
            return Ok(decision);
        }
        Ok(match approvals.standing(approval_id, request).await? {
            Some(ApprovalStatus::Approved) => {
                approvals.status(approval_id, request).await?;
                decision
            }
            Some(status) => self.unapproved(request, approval_id, status).await?.unwrap_or(decision),
            None => decision,
        })
    }

    async fn needs_person(&self, request: &PermissionRequest, reason: &str) -> Result<PermissionDecision, Error> {
        let Some(approvals) = &self.sources.approvals else {
            return Ok(refuse(format!("{reason} Approvals are not available, so it is refused.")));
        };
        if let Some(approval_id) = &request.approval_id {
            let status = approvals.status(approval_id, request).await?;
            if let Some(stands) = self.unapproved(request, approval_id, status).await? {
                return Ok(stands);
            }
            match status {
                ApprovalStatus::Approved => return Ok(allow()),
                ApprovalStatus::UsedByThisOperation => {
                    return Ok(PermissionDecision::Allow { visibility: None, replay_only: true, grant_id: None, agent_grant: None, spends: None });
                }
                ApprovalStatus::Unknown => return Ok(refuse(format!("Approval {approval_id} is not for this action."))),
                _ => {}
            }
        }
        let (approval_id, url) = approvals.request(request, reason).await?;
        Ok(PermissionDecision::ApprovalRequired { approval_id, url, reason: reason.to_owned(), kind: request.sensitive_kind })
    }

    async fn approval_of(&self, request: &PermissionRequest, decision: &PermissionDecision) -> Result<Approved, Error> {
        let Some(approval_id) = request.approval_id.as_deref().filter(|_| approved_by_person(request, decision)) else { return Ok(None) };
        let read = match &self.sources.approvals {
            Some(approvals) => approvals.approved_micros(approval_id, request).await?,
            None => None,
        };
        Ok(Some(match read {
            None => request.cost_estimate.as_ref().map(|c| c.amount_micros),
            Some(micros) => micros,
        }))
    }

    async fn left_of(&self, tenant: &TenantContext, grant: &GrantCap<'_>, for_approval: Option<&str>) -> Result<Option<i64>, Error> {
        let Some(left) = grant.left else { return Ok(None) };
        let spent = match &self.sources.grant_spends {
            Some(spends) => spends.spent(tenant, &grant.id, for_approval).await?,
            None => 0,
        };
        Ok(Some(left - spent))
    }

    async fn over_cap(&self, request: &PermissionRequest, grant: &GrantCap<'_>) -> Result<bool, Error> {
        let Some(cost) = cost_on_cap(request, &grant.id) else { return Ok(false) };
        let left = self.left_of(&request.tenant, grant, request.for_approval.as_deref()).await?;
        Ok(left.is_some_and(|left| cost > left.max(0)))
    }

    async fn waits_for_person(&self, request: &PermissionRequest, acts_at_once: bool, cap: &GrantCap<'_>) -> Result<bool, Error> {
        Ok(waits_for_person(request, acts_at_once, cap) || (request.sensitive && self.hands_on(request, cap).await?))
    }

    async fn hands_on(&self, request: &PermissionRequest, cap: &GrantCap<'_>) -> Result<bool, Error> {
        let (tenant, input) = (&request.tenant, &request.input);
        let in_app = tenant.principal.kind == PrincipalKind::InAppAssistant;
        let texts = |value: &Value| value.as_array().map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>());
        let limited = async |grant: Option<&str>| match &self.sources.send_limits {
            Some(limits) => limits.on(tenant, grant).await,
            None => Ok(false),
        };
        let name = request.tool.name.as_str();
        let grant = if name == "grants.create" { input } else { &input["grant"] };
        let beyond = |named: Option<Vec<String>>| match (covered(cap.tools), &self.sources.carried) {
            (Some(held), Some(carried)) => carried.beyond(held, named),
            _ => false,
        };
        let carried = match name {
            "grants.create" if self.connected(tenant, input["clientId"].as_str().unwrap_or_default()).await? => None,
            "send-limits.set" => return Ok(input["limit"] == "off" && limited(Some(input["grantId"].as_str().unwrap_or(&cap.id))).await?),
            "routines.update" if grant["approvals"] == "at-once" => None,
            "routines.update" if in_app && !grant.is_object() => return Ok(false),
            "workflows.publish" | "workflows.rollback" | "workflows.ab-tests.end" if !in_app => {
                let id = input["workflowId"].as_str().or_else(|| input["id"].as_str()).unwrap_or_default();
                let past = match &self.sources.carried {
                    Some(carried) => {
                        let tools = carried.of_workflow(tenant, id).await?;
                        (!tools.is_empty() && (cap.left.is_some() || beyond(Some(tools)))) || carried.stops_asking(tenant, id, input["number"].as_i64()).await?
                    }
                    None => false,
                };
                return Ok(past || (limited(Some(&cap.id)).await? && !limited(None).await?));
            }
            "routines.create" | "routines.update" if in_app && grant["approvals"] != "ask" => match &self.sources.carried {
                Some(carried) if !carried.spends(&texts(&grant["tools"]).unwrap_or_default()) => Some(Vec::new()),
                _ => None,
            },
            "grants.create" | "routines.create" | "routines.update" => Some(Vec::new()),
            "keys.create" => Some(texts(&input["sensitive"]).unwrap_or_default()),
            "apps.install" if input["preview"] == true => return Ok(false),
            "apps.install" | "apps.scopes.approve" if input["scopes"].is_array() => {
                Some(texts(&input["scopes"]).unwrap_or_default().iter().filter_map(|scope| scope.strip_prefix("sensitive.")).map(str::to_owned).collect())
            }
            "apps.install" => match (&self.sources.carried, input["developerAppId"].as_str()) {
                (Some(carried), Some(id)) => carried.of_app(id).await?,
                _ => None,
            },
            "apps.scopes.approve" | "keys.confirm" | "keys.rotate" => match (&self.sources.apps, input["id"].as_str()) {
                (Some(apps), Some(id)) => {
                    let app = Principal { kind: PrincipalKind::App, id: id.to_owned(), on_behalf_of: None };
                    apps.find(&TenantContext { principal: app, ..tenant.clone() }).await?.and_then(|app| app.sensitive_kinds)
                }
                _ => None,
            },
            _ => return Ok(false),
        };
        if carried.is_none_or(|kinds| kinds.iter().any(|kind| may_wait(kind))) || cap.left.is_some() || cap.ends || beyond(texts(&grant["tools"])) {
            return Ok(true);
        }
        let own_only = name.starts_with("grants.") || name.starts_with("routines.");
        Ok(limited(Some(&cap.id)).await? && !(own_only && limited(None).await?))
    }

    async fn connected(&self, tenant: &TenantContext, client_id: &str) -> Result<bool, Error> {
        match &self.sources.carried {
            Some(carried) => carried.connected(tenant, client_id).await,
            None => Ok(false),
        }
    }

    async fn past_cap(&self, request: &PermissionRequest, grant_id: &str, reason: &str) -> Result<(PermissionDecision, Approved), Error> {
        let decision = self.needs_person(request, reason).await?;
        if approved_by_person(request, &decision) {
            if let (Some(approval_id), Some(spends)) = (&request.approval_id, &self.sources.grant_spends) {
                spends.raise(&request.tenant, request.db.as_ref(), grant_id, approval_id).await?;
            }
        }
        let approved = self.approval_of(request, &decision).await?;
        Ok((decision, approved))
    }

    async fn for_user(&self, request: &PermissionRequest, prepared: Option<Read<UserAccess>>) -> Result<PermissionDecision, Error> {
        let tenant = &request.tenant;
        if tenant.principal.on_behalf_of.is_some() {
            return Ok(refuse("A User acts only for themselves."));
        }
        if self.out_of_their_reach(request, &tenant.principal.id).await? {
            return Ok(out_of_reach("Not found."));
        }
        let access = match prepared {
            Some(access) => access,
            None => self.user_access(request, &tenant.principal.id).await?,
        };
        match access {
            Ok(access) => self.user_decision(request, access).await,
            Err(decision) => Ok(decision),
        }
    }

    async fn user_decision(&self, request: &PermissionRequest, access: UserAccess) -> Result<PermissionDecision, Error> {
        let tool = &request.tool;
        if stale(request, access.version) {
            return Ok(refuse(STALE_PERMISSIONS));
        }
        if let Some(stands) = self.standing_refusal(request, access.standing.as_ref()) {
            return Ok(stands);
        }
        if tool.caller_own {
            return Ok(limited_to(allow(), sees_nothing()));
        }
        let Some(role) = &access.role else { return self.no_role(request).await };
        if !tool.any_role && !may_use(role, request) {
            return Ok(refuse(format!("Your Role does not allow you to {}.", right(request))));
        }
        let viewer = Some(request.tenant.principal.id.as_str());
        if request.sensitive && request.through_code.is_some() {
            let reason =
                request.reason.as_deref().unwrap_or("This is a sensitive action, so a person must approve it before code acting for you takes it.");
            return Ok(limited_to(self.needs_person(request, reason).await?, sees_through(tool, role, viewer)));
        }
        Ok(limited_to(allow(), sees_through(tool, role, viewer)))
    }

    async fn for_internal_agent(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let tenant = &request.tenant;
        let tool = &request.tool;
        let Some(sponsor_id) = tenant.principal.on_behalf_of.as_deref() else { return Ok(refuse("An agent must act for a User.")) };
        let grant = match &self.sources.grants {
            Some(grants) => grants.find(tenant).await?,
            None => None,
        };
        let Some(grant) = grant else { return Ok(refuse("This agent has no Grant here.")) };
        if grant.revoked {
            return Ok(refuse(format!("Grant {} was revoked.", grant.id)));
        }
        if self.expired(grant.expires_at) {
            return Ok(refuse(format!("Grant {} expired. Its User must reconnect the agent.", grant.id)));
        }
        if grant.sponsor_id != sponsor_id {
            return Ok(refuse(format!("Grant {} belongs to another User.", grant.id)));
        }
        if tenant.staff_mcp && (grant.id != tenant.principal.id || grant.expires_at.is_none() || grant.sub_accounts != Covered::All
            || !matches!(&grant.tools, Covered::Only(names) if staff_mcp::granted(names))) {
            return Ok(refuse("This Grant does not cover the Cloud overview."));
        }
        let own_read = tool.lists_places || tool.caller_own;
        let places = match &grant.sub_accounts {
            Covered::Only(ids) if tenant.sub_account_id.is_none() && (own_read || tool.reports_on_places) => Some(ids.clone()),
            _ => None,
        };
        if places.is_none() && !grant.sub_accounts.covers(tenant.sub_account_id.as_deref()) {
            return Ok(out_of_reach("Not found."));
        }
        if self.out_of_their_reach(request, sponsor_id).await? {
            return Ok(out_of_reach("Not found."));
        }
        if !list_covers(covered(&grant.tools), request) {
            return Ok(refuse(format!("Grant {} does not include {}.", grant.id, listed_name(request))));
        }
        let access = match self.user_access(request, sponsor_id).await? {
            Ok(access) => access,
            Err(decision) => return Ok(decision),
        };
        if stale(request, access.version) {
            return Ok(refuse(STALE_PERMISSIONS));
        }
        if let Some(stands) = self.standing_refusal(request, access.standing.as_ref()) {
            return Ok(stands);
        }
        let role = access.role.as_ref();
        let named_report = places.is_some() && tool.reports_on_places;
        if !own_read && !named_report && role.is_none_or(|role| !tool.any_role && !may_use(role, request)) {
            return Ok(refuse(format!("The User this agent acts for may not {}.", right(request))));
        }
        let mut visibility = match role {
            Some(role) if !tool.caller_own => sees_through(tool, role, Some(sponsor_id)),
            _ => sees_nothing(),
        };
        if let Some(places) = places {
            visibility.sub_accounts = Some(places);
        }
        let cap = GrantCap { id: grant.id.clone(), left: grant.spending_left_micros, tools: &grant.tools, ends: grant.expires_at.is_some() };
        let claim = AgentGrantRef { id: grant.id.clone(), tools: covered(&grant.tools).map(<[String]>::to_vec) };
        let claimed = |decision: PermissionDecision, approved: Approved| {
            let decision = match decision {
                PermissionDecision::Allow { visibility, replay_only, grant_id, spends, .. } => {
                    PermissionDecision::Allow { visibility, replay_only, grant_id, agent_grant: Some(claim.clone()), spends }
                }
                other => other,
            };
            spending(decision, request, &cap, approved)
        };
        if self.over_cap(request, &cap).await? {
            let (decision, approved) =
                self.past_cap(request, &grant.id, "This costs more than this agent has left under its spending cap, so a person must approve it.").await?;
            return Ok(claimed(limited_to(decision, visibility), approved));
        }
        if self.waits_for_person(request, grant.acts_at_once, &cap).await? {
            let decision = self.needs_person(request, request.reason.as_deref().unwrap_or("This is a sensitive action, so a person must approve it.")).await?;
            let approved = self.approval_of(request, &decision).await?;
            return Ok(claimed(limited_to(decision, visibility), approved));
        }
        Ok(claimed(limited_to(allow(), visibility), None))
    }

    fn role_capped(&self, request: &PermissionRequest, role: Read<Option<Role>>, gone: &str, narrowed: Option<String>, viewer_id: Option<&str>) -> PermissionDecision {
        let found = match role {
            Ok(found) => found,
            Err(decision) => return decision,
        };
        let Some(found) = found.filter(|r| !r.deleted) else { return refuse(gone) };
        if stale(request, Some(found.version)) {
            return refuse(STALE_PERMISSIONS);
        }
        if let Some(narrowed) = narrowed {
            if !request.tool.any_role && !may_use(&found, request) {
                return refuse(narrowed);
            }
        }
        limited_to(allow(), sees_through(&request.tool, &found, viewer_id))
    }

    async fn installed(&self, request: &PermissionRequest) -> Result<Result<AppInstall, PermissionDecision>, Error> {
        let tenant = &request.tenant;
        let app = match &self.sources.apps {
            Some(apps) => apps.find(tenant).await?,
            None => None,
        };
        Ok(match app {
            None => Err(refuse(if tenant.sub_account_id.is_some() { NO_SUCH_SUB_ACCOUNT } else { "This App is not installed here." })),
            Some(app) if app.revoked => Err(refuse("This App was revoked.")),
            Some(app) if self.expired(app.expires_at) => Err(refuse("This App's key expired.")),
            Some(app) if !app.sub_accounts.covers(tenant.sub_account_id.as_deref()) => Err(out_of_reach("Not found.")),
            Some(app) => Ok(app),
        })
    }

    async fn for_app(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        const GONE: &str = "The Role that capped this App was deleted. An Admin must approve the App again.";
        let tool = &request.tool;
        let app = match self.installed(request).await? {
            Ok(app) => app,
            Err(ended) => return Ok(ended),
        };
        if tool.caller_own {
            let capped = self.role_capped(request, self.role_access(request, &app.installer_role).await?, GONE, None, None);
            return Ok(limited_to(capped, sees_nothing()));
        }
        let own = tool.app_own;
        if own && request.sensitive {
            return Ok(refuse(format!("{} is a sensitive action, which an App never takes on its own settings.", tool.name)));
        }
        let scoped = |module: &str| app.scopes.get(module).is_some_and(|actions| actions.contains(&tool.action()));
        if !own && !scoped(tool.module()) && !scoped(whole_module(tool.module())) {
            return Ok(refuse(format!("The App's scopes do not include {}.{} ({}).", tool.module(), tool.action().as_str(), right(request))));
        }
        let kind = request.sensitive_kind;
        let kind_approved = kind.is_some_and(|k| app.sensitive_kinds.as_ref().is_some_and(|kinds| kinds.iter().any(|x| x == k.as_str())));
        if request.sensitive && !app.sensitive_tools.contains(&tool.name) && !kind_approved {
            return Ok(refuse(match kind {
                None => format!("{} is a sensitive action; the App needs a scope for it, approved by name.", tool.name),
                Some(kind) => format!(
                    "{} is a sensitive action here ({}); the App needs the sensitive.{} scope, approved by name.",
                    tool.name,
                    kind.as_str().replace('-', " "),
                    kind.as_str()
                ),
            }));
        }
        let narrowed =
            if own { None } else { Some(format!("The Role that caps this App no longer allows it to {}. An Admin must approve the App again.", right(request))) };
        let capped = self.role_capped(request, self.role_access(request, &app.installer_role).await?, GONE, narrowed, None);
        let Some(place_role) = app.place_role.as_ref().filter(|_| capped.is_allow()) else { return Ok(capped) };
        let role = match self.role_access(request, place_role).await? {
            Ok(role) => role,
            Err(decision) => return Ok(decision),
        };
        let Some(role) = role.filter(|r| !r.deleted) else {
            return Ok(refuse("The Role its approver holds here was deleted, so this App does nothing here."));
        };
        if !own && !tool.any_role && !may_use(&role, request) {
            return Ok(refuse(format!("The Role its approver holds here does not allow them to {}, so neither may this App.", right(request))));
        }
        let seen = capped.visibility().cloned().unwrap_or_else(sees_nothing);
        let merged = RecordVisibility {
            only_assigned: seen.only_assigned || role.only_assigned,
            hidden_fields: union(&seen.hidden_fields, &role.hidden_fields),
            modules_off: seen.modules_off.clone().or(sees_through(tool, &role, None).modules_off),
            ..seen
        };
        Ok(limited_to(capped, merged))
    }

    async fn for_workflow(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let tenant = &request.tenant;
        let workflow = match &self.sources.workflows {
            Some(workflows) => workflows.find(tenant).await?,
            None => None,
        };
        let Some(workflow) = workflow else { return Ok(refuse("This workflow is not published here.")) };
        if workflow.sub_account_id != tenant.sub_account_id {
            return Ok(out_of_reach("Not found."));
        }
        let capped = self.role_capped(
            request,
            self.role_access(request, &workflow.publisher_role).await?,
            "The publisher's Role was deleted. An Admin must publish the workflow again.",
            Some(format!("The publisher's Role no longer allows the workflow to {}. An Admin must publish the workflow again.", right(request))),
            workflow.publisher_user_id.as_deref(),
        );
        let capped = with_limits(capped, &workflow.limits);
        let copy = match &tenant.workflow_contact_copy {
            Some(copy) if capped.is_allow() => copy,
            _ => {
                return match &workflow.grant {
                    Some(grant) if capped.is_allow() => self.under_publisher_grant(request, grant, capped).await,
                    _ => Ok(capped),
                };
            }
        };
        if request.tool.name == "workflows.steps.copy-contact" {
            return Ok(capped);
        }
        let publisher = match tenant.principal.on_behalf_of.as_deref() {
            Some(publisher) if !publisher.is_empty() && Some(publisher) == workflow.publisher_user_id.as_deref() => publisher,
            _ => return Ok(out_of_reach("Not found.")),
        };
        if let Some(here) = tenant.sub_account_id.as_deref() {
            if here != copy.source_business_id && here != copy.destination_business_id {
                return Ok(out_of_reach("Not found."));
            }
        }
        let mut as_publisher = request.clone();
        as_publisher.queued = true;
        as_publisher.tenant.principal = Principal { kind: PrincipalKind::User, id: publisher.to_owned(), on_behalf_of: None };
        let live = self.for_user(&as_publisher, None).await?;
        if !live.is_allow() {
            return Ok(live);
        }
        let published = capped.visibility().cloned().unwrap_or_else(sees_nothing);
        let current = live.visibility().cloned().unwrap_or_else(sees_nothing);
        let visibility = RecordVisibility {
            viewer_id: Some(publisher.to_owned()),
            only_assigned: published.only_assigned || current.only_assigned,
            hidden_fields: union(&published.hidden_fields, &current.hidden_fields),
            ..published
        };
        let allowed = with_visibility(capped, visibility);
        match &workflow.grant {
            Some(grant) => self.under_publisher_grant(request, grant, allowed).await,
            None => Ok(allowed),
        }
    }

    async fn under_publisher_grant(&self, request: &PermissionRequest, publisher: &PublisherGrant, capped: PermissionDecision) -> Result<PermissionDecision, Error> {
        if publisher.kind == PrincipalKind::App {
            return self.under_publisher_app(request, publisher, capped).await;
        }
        let tenant = &request.tenant;
        let grant = self.publisher_grant(tenant, publisher).await?;
        if !acting(request) {
            return Ok(match &grant {
                Some(grant) if capped.is_allow() => with_grant_id(capped, &grant.id),
                _ => capped,
            });
        }
        let grant = match self.in_force(grant) {
            Ok(grant) => grant,
            Err(_) if request.sight => return Ok(capped),
            Err(ended) => return Ok(ended),
        };
        if Some(grant.sponsor_id.as_str()) != publisher.sponsor_id.as_deref() {
            return Ok(refuse(format!("Grant {} belongs to another User. {AGAIN}", grant.id)));
        }
        if !grant.sub_accounts.covers(tenant.sub_account_id.as_deref()) {
            return Ok(out_of_reach("Not found."));
        }
        if !request.asked && !list_covers(covered(&grant.tools), request) {
            return Ok(refuse(format!("Grant {}, which this workflow was published on, does not include {}.", grant.id, listed_name(request))));
        }
        let cap = GrantCap { id: grant.id.clone(), left: grant.spending_left_micros, tools: &grant.tools, ends: grant.expires_at.is_some() };
        let named = |decision: PermissionDecision, approved: Approved| spending(with_grant_id(decision, &grant.id), request, &cap, approved);
        let start = if capped.is_allow() { capped.visibility().cloned().unwrap_or_else(sees_nothing) } else { sees_nothing() };
        if self.waits_for_person(request, grant.acts_at_once, &cap).await? {
            let reason = request.reason.as_deref().unwrap_or("This is a sensitive action in a workflow an agent published, so a person must approve it.");
            let decision = self.needs_person(request, reason).await?;
            let approved = self.approval_of(request, &decision).await?;
            return Ok(named(limited_to(decision, start), approved));
        }
        let (waits, visibility) = self.held_to_run(request, start, Some(grant.id.clone()), "a workflow an agent published changes").await?;
        if let Some(waits) = waits {
            return Ok(named(waits, None));
        }
        if self.over_cap(request, &cap).await? {
            let (decision, approved) = self
                .past_cap(
                    request,
                    &grant.id,
                    "This costs more than the agent that published this workflow has left under its spending cap, so a person must approve it.",
                )
                .await?;
            return Ok(named(limited_to(decision, visibility), approved));
        }
        Ok(named(limited_to(capped, visibility), None))
    }

    fn in_force(&self, grant: Option<AgentGrant>) -> Result<AgentGrant, PermissionDecision> {
        let Some(grant) = grant else { return Err(refuse(format!("The Grant this workflow was published on is gone. {AGAIN}"))) };
        if grant.revoked {
            return Err(refuse(format!("Grant {}, which this workflow was published on, was revoked. {AGAIN}", grant.id)));
        }
        if self.expired(grant.expires_at) {
            return Err(refuse(format!("Grant {}, which this workflow was published on, expired. {AGAIN}", grant.id)));
        }
        Ok(grant)
    }

    async fn under_publisher_app(&self, request: &PermissionRequest, app: &PublisherGrant, capped: PermissionDecision) -> Result<PermissionDecision, Error> {
        let own = request.tool.module() == "workflows";
        let asks = request.via_len() > 0 || (request.asked && !request.queued);
        if !capped.is_allow() || (own && (!asks || request.sight)) {
            return Ok(capped);
        }
        let mut as_app = request.clone();
        as_app.tenant.principal = Principal { kind: PrincipalKind::App, id: app.id.clone(), on_behalf_of: None };
        let theirs = match own {
            true => self.installed(&as_app).await?.map_or_else(|ended| ended, |_| capped.clone()),
            false => self.for_app(&as_app).await?,
        };
        Ok(match theirs {
            PermissionDecision::Allow { visibility, .. } => {
                let (published, theirs) = (capped.visibility().cloned().unwrap_or_else(sees_nothing), visibility.unwrap_or_else(sees_nothing));
                let visibility = RecordVisibility {
                    only_assigned: published.only_assigned || theirs.only_assigned,
                    hidden_fields: union(&published.hidden_fields, &theirs.hidden_fields),
                    ..published
                };
                with_visibility(capped, visibility)
            }
            PermissionDecision::Deny { reason, as_: Some(DenyAs::Forbidden), .. } => refuse(format!("{reason} {AGAIN}")),
            other => other,
        })
    }

    async fn for_workflow_ai_step(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let tenant = &request.tenant;
        let step = match &self.sources.workflow_ai_steps {
            Some(steps) => steps.find(tenant).await?,
            None => None,
        };
        let Some(step) = step else { return Ok(refuse("This workflow AI step is not published here.")) };
        let (workflow, grant) = (&step.workflow, &step.grant);
        if workflow.sub_account_id != tenant.sub_account_id {
            return Ok(out_of_reach("Not found."));
        }
        if grant.revoked {
            return Ok(refuse(format!("Grant {} was revoked.", grant.id)));
        }
        if self.expired(grant.expires_at) {
            return Ok(refuse(format!("Grant {} expired. A person must publish the workflow again.", grant.id)));
        }
        if !grant.sub_accounts.covers(tenant.sub_account_id.as_deref()) {
            return Ok(out_of_reach("Not found."));
        }
        if !list_covers(covered(&grant.tools), request) {
            return Ok(refuse(format!("Grant {} does not include {}.", grant.id, listed_name(request))));
        }
        let capped = self.role_capped(
            request,
            self.role_access(request, &workflow.publisher_role).await?,
            "The publisher's Role was deleted. An Admin must publish the workflow again.",
            Some(format!("The publisher's Role no longer allows the workflow to {}. An Admin must publish the workflow again.", right(request))),
            workflow.publisher_user_id.as_deref(),
        );
        let capped = with_limits(capped, &workflow.limits);
        let (app, publisher) = match &workflow.grant {
            Some(publisher) if publisher.kind == PrincipalKind::App => (Some(publisher), None),
            publisher => (None, publisher.as_ref()),
        };
        let capped = match app {
            Some(app) => self.under_publisher_app(request, app, capped).await?,
            None => capped,
        };
        if !capped.is_allow() {
            return Ok(capped);
        }
        let mut acts_at_once = grant.acts_at_once;
        let published = match publisher {
            Some(publisher) => match self.in_force(self.publisher_grant(tenant, publisher).await?) {
                Ok(grant) => {
                    acts_at_once = acts_at_once && grant.acts_at_once;
                    Some(grant.id)
                }
                Err(ended) if acting(request) && !request.sight => return Ok(ended),
                Err(_) => None,
            },
            None => None,
        };
        let cap = GrantCap { id: grant.id.clone(), left: grant.spending_left_micros, tools: &grant.tools, ends: grant.expires_at.is_some() };
        let start = capped.visibility().cloned().unwrap_or_else(sees_nothing);
        if self.waits_for_person(request, acts_at_once, &cap).await? {
            let decision = self.needs_person(request, request.reason.as_deref().unwrap_or("This is a sensitive action, so a person must approve it.")).await?;
            let limited = limited_to(decision.clone(), start);
            let approved = self.approval_of(request, &decision).await?;
            return Ok(spending(limited, request, &cap, approved));
        }
        let (waits, visibility) = self.held_to_run(request, start, published, "this workflow AI step reads and changes").await?;
        if let Some(waits) = waits {
            return Ok(waits);
        }
        if self.over_cap(request, &cap).await? {
            let (decision, approved) = self
                .past_cap(
                    request,
                    &grant.id,
                    "This costs more than the agent that published this workflow has left under its spending cap, so a person must approve it.",
                )
                .await?;
            return Ok(spending(limited_to(decision, visibility), request, &cap, approved));
        }
        Ok(spending(limited_to(capped, visibility), request, &cap, None))
    }

    async fn publisher_grant(&self, tenant: &TenantContext, publisher: &PublisherGrant) -> Result<Option<AgentGrant>, Error> {
        let Some(sponsor_id) = &publisher.sponsor_id else { return Ok(None) };
        let agent = TenantContext {
            principal: Principal { kind: publisher.kind, id: publisher.id.clone(), on_behalf_of: Some(sponsor_id.clone()) },
            ..tenant.clone()
        };
        if publisher.kind == PrincipalKind::WorkflowAiStep {
            let step = match &self.sources.workflow_ai_steps {
                Some(steps) => steps.find(&agent).await?,
                None => None,
            };
            return Ok(step.and_then(|step| {
                let sponsor_id = step.workflow.publisher_user_id?;
                Some(AgentGrant {
                    id: step.grant.id,
                    sponsor_id,
                    sub_accounts: step.grant.sub_accounts,
                    tools: step.grant.tools,
                    expires_at: step.grant.expires_at,
                    revoked: step.grant.revoked,
                    spending_left_micros: step.grant.spending_left_micros,
                    acts_at_once: step.grant.acts_at_once,
                })
            }));
        }
        match &self.sources.grants {
            Some(grants) => grants.find(&agent).await,
            None => Ok(None),
        }
    }

    async fn held_to_run(
        &self,
        request: &PermissionRequest,
        visibility: RecordVisibility,
        published: Option<String>,
        who: &str,
    ) -> Result<(Option<PermissionDecision>, RecordVisibility), Error> {
        let (Some(run), Some(limits)) = (&request.tenant.started_on, &self.sources.send_limits) else { return Ok((None, visibility)) };
        if !own_action(request) || request.asked {
            return Ok((None, visibility));
        }
        if !limits.on(&request.tenant, published.as_deref()).await? {
            return Ok((None, visibility));
        }
        let tool = &request.tool;
        if tool.class() == ActionClass::Read && request.tenant.principal.kind == PrincipalKind::Workflow {
            return Ok((None, visibility));
        }
        let (own, ids): (Vec<String>, Vec<String>) = ids_in(&request.input).into_iter().partition(|id| *id == run.record_id);
        let touched = match &request.db {
            Some(db) => self.read(format!("records_touched({ids:?})"), records_touched_in(db, &ids)).await?,
            None => Vec::new(),
        };
        let others: Vec<String> = touched.iter().filter(|id| **id != run.record_id).cloned().collect();
        let linked = match &request.db {
            Some(db) if tool.class() == ActionClass::Read && !others.is_empty() => {
                let named = [run.record_id.clone()];
                self.read(format!("linked_custom_records({others:?},{named:?})"), linked_custom_records_in(db, &others, &named)).await?
            }
            _ => Vec::new(),
        };
        if others.iter().any(|id| !linked.contains(id)) || (RECORD_TOOL.is_match(&tool.name) && own.is_empty() && touched.is_empty()) {
            let reason = format!(
                "The Send limit is on, so {who} only the Record its run started on; this action on any other Record waits for a person to approve it."
            );
            let mut waits = limited_to(self.needs_person(request, &reason).await?, visibility.clone());
            if let PermissionDecision::ApprovalRequired { kind, .. } = &mut waits {
                *kind = Some(SensitiveKind::SendOutsideLimit);
            }
            return Ok((Some(waits), visibility));
        }
        if tool.class() == ActionClass::Read {
            let visibility = RecordVisibility { viewer_id: None, only_assigned: true, record_ids: Some(vec![run.record_id.clone()]), ..visibility };
            return Ok((None, visibility));
        }
        Ok((None, visibility))
    }

    async fn for_live_agent(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let tenant = &request.tenant;
        let tool = &request.tool;
        let Some(here) = tenant.sub_account_id.as_deref() else { return Ok(refuse("A Live AI agent works only in its own Sub-account.")) };
        if request.sensitive {
            return Ok(refuse("Live AI agents never take sensitive actions."));
        }
        if LIVE_AGENT_NEVER.contains(&tool.action()) {
            return Ok(refuse(format!("Live AI agents may never {}.", tool.action().as_str().replacen('-', " ", 1))));
        }
        let agent = match &self.sources.live_agents {
            Some(agents) => agents.find(tenant).await?,
            None => None,
        };
        let Some(agent) = agent else { return Ok(refuse("This Live AI agent does not exist here.")) };
        if agent.sub_account_id != here {
            return Ok(out_of_reach("Not found."));
        }
        if stale(request, Some(agent.permission_version)) {
            return Ok(refuse(STALE_PERMISSIONS));
        }
        if !list_covers(Some(&agent.tools), request) {
            return Ok(refuse(format!("{} is not on this agent's tool list.", listed_name(request))));
        }
        let visibility = match &tenant.talking_to {
            None => sees_nothing(),
            Some(talking_to) => RecordVisibility { record_ids: Some(vec![talking_to.clone()]), ..sees_nothing() },
        };
        Ok(limited_to(allow(), visibility))
    }

    async fn for_operator(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let tenant = &request.tenant;
        let tool = &request.tool;
        if request.sensitive {
            return Ok(refuse("Operators do not take sensitive actions in customer data."));
        }
        if tool.operator_own || (matches!(tool.name.as_str(), "grants.list" | "grants.revoke") && request.via_len() == 0 && staff_mcp::enabled()) {
            let own = match &self.sources.operators {
                Some(operators) => operators.install_own(&tenant.account_id).await?,
                None => false,
            };
            if own {
                return Ok(limited_to(allow(), sees_nothing()));
            }
            return Ok(refuse("An Operator takes this only in the install's own Account."));
        }
        if OPERATOR_OWN_MODULES.contains(&tool.module()) {
            return Ok(limited_to(allow(), sees_nothing()));
        }
        if let Some(stands) = self.place_refusal(request).await? {
            return Ok(stands);
        }
        let access = match &self.sources.operators {
            Some(operators) => operators.find(tenant).await?,
            None => None,
        };
        let Some(access) = access else { return Ok(refuse("An Operator reaches a customer's data only with that customer's approval.")) };
        if access.revoked {
            return Ok(refuse("The customer revoked this access."));
        }
        if self.expired(Some(access.expires_at)) {
            return Ok(refuse("This access has ended."));
        }
        if let Some(here) = &tenant.sub_account_id {
            if !access.sub_account_ids.contains(here) {
                return Ok(refuse("The customer did not approve access to this Sub-account."));
            }
        }
        if tenant.sub_account_id.is_none() && !access.covers_account {
            return Ok(refuse("The customer approved access to chosen Sub-accounts, not to the Account's own data."));
        }
        if stale(request, Some(access.permission_version)) {
            return Ok(refuse(STALE_PERMISSIONS));
        }
        let read = access.mode == "read";
        let actions = OPERATOR_ACTIONS.iter().find(|(mode, _)| *mode == access.mode).map_or(&[][..], |(_, actions)| *actions);
        if (read && tool.class() != ActionClass::Read) || !actions.contains(&tool.action()) {
            return Ok(refuse(format!(
                "The customer approved {} access, which does not let you {}.",
                if read { "read" } else { "change" },
                right(request)
            )));
        }
        Ok(limited_to(allow(), sees_everything()))
    }

    async fn for_import(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let tenant = &request.tenant;
        let tool = &request.tool;
        let Some(here) = tenant.sub_account_id.as_deref() else { return Ok(refuse("An import writes into one Sub-account.")) };
        let job = match &self.sources.imports {
            Some(imports) => imports.find(tenant).await?,
            None => None,
        };
        let Some(job) = job.filter(|j| j.running) else { return Ok(refuse("No import is running here.")) };
        if job.sub_account_id != here {
            return Ok(out_of_reach("Not found."));
        }
        if stale(request, Some(job.permission_version)) {
            return Ok(refuse(STALE_PERMISSIONS));
        }
        if request.sensitive
            || request.cost_estimate.is_some()
            || (!tool.history && (tool.class() == ActionClass::Irreversible || !IMPORT_ACTIONS.contains(&tool.action())))
        {
            return Ok(refuse("An import writes history only: it never sends, charges, deletes or changes settings."));
        }
        Ok(limited_to(allow(), sees_everything()))
    }

    async fn for_member(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let tenant = &request.tenant;
        let tool = &request.tool;
        let Some(here) = tenant.sub_account_id.as_deref() else { return Ok(refuse("A Member works only in their own portal.")) };
        let member = match &self.sources.members {
            Some(members) => members.find(tenant).await?,
            None => None,
        };
        let Some(member) = member.filter(|m| m.active) else { return Ok(refuse("Not a Member here.")) };
        if member.sub_account_id != here {
            return Ok(out_of_reach("Not found."));
        }
        if stale(request, Some(member.permission_version)) {
            return Ok(refuse(STALE_PERMISSIONS));
        }
        if request.sensitive || !MEMBER_ACTIONS.contains(&tool.action()) {
            return Ok(refuse(format!("A Member may not {}.", right(request))));
        }
        let id = tenant.principal.id.clone();
        Ok(limited_to(
            allow(),
            RecordVisibility { viewer_id: Some(id.clone()), only_assigned: true, hidden_fields: Vec::new(), record_ids: Some(vec![id]), ..sees_everything() },
        ))
    }

    fn for_visitor(&self, request: &PermissionRequest) -> PermissionDecision {
        let via = request.via.as_deref().unwrap_or_default();
        if request.tenant.sub_account_id.is_none() {
            let host_page = request.tenant.principal.id.starts_with("host:") && (via.is_empty() || request.visitor_may_call);
            if !host_page {
                return refuse("A visitor works only in one Sub-account.");
            }
        }
        if request.sensitive {
            return refuse(format!("A visitor may not {}.", right(request)));
        }
        if let Some(last) = via.last() {
            if !request.visitor_may_call {
                return refuse(format!("A visitor may not {} through {last}.", right(request)));
            }
            return limited_to(allow(), sees_nothing());
        }
        let action = request.tool.action();
        let own = (request.tool.visitor_own_object && VISITOR_OWN_ACTIONS.contains(&action))
            || (request.tool.visitor_proves && VISITOR_PROVEN_ACTIONS.contains(&action));
        if !VISITOR_ACTIONS.contains(&action) && !own {
            return refuse(format!("A visitor may not {}.", right(request)));
        }
        limited_to(allow(), sees_nothing())
    }

    async fn for_system(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let Some(grant_id) = &request.under_grant else {
            if request.sensitive && plan_signup(&request.tenant.principal).is_none() {
                return Ok(refuse("A platform job never takes a sensitive action."));
            }
            if operator_on_duty(&request.tenant.principal).is_some() {
                return Ok(limited_to(allow(), sees_nothing()));
            }
            return Ok(limited_to(allow(), sees_everything()));
        };
        let grant = match &self.sources.grants {
            Some(grants) if request.sensitive => {
                let principal = Principal { kind: PrincipalKind::ConnectedAssistant, id: grant_id.clone(), on_behalf_of: None };
                grants.find(&TenantContext { principal, ..request.tenant.clone() }).await?
            }
            _ => None,
        };
        let cap = GrantCap { id: grant_id.clone(), left: grant.as_ref().and_then(|grant| grant.spending_left_micros), tools: &Covered::All, ends: false };
        if waits_for_person(request, grant.is_some_and(|grant| grant.acts_at_once), &cap) {
            let reason = request.reason.as_deref().unwrap_or("This is a sensitive action in work an agent set up, so a person must approve it.");
            return Ok(with_grant_id(limited_to(self.needs_person(request, reason).await?, sees_everything()), grant_id));
        }
        Ok(with_grant_id(limited_to(allow(), sees_everything()), grant_id))
    }

    fn for_provider(&self, request: &PermissionRequest) -> PermissionDecision {
        let nested = request.via_len() > 0;
        if !nested && !request.tool.ingress {
            return refuse("A provider only posts signed events.");
        }
        if request.sensitive {
            return refuse("A provider event never takes a sensitive action.");
        }
        limited_to(allow(), sees_everything())
    }

    async fn owner_refusal(&self, request: &PermissionRequest) -> Result<Option<PermissionDecision>, Error> {
        let principal = &request.tenant.principal;
        if matches!(principal.kind, PrincipalKind::System | PrincipalKind::Provider) {
            return Ok(None);
        }
        let refused = refuse(format!("Only an Owner may {}, whatever their Role allows.", right(request)));
        let Some(person) = acting_user_of(principal) else { return Ok(Some(refused)) };
        let access = match self.user_access(request, person).await? {
            Ok(access) => access,
            Err(decision) => return Ok(Some(decision)),
        };
        Ok(if access.role.and_then(|r| r.built_in) == Some(BuiltInRole::Owner) { None } else { Some(refused) })
    }

    async fn check_all(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let tenant = &request.tenant;
        let tool = &request.tool;
        let version = tenant.permission_version;
        if version != RIGHTS_NOW && !(1..=MAX_SAFE_INTEGER).contains(&version) {
            return Ok(refuse("The permission version must be a whole number from 1."));
        }
        if tenant.principal.kind == PrincipalKind::ConnectedAssistant && (tenant.staff_mcp || staff_mcp::enabled()) {
            let install = match &self.sources.operators {
                Some(operators) => operators.install_own(&tenant.account_id).await?,
                None => false,
            };
            if install || tenant.staff_mcp {
                let read = match request.via.as_deref().unwrap_or_default() {
                    [] => staff_mcp::READS.contains(&tool.name.as_str()),
                    [outer] => staff_mcp::READS.contains(&outer.as_str()) && tool.part_of.as_ref().is_some_and(|names| names.contains(outer)),
                    _ => false,
                };
                if !install || !tenant.staff_mcp || !staff_mcp::enabled() || request.surface != Surface::Mcp || tenant.sub_account_id.is_some()
                    || !read || !tool.operator_own || tool.module() != "cloud" || tool.class() != ActionClass::Read || tool.action() != RoleAction::View
                    || request.through_code.is_some() || request.approval_id.is_some() || request.sensitive || request.in_created_account {
                    return Ok(refuse("A staff assistant can only read the Cloud overview over MCP."));
                }
            }
        }
        if request.in_created_account && request.via_len() > 0 {
            return Ok(if request.sensitive {
                refuse("Setting up a new Account takes no sensitive action.")
            } else {
                limited_to(allow(), sees_everything())
            });
        }
        let kind = tenant.principal.kind;
        if tool.class() != ActionClass::Read && !matches!(kind, PrincipalKind::System | PrincipalKind::Provider | PrincipalKind::Operator) {
            let held = match &self.sources.write_holds {
                Some(holds) => holds.held().await?,
                None => false,
            };
            if held {
                return Ok(refuse_standing(
                    "Changes are paused for maintenance right now: everything can still be read. Try again in a little while.",
                    AccountStanding::ServiceUnavailable,
                ));
            }
        }
        if kind != PrincipalKind::User && !acts_for_a_user(kind) && kind != PrincipalKind::Operator {
            if let Some(stands) = self.place_refusal(request).await? {
                return Ok(stands);
            }
        }
        let place: Option<(TenantContext, String)> = match (&tenant.sub_account_id, &request.switches_in) {
            (Some(_), _) => Some((tenant.clone(), tool.module().to_owned())),
            (None, Some((sub, module))) => Some((TenantContext { sub_account_id: Some(sub.clone()), ..tenant.clone() }, module.clone())),
            (None, None) => None,
        };
        let switches = match (&place, &self.sources.switches) {
            (Some((at, _)), Some(switches)) if !matches!(kind, PrincipalKind::System | PrincipalKind::Provider) && !tool.caller_own && !own_stop(request) => Some((switches, at)),
            _ => None,
        };
        let together = switches.is_some()
            && request.db.is_some()
            && kind == PrincipalKind::User
            && tenant.principal.on_behalf_of.is_none()
            && !request.for_another
            && tool.class() == ActionClass::Read
            && !tool.for_agencies
            && !request.sensitive;
        let mut prepared: Option<Result<Read<UserAccess>, Error>> = None;
        let off: Vec<String> = match switches {
            Some((switches, at)) if together => {
                let (modules, access) = futures::join!(switches.off(at), self.user_access(request, &tenant.principal.id));
                prepared = Some(access);
                modules?
            }
            Some((switches, at)) => switches.off(at).await?,
            None => Vec::new(),
        };
        if let Some(module) = place.as_ref().map(|(_, module)| whole_module(module)) {
            if off.iter().any(|m| m == module) {
                return Ok(refuse(switched_off(module)));
            }
        }
        if tool.for_agencies && !matches!(kind, PrincipalKind::System | PrincipalKind::Provider | PrincipalKind::Visitor) {
            let account_kind = match &request.db {
                Some(db) => self.read("account_kind()".to_owned(), account_kind_in(db)).await?,
                None => self.in_tenant(tenant, |db| async move { account_kind_in(&db).await }).await?.unwrap_or(None),
            };
            if account_kind == Some(AccountKind::SingleBusiness) {
                return Ok(refuse(SINGLE_BUSINESS_REFUSAL));
            }
        }
        let prepared = prepared.transpose()?;
        let decision = self.decide(request, kind, prepared).await?;
        if !decision.is_allow() || off.is_empty() {
            return Ok(decision);
        }
        Ok(with_modules_off(decision, off))
    }

    async fn decide(&self, request: &PermissionRequest, kind: PrincipalKind, prepared: Option<Read<UserAccess>>) -> Result<PermissionDecision, Error> {
        match kind {
            PrincipalKind::User => self.for_user(request, prepared).await,
            PrincipalKind::ConnectedAssistant | PrincipalKind::InAppAssistant | PrincipalKind::Routine => self.for_internal_agent(request).await,
            PrincipalKind::App => self.for_app(request).await,
            PrincipalKind::Workflow => self.for_workflow(request).await,
            PrincipalKind::WorkflowAiStep => self.for_workflow_ai_step(request).await,
            PrincipalKind::System => self.for_system(request).await,
            PrincipalKind::LiveAiAgent => self.for_live_agent(request).await,
            PrincipalKind::Operator => self.for_operator(request).await,
            PrincipalKind::Import => self.for_import(request).await,
            PrincipalKind::Member => self.for_member(request).await,
            PrincipalKind::Visitor => Ok(self.for_visitor(request)),
            PrincipalKind::Provider => Ok(self.for_provider(request)),
        }
    }
}

fn own_stop(request: &PermissionRequest) -> bool {
    request.tenant.principal.kind == PrincipalKind::Visitor && request.via.as_deref().and_then(<[String]>::first).unwrap_or(&request.tool.name) == OWN_STOP
}

fn suspended_refusal(request: &PermissionRequest, standing: &Standing) -> Option<PermissionDecision> {
    let suspended = standing.suspended?;
    if !SUSPENDED_STOP.contains(&request.tenant.principal.kind) {
        return None;
    }
    if request.tool.name.starts_with(BILLING_TOOLS) || SUSPENDED_STILL.contains(&request.tool.name.as_str()) || request.via.as_ref().and_then(|v| v.first()).is_some_and(|outer| outer == CLIENT_PLAN_CANCEL || outer == HOOK_ENROL) {
        return None;
    }
    if request.sight && request.tool.name == WORKFLOW_STEP {
        return None;
    }
    if !standing.account_staff {
        return Some(refuse_standing("This service is unavailable right now.", AccountStanding::ServiceUnavailable));
    }
    Some(match suspended {
        Suspension::Unpaid => refuse_standing(
            format!(
                "{} is suspended until its open invoice is paid: pay it in billing, or add a new card there, and everything works again at once.",
                standing.account_name
            ),
            AccountStanding::AccountSuspended { why: "unpaid".to_owned() },
        ),
        Suspension::Ended => refuse_standing(
            format!("{}'s Plan has ended, so it is suspended until a Plan is started again in billing. Nothing was deleted.", standing.account_name),
            AccountStanding::AccountSuspended { why: "plan-ended".to_owned() },
        ),
    })
}

#[async_trait]
impl PermissionCheck for Checker {
    async fn check(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let decision = self.as_answered(request, self.check_all(request).await?).await?;
        if !request.tool.owner || matches!(decision, PermissionDecision::Deny { .. }) || (request.in_created_account && request.via_len() > 0) {
            return Ok(decision);
        }
        Ok(self.owner_refusal(request).await?.unwrap_or(decision))
    }

    async fn check_across(&self, request: &PermissionRequest, sub_account_ids: &[String]) -> Result<Option<BTreeMap<String, PermissionDecision>>, Error> {
        let tenant = &request.tenant;
        let Some(db) = &request.db else { return Ok(None) };
        if tenant.principal.kind != PrincipalKind::User || tenant.principal.on_behalf_of.is_some() || tenant.sub_account_id.is_some() {
            return Ok(None);
        }
        if !(1..=MAX_SAFE_INTEGER).contains(&tenant.permission_version) || request.in_created_account || request.tool.owner {
            return Ok(None);
        }
        if request.sensitive
            || request.asked
            || request.queued
            || request.approval_id.is_some()
            || request.cost_estimate.is_some()
            || request.under_grant.is_some()
            || request.visitor_may_call
            || request.for_another
        {
            return Ok(None);
        }
        let mut ids: Vec<String> = Vec::new();
        for id in sub_account_ids {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        let offs: BTreeMap<String, Vec<String>> = match &self.sources.switches {
            Some(switches) => match switches.off_across(&tenant.account_id, &ids).await? {
                Some(offs) => offs,
                None => return Ok(None),
            },
            None => ids.iter().map(|id| (id.clone(), Vec::new())).collect(),
        };
        let user_id = tenant.principal.id.as_str();
        let accesses = self.read(format!("user_access_across({ids:?},{user_id:?})"), user_access_across_in(db, &ids, user_id)).await?;
        let module = whole_module(request.tool.module());
        let mut out = BTreeMap::new();
        for id in &ids {
            let access = accesses.iter().find(|(place, _)| place == id).map(|(_, access)| access);
            let (Some(access), Some(off)) = (access, offs.get(id)) else { return Ok(None) };
            let Some(standing) = &access.standing else { return Ok(None) };
            if standing.sub_account.is_none() {
                out.insert(id.clone(), out_of_reach("Not found."));
                continue;
            }
            if off.iter().any(|m| m == module) {
                out.insert(id.clone(), refuse(switched_off(module)));
                continue;
            }
            let mut there = request.clone();
            there.tenant.sub_account_id = Some(id.clone());
            let decision = self.user_decision(&there, access.clone()).await?;
            out.insert(id.clone(), if !decision.is_allow() || off.is_empty() { decision } else { with_modules_off(decision, off.clone()) });
        }
        Ok(Some(out))
    }

    async fn check_many(&self, request: &PermissionRequest, tools: &[CheckedTool]) -> Result<Vec<PermissionDecision>, Error> {
        let batch = Checker {
            database: self.database.clone(),
            sources: read_once(&self.sources, &Arc::new(Memo::default())),
            clock: self.clock.clone(),
            reads: request.db.as_ref().map(|_| Arc::new(Memo::default())),
        };
        let mut out = Vec::with_capacity(tools.len());
        for tool in tools {
            let mut one = request.clone();
            one.tool = tool.clone();
            out.push(batch.check(&one).await?);
        }
        Ok(out)
    }

    fn spends(&self) -> Option<Arc<dyn GrantHolds>> {
        self.sources.grant_spends.clone().map(|spends| spends as Arc<dyn GrantHolds>)
    }
}
