// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use madops_base_schema::Schema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::context::Ctx;
use crate::error::{Error, ToolError};
use crate::tenant::PrincipalKind;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActionClass {
    Read,
    Reversible,
    Compensatable,
    Irreversible,
}

impl ActionClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Reversible => "reversible",
            Self::Compensatable => "compensatable",
            Self::Irreversible => "irreversible",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RoleAction {
    View,
    Create,
    Edit,
    Delete,
    Export,
    Send,
    Publish,
    Refund,
    ManageSettings,
}

pub const ROLE_ACTIONS: [RoleAction; 9] = [
    RoleAction::View,
    RoleAction::Create,
    RoleAction::Edit,
    RoleAction::Delete,
    RoleAction::Export,
    RoleAction::Send,
    RoleAction::Publish,
    RoleAction::Refund,
    RoleAction::ManageSettings,
];

impl RoleAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Create => "create",
            Self::Edit => "edit",
            Self::Delete => "delete",
            Self::Export => "export",
            Self::Send => "send",
            Self::Publish => "publish",
            Self::Refund => "refund",
            Self::ManageSettings => "manage-settings",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        ROLE_ACTIONS.into_iter().find(|a| a.as_str() == text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolScope {
    SubAccount,
    Account,
    Either,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Surface {
    Web,
    Rest,
    Mcp,
    Cli,
    Workflow,
    InAppAssistant,
}

impl Surface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Rest => "rest",
            Self::Mcp => "mcp",
            Self::Cli => "cli",
            Self::Workflow => "workflow",
            Self::InAppAssistant => "in-app-assistant",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Web, Self::Rest, Self::Mcp, Self::Cli, Self::Workflow, Self::InAppAssistant].into_iter().find(|s| s.as_str() == text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SensitiveKind {
    BulkExport,
    BulkSend,
    BulkDelete,
    Permanent,
    KeysPermissionsPayments,
    MoneyAboveCap,
    SendOutsideLimit,
    UntrustedMessage,
}

impl SensitiveKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BulkExport => "bulk-export",
            Self::BulkSend => "bulk-send",
            Self::BulkDelete => "bulk-delete",
            Self::Permanent => "permanent",
            Self::KeysPermissionsPayments => "keys-permissions-payments",
            Self::MoneyAboveCap => "money-above-cap",
            Self::SendOutsideLimit => "send-outside-limit",
            Self::UntrustedMessage => "untrusted-message",
        }
    }
}

const ERASES_A_PERSON: [&str; 3] = ["contacts.erase", "erasure-requests.complete", "sites.backend.users.erase"];
const ACCESS_PAYOUTS_LIMITS: [&str; 14] = [
    "auth.mfa.require",
    "auth.sso.connect",
    "auth.sso.disconnect",
    "auth.sso.enforce",
    "auth.sso.keep",
    "users.owner.invite",
    "brands.payment-account.set",
    "calendars.update",
    "payments.accounts.disconnect",
    "payments.accounts.set-default",
    "payments.manual-methods.update",
    "payments.subscriptions.move",
    "wallet.auto-recharge.update",
    "wallet.caps.update",
];

pub fn runs_at_once(tool: &str, kind: Option<SensitiveKind>, input: &Value, in_app: bool) -> bool {
    let of_access = ACCESS_PAYOUTS_LIMITS.contains(&tool)
        || (tool == "activity-log.undo" && kind == Some(SensitiveKind::BulkSend))
        || (kind == Some(SensitiveKind::KeysPermissionsPayments)
            && (["activity-log.undo", "users.invitations.link", "users.restore"].contains(&tool) || matches!(input["role"]["builtIn"].as_str(), Some("owner" | "admin")) || input.get("paymentAccountId").is_some()));
    match kind {
        Some(SensitiveKind::SendOutsideLimit | SensitiveKind::UntrustedMessage) => false,
        Some(SensitiveKind::MoneyAboveCap) if in_app => false,
        _ => !ERASES_A_PERSON.contains(&tool) && (in_app || !of_access),
    }
}

pub fn may_wait(kind: &str) -> bool {
    [SensitiveKind::Permanent, SensitiveKind::KeysPermissionsPayments].iter().any(|waits| waits.as_str() == kind)
}

pub type InputTest = Arc<dyn Fn(&Value) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct Sensitivity {
    pub kind: SensitiveKind,
    pub applies_to: Option<InputTest>,
    pub agents_only: bool,
    pub agents_at_run_time: bool,
}

impl Sensitivity {
    pub fn always(kind: SensitiveKind) -> Self {
        Self { kind, applies_to: None, agents_only: false, agents_at_run_time: false }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostEstimate {
    pub amount_micros: i64,
    pub currency: String,
    pub description: String,
}

pub type GuidePrice = Arc<dyn Fn(&str, f64) -> Result<i64, String> + Send + Sync>;

pub fn estimate_at(price: Option<&GuidePrice>, asks: &[(&str, f64)], guide: CostEstimate) -> CostEstimate {
    let Some(price) = price else { return guide };
    let mut total = 0;
    for (item, units) in asks {
        match price(item, *units) {
            Ok(micros) => total += micros,
            Err(_) => return guide,
        }
    }
    CostEstimate { amount_micros: total, ..guide }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReserveRequest {
    pub item: String,
    pub units: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_days: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhenRefused {
    Refuse,
    Handler,
}

#[derive(Clone)]
pub struct Spends {
    pub estimate: Arc<dyn Fn(&Value, Option<&GuidePrice>) -> CostEstimate + Send + Sync>,
    pub reserve: Option<Arc<dyn Fn(&Value) -> Option<ReserveRequest> + Send + Sync>>,
    pub when_refused: Option<WhenRefused>,
    pub named: Option<InputTest>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum HeldReservation {
    #[serde(rename_all = "camelCase")]
    Reserved { id: String, key: String, item: String, units: f64, sub_account_id: Option<String> },
    #[serde(rename_all = "camelCase")]
    Refused { reason: String, message: String, item: String, units: f64, sub_account_id: Option<String> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum UndoRule {
    Tool { tool: &'static str, restores_paused: Option<BTreeMap<String, Option<String>>>, remade_as: Option<BTreeMap<String, Option<String>>>, leaves: Vec<&'static str> },
    None { none: &'static str, leaves: Vec<&'static str> },
}

impl UndoRule {
    pub fn by(tool: &'static str) -> Self {
        Self::by_leaving(tool, Vec::new())
    }

    pub fn by_leaving(tool: &'static str, leaves: Vec<&'static str>) -> Self {
        Self::Tool { tool, restores_paused: None, remade_as: None, leaves }
    }

    pub fn none(why: &'static str) -> Self {
        Self::None { none: why, leaves: Vec::new() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Exposure {
    All,
    ClosedTo { surfaces: Vec<Surface>, reason: &'static str },
    Unlisted { reason: &'static str },
}

#[derive(Clone, Debug, PartialEq)]
pub struct CopyRule {
    pub snapshots: &'static str,
    pub shared_items: &'static str,
    pub reason: Option<&'static str>,
}

impl CopyRule {
    pub fn not_applicable(reason: &'static str) -> Self {
        Self { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some(reason) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permission {
    pub module: &'static str,
    pub action: RoleAction,
}

#[derive(Clone)]
pub struct ToolNeed {
    pub action: RoleAction,
    pub module: Option<&'static str>,
    pub for_: &'static str,
    pub when: Option<InputTest>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PerformedAction {
    pub tool: String,
    pub input: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptLimit {
    pub name: &'static str,
    pub per: &'static str,
    pub rule: Value,
    pub past: &'static str,
    pub on_pass: &'static str,
    pub message: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunsAs {
    pub principal: PrincipalKind,
    pub through: &'static str,
    pub work: &'static str,
    pub names: Option<(&'static str, &'static str, &'static str)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Calls {
    Any,
    Only(Vec<&'static str>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicToken {
    pub kind: String,
    pub value: String,
}

#[derive(Clone)]
pub struct VisitorEntry {
    pub turnstile: bool,
    pub token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync>,
    pub host: bool,
    pub portal_host: bool,
    pub form_on: Option<&'static str>,
    pub may_call: Vec<&'static str>,
    pub own_object: bool,
    pub proves: Option<&'static str>,
    pub allowed_hosts: Option<Arc<dyn Fn(Value, Ctx) -> BoxFuture<Result<Vec<String>, Error>> + Send + Sync>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedEvent {
    pub connection_id: String,
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub event_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct IngressRequest {
    pub body: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub now: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IngressQuota {
    pub key: String,
    pub calls: u32,
    pub seconds: u32,
    pub at_once: Option<u32>,
}

pub type IngressAddressInput = Arc<dyn Fn(&BTreeMap<String, String>, &Value) -> Value + Send + Sync>;

pub type IngressAddressExists = Arc<dyn Fn(&BTreeMap<String, String>) -> BoxFuture<Result<bool, Error>> + Send + Sync>;

#[derive(Clone)]
pub struct IngressAddress {
    pub path: &'static str,
    pub input: IngressAddressInput,
    pub exists: Option<IngressAddressExists>,
}

#[derive(Clone)]
pub struct SignedIngress {
    pub verify: Arc<dyn Fn(Value, IngressRequest) -> BoxFuture<Result<Option<VerifiedEvent>, Error>> + Send + Sync>,
    pub verify_all: Option<Arc<dyn Fn(Value, IngressRequest) -> BoxFuture<Result<Option<Vec<VerifiedEvent>>, Error>> + Send + Sync>>,
    pub replayed: Option<Arc<dyn Fn(Value) -> Value + Send + Sync>>,
    pub quota: Option<Arc<dyn Fn(&Value, &IngressRequest) -> Option<IngressQuota> + Send + Sync>>,
    pub after_region_loss: Option<Arc<dyn Fn(&Value) -> &'static str + Send + Sync>>,
    pub address: Option<IngressAddress>,
}

pub type Handler = Arc<dyn Fn(Value, Ctx) -> BoxFuture<Result<Value, Error>> + Send + Sync>;

pub fn handler<F, Fut>(f: F) -> Handler
where
    F: Fn(Value, Ctx) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, Error>> + Send + 'static,
{
    Arc::new(move |input, ctx| Box::pin(f(input, ctx)))
}

fn unset_handler() -> Handler {
    handler(|_, _| async { Err(ToolError::internal("This tool has no handler.").into()) })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhenPaused {
    Hold,
    Drop,
}

#[derive(Clone)]
pub enum TakesAway {
    No,
    Yes,
    When(InputTest),
}

impl TakesAway {
    pub fn when(test: impl Fn(&Value) -> bool + Send + Sync + 'static) -> Self {
        Self::When(Arc::new(test))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UndoBy {
    #[default]
    Anyone,
    Doer,
}

#[derive(Clone)]
pub struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub input: Schema,
    pub output: Schema,
    pub scope: ToolScope,
    pub from_sub_account: Option<&'static str>,
    pub refuses_by_contract: Option<&'static str>,
    pub runs_as: Option<RunsAs>,
    pub stands: Option<(&'static str, Vec<&'static str>)>,
    pub ends_access: Option<(&'static str, &'static str)>,
    pub tables: Vec<&'static str>,
    pub action_class: ActionClass,
    pub takes_away: TakesAway,
    pub undo: UndoRule,
    pub undo_by: UndoBy,
    pub caps: BTreeMap<&'static str, i64>,
    pub spends: Option<Spends>,
    pub permission: Permission,
    pub needs: Vec<ToolNeed>,
    pub principals: Vec<PrincipalKind>,
    pub sensitive: Option<Sensitivity>,
    pub owner: bool,
    pub consent: bool,
    pub exposure: Exposure,
    pub copy: CopyRule,
    pub examples: Vec<Value>,
    pub mcp_core: bool,
    pub self_hosting: bool,
    pub asked_as: Vec<&'static str>,
    pub ingress: Option<SignedIngress>,
    pub history: bool,
    pub shown_once: Vec<&'static str>,
    pub not_shown_once: Vec<&'static str>,
    pub changes_sign_in: Option<&'static str>,
    pub answers_credential: Option<Option<&'static str>>,
    pub own_code_credential: Option<Arc<dyn Fn(&Value) -> String + Send + Sync>>,
    pub bearer: Option<(Vec<&'static str>, RoleAction)>,
    pub app_own: bool,
    pub caller_own: bool,
    pub signs_in: bool,
    pub any_role: bool,
    pub any_kind: bool,
    pub lists_places: bool,
    pub reports_on_places: bool,
    pub for_agencies: bool,
    pub operator_own: bool,
    pub portal_part: Option<&'static str>,
    pub purges: bool,
    pub settles: bool,
    pub visitor: Option<VisitorEntry>,
    pub attempt_limits: Vec<AttemptLimit>,
    pub nested_in: Option<Vec<&'static str>>,
    pub limited_object: Option<Arc<dyn Fn(Value, Ctx) -> BoxFuture<Result<Option<String>, Error>> + Send + Sync>>,
    pub answer_replay: Option<Arc<dyn Fn(Value, Ctx, Value) -> BoxFuture<Result<Value, Error>> + Send + Sync>>,
    pub sentence: Option<Arc<dyn Fn(Value, Ctx) -> BoxFuture<Result<Option<String>, Error>> + Send + Sync>>,
    pub nested_authority: Option<bool>,
    pub includes: Vec<&'static str>,
    pub snapshot: bool,
    pub calls: Option<Calls>,
    pub for_code: Option<Arc<dyn Fn(&Value) -> String + Send + Sync>>,
    pub platform_calls: Vec<&'static str>,
    pub on_events: Vec<&'static str>,
    pub when_paused: Option<WhenPaused>,
    pub checked_by: Option<&'static str>,
    pub account_ids: Vec<&'static str>,
    pub account_shared: Vec<&'static str>,
    pub performs: Option<Arc<dyn Fn(&Value) -> Vec<PerformedAction> + Send + Sync>>,
    pub handler: Handler,
}

impl Default for Tool {
    fn default() -> Self {
        Self {
            name: "",
            title: "",
            description: "",
            input: madops_base_schema::object([]),
            output: madops_base_schema::object([]),
            scope: ToolScope::SubAccount,
            from_sub_account: None,
            refuses_by_contract: None,
            runs_as: None,
            stands: None,
            ends_access: None,
            tables: Vec::new(),
            action_class: ActionClass::Read,
            takes_away: TakesAway::No,
            undo: UndoRule::none("Reads change nothing."),
            undo_by: UndoBy::Anyone,
            caps: BTreeMap::new(),
            spends: None,
            permission: Permission { module: "", action: RoleAction::View },
            needs: Vec::new(),
            principals: Vec::new(),
            sensitive: None,
            owner: false,
            consent: false,
            exposure: Exposure::All,
            copy: CopyRule::not_applicable(""),
            examples: Vec::new(),
            mcp_core: false,
            self_hosting: false,
            asked_as: Vec::new(),
            ingress: None,
            history: false,
            shown_once: Vec::new(),
            not_shown_once: Vec::new(),
            changes_sign_in: None,
            answers_credential: None,
            own_code_credential: None,
            bearer: None,
            app_own: false,
            caller_own: false,
            signs_in: false,
            any_role: false,
            any_kind: false,
            lists_places: false,
            reports_on_places: false,
            for_agencies: false,
            operator_own: false,
            portal_part: None,
            purges: false,
            settles: false,
            visitor: None,
            attempt_limits: Vec::new(),
            nested_in: None,
            limited_object: None,
            answer_replay: None,
            sentence: None,
            nested_authority: None,
            includes: Vec::new(),
            snapshot: false,
            calls: None,
            for_code: None,
            platform_calls: Vec::new(),
            on_events: Vec::new(),
            when_paused: None,
            checked_by: None,
            account_ids: Vec::new(),
            account_shared: Vec::new(),
            performs: None,
            handler: unset_handler(),
        }
    }
}

impl Tool {
    pub fn changed_back(&self) -> Option<&'static str> {
        match self.undo {
            UndoRule::None { none, ref leaves } if self.action_class == ActionClass::Reversible && leaves.is_empty() => Some(none),
            _ => None,
        }
    }

    pub fn changes(&self) -> bool {
        self.action_class != ActionClass::Read
    }

    pub fn includes(&self, name: &str) -> bool {
        self.includes.contains(&name)
    }

    pub fn calls_as_own(&self, name: &str) -> bool {
        match &self.calls {
            Some(Calls::Any) => true,
            Some(Calls::Only(names)) => names.contains(&name),
            None => false,
        }
    }

    pub fn is_sensitive(&self, input: &Value) -> bool {
        match &self.sensitive {
            None => false,
            Some(s) => s.applies_to.as_ref().is_none_or(|test| test(input)),
        }
    }

    pub fn needs_of(&self, input: &Value) -> Vec<(String, RoleAction, String)> {
        self.needs
            .iter()
            .filter(|need| need.when.as_ref().is_none_or(|when| when(input)))
            .map(|need| (need.module.unwrap_or(self.permission.module).to_owned(), need.action, need.for_.to_owned()))
            .collect()
    }
}

pub const OPERATOR_OWN_MODULES: [&str; 2] = ["operator-access", "operations"];

pub fn may_call(tool: &Tool, kind: PrincipalKind, nested: bool) -> bool {
    if tool.principals.contains(&kind) {
        return true;
    }
    if kind == PrincipalKind::WorkflowAiStep && tool.principals.contains(&PrincipalKind::Workflow) {
        return true;
    }
    if !tool.principals.contains(&PrincipalKind::User) {
        return false;
    }
    kind == PrincipalKind::Operator
        || (kind == PrincipalKind::Import && nested)
        || (kind == PrincipalKind::LiveAiAgent && nested && tool.action_class == ActionClass::Read)
}

pub fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}
