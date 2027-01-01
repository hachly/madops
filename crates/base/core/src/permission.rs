// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::Db;
use crate::error::{AccountStanding, Error};
use crate::memo::Memo;
use crate::seams::Seams;
use crate::tenant::{PrincipalKind, TenantContext};
use crate::tool::{ActionClass, CostEstimate, Permission, RoleAction, SensitiveKind, Surface};
use crate::visibility::{PublishedLimits, RecordVisibility};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "harness", derive(Serialize), serde(rename_all = "camelCase"))]
pub struct CheckedTool {
    pub name: String,
    pub invoked_name: Option<String>,
    pub permission: Option<Right>,
    pub action_class: Option<ActionClass>,
    pub ingress: bool,
    pub history: bool,
    pub purges: bool,
    pub settles: bool,
    pub app_own: bool,
    pub caller_own: bool,
    pub signs_in: bool,
    pub any_role: bool,
    pub lists_places: bool,
    pub reports_on_places: bool,
    pub for_agencies: bool,
    pub operator_own: bool,
    pub owner: bool,
    pub visitor_own_object: bool,
    pub visitor_proves: bool,
    pub part_of: Option<Vec<String>>,
}

impl CheckedTool {
    pub fn module(&self) -> &str {
        self.permission.as_ref().map_or("", |p| p.module.as_str())
    }

    pub fn action(&self) -> RoleAction {
        self.permission.as_ref().map_or(RoleAction::View, |p| p.action)
    }

    pub fn class(&self) -> ActionClass {
        self.action_class.unwrap_or(ActionClass::Read)
    }
}

pub fn also_allowed_by(tool: &str) -> Option<&'static str> {
    match tool {
        "payments.orders.list" | "payments.orders.fulfil" | "payments.orders.update" => Some("orders"),
        "settings.business-hours.get" => Some("calendars"),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Right {
    pub module: String,
    pub action: RoleAction,
}

impl From<Permission> for Right {
    fn from(p: Permission) -> Self {
        Self { module: p.module.to_owned(), action: p.action }
    }
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "harness", derive(Serialize), serde(rename_all = "camelCase"))]
pub struct RequestCovers {
    pub tool: String,
    pub cost_estimate: Option<CostEstimate>,
}

#[derive(Clone)]
#[cfg_attr(feature = "harness", derive(Serialize), serde(rename_all = "camelCase"))]
pub struct PermissionRequest {
    pub tenant: TenantContext,
    pub surface: Surface,
    pub tool: CheckedTool,
    pub switches_in: Option<(String, String)>,
    pub input: Value,
    pub sensitive: bool,
    pub sensitive_kind: Option<SensitiveKind>,
    pub count: Option<u64>,
    pub asked: bool,
    pub reason: Option<String>,
    pub for_approval: Option<String>,
    pub covers: Option<RequestCovers>,
    pub takes: Option<Vec<(String, RoleAction)>>,
    pub cost_estimate: Option<CostEstimate>,
    pub within_hold: Option<String>,
    pub approval_id: Option<String>,
    pub operation_id: Option<String>,
    pub started_with: Option<String>,
    #[cfg_attr(feature = "harness", serde(skip))]
    pub db: Option<Db>,
    #[cfg_attr(feature = "harness", serde(skip))]
    pub rows: Option<Arc<Memo>>,
    pub via: Option<Vec<String>>,
    pub visitor_may_call: bool,
    pub queued: bool,
    pub for_another: bool,
    pub sight: bool,
    pub under_grant: Option<String>,
    pub through_code: Option<String>,
    pub in_created_account: bool,
    pub auto: bool,
    pub asks_person: bool,
}

impl PermissionRequest {
    pub fn new(tenant: TenantContext, surface: Surface, tool: CheckedTool) -> Self {
        Self {
            tenant,
            surface,
            tool,
            switches_in: None,
            input: Value::Object(Default::default()),
            sensitive: false,
            sensitive_kind: None,
            count: None,
            asked: false,
            reason: None,
            for_approval: None,
            covers: None,
            takes: None,
            cost_estimate: None,
            within_hold: None,
            approval_id: None,
            operation_id: None,
            started_with: None,
            db: None,
            rows: None,
            via: None,
            visitor_may_call: false,
            queued: false,
            for_another: false,
            sight: false,
            under_grant: None,
            through_code: None,
            in_created_account: false,
            auto: false,
            asks_person: false,
        }
    }

    pub fn via_len(&self) -> usize {
        self.via.as_ref().map_or(0, Vec::len)
    }
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "harness", derive(Serialize, Deserialize), serde(rename_all = "camelCase"))]
pub struct GrantSpend {
    pub grant_id: String,
    pub cap_micros: Option<i64>,
    #[cfg_attr(feature = "harness", serde(default))]
    pub approved: bool,
    pub approved_micros: Option<i64>,
    pub for_approval: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "harness", derive(Serialize, Deserialize))]
pub struct AgentGrantRef {
    pub id: String,
    pub tools: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "harness", derive(Serialize, Deserialize), serde(rename_all = "kebab-case"))]
pub enum DenyAs {
    Forbidden,
    NotFound,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "harness", derive(Serialize, Deserialize), serde(tag = "outcome", rename_all = "kebab-case", rename_all_fields = "camelCase"))]
pub enum PermissionDecision {
    Allow {
        visibility: Option<RecordVisibility>,
        #[cfg_attr(feature = "harness", serde(default))]
        replay_only: bool,
        grant_id: Option<String>,
        agent_grant: Option<AgentGrantRef>,
        spends: Option<GrantSpend>,
    },
    Deny {
        reason: String,
        #[cfg_attr(feature = "harness", serde(rename = "as"))]
        as_: Option<DenyAs>,
        standing: Option<AccountStanding>,
    },
    ApprovalRequired {
        approval_id: String,
        url: Option<String>,
        reason: String,
        #[cfg_attr(feature = "harness", serde(default))]
        kind: Option<SensitiveKind>,
    },
}

impl PermissionDecision {
    pub fn allow() -> Self {
        Self::Allow { visibility: None, replay_only: false, grant_id: None, agent_grant: None, spends: None }
    }

    pub fn is_allow(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }

    pub fn visibility(&self) -> Option<&RecordVisibility> {
        match self {
            Self::Allow { visibility, .. } => visibility.as_ref(),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovedWallet {
    pub approval_id: String,
    pub sub_account_id: Option<String>,
}

#[async_trait]
pub trait GrantHolds: Send + Sync {
    async fn hold(&self, tenant: &TenantContext, spend: &GrantSpend, key: &str, cost: &CostEstimate, tool: &str) -> Result<Result<(), i64>, Error>;
    async fn release(&self, tenant: &TenantContext, grant_id: &str, key: &str) -> Result<(), Error>;
    async fn settle(&self, _tenant: &TenantContext, _grant_id: &str, _key: &str, _amount_micros: i64) -> Result<Option<()>, Error> {
        Ok(None)
    }
    #[allow(clippy::too_many_arguments)]
    async fn hold_up_to(&self, _tenant: &TenantContext, _spend: &GrantSpend, _key: &str, _to_micros: i64, _currency: &str, _tool: &str, _approved_wallet: Option<&ApprovedWallet>) -> Result<Option<Result<Option<i64>, i64>>, Error> {
        Ok(None)
    }
    async fn settle_key(&self, _tenant: &TenantContext, _sub_account_id: Option<Option<&str>>, _key: &str, _amount_micros: i64, _currency: Option<&str>) -> Result<Option<i64>, Error> {
        Ok(None)
    }
    async fn settle_raise(&self, _tenant: &TenantContext, _db: &Db, _grant_id: &str, _approval_id: &str, _counted_micros: i64) -> Result<Option<()>, Error> {
        Ok(None)
    }
    async fn settle_raise_ended(&self, _account_id: &str, _grant_id: &str, _approval_id: &str, _counted_micros: i64) -> Result<Option<()>, Error> {
        Ok(None)
    }
}

#[async_trait]
pub trait PermissionCheck: Send + Sync {
    async fn check(&self, request: &PermissionRequest) -> Result<PermissionDecision, Error>;

    async fn check_across(&self, _request: &PermissionRequest, _sub_account_ids: &[String]) -> Result<Option<BTreeMap<String, PermissionDecision>>, Error> {
        Ok(None)
    }

    async fn check_many(&self, request: &PermissionRequest, tools: &[CheckedTool]) -> Result<Vec<PermissionDecision>, Error> {
        let mut out = Vec::with_capacity(tools.len());
        for tool in tools {
            let mut one = request.clone();
            one.tool = tool.clone();
            out.push(self.check(&one).await?);
        }
        Ok(out)
    }

    fn spends(&self) -> Option<Arc<dyn GrantHolds>> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RoleRef {
    BuiltIn(String),
    RoleId(String),
}

pub type Rights = BTreeMap<String, Vec<RoleAction>>;

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "harness", derive(Deserialize), serde(rename_all = "camelCase"))]
pub enum Covered {
    All,
    Only(Vec<String>),
}

impl Covered {
    pub fn covers(&self, id: Option<&str>) -> bool {
        match self {
            Self::All => true,
            Self::Only(ids) => id.is_some_and(|id| ids.iter().any(|x| x == id)),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgentGrant {
    pub id: String,
    pub sponsor_id: String,
    pub sub_accounts: Covered,
    pub tools: Covered,
    pub expires_at: Option<i64>,
    pub revoked: bool,
    pub spending_left_micros: Option<i64>,
    pub acts_at_once: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "harness", derive(Deserialize), serde(rename_all = "camelCase"))]
pub struct AppInstall {
    pub id: String,
    pub installer_role: RoleRef,
    pub place_role: Option<RoleRef>,
    pub scopes: Rights,
    pub sensitive_tools: Vec<String>,
    pub sensitive_kinds: Option<Vec<String>>,
    pub sub_accounts: Covered,
    pub expires_at: Option<i64>,
    pub revoked: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "harness", derive(Deserialize), serde(rename_all = "camelCase"))]
pub struct PublisherGrant {
    pub kind: PrincipalKind,
    pub id: String,
    pub sponsor_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "harness", derive(Deserialize), serde(rename_all = "camelCase"))]
pub struct WorkflowIdentity {
    pub publisher_role: RoleRef,
    pub sub_account_id: Option<String>,
    pub publisher_user_id: Option<String>,
    pub grant: Option<PublisherGrant>,
    #[cfg_attr(feature = "harness", serde(default))]
    pub limits: Option<PublishedLimits>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StepGrant {
    pub id: String,
    pub sub_accounts: Covered,
    pub tools: Covered,
    pub expires_at: Option<i64>,
    pub revoked: bool,
    pub spending_left_micros: Option<i64>,
    pub acts_at_once: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowAiStep {
    pub workflow: WorkflowIdentity,
    pub grant: StepGrant,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LiveAgent {
    pub id: String,
    pub sub_account_id: String,
    pub tools: Vec<String>,
    pub permission_version: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OperatorAccess {
    pub sub_account_ids: Vec<String>,
    pub covers_account: bool,
    pub mode: String,
    pub expires_at: i64,
    pub revoked: bool,
    pub permission_version: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImportJob {
    pub sub_account_id: String,
    pub running: bool,
    pub permission_version: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MemberAccess {
    pub sub_account_id: String,
    pub active: bool,
    pub permission_version: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "harness", derive(Serialize, Deserialize), serde(rename_all = "kebab-case"))]
pub enum ApprovalStatus {
    Approved,
    UsedByThisOperation,
    Pending,
    Declined,
    Expired,
    Outgrown,
    Unknown,
}

#[async_trait]
pub trait Source<T>: Send + Sync {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<T>, Error>;
}

pub struct PublishedWorkflows(pub Arc<dyn Source<WorkflowIdentity>>);

pub fn put_published_workflows(seams: &Seams, source: Arc<dyn Source<WorkflowIdentity>>) {
    seams.put(Arc::new(PublishedWorkflows(source)));
}

pub fn published_workflows(seams: &Seams) -> Option<Arc<dyn Source<WorkflowIdentity>>> {
    seams.find::<PublishedWorkflows>().map(|held| held.0.clone())
}

#[async_trait]
pub trait GrantSpends: GrantHolds {
    async fn spent(&self, tenant: &TenantContext, grant_id: &str, for_approval: Option<&str>) -> Result<i64, Error>;
    async fn raise(&self, tenant: &TenantContext, db: Option<&Db>, grant_id: &str, approval_id: &str) -> Result<(), Error>;
}

#[async_trait]
pub trait ApprovalSource: Send + Sync {
    async fn request(&self, request: &PermissionRequest, reason: &str) -> Result<(String, Option<String>), Error>;
    async fn status(&self, approval_id: &str, request: &PermissionRequest) -> Result<ApprovalStatus, Error>;
    async fn approved_micros(&self, _approval_id: &str, _request: &PermissionRequest) -> Result<Option<Option<i64>>, Error> {
        Ok(None)
    }
    async fn decision(&self, _approval_id: &str, _request: &PermissionRequest) -> Result<Option<(Option<String>, Option<String>)>, Error> {
        Ok(None)
    }
    async fn standing(&self, _approval_id: &str, _request: &PermissionRequest) -> Result<Option<ApprovalStatus>, Error> {
        Ok(None)
    }
}

#[async_trait]
pub trait ModuleSwitches: Send + Sync {
    async fn off(&self, tenant: &TenantContext) -> Result<Vec<String>, Error>;
    async fn off_across(&self, _account_id: &str, _sub_account_ids: &[String]) -> Result<Option<BTreeMap<String, Vec<String>>>, Error> {
        Ok(None)
    }
}

#[async_trait]
pub trait SendLimitSource: Send + Sync {
    async fn on(&self, tenant: &TenantContext, grant_id: Option<&str>) -> Result<bool, Error>;
}

#[async_trait]
pub trait CarriedKinds: Send + Sync {
    async fn of_app(&self, developer_app_id: &str) -> Result<Option<Vec<String>>, Error>;
    fn spends(&self, tools: &[String]) -> bool;
    async fn of_workflow(&self, tenant: &TenantContext, workflow_id: &str) -> Result<Vec<String>, Error>;
    async fn stops_asking(&self, tenant: &TenantContext, workflow_id: &str, version: Option<i64>) -> Result<bool, Error>;
    fn beyond(&self, held: &[String], named: Option<Vec<String>>) -> bool;
    async fn connected(&self, tenant: &TenantContext, client_id: &str) -> Result<bool, Error>;
}

#[async_trait]
pub trait WriteHolds: Send + Sync {
    async fn held(&self) -> Result<bool, Error>;
}

#[async_trait]
pub trait OperatorSource: Source<OperatorAccess> {
    async fn install_own(&self, _account_id: &str) -> Result<bool, Error> {
        Ok(false)
    }
}

#[derive(Clone, Default)]
pub struct PrincipalSources {
    pub switches: Option<Arc<dyn ModuleSwitches>>,
    pub write_holds: Option<Arc<dyn WriteHolds>>,
    pub send_limits: Option<Arc<dyn SendLimitSource>>,
    pub carried: Option<Arc<dyn CarriedKinds>>,
    pub grants: Option<Arc<dyn Source<AgentGrant>>>,
    pub grant_spends: Option<Arc<dyn GrantSpends>>,
    pub apps: Option<Arc<dyn Source<AppInstall>>>,
    pub workflows: Option<Arc<dyn Source<WorkflowIdentity>>>,
    pub workflow_ai_steps: Option<Arc<dyn Source<WorkflowAiStep>>>,
    pub live_agents: Option<Arc<dyn Source<LiveAgent>>>,
    pub operators: Option<Arc<dyn OperatorSource>>,
    pub imports: Option<Arc<dyn Source<ImportJob>>>,
    pub members: Option<Arc<dyn Source<MemberAccess>>>,
    pub approvals: Option<Arc<dyn ApprovalSource>>,
}
