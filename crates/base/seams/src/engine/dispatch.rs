// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base_core::context::{CallResult, Ctx};
use madops_base_core::db::{Db, Param};
use madops_base_core::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base_core::js::truthy;
use madops_base_core::params;
use madops_base_core::tenant::{PRINCIPAL_KINDS, PrincipalKind, TenantContext, send_limit_may_hold};
use madops_base_core::tool::SensitiveKind;
use madops_base_schema as z;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::control::json_param;
use super::triggers::DISPATCHER_WAKE;

pub fn dispatch_wait() -> z::Schema {
    z::object([("id", z::uuid()), ("retryAfterSeconds", z::number().nonnegative())])
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchWait {
    pub id: String,
    pub retry_after_seconds: f64,
}

pub fn dispatch_message() -> z::Schema {
    z::object([
        ("channel", z::string().min(1)),
        ("to", z::string().min(1)),
        ("body", z::string()),
        ("from", z::string().optional()),
        ("account", z::string().optional()),
        ("subject", z::string().optional()),
        ("html", z::string().optional()),
        ("fromName", z::string().optional()),
        ("cc", z::array(z::string()).optional()),
        ("bcc", z::array(z::string()).optional()),
        ("replyTo", z::string().optional()),
        ("headers", z::record(z::string(), z::string()).optional()),
        ("media", z::array(z::object([("fileName", z::string()), ("contentType", z::string()), ("contentBase64", z::string())])).optional()),
        ("template", z::object([("name", z::string()), ("language", z::string().optional()), ("variables", z::record(z::string(), z::string()))]).optional()),
        ("tag", z::string().optional()),
        ("reply", z::enumeration(&["public", "private"]).optional()),
        (
            "answers",
            z::object([("providerId", z::string().min(1)), ("threadId", z::string().optional()), ("messageId", z::string().optional()), ("references", z::array(z::string()).optional())]).optional(),
        ),
        ("tracking", z::object([("opens", z::boolean()), ("clicks", z::boolean())]).optional()),
    ])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReplyVisibility {
    Public,
    Private,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageMedia {
    pub file_name: String,
    pub content_type: String,
    pub content_base64: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageTemplate {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    pub variables: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageAnswers {
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub references: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageTracking {
    pub opens: bool,
    pub clicks: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchMessage {
    pub channel: String,
    pub to: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cc: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bcc: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Vec<MessageMedia>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<MessageTemplate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<ReplyVisibility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<MessageAnswers>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking: Option<MessageTracking>,
}

pub fn dispatch_sender() -> z::Schema {
    let kinds: Vec<&str> = PRINCIPAL_KINDS.iter().map(|kind| kind.as_str()).collect();
    z::object([("kind", z::enumeration(&kinds)), ("id", z::string().min(1)), ("onBehalfOf", z::string().min(1).optional()), ("tool", z::string().min(1))])
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchSender {
    pub kind: PrincipalKind,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_behalf_of: Option<String>,
    pub tool: String,
}

pub fn dispatch_destination() -> z::Schema {
    z::union(vec![
        z::object([("phone", z::string().min(1))]).strict(),
        z::object([("email", z::string().min(1))]).strict(),
        z::object([("handle", z::object([("channel", z::string().min(1)), ("value", z::string().min(1))]).strict())]).strict(),
    ])
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestinationHandle {
    pub channel: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DispatchDestination {
    Phone { phone: String },
    Email { email: String },
    Handle { handle: DestinationHandle },
}

pub fn dispatch_consent() -> z::Schema {
    z::union(vec![
        z::object([
            ("channel", z::string().min(1)),
            ("purpose", z::string().min(1)),
            ("checks", z::array(z::object([("destination", dispatch_destination()), ("contactId", z::uuid().optional())])).min(1).max(100)),
        ]),
        z::object([("none", z::string().min(1))]),
    ])
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsentCheck {
    pub destination: DispatchDestination,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DispatchConsent {
    Checks { channel: String, purpose: String, checks: Vec<ConsentCheck> },
    None { none: String },
}

fn dispatch_charge_item() -> z::Schema {
    z::object([("item", z::string().regex("^[a-z0-9][a-z0-9.-]{0,63}$", None)), ("units", z::number().int().positive().max(100_000))])
}

pub fn dispatch_charge() -> z::Schema {
    z::union(vec![dispatch_charge_item(), z::object([("none", z::string().min(1))])])
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchChargeItem {
    pub item: String,
    pub units: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DispatchCharge {
    Item(DispatchChargeItem),
    None { none: String },
}

pub fn dispatch_prepared() -> z::Schema {
    z::object([(
        "dispatch",
        z::union(vec![
            z::object([("send", dispatch_message()), ("sender", dispatch_sender().optional()), ("consent", dispatch_consent().optional()), ("charge", dispatch_charge().optional())]),
            z::object([("stop", z::object([("status", z::string().min(1)), ("reason", z::string()), ("code", z::string().min(1).optional())]))]),
            z::object([("later", z::object([("at", z::bounded_offset_instant()), ("reason", z::string())]))]),
            z::object([("gone", z::object([("reason", z::string())]))]),
        ]),
    )])
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchStop {
    pub status: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchLater {
    pub at: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchGone {
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DispatchAction {
    Send {
        send: Box<DispatchMessage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender: Option<DispatchSender>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        consent: Option<DispatchConsent>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        charge: Option<DispatchCharge>,
    },
    Stop {
        stop: DispatchStop,
    },
    Later {
        later: DispatchLater,
    },
    Gone {
        gone: DispatchGone,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DispatchPrepared {
    pub dispatch: DispatchAction,
}

pub const DISPATCH_OUTCOMES: [&str; 5] = ["sent", "refused", "failed", "unknown", "stopped"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DispatchOutcome {
    Sent,
    Refused,
    Failed,
    Unknown,
    Stopped,
}

pub fn dispatch_settlement() -> z::Schema {
    z::object([
        ("id", z::uuid()),
        ("outcome", z::enumeration(&DISPATCH_OUTCOMES)),
        ("providerId", z::string().min(1).optional()),
        ("recipient", z::string().min(1).max(200).optional()),
        ("reason", z::string().optional()),
        ("code", z::string().optional()),
        ("status", z::string().optional()),
        ("reservationId", z::uuid().optional()),
        ("charge", dispatch_charge_item().optional()),
        ("destination", dispatch_destination().optional()),
    ])
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchSettlement {
    pub id: String,
    pub outcome: DispatchOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reservation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charge: Option<DispatchChargeItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<DispatchDestination>,
}

pub fn dispatch_ref() -> z::Schema {
    z::object([("id", z::uuid())])
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchRef {
    pub id: String,
}

pub fn scheduled_by(tenant: &TenantContext, tool: &str) -> Option<DispatchSender> {
    let principal = &tenant.principal;
    if matches!(principal.kind, PrincipalKind::System | PrincipalKind::Provider) {
        return None;
    }
    Some(DispatchSender { kind: principal.kind, id: principal.id.clone(), on_behalf_of: principal.on_behalf_of.clone(), tool: tool.to_owned() })
}

pub(crate) fn issues_error(issues: &[z::Issue]) -> Error {
    let list = Value::Array(issues.iter().map(z::Issue::to_json).collect());
    Error::other(serde_json::to_string_pretty(&list).unwrap_or_default())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EnqueueSend {
    pub id: String,
    pub module: String,
    pub channel: String,
    pub purpose: String,
    pub after_seconds: Option<f64>,
    pub reservation_id: Option<String>,
    pub sender: Option<DispatchSender>,
    pub contact_id: Option<String>,
}

pub async fn enqueue_send(db: &Db, send: &EnqueueSend) -> Result<bool, Error> {
    let sender = match &send.sender {
        None => Param::Null,
        Some(sender) => {
            let given = serde_json::to_value(sender).unwrap_or(Value::Null);
            json_param(&dispatch_sender().parse(&given).map_err(|issues| issues_error(&issues))?)
        }
    };
    let rows = db
        .query(
            "SELECT engine.dispatch_enqueue($1, $2, $3, $4, $5, $6, $7::jsonb, $8) AS queued",
            &[
                send.id.as_str().into(),
                send.module.as_str().into(),
                send.channel.as_str().into(),
                send.purpose.as_str().into(),
                send.after_seconds.into(),
                send.reservation_id.as_deref().into(),
                sender,
                send.contact_id.as_deref().into(),
            ],
        )
        .await?;
    let queued = rows.first().and_then(|row| row.bool("queued")) == Some(true);
    if queued && send.after_seconds.unwrap_or(0.0) <= 0.0 {
        db.mark(DISPATCHER_WAKE);
    }
    Ok(queued)
}

pub async fn move_send_contacts(db: &Db, module: &str, ids: &[String], contact_id: &str) -> Result<Vec<String>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = db.query("SELECT engine.move_send_contacts($1, $2::uuid[], $3::uuid) AS id", params![module, ids, contact_id]).await?;
    Ok(rows.iter().map(|row| row.string("id")).collect())
}

pub const SEND_LIMIT_CHECK: &str = "send-limits.check";

fn needs_person(message: String) -> Error {
    Error::NeedsPerson(NeedsPerson { kind: SensitiveKind::SendOutsideLimit, message, count: None, cost: None, later: false })
}

pub async fn hold_outside_send_limit(ctx: &Ctx, to: &[String], handle_of: Option<&str>) -> Result<(), Error> {
    let live = ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent;
    if (to.is_empty() && handle_of.is_none()) || (!live && (ctx.approved || !send_limit_may_hold(&ctx.tenant, ctx.grant_id.as_deref()))) {
        return Ok(());
    }
    let mut unique: Vec<&String> = Vec::new();
    for address in to {
        if !unique.contains(&address) {
            unique.push(address);
        }
    }
    let mut input = json!({ "to": unique });
    if let Some(handle) = handle_of {
        input["handleOf"] = Value::String(handle.to_owned());
    }
    let data = match ctx.tools().call(SEND_LIMIT_CHECK, input).await? {
        CallResult::Err(error) => {
            if error.code == ErrorCode::UnknownTool {
                return Ok(());
            }
            if live {
                return Err(ToolError::forbidden(format!("Not sent: where this Live AI agent may send could not be read ({}).", error.message)).into());
            }
            return Err(needs_person(format!("The Send limit could not be read ({}), so this send waits for a person to approve it.", error.message)));
        }
        CallResult::Ok { data, .. } => data,
    };
    if !truthy(data.get("holds").unwrap_or(&Value::Null)) {
        return Ok(());
    }
    let outside: Vec<String> = data.get("outside").and_then(Value::as_array).map(|items| items.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)).collect()).unwrap_or_default();
    let named = format!("{}{}", outside.iter().take(5).cloned().collect::<Vec<_>>().join(", "), if outside.len() > 5 { " and others" } else { "" });
    if live {
        return Err(ToolError::forbidden(format!("A Live AI agent sends only to the Contact it is talking to, at what is stored for them: not to {named}.")).into());
    }
    let place = if ctx.tenant.started_on.is_none() { "the Sub-account's Users" } else { "the Sub-account's Users and the stored addresses its Record had when the run started" };
    Err(needs_person(format!("The Send limit is on, so a send to {named} waits for a person to approve it: an agent sends without one only to {place}.")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DispatchStateKind {
    Queued,
    Sending,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchState {
    pub state: DispatchStateKind,
    pub sending_seconds: Option<f64>,
}

pub async fn dispatch_state(db: &Db, id: &str) -> Result<Option<DispatchState>, Error> {
    let rows = db
        .query(
            "SELECT state, send_state, extract(epoch FROM now() - send_started_at)::float8 AS sending_s FROM engine.dispatch
      WHERE sub_account_id = tenancy.sub_account_id() AND account_id = tenancy.account_id() AND id = $1",
            params![id],
        )
        .await?;
    let Some(row) = rows.first() else { return Ok(None) };
    if row.f64("state") == Some(1.0) {
        return Ok(Some(DispatchState { state: DispatchStateKind::Unknown, sending_seconds: row.f64("sending_s") }));
    }
    Ok(Some(if row.f64("send_state") == Some(1.0) {
        DispatchState { state: DispatchStateKind::Sending, sending_seconds: row.f64("sending_s") }
    } else {
        DispatchState { state: DispatchStateKind::Queued, sending_seconds: None }
    }))
}

pub async fn unsettled_sends(db: &Db, ids: &[String]) -> Result<i64, Error> {
    if ids.is_empty() {
        return Ok(0);
    }
    let rows = db
        .query(
            "SELECT count(*) AS n FROM engine.dispatch
      WHERE sub_account_id = tenancy.sub_account_id() AND account_id = tenancy.account_id() AND id = ANY ($1::uuid[]) AND state = 0",
            params![ids],
        )
        .await?;
    Ok(rows.first().and_then(|row| row.i64("n")).unwrap_or(0))
}

pub async fn withdraw_sends(db: &Db, module: &str, ids: &[String]) -> Result<Vec<String>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = db.query("SELECT engine.withdraw_sends($1, $2::uuid[]) AS id", params![module, ids]).await?;
    Ok(rows.iter().map(|row| row.string("id")).collect())
}

pub async fn awaiting_provider(db: &Db, ids: &[String]) -> Result<HashSet<String>, Error> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let rows = db
        .query(
            "SELECT id FROM engine.dispatch
      WHERE sub_account_id = tenancy.sub_account_id() AND account_id = tenancy.account_id() AND id = ANY ($1::uuid[]) AND state = 0 AND send_state = 1",
            params![ids],
        )
        .await?;
    Ok(rows.iter().map(|row| row.string("id")).collect())
}
