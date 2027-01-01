// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrincipalKind {
    User,
    ConnectedAssistant,
    InAppAssistant,
    LiveAiAgent,
    Routine,
    WorkflowAiStep,
    Workflow,
    App,
    Operator,
    Import,
    Member,
    Visitor,
    System,
    Provider,
}

pub const PRINCIPAL_KINDS: [PrincipalKind; 14] = [
    PrincipalKind::User,
    PrincipalKind::ConnectedAssistant,
    PrincipalKind::InAppAssistant,
    PrincipalKind::LiveAiAgent,
    PrincipalKind::Routine,
    PrincipalKind::WorkflowAiStep,
    PrincipalKind::Workflow,
    PrincipalKind::App,
    PrincipalKind::Operator,
    PrincipalKind::Import,
    PrincipalKind::Member,
    PrincipalKind::Visitor,
    PrincipalKind::System,
    PrincipalKind::Provider,
];

impl PrincipalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::ConnectedAssistant => "connected-assistant",
            Self::InAppAssistant => "in-app-assistant",
            Self::LiveAiAgent => "live-ai-agent",
            Self::Routine => "routine",
            Self::WorkflowAiStep => "workflow-ai-step",
            Self::Workflow => "workflow",
            Self::App => "app",
            Self::Operator => "operator",
            Self::Import => "import",
            Self::Member => "member",
            Self::Visitor => "visitor",
            Self::System => "system",
            Self::Provider => "provider",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        PRINCIPAL_KINDS.into_iter().find(|kind| kind.as_str() == text)
    }
}

impl std::fmt::Display for PrincipalKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Principal {
    pub kind: PrincipalKind,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_behalf_of: Option<String>,
}

impl Principal {
    pub fn new(kind: PrincipalKind, id: impl Into<String>) -> Self {
        Self { kind, id: id.into(), on_behalf_of: None }
    }

    pub fn for_user(kind: PrincipalKind, id: impl Into<String>, user: impl Into<String>) -> Self {
        Self { kind, id: id.into(), on_behalf_of: Some(user.into()) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowContactCopy {
    pub enrollment_id: String,
    pub step_id: String,
    pub source_business_id: String,
    pub destination_business_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartedOn {
    pub record_id: String,
    pub at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitedTo {
    pub tools: Vec<String>,
    pub object: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    pub kind: String,
    pub id: String,
}

pub const CHAT_WORK: &str = "live-chat-message";

pub const RIGHTS_NOW: i64 = -1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TenantContext {
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub principal: Principal,
    pub permission_version: i64,
    #[serde(skip)]
    pub staff_mcp: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_contact_copy: Option<WorkflowContactCopy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub talking_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answering: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_proven: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_on: Option<StartedOn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limited_to: Option<LimitedTo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<Work>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caused_at: Option<String>,
}

impl TenantContext {
    pub fn new(account_id: impl Into<String>, sub_account_id: Option<String>, principal: Principal, permission_version: i64) -> Self {
        Self {
            account_id: account_id.into(),
            sub_account_id,
            principal,
            permission_version,
            staff_mcp: false,
            brand_id: None,
            workflow_contact_copy: None,
            talking_to: None,
            answering: None,
            contact_proven: None,
            started_on: None,
            limited_to: None,
            work: None,
            caused_at: None,
        }
    }

    pub fn in_sub_account(&self, sub_account_id: Option<String>) -> Self {
        Self { sub_account_id, ..self.clone() }
    }

    pub fn as_principal(&self, principal: Principal) -> Self {
        Self { principal, ..self.clone() }
    }
}

pub const OPERATOR_DUTY_PREFIX: &str = "operator-duty:";

pub fn account_unsubscribe() -> Principal {
    Principal::new(PrincipalKind::System, "account-unsubscribe")
}

pub const PLAN_SIGNUP_PREFIX: &str = "client-plan-signup:";

pub fn plan_signup(principal: &Principal) -> Option<&str> {
    if principal.kind == PrincipalKind::System { principal.id.strip_prefix(PLAN_SIGNUP_PREFIX) } else { None }
}

pub fn operator_on_duty(principal: &Principal) -> Option<&str> {
    if principal.kind == PrincipalKind::System {
        principal.id.strip_prefix(OPERATOR_DUTY_PREFIX)
    } else {
        None
    }
}

pub const INTERNAL_AGENTS: [PrincipalKind; 4] =
    [PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::WorkflowAiStep];

pub const SEND_LIMITED_AGENTS: [PrincipalKind; 4] = INTERNAL_AGENTS;

pub fn is_internal_agent(kind: PrincipalKind) -> bool {
    INTERNAL_AGENTS.contains(&kind)
}

pub fn is_ai(kind: PrincipalKind) -> bool {
    kind == PrincipalKind::LiveAiAgent || is_internal_agent(kind)
}

const TEAM: [PrincipalKind; 2] = [PrincipalKind::User, PrincipalKind::InAppAssistant];

pub fn is_the_team(kind: &str) -> bool {
    TEAM.iter().any(|team| team.as_str() == kind)
}

pub fn is_the_team_sql(column: &str) -> String {
    format!("{column} IN ({})", TEAM.map(|team| format!("'{}'", team.as_str())).join(", "))
}

pub fn acts_for_a_user(kind: PrincipalKind) -> bool {
    is_internal_agent(kind) && kind != PrincipalKind::WorkflowAiStep
}

pub fn acting_user_of(principal: &Principal) -> Option<&str> {
    if principal.kind == PrincipalKind::User {
        return if principal.on_behalf_of.is_none() { Some(&principal.id) } else { None };
    }
    if acts_for_a_user(principal.kind) {
        return principal.on_behalf_of.as_deref();
    }
    None
}

pub fn send_limit_may_hold(tenant: &TenantContext, grant_id: Option<&str>) -> bool {
    grant_id.is_some() || SEND_LIMITED_AGENTS.contains(&tenant.principal.kind)
}
