// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::db::Db;
use madops_base_core::error::Error;
use madops_base_core::ids::{is_uuid, new_id};
use madops_base_core::json::stringify;
use madops_base_core::params;
use madops_base_core::permission::RoleRef;
use madops_base_core::seams::Seams;
use madops_base_core::tenant::PrincipalKind;
use madops_base_core::visibility::PublishedLimits;
use madops_base_roles::is_built_in_role;
use madops_base_schema as z;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(deserializer).map(Some)
}

pub const WORKFLOW_CONTACT_COPY: &str = "workflows.steps.copy-contact";
pub const STEP_CONTROL: &str = "workflowStep";

const STEP_ID: &str = "^[A-Za-z0-9_-]{1,64}$";

pub fn step_id() -> z::Schema {
    z::string().regex(STEP_ID, None)
}

pub fn step_control() -> z::Schema {
    z::object([
        ("branch", step_id().optional()),
        ("skipped", z::object([("reason", z::string().min(1).max(500))]).optional()),
        ("end", z::literal(true).optional()),
        ("goto", step_id().optional()),
    ])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Purpose {
    Transactional,
    Marketing,
    Reminder,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepContract {
    pub kind: String,
    pub number: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentTools {
    All(String),
    Named(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentGrantInput {
    pub tools: AgentTools,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub spending_cap_micros: Option<Option<i64>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub acts_at_once: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum StepInput {
    Tool {
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Map<String, Value>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<AgentGrantInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contract: Option<StepContract>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alone: Option<bool>,
    },
    Send {
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Map<String, Value>>,
        purpose: Purpose,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contract: Option<StepContract>,
    },
    Wait {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seconds: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contract: Option<StepContract>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepBranch {
    pub id: String,
    pub next: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowStepInput {
    #[serde(flatten)]
    pub step: StepInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub next: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branches: Option<Vec<StepBranch>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowTrigger {
    pub event: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowDefinitionInput {
    pub format: i64,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub trigger: Option<Option<WorkflowTrigger>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    pub steps: Vec<WorkflowStepInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builder: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublisherGrant {
    pub kind: PrincipalKind,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    pub definition: WorkflowDefinitionInput,
    pub publisher_role: RoleRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_grant: Option<PublisherGrant>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedVersion {
    pub id: String,
    pub workflow_id: String,
    pub version: i64,
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub definition: Value,
    pub publisher_role: RoleRef,
    pub publisher_user_id: Option<String>,
    pub publisher_grant: Option<PublisherGrant>,
}

#[async_trait]
pub trait WorkflowPublisher: Send + Sync {
    async fn publish_workflow_version(&self, db: &Db, input: &PublishInput) -> Result<PublishedVersion, Error>;
}

pub fn workflow_publisher(seams: &Seams) -> Result<Arc<dyn WorkflowPublisher>, Error> {
    seams.find::<dyn WorkflowPublisher>().ok_or_else(|| Error::other("No workflow publisher is registered: the engine crate provides it"))
}

pub async fn publish_workflow_version(seams: &Seams, db: &Db, input: &PublishInput) -> Result<PublishedVersion, Error> {
    workflow_publisher(seams)?.publish_workflow_version(db, input).await
}

pub async fn unpublish_workflow(db: &Db, workflow_id: &str) -> Result<bool, Error> {
    let rows = db.query("SELECT engine.unpublish_workflow($1) AS ok", params![workflow_id]).await?;
    Ok(rows.first().and_then(|row| row.bool("ok")) == Some(true))
}

pub async fn put_back_workflow_version(db: &Db, workflow_id: &str, version: i64, type_: &str, limits: &PublishedLimits) -> Result<(), Error> {
    db.query("SELECT engine.put_back_version($1, $2, $3, $4, $5::text::jsonb)", params![workflow_id, new_id(), version.to_string(), type_, json!(limits).to_string()]).await?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptPublisher {
    pub publisher_role: RoleRef,
    pub publisher_user_id: Option<String>,
    pub publisher_grant: Option<PublisherGrant>,
    pub publisher_tools: Option<Vec<String>>,
}

fn role_ref(value: &Value) -> Result<RoleRef, Error> {
    if value.is_object() {
        if let Some(built_in) = value.get("builtIn").and_then(Value::as_str).filter(|b| is_built_in_role(b)) {
            return Ok(RoleRef::BuiltIn(built_in.to_owned()));
        }
        if let Some(role_id) = value.get("roleId").and_then(Value::as_str).filter(|r| is_uuid(r)) {
            return Ok(RoleRef::RoleId(role_id.to_owned()));
        }
    }
    Err(Error::other(format!("not a Role reference: {}", stringify(value))))
}

fn publisher_grant_of(value: &Value) -> Result<Option<PublisherGrant>, Error> {
    let Some(grant) = value.get("grant").filter(|g| g.is_object()) else { return Ok(None) };
    let kind = grant.get("kind").and_then(Value::as_str).and_then(PrincipalKind::parse);
    let id = grant.get("id").and_then(Value::as_str).filter(|id| !id.is_empty());
    match (kind, id) {
        (Some(kind), Some(id)) => Ok(Some(PublisherGrant { kind, id: id.to_owned() })),
        _ => Err(Error::other(format!("not a Grant reference: {}", stringify(grant)))),
    }
}

pub async fn kept_publisher(db: &Db, workflow_id: &str) -> Result<Option<KeptPublisher>, Error> {
    let rows = db
        .query(
            "SELECT publisher_role, publisher_user_id FROM engine.workflow_version
      WHERE account_id = tenancy.account_id() AND sub_account_id = tenancy.sub_account_id() AND workflow_id = $1 AND retired_at IS NULL
      ORDER BY version DESC LIMIT 1",
            params![workflow_id],
        )
        .await?;
    let Some(row) = rows.first() else { return Ok(None) };
    let role = row.value("publisher_role");
    let publisher_tools = role["grant"]["tools"].as_array().map(|tools| tools.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    Ok(Some(KeptPublisher { publisher_role: role_ref(&role)?, publisher_user_id: row.str("publisher_user_id"), publisher_grant: publisher_grant_of(&role)?, publisher_tools }))
}
