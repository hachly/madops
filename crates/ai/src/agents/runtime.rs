// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::runtime::operations::operation_token;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::seams::engine;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, CopyRule, CostEstimate, GuidePrice, Permission, RoleAction, Spends, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{LazyLock, Mutex};
use async_trait::async_trait;
use madops_base::collate::locale_compare;
use madops_base::context::{BusinessEventInput, CallResult, Caller, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{ErrorCode, ToolError};
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::record::{Place, changed, db_of, invalid, not_found, one, place_of, rows};
use madops_base::record::visitor_fields::{visitor_fields_of, visitor_merge_field};
use madops_base::runtime::{CallOptions, Runtime};
use madops_base::seams::copying::stable_id;
use madops_base::seams::declared::account::ai_switches;
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, schedule_event, take_due};
use madops_base::shared::js::number;
use madops_base::shared::phone::normalise_phone;
use madops_base::tenant::{Principal, TenantContext};
use madops_base::tool::{Surface, estimate_at};
use serde_json::Map;
use sha2::{Digest, Sha256};
use crate::agents::actions::{forget_texts, live_definition, mark_replied};
use crate::agents::definition::{is_open, is_record_field, record_field, silence_ms};
use crate::agents::language::language_of;
use crate::agents::log::{Append, NewEntry, append_entry, note_gap, note_on_entry, open_entry};
use crate::agents::prompt::{PromptContact, SystemPrompt, TranscriptLine, agent_clock, business_profile, filled_prompt, offered_tools, system_prompt, transcript_messages};
use crate::agents::sender::{sender_thread, signed_in_member, unverified_sender};
use crate::agents::store::{Agent, answering, ids_of, load_agent, save_agent};
use crate::agents::tools::THREAD_KIND;
use crate::agents::turn::{Failure, TurnContext, TurnPorts, TurnResult, booked_in, for_channel, run_turn};
use crate::gateway::{VOICE_BLOCK_MINUTES, VOICE_ITEM};
use crate::items::{ai_place_of, list_items};
use crate::ports::{McpServerSpec, ModelFile, ModelMessage, ModelReply, ModelToolSpec};
use crate::refusals::{js_slice, refusal_for_model};
use crate::shapes::{js_trim, reply_estimate};
use crate::tools::assistant::erased_here;
use crate::tools::connectors::{CONNECTOR_CALL, connected_specs};
use crate::tools::gateway::GATEWAY_TOOL;

pub const TURN_CALLS: i64 = 6;
const REST_MS: i64 = 30 * 60_000;
const GAP_SCORE: f64 = 0.2;
pub const TAKE_A_MESSAGE: &str = "Our assistant can't answer right now. Leave your message here and someone from the team will get back to you.";
pub const TURN_TOOL: &str = "live-ai-agents.turns.run";
pub const TASK_TOOL: &str = "live-ai-agents.tasks.run";
const FOLLOW_UP_TOOL: &str = "live-ai-agents.follow-ups.due";
const REST_TOOL: &str = "live-ai-agents.rest.due";
const BUSINESS_HOURS_READ: &str = "settings.business-hours.get";
pub const LINKED_RECORD_READS: [&str; 3] = ["custom-objects.get", "records.links.list", "custom-objects.records.get"];
const LINKED_RECORDS_SHOWN: usize = 20;
const WRITES_BY: [&str; 3] = ["sms", "whatsapp", "email"];

fn follow_up_key(conversation_id: &str) -> String {
    format!("ai-follow-up:{conversation_id}")
}

fn rest_key(conversation_id: &str) -> String {
    format!("ai-rest:{conversation_id}")
}

pub fn channel_words(channel: &str) -> String {
    match channel {
        "sms" | "mms" => "SMS",
        "whatsapp" => "WhatsApp",
        "email" => "email",
        "live-chat" => "live chat",
        "facebook" => "Messenger",
        "instagram" => "Instagram",
        "telegram" => "Telegram",
        other => other,
    }
    .to_owned()
}

static DOES_NOT_KNOW: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)(?-u:\b)(do not know|don't know|not sure|no information|cannot find|can't find)(?-u:\b)").expect("pattern"));
static USER_ID: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("pattern"));

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

const EMAIL_SUBJECT_ASK: &str = " It goes by email: write its subject on the first line, starting \"Subject:\", then the message.";

fn split_subject(text: &str) -> (Option<String>, String) {
    let lead = text.trim_start();
    if let Some(rest) = lead.get(..8).filter(|head| head.eq_ignore_ascii_case("subject:")).and_then(|_| lead.get(8..)) {
        let (line, body) = rest.split_once('\n').unwrap_or((rest, ""));
        let (subject, body) = (js_trim(line), js_trim(body));
        if !subject.is_empty() && !body.is_empty() {
            return (Some(subject.chars().take(150).collect()), body.to_owned());
        }
    }
    (None, text.to_owned())
}

fn wants_subject(result: &CallResult) -> bool {
    matches!(result, CallResult::Err(error) if error.code == ErrorCode::InvalidInput && error.fields.as_ref().is_some_and(|fields| fields.iter().any(|f| f.path == "subject")))
}

async fn business_name(ctx: &Ctx) -> Result<String, Error> {
    let place = place_of(&ctx.tenant)?;
    let row = one(db_of(ctx)?, "SELECT name FROM sub_accounts WHERE account_id = $1 AND id = $2", madops_base::params![&place.account_id, &place.sub_account_id]).await?;
    Ok(row.map(|r| r.string("name")).unwrap_or_default())
}

pub(crate) fn data_of(result: CallResult) -> Result<Value, Error> {
    match result {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub(crate) fn result_value(result: &CallResult) -> Value {
    match result {
        CallResult::Ok { data, .. } => json!({ "ok": true, "data": data }),
        CallResult::Err(error) => json!({ "ok": false, "error": error }),
    }
}

pub(crate) fn result_of(value: &Value) -> Result<Value, ToolError> {
    if value["ok"] == true {
        return Ok(value.get("data").cloned().unwrap_or(Value::Null));
    }
    Err(serde_json::from_value(value["error"].clone()).unwrap_or_else(|_| ToolError::new(ErrorCode::Internal, "Something went wrong on our side.")))
}

async fn widget_rules(ctx: &Ctx, channel_account_id: Option<&str>) -> Result<Option<Value>, Error> {
    let Some(id) = channel_account_id else { return Ok(None) };
    let CallResult::Ok { data, .. } = ctx.tools().call("channel-accounts.get", json!({ "id": id })).await? else { return Ok(None) };
    let widget = data.get("widget").cloned().unwrap_or(Value::Null);
    if widget.is_null() {
        return Ok(None);
    }
    let mode_ok = widget["agentMode"].as_str().is_some_and(|m| ["off", "always", "outside-hours"].contains(&m));
    let hours_ok = widget["officeHours"].is_null() || widget["officeHours"].is_object();
    let notice_ok = widget["aiNotice"].is_null() || widget["aiNotice"].is_string();
    Ok((widget.is_object() && mode_ok && hours_ok && notice_ok && widget.get("officeHours").is_some() && widget.get("aiNotice").is_some()).then_some(widget))
}

#[derive(Clone, Debug)]
struct ThreadRow {
    conversation_id: String,
    contact_id: String,
    channel_account_id: Option<String>,
    agent_id: Option<String>,
    handed_to: Option<String>,
    state: String,
    log_id: Option<String>,
    last_agent_at: Option<i64>,
    handed_back_at: Option<i64>,
    follow_ups_sent: i64,
    version: i64,
}

fn thread_of_row(r: &Row) -> ThreadRow {
    ThreadRow {
        conversation_id: r.string("conversation_id"),
        contact_id: r.string("contact_id"),
        channel_account_id: r.str("channel_account_id"),
        agent_id: r.str("agent_id"),
        handed_to: r.str("handed_to"),
        state: r.string("state"),
        log_id: r.str("log_id"),
        last_agent_at: r.ms("last_agent_at"),
        handed_back_at: r.ms("handed_back_at"),
        follow_ups_sent: r.value("follow_ups_sent").as_f64().unwrap_or(0.0) as i64,
        version: number(&r.string("version")) as i64,
    }
}

async fn thread_of(db: &Db, place: &Place, conversation_id: &str) -> Result<Option<ThreadRow>, Error> {
    Ok(one(db, "SELECT * FROM ai_agent_threads WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3", madops_base::params![&place.sub_account_id, &place.account_id, conversation_id]).await?.map(|r| thread_of_row(&r)))
}

pub async fn queue_outbound(db: &Db, place: &Place, id: &str, agent_id: &str, contact_id: &str, channel_account_id: &str, purpose: Option<&str>, at: i64) -> Result<(), Error> {
    db.query(
        "INSERT INTO ai_agent_work (sub_account_id, account_id, id, kind, contact_id, agent_id, channel_account_id, purpose, due_at)
     VALUES ($1, $2, $3, 'outbound', $4, $5, $6, $7, to_timestamp($8 / 1000.0)) ON CONFLICT DO NOTHING",
        madops_base::params![&place.sub_account_id, &place.account_id, id, contact_id, agent_id, channel_account_id, purpose, at.to_string()],
    )
    .await?;
    Ok(())
}

pub struct BookingText<'a> {
    pub agent_id: &'a str,
    pub contact_id: &'a str,
    pub channel_account_id: &'a str,
    pub call_id: &'a str,
    pub booking_id: &'a str,
    pub start: &'a str,
    pub body: &'a str,
    pub at: i64,
}

pub async fn queue_booking_text(db: &Db, place: &Place, w: BookingText<'_>) -> Result<(), Error> {
    db.query(
        "INSERT INTO ai_agent_work (sub_account_id, account_id, id, kind, contact_id, agent_id, channel_account_id, data, due_at)
     VALUES ($1, $2, $3, 'booking-text', $4, $5, $6, $7, to_timestamp($8 / 1000.0)) ON CONFLICT DO NOTHING",
        madops_base::params![
            &place.sub_account_id,
            &place.account_id,
            stable_id(&["booking-text", w.call_id, w.booking_id, w.start]),
            w.contact_id,
            w.agent_id,
            w.channel_account_id,
            stringify(&json!({ "callId": w.call_id, "body": w.body })),
            w.at.to_string()
        ],
    )
    .await?;
    Ok(())
}

async fn from_dispatch_number(ctx: &Ctx, db: &Db, message_id: &str) -> Result<bool, Error> {
    let links = list_items(db, &ai_place_of(&ctx.tenant), "dispatch-link", "data->>'status' = 'linked'", &[]).await?;
    if links.is_empty() {
        return Ok(false);
    }
    let CallResult::Ok { data, .. } = ctx.tools().call("conversations.messages.get", json!({ "id": message_id })).await? else { return Ok(false) };
    let Some(from) = data["from"].as_str() else { return Ok(false) };
    let phone = normalise_phone(from, None).unwrap_or_else(|| from.to_owned());
    Ok(links.iter().any(|l| l.data["phone"].as_str() == Some(phone.as_str())))
}

async fn queue_work(db: &Db, place: &Place, id: &str, kind: &str, conversation_id: &str, contact_id: &str, message_id: Option<&str>, at: i64) -> Result<bool, Error> {
    let inserted = db.execute(
        "INSERT INTO ai_agent_work (sub_account_id, account_id, id, kind, conversation_id, contact_id, message_id, due_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, to_timestamp($8 / 1000.0)) ON CONFLICT DO NOTHING",
        madops_base::params![&place.sub_account_id, &place.account_id, id, kind, conversation_id, contact_id, message_id, at.to_string()],
    )
    .await?;
    Ok(inserted > 0)
}

async fn entries_of(ctx: &Ctx, conversation_id: &str) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..10 {
        let mut ask = json!({ "conversationId": conversation_id, "limit": 200 });
        if let Some(c) = cursor.as_ref().filter(|c| !c.is_empty()) {
            ask["cursor"] = json!(c);
        }
        let data = data_of(ctx.tools().call("conversations.messages.list", ask).await?)?;
        out.extend(data["messages"].as_array().cloned().unwrap_or_default());
        match data["cursor"].as_str().filter(|c| !c.is_empty()) {
            Some(c) => cursor = Some(c.to_owned()),
            None => break,
        }
    }
    Ok(out)
}

fn transcript_of(entries: &[Value]) -> Vec<TranscriptLine> {
    let all: Vec<TranscriptLine> = entries
        .iter()
        .filter(|m| m["kind"] == "message" && !js_trim(m["body"].as_str().unwrap_or_default()).is_empty())
        .map(|m| TranscriptLine {
            at: m["at"].as_str().unwrap_or_default().to_owned(),
            text: m["body"].as_str().unwrap_or_default().to_owned(),
            from: if m["direction"] == "inbound" { "contact" } else if m["writtenByAi"] == true { "agent" } else { "user" }.to_owned(),
        })
        .collect();
    let skip = all.len().saturating_sub(40);
    all.into_iter().skip(skip).collect()
}

fn own_of(value: &Value, key: &str) -> Option<Value> {
    value.as_object().and_then(|o| o.get(key)).cloned()
}

async fn linked_record_fields(ctx: &Ctx, contact_id: &str, def: &Value) -> Result<Map<String, Value>, Error> {
    let mut wanted: Vec<(String, Vec<String>)> = Vec::new();
    for key in ids_of(&def["visibleFields"]) {
        if let Some((object_key, field_key)) = record_field(&key) {
            match wanted.iter_mut().find(|(k, _)| *k == object_key) {
                Some((_, fields)) => fields.push(field_key),
                None => wanted.push((object_key, vec![field_key])),
            }
        }
    }
    if wanted.is_empty() {
        return Ok(Map::new());
    }
    let CallResult::Ok { data: links, .. } = ctx.tools().call("records.links.list", json!({ "recordId": contact_id })).await? else { return Ok(Map::new()) };
    let linked: Vec<Value> = links["links"].as_array().into_iter().flatten().map(|l| l["other"].clone()).collect();
    let mut out = Map::new();
    for (object_key, field_keys) in wanted {
        let CallResult::Ok { data: object, .. } = ctx.tools().call("custom-objects.get", json!({ "key": object_key })).await? else { continue };
        let kind = object["kind"].clone();
        let mut ids: Vec<String> = Vec::new();
        for r in linked.iter().filter(|r| r["kind"] == kind) {
            if let Some(id) = r["id"].as_str() {
                if !ids.iter().any(|i| i == id) {
                    ids.push(id.to_owned());
                }
            }
        }
        let skip = ids.len().saturating_sub(LINKED_RECORDS_SHOWN);
        let mut shown: Vec<Value> = Vec::new();
        for id in ids.into_iter().skip(skip) {
            let CallResult::Ok { data: record, .. } = ctx.tools().call("custom-objects.records.get", json!({ "id": id })).await? else { continue };
            let mut visible = Map::new();
            for key in &field_keys {
                if let Some(value) = own_of(&record["fields"], key).filter(|v| !v.is_null()) {
                    visible.insert(key.clone(), value);
                }
            }
            if !visible.is_empty() {
                shown.push(Value::Object(visible));
            }
        }
        if !shown.is_empty() {
            out.insert(object_key, Value::Array(shown));
        }
    }
    Ok(out)
}

pub struct ContactFor {
    pub prompt: PromptContact,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub addresses: Vec<String>,
    pub visitor_data: bool,
}

pub async fn contact_for(ctx: &Ctx, contact_id: &str, def: &Value, check_visitor_fields: bool) -> Result<ContactFor, Error> {
    let c = data_of(ctx.tools().call("contacts.get", json!({ "id": contact_id })).await?)?;
    let mut fields = Map::new();
    for key in ids_of(&def["visibleFields"]) {
        if is_record_field(&key) {
            continue;
        }
        let value = if c.as_object().is_some_and(|o| o.contains_key(&key)) { c.get(&key).cloned() } else { own_of(&c["fields"], &key) };
        if let Some(value) = value.filter(|v| !v.is_null()) {
            fields.insert(key, value);
        }
    }
    let marked = if check_visitor_fields {
        let place = place_of(&ctx.tenant)?;
        visitor_fields_of(db_of(ctx)?, &place, &c).await?
    } else {
        Default::default()
    };
    let mut keys: Vec<String> = vec!["firstName".into(), "timeZone".into()];
    keys.extend(fields.keys().cloned());
    let visitor_data = keys.iter().any(|key| visitor_merge_field(&c, &marked, &format!("record.{key}")));
    for (k, v) in linked_record_fields(ctx, contact_id, def).await? {
        fields.insert(k, v);
    }
    let text = |k: &str| c.get(k).and_then(Value::as_str).map(str::to_owned);
    Ok(ContactFor { visitor_data, prompt: PromptContact { first_name: text("firstName"), time_zone: text("timeZone"), fields }, email: text("email"), phone: text("phone"), addresses: own_addresses(&c) })
}

fn own_addresses(c: &Value) -> Vec<String> {
    let values = |key: &str| -> Vec<Value> { c[key].as_array().map(|list| list.iter().map(|v| if v.is_object() { v.get("value").cloned().unwrap_or(Value::Null) } else { Value::Null }).collect()).unwrap_or_default() };
    let mut all: Vec<Value> = vec![c["email"].clone(), c["phone"].clone()];
    all.extend(values("emails"));
    all.extend(values("phones"));
    all.extend(values("handles"));
    if let Some(id) = c["id"].as_str() {
        all.push(json!(format!("member-{id}")));
    }
    all.into_iter().filter_map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned)).collect()
}

pub struct AgentCalls {
    runtime: Runtime,
    tenant: Mutex<TenantContext>,
    key: String,
    seq: AtomicI64,
    asked: AtomicI64,
}

impl AgentCalls {
    pub fn new(runtime: Runtime, tenant: TenantContext, key: &str) -> Self {
        Self { runtime, tenant: Mutex::new(tenant), key: key.to_owned(), seq: AtomicI64::new(0), asked: AtomicI64::new(0) }
    }

    pub fn op(&self, parts: &[Value]) -> String {
        let mut all = vec![json!(self.key)];
        all.extend_from_slice(parts);
        let digest = crate::gateway::hex(&Sha256::digest(stringify(&Value::Array(all)).as_bytes()));
        format!("agent.{}", &digest[..48])
    }

    async fn call(&self, tool: &str, input: Value, operation_id: String) -> CallResult {
        let tenant = self.tenant.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut options = CallOptions::new(tenant, Surface::Workflow);
        options.operation_id = Some(json!(operation_id));
        self.runtime.run(tool, input, options).await
    }

    pub async fn model(&self, request: Value) -> CallResult {
        let n = self.asked.fetch_add(1, Ordering::SeqCst) + 1;
        let op = self.op(&[json!("model"), json!(n), request.clone()]);
        self.call(GATEWAY_TOOL, request, op).await
    }

    pub async fn run(&self, tool: &str, input: Value, operation_id: Option<String>) -> CallResult {
        let op = match operation_id {
            Some(op) => op,
            None => {
                let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
                self.op(&[json!(n), json!(tool), input.clone()])
            }
        };
        self.call(tool, input, op).await
    }

    pub fn proven(&self, by: &str) {
        self.tenant.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contact_proven = Some(by.to_owned());
    }
}

pub fn agent_tenant(account_id: &str, sub_account_id: &str, agent_id: &str, permission_version: i64, contact_id: &str) -> TenantContext {
    let mut tenant = TenantContext::new(account_id, Some(sub_account_id.to_owned()), Principal::new(PrincipalKind::LiveAiAgent, agent_id), permission_version);
    tenant.talking_to = Some(contact_id.to_owned());
    tenant
}

pub fn registry_call(tool: &str, input: Value, connectors: &[String]) -> (String, Value) {
    if connectors.iter().any(|c| c == tool) {
        return (CONNECTOR_CALL.to_owned(), json!({ "name": tool, "input": input }));
    }
    if let Some(key) = tool.strip_prefix("http.") {
        return ("live-ai-agents.http.call".to_owned(), json!({ "key": key, "params": input }));
    }
    if let Some(key) = tool.strip_prefix("text.") {
        let mut m = obj(input);
        m.insert("key".into(), json!(key));
        return ("live-ai-agents.text.send".to_owned(), Value::Object(m));
    }
    (tool.to_owned(), input)
}

fn model_request(messages: &[ModelMessage], tools: &[ModelToolSpec], files: &[ModelFile], agent_id: &str, name: &str, turn_id: &str, max_calls: i64) -> Value {
    let mut request = Map::new();
    request.insert("feature".into(), json!("live-agents"));
    request.insert("messages".into(), serde_json::to_value(messages).unwrap_or(Value::Null));
    if !tools.is_empty() {
        request.insert("tools".into(), serde_json::to_value(tools).unwrap_or(Value::Null));
    }
    if !files.is_empty() {
        request.insert("files".into(), serde_json::to_value(files).unwrap_or(Value::Null));
    }
    request.insert("agent".into(), json!({ "kind": "live-ai-agent", "id": agent_id, "name": name }));
    request.insert("turn".into(), json!({ "id": turn_id, "maxCalls": max_calls }));
    Value::Object(request)
}

fn check_request(messages: &[ModelMessage], schema: &Value, agent_id: &str, name: &str, turn_id: &str) -> Value {
    json!({
        "feature": "live-agents",
        "messages": messages,
        "responseSchema": schema,
        "agent": { "kind": "live-ai-agent", "id": agent_id, "name": name },
        "turn": { "id": format!("{turn_id}:check"), "maxCalls": 1 },
    })
}

fn model_answer(asked: CallResult) -> Result<(ModelReply, Option<Value>), Error> {
    let data = data_of(asked)?;
    let cost = data["usage"].get("cost").cloned().filter(|c| !c.is_null());
    Ok((ModelReply(data["reply"].clone()), cost))
}

enum Asker {
    Calls(Arc<AgentCalls>),
    Tools(Caller),
}

impl Asker {
    async fn ask(&self, request: Value) -> Result<CallResult, Error> {
        match self {
            Asker::Calls(calls) => Ok(calls.model(request).await),
            Asker::Tools(tools) => tools.call(GATEWAY_TOOL, request).await,
        }
    }
}

enum Runner {
    Agent { calls: Arc<AgentCalls> },
    Test { runtime: Option<Runtime>, tenant: TenantContext },
}

struct AgentPorts {
    asker: Asker,
    runner: Runner,
    agent_id: String,
    name: String,
    turn_id: String,
    max_calls: i64,
    connectors: Vec<String>,
    dry_run: bool,
}

#[async_trait]
impl TurnPorts for AgentPorts {
    async fn model(&self, messages: &[ModelMessage], tools: &[ModelToolSpec], files: &[ModelFile]) -> Result<(ModelReply, Option<Value>), Error> {
        let request = model_request(messages, tools, files, &self.agent_id, &self.name, &self.turn_id, self.max_calls);
        model_answer(self.asker.ask(request).await?)
    }

    async fn run(&self, tool: &str, input: Value) -> Result<Result<Value, Failure>, Error> {
        let (name, input) = registry_call(tool, input, &self.connectors);
        let result = match &self.runner {
            Runner::Agent { calls } => calls.run(&name, input, None).await,
            Runner::Test { runtime: None, .. } => return Ok(Err(("internal".to_owned(), "No runtime to run the agent through.".to_owned()))),
            Runner::Test { runtime: Some(runtime), tenant } => {
                let r = runtime.run(&name, input, CallOptions::new(tenant.clone(), Surface::Workflow)).await;
                if let CallResult::Err(error) = &r {
                    if error.code == ErrorCode::Forbidden {
                        return Ok(Err(("forbidden".to_owned(), format!("{tool} is not among the published agent's tools yet: publish the agent to try it in a test."))));
                    }
                }
                r
            }
        };
        Ok(match result {
            CallResult::Ok { data, .. } => Ok(data),
            CallResult::Err(error) => Err((error.code.as_str().to_owned(), refusal_for_model(&error))),
        })
    }

    fn dry_run(&self) -> bool {
        self.dry_run
    }

    fn has_check(&self) -> bool {
        true
    }

    async fn check(&self, messages: &[ModelMessage], schema: &Value) -> Result<(Option<String>, Option<Value>), Error> {
        let request = check_request(messages, schema, &self.agent_id, &self.name, &self.turn_id);
        let (reply, cost) = model_answer(self.asker.ask(request).await?)?;
        Ok((if reply.kind() == "text" { reply.text().map(str::to_owned) } else { None }, cost))
    }
}

fn turn_value(r: &TurnResult) -> Value {
    json!({
        "text": r.text,
        "toolCalls": r.tool_calls,
        "knowledge": r.knowledge,
        "buttons": r.buttons,
        "searches": r.searches,
        "booked": r.booked,
        "fieldsSet": r.fields_set,
        "handoff": r.handoff.as_ref().map(|(to, outcome)| json!({ "to": to, "outcome": outcome })),
        "cost": r.cost,
    })
}

fn turn_of(v: &Value) -> TurnResult {
    let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
    TurnResult {
        text: v["text"].as_str().map(str::to_owned),
        tool_calls: list("toolCalls"),
        knowledge: list("knowledge"),
        buttons: list("buttons"),
        searches: list("searches").iter().filter_map(Value::as_f64).collect(),
        booked: v["booked"] == true,
        fields_set: ids_of(&v["fieldsSet"]),
        handoff: v["handoff"].as_object().map(|h| (h.get("to").and_then(Value::as_str).unwrap_or_default().to_owned(), h.get("outcome").and_then(Value::as_str).unwrap_or_default().to_owned())),
        cost: v.get("cost").cloned().filter(|c| !c.is_null()),
    }
}

fn refused_by_channel(error: &ToolError) -> bool {
    error.code == ErrorCode::InvalidInput && error.fields.iter().flatten().any(|f| f.path == "channelAccountId")
}

async fn connector_specs(db: &Db, ctx: &Ctx, agent_id: &str, servers: &[McpServerSpec]) -> Result<Vec<ModelToolSpec>, Error> {
    connected_specs(db, &ai_place_of(&ctx.tenant), &json!({ "kind": "live-ai-agent", "agentId": agent_id }), servers).await
}

async fn switched_off(ctx: &Ctx) -> Result<bool, Error> {
    let Some(switches) = ai_switches(&ctx.services.seams()) else { return Ok(false) };
    let place = place_of(&ctx.tenant)?;
    let all = switches.of(&place.account_id, &place.sub_account_id).await?;
    Ok(all.get("live-agents").is_some_and(|s| !s.on))
}

fn runtime_of(ctx: &Ctx) -> Result<Runtime, Error> {
    Ok(crate::state::ai_of(ctx)?.platform.runtime().clone())
}

async fn live_ai_agents_inbound(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = |ctx: &Ctx| {
        let out = json!({ "queued": false });
        Ok(if ctx.activity.recorded() { out } else { kept(ctx, out) })
    };
    if input["recordKind"] != "contact" || input["recordId"].is_null() {
        return none(&ctx);
    }
    let contact_id = input["recordId"].as_str().unwrap_or_default().to_owned();
    let CallResult::Ok { data: listed, .. } = ctx.tools().call("conversations.list", json!({ "filter": { "contactId": contact_id }, "limit": 20 })).await? else { return none(&ctx) };
    let mut conversations: Vec<Value> = listed["conversations"].as_array().into_iter().flatten().filter(|c| c["lastMessage"]["direction"] == "inbound").cloned().collect();
    conversations.sort_by(|a, b| locale_compare(b["lastMessage"]["at"].as_str().unwrap_or(""), a["lastMessage"]["at"].as_str().unwrap_or("")));
    let Some(conversation) = conversations.first().filter(|c| c["lastMessage"].is_object()).cloned() else { return none(&ctx) };
    let conversation_id = conversation["id"].as_str().unwrap_or_default().to_owned();
    let last_id = conversation["lastMessage"]["id"].as_str().unwrap_or_default().to_owned();
    let channel_account_id = conversation["channelAccountId"].as_str().map(str::to_owned);
    mark_replied(&ctx, db, &place, &contact_id, &last_id).await?;
    if from_dispatch_number(&ctx, db, &last_id).await? {
        return none(&ctx);
    }
    if conversation["channel"] == "live-chat" {
        if let Some(rules) = widget_rules(&ctx, channel_account_id.as_deref()).await? {
            if rules["agentMode"] == "outside-hours" && !rules["officeHours"].is_null() && is_open(Some(&rules["officeHours"]), ctx.now()) {
                return none(&ctx);
            }
        }
    }
    let thread = thread_of(db, &place, &conversation_id).await?;
    let mut agent_id: Option<String> = None;
    if let Some(handed) = thread.as_ref().and_then(|t| t.handed_to.clone()).filter(|h| !h.is_empty()) {
        let found = one(db, "SELECT id FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL AND live_version IS NOT NULL", madops_base::params![&place.sub_account_id, &place.account_id, &handed]).await?;
        agent_id = found.map(|r| r.string("id"));
    }
    if agent_id.is_none() {
        let mut accounts: Vec<String> = channel_account_id.iter().cloned().collect();
        if accounts.is_empty() && conversation["channel"] == "email" {
            if let CallResult::Ok { data, .. } = ctx.tools().call("channel-accounts.list", json!({ "channel": "email" })).await? {
                accounts = data["channelAccounts"].as_array().into_iter().flatten().filter_map(|a| a["id"].as_str().map(str::to_owned)).collect();
            }
        }
        let on = answering(db, &place, &accounts, None).await?;
        let ids: Vec<String> = on.iter().map(|a| a.id.clone()).collect();
        let live = rows(
            db,
            "SELECT id FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND live_version IS NOT NULL AND deleted_at IS NULL",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&ids)],
        )
        .await?;
        agent_id = live.first().map(|r| r.string("id"));
    }
    let Some(agent_id) = agent_id else { return none(&ctx) };
    let updated = db.execute(
        "INSERT INTO ai_agent_threads (sub_account_id, account_id, conversation_id, contact_id, channel_account_id, agent_id, last_inbound_at, follow_ups_sent)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 0)
         ON CONFLICT (sub_account_id, account_id, conversation_id) DO UPDATE SET agent_id = EXCLUDED.agent_id, contact_id = EXCLUDED.contact_id,
           channel_account_id = coalesce(EXCLUDED.channel_account_id, ai_agent_threads.channel_account_id), last_inbound_at = EXCLUDED.last_inbound_at, follow_ups_sent = 0
         WHERE (ai_agent_threads.agent_id, ai_agent_threads.contact_id, ai_agent_threads.channel_account_id, ai_agent_threads.last_inbound_at, ai_agent_threads.follow_ups_sent)
           IS DISTINCT FROM (EXCLUDED.agent_id, EXCLUDED.contact_id, coalesce(EXCLUDED.channel_account_id, ai_agent_threads.channel_account_id), EXCLUDED.last_inbound_at, 0)",
        madops_base::params![&place.sub_account_id, &place.account_id, &conversation_id, &contact_id, channel_account_id, &agent_id, conversation["lastMessage"]["at"].as_str()],
    )
    .await?;
    let cancelled = cancel_events(db, &follow_up_key(&conversation_id)).await?;
    let queued = queue_work(db, &place, input["eventId"].as_str().unwrap_or_default(), "reply", &conversation_id, &contact_id, Some(&last_id), ctx.now()).await?;
    if updated > 0 || cancelled > 0 || queued {
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.inbound.handled", obj(json!({ "agentId": agent_id, "conversationId": conversation_id }))));
    }
    let out = json!({ "queued": true });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn due(kind: &str, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let conversation_id = input["data"]["conversationId"].as_str().map(str::to_owned);
    if !take_due(db, input["eventId"].as_str().unwrap_or_default()).await? {
        return Ok(kept(&ctx, json!({ "queued": false })));
    }
    let Some(conversation_id) = conversation_id else { return Ok(kept(&ctx, json!({ "queued": false }))) };
    if kind == "follow-up" && input["missed"] == true {
        return Ok(kept(&ctx, json!({ "queued": false })));
    }
    let Some(thread) = thread_of(db, &place, &conversation_id).await?.filter(|t| t.agent_id.is_some()) else { return Ok(kept(&ctx, json!({ "queued": false }))) };
    let queued = queue_work(db, &place, input["eventId"].as_str().unwrap_or_default(), kind, &conversation_id, &thread.contact_id, None, ctx.now()).await?;
    if !queued {
        return Ok(kept(&ctx, json!({ "queued": true })));
    }
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.work.queued", obj(json!({ "agentId": thread.agent_id, "conversationId": conversation_id, "kind": kind }))));
    Ok(json!({ "queued": true }))
}

async fn live_ai_agents_follow_ups_due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    due("follow-up", input, ctx).await
}

async fn live_ai_agents_rest_due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    due("rest", input, ctx).await
}

async fn live_ai_agents_contacts_erased(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(record_id) = input["recordId"].as_str().map(str::to_owned) else { return Ok(kept(&ctx, json!({ "blanked": 0 }))) };
    if !erased_here(&ctx, "live-ai-agents.contacts.erased", input["eventId"].as_str().unwrap_or_default(), &record_id).await? {
        return Ok(kept(&ctx, json!({ "blanked": 0 })));
    }
    let done = db
        .execute(
            "UPDATE ai_agent_log SET erased = true, summary = NULL, recording = NULL, heard = NULL,
                transcript = coalesce((SELECT jsonb_agg(jsonb_set(t, '{text}', '\"\"'::jsonb)) FROM jsonb_array_elements(transcript) t), '[]'::jsonb),
                tool_calls = coalesce((SELECT jsonb_agg(c - 'input' - 'result' || '{\"input\": null, \"result\": null}'::jsonb) FROM jsonb_array_elements(tool_calls) c), '[]'::jsonb),
                knowledge = '[]'::jsonb
          WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND NOT erased",
            madops_base::params![&place.sub_account_id, &place.account_id, &record_id],
        )
        .await?;
    let texts = forget_texts(db, &place, &record_id).await?;
    let out = json!({ "blanked": done });
    if done == 0 && texts == 0 {
        return Ok(kept(&ctx, out));
    }
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.logs.erased", obj(json!({ "blanked": done, "texts": texts }))));
    Ok(out)
}

async fn live_ai_agents_channel_health(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(record_id) = input["recordId"].as_str() else { return Ok(kept(&ctx, json!({ "agents": 0 }))) };
    let CallResult::Ok { data: account, .. } = ctx.tools().call("channel-accounts.get", json!({ "id": record_id })).await? else { return Ok(kept(&ctx, json!({ "agents": 0 }))) };
    let account_id = account["id"].as_str().unwrap_or_default().to_owned();
    let agents = answering(db, &place, std::slice::from_ref(&account_id), None).await?;
    if agents.is_empty() {
        return Ok(kept(&ctx, json!({ "agents": 0 })));
    }
    let channel = account["channel"].as_str().unwrap_or_default();
    let how = channel_words(channel);
    let name = account["name"].as_str().unwrap_or_default();
    for agent in &agents {
        let key = format!("ai-channel:{}:{account_id}", agent.id);
        if account["status"] != "disconnected" {
            ctx.activity.event(BusinessEventInput::new("live-ai-agents.channel.back", obj(json!({ "agentId": agent.id, "channelAccountId": account_id, "attentionResolved": key }))));
            continue;
        }
        let number = (channel == "sms" || channel == "mms") && !account["address"].is_null();
        let fix = if number {
            json!({ "label": format!("Reconnect {name}"), "tool": "channel-accounts.connect", "input": { "channel": channel, "name": name, "credentials": { "number": account["address"], "numberId": account_id } }, "url": null })
        } else {
            json!({ "label": format!("Reconnect {name}"), "tool": null, "input": { "channel": channel, "channelAccountId": account_id }, "url": madops_base::attention::fix_page(ctx.tenant.sub_account_id.as_deref(), &if channel == "live-chat" { "settings/live-chat".to_owned() } else { format!("settings/channels?reconnect={account_id}") }) })
        };
        let data = json!({
            "agentId": agent.id,
            "channelAccountId": account_id,
            "attention": {
                "key": key,
                "kind": "live-ai-agent",
                "title": format!("{} cannot reply by {how}", agent.name),
                "detail": format!("{name} was disconnected"),
                "about": { "kind": "live-ai-agent", "id": agent.id },
                "fix": fix,
                "right": { "module": "conversations", "action": "manage-settings" },
            },
        });
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.channel.down", obj(data)));
    }
    Ok(json!({ "agents": agents.len() }))
}

async fn live_ai_agents_channel_merged(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(merged) = input["recordId"].as_str().map(str::to_owned) else { return Ok(kept(&ctx, json!({ "agents": 0 }))) };
    let CallResult::Ok { data: account, .. } = ctx.tools().call("channel-accounts.get", json!({ "id": merged })).await? else { return Ok(kept(&ctx, json!({ "agents": 0 }))) };
    let Some(kept_id) = account["id"].as_str().map(str::to_owned).filter(|id| *id != merged) else { return Ok(kept(&ctx, json!({ "agents": 0 }))) };
    let held = rows(
        db,
        "SELECT id FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND $3::uuid = ANY(channel_account_ids) ORDER BY created_at, id",
        madops_base::params![&place.sub_account_id, &place.account_id, &merged],
    )
    .await?;
    let answering_kept = !answering(db, &place, std::slice::from_ref(&kept_id), None).await?.is_empty();
    let mut moved = 0;
    for (n, row) in held.iter().enumerate() {
        let before = load_agent(db, &place, &row.string("id"), crate::gateway::DEFAULT_TEXT_MODEL, true, true).await?;
        let mut ids: Vec<String> = Vec::new();
        for id in &before.channel_account_ids {
            let id = if *id == merged && !(answering_kept || n > 0) { kept_id.clone() } else { id.clone() };
            if id != merged && !ids.contains(&id) {
                ids.push(id);
            }
        }
        let next = Agent { channel_account_ids: ids, ..before.clone() };
        save_agent(&ctx, db, &place, Some(&before), &next).await?;
        moved += 1;
    }
    db.execute(
        "UPDATE ai_agent_threads SET channel_account_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3",
        madops_base::params![&place.sub_account_id, &place.account_id, &merged, &kept_id],
    )
    .await?;
    db.execute(
        "UPDATE ai_agent_work SET channel_account_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND done_at IS NULL",
        madops_base::params![&place.sub_account_id, &place.account_id, &merged, &kept_id],
    )
    .await?;
    let out = json!({ "agents": moved });
    Ok(if moved == 0 { kept(&ctx, out) } else { out })
}

async fn live_ai_agents_turns_run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let runtime = runtime_of(&ctx)?;
    run_agent_turn(&ctx, runtime, input["workId"].as_str().unwrap_or_default()).await
}

async fn live_ai_agents_test(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let ai = crate::state::ai_of(&ctx)?;
    let agent = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), crate::gateway::DEFAULT_TEXT_MODEL, false, false).await?;
    let def = agent.draft.clone();
    let mode = input["mode"].as_str().unwrap_or("chat").to_owned();
    let contact_id = input["contactId"].as_str().unwrap_or_default().to_owned();
    if mode == "voice" && def["voice"]["on"] != true {
        return Err(invalid("mode", format!("Voice is off for {}; turn it on to test a call.", agent.name)).into());
    }
    let contact = contact_for(&ctx, &contact_id, &def, false).await?;
    if mode == "voice" {
        let (room, log_entry_id) = crate::voice::tools::voice_test_call(&ctx, &agent.id, &contact_id, input["direction"].as_str().unwrap_or("inbound"), input["onPhone"] == true).await?;
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.tested", obj(json!({ "agentId": agent.id, "logEntryId": log_entry_id }))));
        return Ok(json!({ "sessionId": log_entry_id, "mode": mode, "replies": [], "toolCalls": [], "knowledge": [], "room": room, "logEntryId": log_entry_id }));
    }
    let session_id = input.get("sessionId").and_then(Value::as_str).map(str::to_owned);
    let previous = match &session_id {
        None => None,
        Some(sid) => {
            let found = one(db, "SELECT * FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND agent_id = $4 AND test", madops_base::params![&place.sub_account_id, &place.account_id, sid, &agent.id]).await?;
            let Some(found) = found else { return Err(invalid("sessionId", "No such test session for this agent.").into()) };
            Some(found.to_json())
        }
    };
    let said = input.get("message").and_then(Value::as_str).unwrap_or("").to_owned();
    let at = iso_ms(ctx.now());
    let greeting = def["greeting"].as_str().filter(|g| !g.is_empty()).map(str::to_owned);
    let opening = if previous.is_none() { greeting.clone() } else { None };
    let previous_calls = previous.as_ref().and_then(|p| p["tool_calls"].as_array().cloned()).unwrap_or_default();
    let handed_over = previous_calls.iter().any(|c| c["tool"] == "live-ai-agents.handoff" && c["outcome"] != "refused") || previous.as_ref().is_some_and(|p| p["handoffs"].as_array().is_some_and(|h| !h.is_empty()));
    let previous_id = previous.as_ref().and_then(|p| p["id"].as_str().map(str::to_owned));
    if handed_over || js_trim(&said).is_empty() {
        let log_entry_id = open_entry(db, &place, NewEntry { id: previous_id.clone(), agent_id: &agent.id, kind: "conversation", test: true, contact_id: Some(contact_id.clone()), conversation_id: None, version: None, at: ctx.now() }).await?;
        let mut lines: Vec<Value> = Vec::new();
        if let Some(o) = &opening {
            lines.push(json!({ "at": at, "from": "agent", "text": o }));
        }
        if !js_trim(&said).is_empty() {
            lines.push(json!({ "at": at, "from": "contact", "text": said }));
        }
        if !lines.is_empty() {
            let language = if said.is_empty() { None } else { language_of(&said).await };
            append_entry(db, &place, &log_entry_id, Append { transcript: lines, language, ..Append::default() }).await?;
        }
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.tested", obj(json!({ "agentId": agent.id, "logEntryId": log_entry_id }))));
        return Ok(json!({ "sessionId": log_entry_id, "mode": mode, "replies": opening.iter().collect::<Vec<_>>(), "toolCalls": [], "knowledge": [], "room": null, "logEntryId": log_entry_id }));
    }
    let mut lines: Vec<TranscriptLine> = previous
        .as_ref()
        .and_then(|p| p["transcript"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(|l| TranscriptLine { from: l["from"].as_str().unwrap_or_default().to_owned(), text: l["text"].as_str().unwrap_or_default().to_owned(), at: l["at"].as_str().unwrap_or_default().to_owned() })
        .collect();
    if let Some(o) = &opening {
        lines.push(TranscriptLine { from: "agent".into(), text: o.clone(), at: at.clone() });
    }
    lines.push(TranscriptLine { from: "contact".into(), text: said.clone(), at: at.clone() });
    let prompt = filled_prompt(&ctx, &def, Some(&contact.prompt)).await?;
    let clock = agent_clock(&ctx, &def).await?;
    let profile = business_profile(&ctx).await?;
    let mut messages = vec![ModelMessage::new(
        "system",
        system_prompt(SystemPrompt { name: &agent.name, def: &def, prompt: &prompt, contact: &contact.prompt, channel: "chat", live_chat: false, follow_up: false, unverified: None, clock: Some(&clock), profile: &profile }),
    )];
    messages.extend(transcript_messages(&lines));
    let runtime = crate::state::ai_of(&ctx)?.platform.runtime().clone();
    let servers = ai.servers().await?;
    let connected = connector_specs(db, &ctx, &agent.id, &servers).await?;
    let connectors: Vec<String> = connected.iter().map(|c| c.name.clone()).collect();
    let turn_id = format!("test:{}:{}", session_id.clone().unwrap_or_else(|| ctx.activity.entry_id()), lines.len());
    let as_agent = agent_tenant(&ctx.tenant.account_id, &place.sub_account_id, &agent.id, agent.permission_version, &contact_id);
    let mut tools = offered_tools(runtime.registry(), &def, false);
    tools.extend(connected);
    let mut turn = TurnContext {
        agent_id: agent.id.clone(),
        agent_name: agent.name.clone(),
        definition: def.clone(),
        contact_id: contact_id.clone(),
        conversation_id: None,
        time_zone: contact.prompt.time_zone.clone(),
        live_chat: false,
        unverified: None,
        tool_of: None,
        messages,
        files: Vec::new(),
        tools,
        connectors: connectors.clone(),
        max_calls: TURN_CALLS,
        now: Some(ctx.now()),
        booked: Some(booked_in(&previous_calls)),
    };
    let (agent_id, agent_name) = (agent.id.clone(), agent.name.clone());
    let result = ctx
        .services
        .outside(
            Box::new(move |tools: Caller| {
                Box::pin(async move {
                    let ports = AgentPorts { asker: Asker::Tools(tools), runner: Runner::Test { runtime: Some(runtime), tenant: as_agent }, agent_id, name: agent_name, turn_id, max_calls: TURN_CALLS, connectors, dry_run: true };
                    Ok(turn_value(&run_turn(&mut turn, &ports).await?))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Err("the test console asks its model and the servers it connects under new operation ids each time, so asked again it could act twice".to_owned()) }),
        )
        .await?;
    let result = turn_of(&result);
    let log_entry_id = open_entry(db, &place, NewEntry { id: previous_id, agent_id: &agent.id, kind: "conversation", test: true, contact_id: Some(contact_id.clone()), conversation_id: None, version: None, at: ctx.now() }).await?;
    let reply = result.text.clone().filter(|t| !t.is_empty());
    let mut transcript: Vec<Value> = Vec::new();
    if let Some(o) = &opening {
        transcript.push(json!({ "at": at, "from": "agent", "text": o }));
    }
    transcript.push(json!({ "at": at, "from": "contact", "text": said }));
    if let Some(r) = &reply {
        transcript.push(json!({ "at": at, "from": "agent", "text": r }));
    }
    let language = if said.is_empty() { None } else { language_of(&said).await };
    append_entry(db, &place, &log_entry_id, Append { transcript, tool_calls: result.tool_calls.clone(), knowledge: result.knowledge.clone(), cost: result.cost.clone(), language, ..Append::default() }).await?;
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.tested", obj(json!({ "agentId": agent.id, "logEntryId": log_entry_id }))));
    let replies: Vec<String> = opening.into_iter().chain(reply).collect();
    Ok(json!({ "sessionId": log_entry_id, "mode": mode, "replies": replies, "toolCalls": result.tool_calls, "knowledge": result.knowledge, "room": null, "logEntryId": log_entry_id }))
}

async fn live_ai_agents_tasks_run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let runtime = runtime_of(&ctx)?;
    hand_off(&ctx, runtime, input["task"].as_str().unwrap_or_default()).await
}

async fn live_ai_agents_feature_off(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let runtime = runtime_of(&ctx)?;
    if !switched_off(&ctx).await? {
        return Ok(kept(&ctx, json!({ "stopped": 0 })));
    }
    let db = db_of(&ctx)?;
    let live = rows(
        db,
        "SELECT id, permission_version::text, live_version FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND status = 'live' AND live_version IS NOT NULL AND deleted_at IS NULL ORDER BY id",
        madops_base::params![&place.sub_account_id, &place.account_id],
    )
    .await?;
    if live.is_empty() {
        return Ok(kept(&ctx, json!({ "stopped": 0 })));
    }
    let live: Vec<(String, i64, Option<i64>)> = live.iter().map(|r| (r.string("id"), number(&r.string("permission_version")) as i64, r.value("live_version").as_f64().map(|v| v as i64))).collect();
    let ids: Vec<String> = live.iter().map(|a| a.0.clone()).collect();
    let threads: Vec<ThreadRow> = rows(
        db,
        "SELECT * FROM ai_agent_threads WHERE sub_account_id = $1 AND account_id = $2 AND state = 'agent' AND agent_id = ANY ($3::uuid[]) ORDER BY conversation_id",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&ids)],
    )
    .await?
    .iter()
    .map(thread_of_row)
    .collect();
    let why = "Live AI agents were switched off here, so a person takes this conversation.";
    let plan: Vec<(String, TenantContext, String)> = threads
        .iter()
        .filter_map(|thread| {
            let agent = live.iter().find(|a| Some(&a.0) == thread.agent_id.as_ref())?;
            let tenant = agent_tenant(&place.account_id, &place.sub_account_id, &agent.0, agent.1, &thread.contact_id);
            let op = js_slice(&format!("ai-off.{}.{}", input["eventId"].as_str().unwrap_or_default(), thread.conversation_id), 200);
            Some((thread.conversation_id.clone(), tenant, op))
        })
        .collect();
    let handed = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let mut out: Vec<Value> = Vec::new();
                    for (conversation_id, tenant, op) in plan {
                        let mut options = CallOptions::new(tenant, Surface::Workflow);
                        options.operation_id = Some(json!(op));
                        let done = runtime.run("live-ai-agents.handoff", json!({ "conversationId": conversation_id, "to": "person", "reason": why }), options).await;
                        if let CallResult::Ok { data, .. } = done {
                            out.push(json!({ "conversationId": conversation_id, "assigneeId": data["assigneeId"] }));
                        }
                    }
                    Ok(Value::Array(out))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    let now = ctx.now();
    for h in handed.as_array().into_iter().flatten() {
        let Some(thread) = threads.iter().find(|t| Some(t.conversation_id.as_str()) == h["conversationId"].as_str()) else { continue };
        let Some(agent) = live.iter().find(|a| Some(&a.0) == thread.agent_id.as_ref()) else { continue };
        let log_entry_id = match &thread.log_id {
            Some(id) => id.clone(),
            None => open_entry(db, &place, NewEntry { id: None, agent_id: &agent.0, kind: "conversation", test: false, contact_id: Some(thread.contact_id.clone()), conversation_id: Some(thread.conversation_id.clone()), version: agent.2, at: now }).await?,
        };
        let to = h["assigneeId"].as_str().unwrap_or("person");
        append_entry(db, &place, &log_entry_id, Append { handoffs: vec![json!({ "to": to, "at": iso_ms(now) })], ..Append::default() }).await?;
        set_thread(&ctx, db, &place, thread, ThreadChange { log_id: Some(log_entry_id), state: Some("person".into()), ..ThreadChange::default() }).await?;
    }
    let model = crate::state::ai_of(&ctx)?.gateway.model("text");
    for agent in &live {
        stop_agent(&ctx, &agent.0, &model).await?;
    }
    Ok(json!({ "stopped": live.len() }))
}

async fn business_hours(ctx: &Ctx) -> Result<Option<Value>, Error> {
    match ctx.tools().call(BUSINESS_HOURS_READ, json!({})).await? {
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(None),
        CallResult::Err(error) => Err(error.into()),
        CallResult::Ok { data, .. } => Ok(data.get("hours").filter(|h| h.is_object()).cloned()),
    }
}

fn person_took_over(entries: &[Value], thread: &ThreadRow) -> bool {
    let since = (thread.last_agent_at.map_or(f64::INFINITY, |t| t as f64)).max(thread.handed_back_at.unwrap_or(0) as f64);
    entries.iter().any(|m| m["direction"] == "outbound" && m["author"]["kind"] == "user" && m["at"].as_str().and_then(date_parse).is_some_and(|t| t as f64 > since))
}

struct Waiting {
    tell: Option<String>,
    body: String,
    words: String,
}

async fn who_waits(ctx: &Ctx, db: &Db, place: &Place, thread: &ThreadRow, agent_id: &str, entries: &[Value], asked: Option<&Value>) -> Result<Waiting, Error> {
    let body = asked.and_then(|a| a["body"].as_str()).unwrap_or("").to_owned();
    let assignee = match ctx.tools().call("conversations.get", json!({ "id": thread.conversation_id, "markRead": false })).await? {
        CallResult::Ok { data, .. } => data["assigneeId"].as_str().map(str::to_owned),
        CallResult::Err(_) => None,
    };
    if assignee.is_some() {
        return Ok(Waiting { tell: None, body, words: "It is assigned to a person, who was told of the message.".into() });
    }
    let handed = last_hand_off(db, place, thread, agent_id).await?.to;
    if let Some(h) = handed.filter(|h| USER_ID.is_match(h)) {
        return Ok(Waiting { tell: Some(h), body, words: "The person it was handed to was told of the message.".into() });
    }
    let replied = entries.iter().rev().find(|m| m["direction"] == "outbound" && m["author"]["kind"] == "user").and_then(|m| m["author"]["id"].as_str().map(str::to_owned));
    if let Some(r) = replied {
        return Ok(Waiting { tell: Some(r), body, words: "The person who took it over was told of the message.".into() });
    }
    Ok(Waiting { tell: None, body, words: "Nobody is assigned to it, so the message waits for a person in the inbox.".into() })
}

struct HandedSince {
    entry_id: Option<String>,
    since: bool,
    to: Option<String>,
}

async fn last_hand_off(db: &Db, place: &Place, thread: &ThreadRow, agent_id: &str) -> Result<HandedSince, Error> {
    let entry = match &thread.log_id {
        None => None,
        Some(log_id) => one(db, "SELECT id, handoffs FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND agent_id = $4", madops_base::params![&place.sub_account_id, &place.account_id, log_id, agent_id]).await?,
    };
    let last = entry.as_ref().and_then(|e| e.value("handoffs").as_array().and_then(|h| h.last().cloned()));
    let since = last.as_ref().is_some_and(|l| l["at"].as_str().and_then(date_parse).is_some_and(|at| at >= thread.last_agent_at.unwrap_or(0)));
    Ok(HandedSince { entry_id: entry.map(|e| e.string("id")), since, to: last.and_then(|l| l["to"].as_str().map(str::to_owned)) })
}

fn stopped_by(error: &Error) -> Option<(String, String)> {
    let tool = error.as_tool()?;
    match tool.code {
        ErrorCode::QuotaExceeded => Some((tool.message.clone(), "it-can-answer".into())),
        ErrorCode::Forbidden => Some((tool.message.clone(), "handed-back".into())),
        _ => None,
    }
}

async fn hand_over(calls: &AgentCalls, conversation_id: &str, stop: &(String, String), handed: &HandedSince, operation_id: String, take_message: bool) -> Result<Value, Error> {
    if handed.since {
        return Ok(json!({ "handed": false, "reason": stop.0 }));
    }
    let done = calls.run("live-ai-agents.handoff", json!({ "conversationId": conversation_id, "to": "person", "reason": js_slice(&stop.0, 1_000) }), Some(operation_id.clone())).await;
    let data = match done {
        CallResult::Err(error) => {
            if error.code == ErrorCode::Internal || error.code == ErrorCode::OperationInProgress {
                return Err(error.into());
            }
            return Ok(json!({ "handed": false, "reason": format!("{} It could not hand the conversation to a person: {}", stop.0, error.message) }));
        }
        CallResult::Ok { data, .. } => data,
    };
    if take_message {
        let said = calls.run("conversations.send", json!({ "conversationId": conversation_id, "body": TAKE_A_MESSAGE }), Some(js_slice(&format!("{operation_id}.message"), 200))).await;
        if let CallResult::Err(error) = said {
            if error.code == ErrorCode::Internal || error.code == ErrorCode::OperationInProgress {
                return Err(error.into());
            }
        }
    }
    Ok(json!({ "handed": true, "assigneeId": data["assigneeId"] }))
}

async fn keep_hand_over(ctx: &Ctx, agent_id: &str, version: Option<i64>, thread: &ThreadRow, stop: &(String, String), now: i64, handed: &HandedSince, over: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    if over["handed"] != true {
        let reason = over["reason"].as_str().unwrap_or_default().to_owned();
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.turn.skipped", obj(json!({ "agentId": agent_id, "conversationId": thread.conversation_id, "reason": reason }))));
        return Ok(json!({ "replied": false, "reason": reason, "logEntryId": handed.entry_id }));
    }
    let log_entry_id = match &handed.entry_id {
        Some(id) => id.clone(),
        None => open_entry(db, &place, NewEntry { id: None, agent_id, kind: "conversation", test: false, contact_id: Some(thread.contact_id.clone()), conversation_id: Some(thread.conversation_id.clone()), version, at: now }).await?,
    };
    let to = over["assigneeId"].as_str().unwrap_or("person");
    append_entry(db, &place, &log_entry_id, Append { handoffs: vec![json!({ "to": to, "at": iso_ms(now) })], ..Append::default() }).await?;
    let state = (stop.1 == "handed-back").then(|| "person".to_owned());
    set_thread(ctx, db, &place, thread, ThreadChange { log_id: Some(log_entry_id.clone()), state, ..ThreadChange::default() }).await?;
    Ok(json!({ "replied": false, "reason": stop.0, "logEntryId": log_entry_id }))
}

async fn stop_agent(ctx: &Ctx, agent_id: &str, model: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = load_agent(db, &place, agent_id, model, true, false).await?;
    if before.live_version.is_none() {
        return Ok(());
    }
    let next = Agent { status: "unpublished".into(), live_version: None, ..before.clone() };
    save_agent(ctx, db, &place, Some(&before), &next).await?;
    Ok(())
}

#[derive(Default)]
struct ThreadChange {
    state: Option<String>,
    agent_id: Option<String>,
    handed_to: Option<String>,
    log_id: Option<String>,
    last_agent_at: Option<i64>,
    follow_ups_sent: Option<i64>,
}

async fn set_thread(ctx: &Ctx, db: &Db, place: &Place, thread: &ThreadRow, change: ThreadChange) -> Result<(), Error> {
    let current = one(db, "SELECT * FROM ai_agent_threads WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 FOR UPDATE", madops_base::params![&place.sub_account_id, &place.account_id, &thread.conversation_id])
        .await?
        .map(|r| thread_of_row(&r))
        .unwrap_or_else(|| thread.clone());
    let version = current.version + 1;
    db.query(
        "UPDATE ai_agent_threads SET state = coalesce($4, state), agent_id = coalesce($5, agent_id), log_id = coalesce($6, log_id),
            last_agent_at = coalesce(to_timestamp($7 / 1000.0), last_agent_at), follow_ups_sent = coalesce($8, follow_ups_sent), version = $9,
            handed_to = coalesce($10, handed_to)
      WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3",
        madops_base::params![
            &place.sub_account_id,
            &place.account_id,
            &thread.conversation_id,
            change.state.clone(),
            change.agent_id.clone(),
            change.log_id.clone(),
            change.last_agent_at.map(|v| v.to_string()),
            change.follow_ups_sent.map(|v| v.to_string()),
            version.to_string(),
            change.handed_to.clone()
        ],
    )
    .await?;
    let before = json!({ "state": current.state, "agentId": current.agent_id });
    let after = json!({ "state": change.state.clone().unwrap_or(current.state.clone()), "agentId": change.agent_id.clone().or(current.agent_id.clone()) });
    changed(ctx, THREAD_KIND, &thread.conversation_id, Some((&before, current.version)), (&after, version));
    Ok(())
}

struct TakeThread<'a> {
    agent_id: &'a str,
    version: Option<i64>,
    def: &'a Value,
    contact_id: &'a str,
    channel_account_id: &'a str,
    conversation_id: &'a str,
    text: &'a str,
    tool_calls: Vec<Value>,
    knowledge: Vec<Value>,
    cost: Option<Value>,
    now: i64,
}

async fn take_thread(ctx: &Ctx, o: TakeThread<'_>) -> Result<String, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let log_entry_id = open_entry(db, &place, NewEntry { id: None, agent_id: o.agent_id, kind: "conversation", test: false, contact_id: Some(o.contact_id.to_owned()), conversation_id: Some(o.conversation_id.to_owned()), version: o.version, at: o.now }).await?;
    append_entry(db, &place, &log_entry_id, Append { transcript: vec![json!({ "at": iso_ms(o.now), "from": "agent", "text": o.text })], tool_calls: o.tool_calls, knowledge: o.knowledge, cost: o.cost, ..Append::default() }).await?;
    db.query(
        "INSERT INTO ai_agent_threads (sub_account_id, account_id, conversation_id, contact_id, channel_account_id, agent_id, log_id, last_agent_at, follow_ups_sent)
     VALUES ($1, $2, $3, $4, $5, $6, $7, to_timestamp($8 / 1000.0), 0)
     ON CONFLICT (sub_account_id, account_id, conversation_id) DO UPDATE SET agent_id = EXCLUDED.agent_id, state = 'agent', log_id = EXCLUDED.log_id, last_agent_at = EXCLUDED.last_agent_at, version = ai_agent_threads.version + 1",
        madops_base::params![&place.sub_account_id, &place.account_id, o.conversation_id, o.contact_id, o.channel_account_id, o.agent_id, &log_entry_id, o.now.to_string()],
    )
    .await?;
    changed(ctx, THREAD_KIND, o.conversation_id, None, (&json!({ "state": "agent", "agentId": o.agent_id }), 1));
    schedule_rest(db, o.conversation_id, o.now).await?;
    if let Some(silence) = o.def["followUps"]["after"].as_array().and_then(|a| a.first()).filter(|s| !s.is_null()) {
        schedule_follow_up(db, o.conversation_id, o.now, silence_ms(silence)).await?;
    }
    Ok(log_entry_id)
}

async fn schedule_rest(db: &Db, conversation_id: &str, now: i64) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("conversationId".into(), json!(conversation_id));
    schedule_event(
        db,
        &ScheduledEventInput { record_kind: Some("conversation".into()), record_id: Some(conversation_id.to_owned()), data: Some(data), now: Some(now), tool: Some(REST_TOOL.into()), ..ScheduledEventInput::new(rest_key(conversation_id), "live-ai-agents.rest", now + REST_MS) },
    )
    .await
}

async fn schedule_follow_up(db: &Db, conversation_id: &str, now: i64, after: i64) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("conversationId".into(), json!(conversation_id));
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some("conversation".into()),
            record_id: Some(conversation_id.to_owned()),
            data: Some(data),
            now: Some(now),
            tool: Some(FOLLOW_UP_TOOL.into()),
            ..ScheduledEventInput::new(follow_up_key(conversation_id), "live-ai-agents.follow-up", now + after)
        },
    )
    .await
}

fn turn_answer(replied: bool, reason: Option<String>, log_entry_id: Option<String>) -> Value {
    json!({ "replied": replied, "reason": reason, "logEntryId": log_entry_id })
}

async fn run_agent_turn(ctx: &Ctx, runtime: Runtime, work_id: &str) -> Result<Value, Error> {
    let ai = crate::state::ai_of(ctx)?;
    let servers = ai.servers().await?;
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let agent_id = ctx.tenant.principal.id.clone();
    let contact_id = ctx.tenant.talking_to.clone().unwrap_or_default();
    let work = one(
        db,
        "SELECT id, kind, conversation_id, contact_id, message_id, done_at, agent_id, channel_account_id, purpose, data FROM ai_agent_work WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        madops_base::params![&place.sub_account_id, &place.account_id, work_id],
    )
    .await?;
    let calls = Arc::new(AgentCalls::new(runtime.clone(), ctx.tenant.clone(), work_id));
    if let Some(w) = &work {
        let mine = w.str("contact_id").as_deref() == Some(contact_id.as_str()) && w.str("agent_id").as_deref() == Some(agent_id.as_str());
        if w.string("kind") == "outbound" && w.str("conversation_id").is_none() && mine {
            return outbound_turn(ctx, calls, w).await;
        }
        if w.string("kind") == "booking-text" && mine {
            return booking_text_turn(ctx, calls, w).await;
        }
    }
    let Some(work) = work.filter(|w| w.str("conversation_id").is_some() && w.str("contact_id").as_deref() == Some(contact_id.as_str())) else { return Err(not_found().into()) };
    let work_kind = work.string("kind");
    let conversation_id = work.string("conversation_id");
    let thread = thread_of(db, &place, &conversation_id).await?;
    let quiet = |reason: String, waits: Option<Waiting>| {
        let thread = thread.clone();
        let work_kind = work_kind.clone();
        let agent_id = agent_id.clone();
        let conversation_id = conversation_id.clone();
        let place = place.clone();
        async move {
            let mut data = obj(json!({ "agentId": agent_id, "conversationId": conversation_id, "reason": reason }));
            if let Some(tell) = waits.as_ref().and_then(|w| w.tell.clone()) {
                let body = waits.as_ref().map(|w| js_slice(&w.body, 140)).unwrap_or_default();
                data.insert("notify".into(), json!({ "userIds": [tell], "kind": "message.new", "title": "New message", "body": body, "recordId": conversation_id }));
            }
            ctx.activity.event(BusinessEventInput::new("live-ai-agents.turn.skipped", data));
            if let Some(t) = &thread {
                if work_kind == "reply" && t.agent_id.as_deref() == Some(agent_id.as_str()) {
                    if let Some(log_id) = &t.log_id {
                        let warning = format!("No reply to the customer's message: {reason}{}", waits.as_ref().map(|w| format!(" {}", w.words)).unwrap_or_default());
                        note_on_entry(db_of(ctx)?, &place, log_id, &agent_id, json!({ "at": iso_ms(ctx.now()), "kind": "warning", "warning": js_slice(&warning, 500) })).await?;
                    }
                }
            }
            Ok::<Value, Error>(turn_answer(false, Some(reason), thread.as_ref().and_then(|t| t.log_id.clone())))
        }
    };
    let Some(thread) = thread.clone().filter(|t| t.agent_id.as_deref() == Some(agent_id.as_str())) else { return quiet("Another agent answers this conversation now.".into(), None).await };
    let live = live_definition(db, &place, &agent_id).await?;
    let Some(live) = live.filter(|l| l.version.is_some()) else { return quiet("The agent is not live.".into(), None).await };
    let def = live.def.clone();
    let version = live.version;
    let off = one(db, "SELECT off FROM ai_agent_contacts_off WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3", madops_base::params![&place.sub_account_id, &place.account_id, &contact_id]).await?;
    if off.is_some_and(|o| o.bool("off") == Some(true)) {
        return quiet("AI replies are off for this Contact.".into(), None).await;
    }
    let now = ctx.now();
    let entries = entries_of(ctx, &conversation_id).await?;
    let last_inbound = entries.iter().rev().find(|m| m["direction"] == "inbound" && m["kind"] == "message").cloned();
    let last_agent = entries.iter().rev().find(|m| m["direction"] == "outbound" && m["writtenByAi"] == true).cloned();
    if work_kind == "rest" {
        return rest_turn(ctx, calls, &agent_id, &live.name, &thread, &entries, work_id).await;
    }
    if thread.state == "goal" {
        return quiet("Its goal ended its part in this conversation.".into(), None).await;
    }
    let message_id = work.str("message_id");
    let asked = entries.iter().find(|m| message_id.is_some() && m["id"].as_str() == message_id.as_deref()).cloned().or_else(|| last_inbound.clone());
    if thread.state != "agent" {
        let waits = if work_kind == "reply" { Some(who_waits(ctx, db, &place, &thread, &agent_id, &entries, asked.as_ref()).await?) } else { None };
        return quiet("A person took this conversation over.".into(), waits).await;
    }
    if def["mode"] == "auto" && person_took_over(&entries, &thread) {
        set_thread(ctx, db, &place, &thread, ThreadChange { state: Some("person".into()), ..ThreadChange::default() }).await?;
        let waits = if work_kind == "reply" { Some(who_waits(ctx, db, &place, &thread, &agent_id, &entries, asked.as_ref()).await?) } else { None };
        return quiet("A person replied here, so the agent stays out until someone hands it back.".into(), waits).await;
    }
    if work_kind == "reply" && def["outsideHours"] == "silent" {
        let hours = if def["workingHours"].is_null() { business_hours(ctx).await? } else { Some(def["workingHours"].clone()) };
        if !is_open(hours.as_ref(), now) {
            return quiet("Outside its working hours: the message waits for a person.".into(), None).await;
        }
    }
    if work_kind == "follow-up" {
        let follow_ups = &def["followUps"];
        if follow_ups.is_null() || thread.follow_ups_sent as f64 >= follow_ups["max"].as_f64().unwrap_or(0.0) {
            return quiet("No follow-up is due.".into(), None).await;
        }
        if let (Some(i), Some(a)) = (&last_inbound, &last_agent) {
            let t = |m: &Value| m["at"].as_str().and_then(date_parse).map_or(f64::NAN, |t| t as f64);
            if t(i) > t(a) {
                return quiet("The Contact wrote since.".into(), None).await;
            }
        }
    }
    if signed_in_member(last_inbound.as_ref(), &contact_id) {
        calls.proven("member-sign-in");
    }
    let known = contact_for(ctx, &contact_id, &def, false).await?;
    let unverified = unverified_sender(last_inbound.as_ref(), &known.addresses);
    let contact = if unverified.is_none() { known.prompt.clone() } else { PromptContact { first_name: None, time_zone: None, fields: Map::new() } };
    let channel = last_inbound.as_ref().and_then(|m| m["channel"].as_str()).or_else(|| entries.last().and_then(|m| m["channel"].as_str())).unwrap_or("sms").to_owned();
    let reply_account = if work_kind == "reply" { asked.as_ref() } else { last_inbound.as_ref() }.and_then(|m| m["channelAccountId"].as_str()).map(str::to_owned);
    let live_chat = channel == "live-chat";
    let prompt = filled_prompt(ctx, &def, Some(&contact)).await?;
    let lines = transcript_of(&if unverified.is_none() { entries.clone() } else { sender_thread(&entries, last_inbound.as_ref()) });
    let clock = agent_clock(ctx, &def).await?;
    let profile = business_profile(ctx).await?;
    let mut messages = vec![ModelMessage::new(
        "system",
        system_prompt(SystemPrompt {
            name: &live.name,
            def: &def,
            prompt: &prompt,
            contact: &contact,
            channel: &channel,
            live_chat,
            follow_up: work_kind == "follow-up",
            unverified: unverified.as_deref(),
            clock: Some(&clock),
            profile: &profile,
        }),
    )];
    messages.extend(transcript_messages(&lines));
    let mut files: Vec<ModelFile> = Vec::new();
    if work_kind == "reply" {
        if let Some(inbound) = &last_inbound {
            let pictures: Vec<Value> = inbound["attachments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|x| !x["fileId"].is_null() && x["blocked"] != true && x["contentType"].as_str().is_some_and(|t| IMAGE_TYPE.is_match(t)))
                .take(4)
                .cloned()
                .collect();
            for a in pictures {
                if let CallResult::Ok { data: f, .. } = ctx.tools().call("records.files.content", json!({ "fileId": a["fileId"] })).await? {
                    if f["size"].as_f64().unwrap_or(f64::INFINITY) <= 20.0 * 1024.0 * 1024.0 {
                        files.push(ModelFile { name: f["name"].as_str().map(str::to_owned), content_type: f["contentType"].as_str().unwrap_or_default().to_owned(), content_base64: f["contentBase64"].as_str().unwrap_or_default().to_owned() });
                    }
                }
            }
        }
    }
    let registry = runtime.registry().clone();
    let connected = connector_specs(db, ctx, &agent_id, &servers).await?;
    let connectors: Vec<String> = connected.iter().map(|c| c.name.clone()).collect();
    let suggesting = def["mode"] == "suggest" && work_kind == "reply";
    let notice = if last_agent.is_none() && live_chat {
        widget_rules(ctx, thread.channel_account_id.as_deref()).await?.and_then(|w| w["aiNotice"].as_str().map(|n| js_trim(n).to_owned())).filter(|n| !n.is_empty())
    } else {
        None
    };
    let handed = last_hand_off(db, &place, &thread, &agent_id).await?;
    let booked = match &thread.log_id {
        None => Vec::new(),
        Some(log_id) => {
            let found = one(db, "SELECT tool_calls FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", madops_base::params![&place.sub_account_id, &place.account_id, log_id]).await?;
            booked_in(&found.and_then(|r| r.value("tool_calls").as_array().cloned()).unwrap_or_default())
        }
    };
    let mut tools = offered_tools(&registry, &def, live_chat);
    tools.extend(connected);
    let mut turn = TurnContext {
        agent_id: agent_id.clone(),
        agent_name: live.name.clone(),
        definition: def.clone(),
        contact_id: contact_id.clone(),
        conversation_id: Some(conversation_id.clone()),
        time_zone: contact.time_zone.clone(),
        live_chat,
        unverified: unverified.clone(),
        tool_of: Some(registry.clone()),
        messages,
        files,
        tools,
        connectors: connectors.clone(),
        max_calls: TURN_CALLS,
        now: Some(ctx.now()),
        booked: Some(booked),
    };
    let job = (calls.clone(), agent_id.clone(), live.name.clone(), work_id.to_owned(), work_kind.clone(), conversation_id.clone(), handed.since, notice.clone(), suggesting, last_agent.is_none(), def.clone(), channel.clone(), reply_account.clone(), version);
    let done = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let (calls, agent_id, name, work_id, work_kind, conversation_id, handed_since, notice, suggesting, first, def, channel, reply_account, version) = job;
                    let handed = HandedSince { entry_id: None, since: handed_since, to: None };
                    let ports = AgentPorts { asker: Asker::Calls(calls.clone()), runner: Runner::Agent { calls: calls.clone() }, agent_id: agent_id.clone(), name: name.clone(), turn_id: work_id.clone(), max_calls: TURN_CALLS, connectors, dry_run: false };
                    let result = match run_turn(&mut turn, &ports).await {
                        Ok(r) => r,
                        Err(error) => {
                            let Some(stop) = stopped_by(&error) else { return Err(error) };
                            let over = if work_kind == "reply" { hand_over(&calls, &conversation_id, &stop, &handed, calls.op(&[json!("stopped")]), live_chat).await? } else { Value::Null };
                            return Ok(json!({ "kind": "stopped", "stop": { "why": stop.0, "until": stop.1 }, "byGateway": true, "over": over }));
                        }
                    };
                    if result.text.as_deref().is_none_or(|t| js_trim(t).is_empty()) {
                        return Ok(json!({ "kind": "answered", "result": turn_value(&result), "replied": false }));
                    }
                    let opening = match def["greeting"].as_str().filter(|g| !g.is_empty()) {
                        Some(g) if first => format!("{g}\n\n"),
                        _ => String::new(),
                    };
                    let lead = match &notice {
                        Some(n) if suggesting => format!("{n}\n\n"),
                        _ => String::new(),
                    };
                    let body = for_channel(&format!("{lead}{opening}{}", result.text.clone().unwrap_or_default()), &channel);
                    let mut sources: Vec<(String, Value)> = Vec::new();
                    for k in &result.knowledge {
                        let id = k["sourceId"].as_str().unwrap_or_default().to_owned();
                        let entry = json!({ "kind": "knowledge-base", "id": id, "title": js_slice(k["title"].as_str().unwrap_or_default(), 300) });
                        match sources.iter_mut().find(|(s, _)| *s == id) {
                            Some(slot) => slot.1 = entry,
                            None => sources.push((id, entry)),
                        }
                    }
                    let sources: Vec<Value> = sources.into_iter().map(|(_, v)| v).take(50).collect();
                    let mut used: Vec<String> = Vec::new();
                    for c in result.tool_calls.iter().filter(|c| c["outcome"] == "done") {
                        let t = c["tool"].as_str().unwrap_or_default().to_owned();
                        if !used.contains(&t) {
                            used.push(t);
                        }
                    }
                    used.truncate(50);
                    let ai = json!({ "agent": { "name": name, "version": version }, "sources": sources, "tools": used, "cost": result.cost.clone().unwrap_or_else(|| json!({ "amountMicros": 0, "currency": "USD" })) });
                    let on_account = |m: &mut Map<String, Value>| {
                        if let Some(a) = &reply_account {
                            m.insert("channelAccountId".into(), json!(a));
                        }
                    };
                    if let Some(n) = notice.as_ref().filter(|_| !suggesting) {
                        let mut ask = obj(json!({ "conversationId": conversation_id }));
                        on_account(&mut ask);
                        ask.insert("body".into(), json!(n));
                        ask.insert("ai".into(), ai.clone());
                        let told = calls.run("conversations.send", Value::Object(ask), Some(calls.op(&[json!("notice"), json!(n)]))).await;
                        if let CallResult::Err(error) = told {
                            if !refused_by_channel(&error) {
                                return Err(error.into());
                            }
                        }
                    }
                    let sent = if suggesting {
                        calls.run("conversations.drafts.save", json!({ "conversationId": conversation_id, "body": body }), Some(calls.op(&[json!("draft"), json!(body)]))).await
                    } else {
                        let mut ask = obj(json!({ "conversationId": conversation_id }));
                        on_account(&mut ask);
                        ask.insert("body".into(), json!(body));
                        ask.insert("ai".into(), ai);
                        if !result.buttons.is_empty() {
                            ask.insert("buttons".into(), Value::Array(result.buttons.clone()));
                        }
                        if work_kind == "follow-up" && !def["followUps"].is_null() {
                            if let Some(purpose) = def["followUps"].get("purpose") {
                                ask.insert("purpose".into(), purpose.clone());
                            }
                        }
                        calls.run("conversations.send", Value::Object(ask), Some(calls.op(&[json!("reply"), json!(body)]))).await
                    };
                    if let CallResult::Err(error) = sent {
                        if work_kind == "reply" && refused_by_channel(&error) {
                            let stop = (error.message.clone(), "handed-back".to_owned());
                            let over = hand_over(&calls, &conversation_id, &stop, &handed, calls.op(&[json!("refused-reply")]), false).await?;
                            return Ok(json!({ "kind": "stopped", "stop": { "why": stop.0, "until": stop.1 }, "byGateway": false, "over": over }));
                        }
                        return Err(error.into());
                    }
                    Ok(json!({ "kind": "answered", "result": turn_value(&result), "replied": def["mode"] != "suggest" || work_kind != "reply" }))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    if done["kind"] == "stopped" {
        let stop = (done["stop"]["why"].as_str().unwrap_or_default().to_owned(), done["stop"]["until"].as_str().unwrap_or_default().to_owned());
        if done["over"].is_null() {
            return quiet(stop.0, None).await;
        }
        let out = keep_hand_over(ctx, &agent_id, version, &thread, &stop, now, &handed, &done["over"]).await?;
        if done["byGateway"] == true && stop.1 == "handed-back" && switched_off(ctx).await? {
            stop_agent(ctx, &agent_id, &ai.gateway.model("text")).await?;
        }
        return Ok(out);
    }
    let result = turn_of(&done["result"]);
    let replied = done["replied"] == true;
    let tx = db_of(ctx)?;
    let log_id = thread_of(tx, &place, &conversation_id).await?.and_then(|t| t.log_id).or_else(|| thread.log_id.clone());
    let mine = match &log_id {
        None => None,
        Some(id) => one(
            tx,
            "SELECT id FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND agent_id = $4 AND contact_id IS NOT DISTINCT FROM $5::uuid",
            madops_base::params![&place.sub_account_id, &place.account_id, id, &agent_id, &contact_id],
        )
        .await?
        .map(|r| r.string("id")),
    };
    let log_entry_id = match mine {
        Some(id) => id,
        None => open_entry(tx, &place, NewEntry { id: None, agent_id: &agent_id, kind: "conversation", test: false, contact_id: Some(contact_id.clone()), conversation_id: Some(conversation_id.clone()), version, at: now }).await?,
    };
    let at = iso_ms(now);
    let agent_at = last_agent.as_ref().and_then(|a| a["at"].as_str().and_then(date_parse));
    let new_lines: Vec<Value> = if work_kind == "reply" {
        lines
            .iter()
            .filter(|l| l.from == "contact" && (last_agent.is_none() || date_parse(&l.at).zip(agent_at).is_some_and(|(t, a)| t > a)))
            .map(|l| json!({ "at": l.at, "from": l.from, "text": l.text }))
            .collect()
    } else {
        Vec::new()
    };
    let mut goals: Vec<Value> = Vec::new();
    let all_goals = def["instructions"]["goals"].as_array().cloned().unwrap_or_default();
    for goal in &all_goals {
        let has = |f: &str| result.fields_set.iter().any(|s| s == f);
        let reached = match goal["kind"].as_str().unwrap_or_default() {
            "booking" => result.booked,
            "email" => has("email"),
            "phone" => has("phone"),
            "field" => goal["field"].as_str().is_some_and(has),
            _ => false,
        };
        if reached {
            goals.push(json!({ "kind": goal["kind"], "at": at }));
        }
    }
    let mut transcript = new_lines;
    if let Some(text) = result.text.as_ref().filter(|t| !t.is_empty()) {
        transcript.push(json!({ "at": at, "from": "agent", "text": text }));
    }
    let language = match &last_inbound {
        Some(m) => language_of(m["body"].as_str().unwrap_or_default()).await,
        None => None,
    };
    append_entry(
        tx,
        &place,
        &log_entry_id,
        Append {
            transcript,
            tool_calls: result.tool_calls.clone(),
            knowledge: result.knowledge.clone(),
            goals: goals.clone(),
            handoffs: result.handoff.as_ref().map(|(to, _)| vec![json!({ "to": to, "at": at })]).unwrap_or_default(),
            cost: result.cost.clone(),
            language,
            ..Append::default()
        },
    )
    .await?;
    let searched_nothing = !result.searches.is_empty() && result.searches.iter().copied().fold(f64::NEG_INFINITY, f64::max) < GAP_SCORE;
    if let Some(inbound) = &last_inbound {
        if work_kind == "reply" && (searched_nothing || DOES_NOT_KNOW.is_match(result.text.as_deref().unwrap_or(""))) {
            note_gap(tx, &place, &agent_id, inbound["body"].as_str().unwrap_or_default(), now).await?;
        }
    }
    let ended = goals.iter().any(|g| all_goals.iter().find(|d| d["kind"] == g["kind"]).is_some_and(|d| d["then"] == "end"));
    let outcome = result.handoff.as_ref().map(|(_, o)| o.as_str());
    let handed_to = if outcome == Some("agent") { result.handoff.as_ref().map(|(to, _)| to.clone()) } else { None };
    let state = if matches!(outcome, Some("person" | "waiting" | "ticket")) {
        "person"
    } else if ended {
        "goal"
    } else {
        "agent"
    };
    set_thread(
        ctx,
        tx,
        &place,
        &thread,
        ThreadChange {
            state: Some(state.to_owned()),
            agent_id: Some(handed_to.clone().unwrap_or_else(|| agent_id.clone())),
            handed_to: handed_to.clone(),
            log_id: Some(log_entry_id.clone()),
            last_agent_at: replied.then_some(now),
            follow_ups_sent: Some(if work_kind == "follow-up" { thread.follow_ups_sent + i64::from(replied) } else { 0 }),
        },
    )
    .await?;
    if replied {
        schedule_rest(tx, &conversation_id, now).await?;
        let follow_ups = &def["followUps"];
        let sent_so_far = if work_kind == "follow-up" { thread.follow_ups_sent + 1 } else { 0 };
        if work_kind == "follow-up" {
            ctx.activity.event(BusinessEventInput {
                record_kind: Some("contact".into()),
                record_id: Some(contact_id.clone()),
                ..BusinessEventInput::new("live-ai-agents.followed-up", obj(json!({ "agentId": agent_id, "contactId": contact_id, "conversationId": conversation_id, "followUp": sent_so_far })))
            });
        }
        if !follow_ups.is_null() && state == "agent" && (sent_so_far as f64) < follow_ups["max"].as_f64().unwrap_or(0.0) {
            let after = follow_ups["after"].as_array().cloned().unwrap_or_default();
            let at_index = (sent_so_far as usize).min(after.len().saturating_sub(1));
            if let Some(silence) = after.get(at_index).filter(|s| !s.is_null()) {
                schedule_follow_up(tx, &conversation_id, now, silence_ms(silence)).await?;
            }
        } else {
            cancel_events(tx, &follow_up_key(&conversation_id)).await?;
        }
    }
    Ok(turn_answer(replied, None, Some(log_entry_id)))
}

static IMAGE_TYPE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^image/(png|jpeg|webp|gif)$").expect("pattern"));

async fn outbound_turn(ctx: &Ctx, calls: Arc<AgentCalls>, work: &Row) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let agent_id = ctx.tenant.principal.id.clone();
    let contact_id = work.str("contact_id").unwrap_or_default();
    let channel_account_id = work.str("channel_account_id").unwrap_or_default();
    let quiet = |reason: &str| {
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.turn.skipped", obj(json!({ "agentId": agent_id, "contactId": contact_id, "reason": reason }))));
        turn_answer(false, Some(reason.to_owned()), None)
    };
    let live = live_definition(db, &place, &agent_id).await?;
    let Some(live) = live.filter(|l| l.version.is_some()) else { return Ok(quiet("The agent is not live.")) };
    let def = live.def.clone();
    let off = one(db, "SELECT off FROM ai_agent_contacts_off WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3", madops_base::params![&place.sub_account_id, &place.account_id, &contact_id]).await?;
    if off.is_some_and(|o| o.bool("off") == Some(true)) {
        return Ok(quiet("AI replies are off for this Contact."));
    }
    let account = match ctx.tools().call("channel-accounts.list", json!({})).await? {
        CallResult::Ok { data, .. } => data["channelAccounts"].as_array().and_then(|a| a.iter().find(|x| x["id"].as_str() == Some(channel_account_id.as_str())).cloned()),
        CallResult::Err(_) => None,
    };
    let channel = account.as_ref().and_then(|a| a["channel"].as_str()).unwrap_or("sms").to_owned();
    let contact = contact_for(ctx, &contact_id, &def, false).await?;
    let prompt = filled_prompt(ctx, &def, Some(&contact.prompt)).await?;
    let clock = agent_clock(ctx, &def).await?;
    let profile = business_profile(ctx).await?;
    let words = channel_words(&channel);
    let by_email = channel == "email";
    let opening = format!(
        "The business enrolled this customer with you, and you write first. Write one short, friendly opening message that says who you write for and why, and invites a reply.{}",
        if by_email { EMAIL_SUBJECT_ASK } else { "" }
    );
    let messages = vec![
        ModelMessage::new("system", system_prompt(SystemPrompt { name: &live.name, def: &def, prompt: &prompt, contact: &contact.prompt, channel: &words, live_chat: false, follow_up: false, unverified: None, clock: Some(&clock), profile: &profile })),
        ModelMessage::new("user", opening),
    ];
    let fallback_subject = if by_email { format!("{} from {}", live.name, business_name(ctx).await?) } else { String::new() };
    let (name, work_id, purpose) = (live.name.clone(), work.string("id"), work.str("purpose"));
    let (greeting, send_channel, to_contact, from_account) = (def["greeting"].as_str().filter(|g| !g.is_empty()).map(str::to_owned), channel.clone(), contact_id.clone(), channel_account_id.clone());
    let agent = agent_id.clone();
    let wrote = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let ports = AgentPorts { asker: Asker::Calls(calls.clone()), runner: Runner::Agent { calls: calls.clone() }, agent_id: agent, name, turn_id: work_id, max_calls: 1, connectors: Vec::new(), dry_run: false };
                    let (reply, cost) = ports.model(&messages, &[], &[]).await?;
                    let text = if reply.kind() == "text" { js_trim(reply.text().unwrap_or_default()).to_owned() } else { String::new() };
                    let (subject, text) = if send_channel == "email" { split_subject(&text) } else { (None, text) };
                    if text.is_empty() {
                        return Ok(Value::Null);
                    }
                    let body = for_channel(&greeting.map_or_else(|| text.clone(), |g| format!("{g}\n\n{text}")), &send_channel);
                    let mut ask = obj(json!({ "contactId": to_contact, "channelAccountId": from_account, "body": body }));
                    if let Some(p) = purpose {
                        ask.insert("purpose".into(), json!(p));
                    }
                    let mut sent = calls.run("conversations.send", Value::Object(ask.clone()), Some(calls.op(&[json!("outbound"), json!(body)]))).await;
                    if wants_subject(&sent) {
                        let subject = subject.unwrap_or(fallback_subject);
                        ask.insert("subject".into(), json!(subject));
                        sent = calls.run("conversations.send", Value::Object(ask), Some(calls.op(&[json!("outbound"), json!(body), json!(subject)]))).await;
                    }
                    let message = data_of(sent)?;
                    Ok(json!({ "text": text, "cost": cost, "message": message }))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    if wrote.is_null() {
        return Ok(quiet("The model wrote nothing to send."));
    }
    let message = &wrote["message"];
    let now = ctx.now();
    let status = message["status"].as_str().unwrap_or_default();
    if status == "blocked" || status == "failed" {
        let reason = message["statusDetail"].as_str().map(str::to_owned).unwrap_or_else(|| format!("The first message was {status}."));
        return Ok(quiet(&reason));
    }
    let log_entry_id = take_thread(
        ctx,
        TakeThread {
            agent_id: &agent_id,
            version: live.version,
            def: &def,
            contact_id: &contact_id,
            channel_account_id: &channel_account_id,
            conversation_id: message["conversationId"].as_str().unwrap_or_default(),
            text: wrote["text"].as_str().unwrap_or_default(),
            tool_calls: Vec::new(),
            knowledge: Vec::new(),
            cost: wrote.get("cost").cloned().filter(|c| !c.is_null()),
            now,
        },
    )
    .await?;
    Ok(turn_answer(true, None, Some(log_entry_id)))
}

async fn booking_text_turn(ctx: &Ctx, calls: Arc<AgentCalls>, work: &Row) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let data = work.value("data");
    let call_id = data["callId"].as_str().map(str::to_owned);
    let body = data["body"].as_str().map(str::to_owned);
    let (Some(call_id), Some(body), Some(contact_id), Some(account_id)) = (call_id.clone(), body, work.str("contact_id"), work.str("channel_account_id")) else {
        return Ok(turn_answer(false, Some("Nothing to text.".into()), call_id));
    };
    let input = json!({ "contactId": contact_id, "channelAccountId": account_id, "body": body });
    let sent = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let op = calls.op(&[json!("booking-text")]);
                    Ok(result_value(&calls.run("conversations.send", input, Some(op)).await))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    let sent = result_of(&sent);
    if let Err(error) = &sent {
        if error.code == ErrorCode::Internal {
            return Err(error.clone().into());
        }
    }
    let error = match &sent {
        Err(e) => Some(format!("The booking text was not sent: {}", e.message)),
        Ok(message) => {
            let status = message["status"].as_str().unwrap_or_default();
            if status == "blocked" || status == "failed" { Some(format!("The booking text was {status}: {}", message["statusDetail"].as_str().unwrap_or("no reason given"))) } else { None }
        }
    };
    let db = db_of(ctx)?;
    let at = iso_ms(ctx.now());
    let line = match &error {
        None => json!({ "at": at, "kind": "tool", "tool": "conversations.send", "outcome": "done" }),
        Some(e) => json!({ "at": at, "kind": "error", "tool": "conversations.send", "error": js_slice(e, 500) }),
    };
    append_entry(db, &place, &call_id, Append { timeline: vec![line], ..Append::default() }).await?;
    db.query("UPDATE ai_agent_work SET data = data - 'body' WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", madops_base::params![&place.sub_account_id, &place.account_id, work.string("id")]).await?;
    Ok(turn_answer(error.is_none(), error, Some(call_id)))
}

async fn hand_off(ctx: &Ctx, runtime: Runtime, task: &str) -> Result<Value, Error> {
    let ai = crate::state::ai_of(ctx)?;
    let servers = ai.servers().await?;
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(contact_id) = ctx.tenant.talking_to.clone() else { return Err(ToolError::new(ErrorCode::Forbidden, "Only a Live AI agent talking to a Contact takes a task.").into()) };
    let agent_id = ctx.tenant.principal.id.clone();
    let key = ctx.operation_id.as_deref().map_or_else(|| ctx.activity.entry_id(), |id| operation_token(&ctx.tenant, id));
    let failed = |reason: String, tool_calls: Vec<Value>, cost: Option<Value>| kept(ctx, json!({ "outcome": "failed", "answer": null, "reason": reason, "toolCalls": tool_calls, "cost": cost, "conversationId": null, "logEntryId": null }));
    let Some(live) = live_definition(db, &place, &agent_id).await? else {
        return Ok(failed("The Live AI agent this step hands its task to is gone. Pick another and publish the workflow again.".into(), Vec::new(), None));
    };
    if live.version.is_none() {
        return Ok(failed(format!("{} is not live, so it cannot take the task. Publish it first.", live.name), Vec::new(), None));
    }
    let agent = load_agent(db, &place, &agent_id, crate::gateway::DEFAULT_TEXT_MODEL, false, false).await?;
    let def = live.def.clone();
    let off = one(db, "SELECT off FROM ai_agent_contacts_off WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3", madops_base::params![&place.sub_account_id, &place.account_id, &contact_id]).await?;
    if off.is_some_and(|o| o.bool("off") == Some(true)) {
        return Ok(failed(format!("AI replies are off for this Contact, so {} did not take the task.", live.name), Vec::new(), None));
    }
    let accounts: Vec<Value> = match ctx.tools().call("channel-accounts.list", json!({})).await? {
        CallResult::Ok { data, .. } => data["channelAccounts"].as_array().into_iter().flatten().filter(|a| a["id"].as_str().is_some_and(|id| agent.channel_account_ids.iter().any(|m| m == id))).cloned().collect(),
        CallResult::Err(_) => Vec::new(),
    };
    let from = WRITES_BY.iter().find_map(|channel| accounts.iter().find(|a| a["channel"] == *channel).cloned());
    let Some(from) = from else {
        return Ok(failed(format!("{} answers on no SMS, WhatsApp or email Channel account, so it has nowhere to write to the Contact from. Put it on one first.", live.name), Vec::new(), None));
    };
    let contact = contact_for(ctx, &contact_id, &def, true).await?;
    if contact.visitor_data {
        return Ok(failed("The Contact details used by this Live AI agent contain website visitor data. Use an agent step with tools so a person can approve writes.".into(), Vec::new(), None));
    }
    let prompt = filled_prompt(ctx, &def, Some(&contact.prompt)).await?;
    let from_channel = from["channel"].as_str().unwrap_or_default().to_owned();
    let channel = channel_words(&from_channel);
    let clock = agent_clock(ctx, &def).await?;
    let profile = business_profile(ctx).await?;
    let messages = vec![
        ModelMessage::new("system", system_prompt(SystemPrompt { name: &live.name, def: &def, prompt: &prompt, contact: &contact.prompt, channel: &channel, live_chat: false, follow_up: false, unverified: None, clock: Some(&clock), profile: &profile })),
        ModelMessage::new(
            "user",
            format!(
                "The business's workflow hands you this task about this customer:\n{task}\n\nDo it with your tools. Then write the message the customer gets from you by {channel} about it: short, friendly, and inviting a reply.{}",
                if from_channel == "email" { EMAIL_SUBJECT_ASK } else { "" }
            ),
        ),
    ];
    let fallback_subject = if from_channel == "email" { format!("{} from {}", live.name, business_name(ctx).await?) } else { String::new() };
    let connected = connector_specs(db, ctx, &agent.id, &servers).await?;
    let connectors: Vec<String> = connected.iter().map(|c| c.name.clone()).collect();
    let calls = Arc::new(AgentCalls::new(runtime.clone(), ctx.tenant.clone(), &key));
    let mut tools = offered_tools(runtime.registry(), &def, false);
    tools.extend(connected);
    let mut turn = TurnContext {
        agent_id: agent.id.clone(),
        agent_name: live.name.clone(),
        definition: def.clone(),
        contact_id: contact_id.clone(),
        conversation_id: None,
        time_zone: contact.prompt.time_zone.clone(),
        live_chat: false,
        unverified: None,
        tool_of: None,
        messages,
        files: Vec::new(),
        tools,
        connectors: connectors.clone(),
        max_calls: TURN_CALLS,
        now: Some(ctx.now()),
        booked: None,
    };
    let (name, agent_key, greeting, to_contact, from_id) = (live.name.clone(), agent.id.clone(), def["greeting"].as_str().filter(|g| !g.is_empty()).map(str::to_owned), contact_id.clone(), from["id"].as_str().unwrap_or_default().to_owned());
    let turn_key = format!("task:{key}");
    let done = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let ports = AgentPorts { asker: Asker::Calls(calls.clone()), runner: Runner::Agent { calls: calls.clone() }, agent_id: agent_key, name, turn_id: turn_key, max_calls: TURN_CALLS, connectors, dry_run: false };
                    let result = run_turn(&mut turn, &ports).await?;
                    let text = result.text.as_deref().map(js_trim).unwrap_or("").to_owned();
                    let (subject, text) = if from_channel == "email" { split_subject(&text) } else { (None, text) };
                    if text.is_empty() {
                        return Ok(json!({ "result": turn_value(&result), "text": text, "sent": null }));
                    }
                    let body = for_channel(&greeting.map_or_else(|| text.clone(), |g| format!("{g}\n\n{text}")), &from_channel);
                    let mut sent = calls.run("conversations.send", json!({ "contactId": to_contact, "channelAccountId": from_id, "body": body }), Some(calls.op(&[json!("message"), json!(body)]))).await;
                    if wants_subject(&sent) {
                        let subject = subject.unwrap_or(fallback_subject);
                        sent = calls.run("conversations.send", json!({ "contactId": to_contact, "channelAccountId": from_id, "body": body, "subject": subject }), Some(calls.op(&[json!("message"), json!(body), json!(subject)]))).await;
                    }
                    Ok(json!({ "result": turn_value(&result), "text": text, "sent": result_value(&sent) }))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    let result = turn_of(&done["result"]);
    let text = done["text"].as_str().unwrap_or_default().to_owned();
    if done["sent"].is_null() {
        return Ok(failed(format!("{} wrote nothing to send the Contact.", live.name), result.tool_calls, result.cost));
    }
    let message = match result_of(&done["sent"]) {
        Ok(m) => m,
        Err(error) => return Ok(failed(format!("{}'s message to the Contact was refused: {}", live.name, error.message), result.tool_calls, result.cost)),
    };
    let status = message["status"].as_str().unwrap_or_default();
    if status == "blocked" || status == "failed" {
        let reason = message["statusDetail"].as_str().map(str::to_owned).unwrap_or_else(|| format!("{}'s message to the Contact was {status}.", live.name));
        return Ok(failed(reason, result.tool_calls, result.cost));
    }
    let conversation_id = message["conversationId"].as_str().unwrap_or_default().to_owned();
    let log_entry_id = take_thread(
        ctx,
        TakeThread {
            agent_id: &agent.id,
            version: live.version,
            def: &def,
            contact_id: &contact_id,
            channel_account_id: from["id"].as_str().unwrap_or_default(),
            conversation_id: &conversation_id,
            text: &text,
            tool_calls: result.tool_calls.clone(),
            knowledge: result.knowledge.clone(),
            cost: result.cost.clone(),
            now: ctx.now(),
        },
    )
    .await?;
    Ok(json!({ "outcome": "done", "answer": text, "reason": null, "toolCalls": result.tool_calls, "cost": result.cost, "conversationId": conversation_id, "logEntryId": log_entry_id }))
}

async fn rest_turn(ctx: &Ctx, calls: Arc<AgentCalls>, agent_id: &str, name: &str, thread: &ThreadRow, entries: &[Value], work_id: &str) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let Some(log_id) = thread.log_id.clone() else { return Ok(kept(ctx, turn_answer(false, Some("Nothing to summarise.".into()), None))) };
    let lines = transcript_of(entries);
    let messages = vec![
        ModelMessage::new("system", "Summarise this conversation between a business and its customer in two sentences: what the customer wanted and what was done."),
        ModelMessage::new("user", lines.iter().map(|l| format!("{}: {}", l.from, l.text)).collect::<Vec<_>>().join("\n")),
    ];
    let (agent, name, turn_id) = (agent_id.to_owned(), name.to_owned(), format!("{work_id}:summary"));
    let answer = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let ports = AgentPorts { asker: Asker::Calls(calls.clone()), runner: Runner::Agent { calls }, agent_id: agent, name, turn_id, max_calls: 1, connectors: Vec::new(), dry_run: false };
                    let (reply, cost) = ports.model(&messages, &[], &[]).await?;
                    Ok(json!({ "reply": reply.0, "cost": cost }))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    let reply = ModelReply(answer["reply"].clone());
    let summary = match reply.text().map(js_trim).filter(|t| reply.kind() == "text" && !t.is_empty()) {
        Some(t) => t.to_owned(),
        None => "A conversation with the customer.".to_owned(),
    };
    append_entry(db_of(ctx)?, &place, &log_id, Append { summary: Some(summary), cost: answer.get("cost").cloned().filter(|c| !c.is_null()), rested_at: Some(ctx.now()), ended: true, ..Append::default() }).await?;
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.summarised", obj(json!({ "agentId": agent_id, "conversationId": thread.conversation_id, "logEntryId": log_id }))));
    Ok(turn_answer(false, None, Some(log_id)))
}

fn live_ai_agents_test_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let item = if input["mode"] == "voice" { (VOICE_ITEM, VOICE_BLOCK_MINUTES as f64) } else { (madops_base::pricing::NEON_ITEM, 1.0) };
    estimate_at(price, &[item], reply_estimate())
}

fn live_ai_agents_inbound_input() -> Schema {
    event_job_input()
}

fn live_ai_agents_inbound_output() -> Schema {
    z::object([("queued", z::boolean())])
}

fn live_ai_agents_inbound_tool() -> Tool {
    Tool {
        name: "live-ai-agents.inbound",
        title: "Hand a message to the AI agent that answers it",
        description: "For the platform's event relay only: a message a Contact wrote to a Channel account a published AI agent answers (or in a conversation handed to one) waits as that agent's next turn.",
        input: live_ai_agents_inbound_input(),
        output: live_ai_agents_inbound_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_threads", "ai_agent_work", "ai_agent_texts"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "conversations.message.received", "recordKind": "contact", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }),
        ],
        platform_calls: vec!["conversations.list", "conversations.messages.get", "channel-accounts.list", "channel-accounts.get"],
        on_events: vec!["conversations.message.received"],
        handler: handler(live_ai_agents_inbound),
        ..Tool::default()
    }
}

fn live_ai_agents_channel_health_input() -> Schema {
    event_job_input()
}

fn live_ai_agents_channel_health_output() -> Schema {
    z::object([("agents", z::int())])
}

fn live_ai_agents_channel_health_tool() -> Tool {
    Tool {
        name: "live-ai-agents.channel-health",
        title: "Say when an AI agent cannot answer on a Channel account",
        description: "For the platform's event relay only: when a Channel account an AI agent answers is disconnected, Needs attention says which agent cannot reply there and offers to reconnect it (to Users who may); once it is connected again the item goes.",
        input: live_ai_agents_channel_health_input(),
        output: live_ai_agents_channel_health_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agents"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "channel-accounts.disconnected", "recordKind": "channel-account", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }),
        ],
        platform_calls: vec!["channel-accounts.get"],
        on_events: vec!["channel-accounts.disconnected", "channel-accounts.reconnected"],
        handler: handler(live_ai_agents_channel_health),
        ..Tool::default()
    }
}

fn live_ai_agents_channel_merged_tool() -> Tool {
    Tool {
        name: "live-ai-agents.channel-merged",
        title: "Keep an AI agent on a Channel account whose copies became one",
        description: "For the platform's event relay only: when copies of one Channel account are merged into the one that stays, an AI agent that answered on a copy answers on the one that stays, unless another agent already does, and its open conversations and work follow.",
        input: event_job_input(),
        output: z::object([("agents", z::int())]),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agents", "ai_agent_threads", "ai_agent_work"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The copies are one account now; the agent follows the one that stays."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "channel-accounts.merged", "recordKind": "channel-account", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        platform_calls: vec!["channel-accounts.get"],
        on_events: vec!["channel-accounts.merged"],
        handler: handler(live_ai_agents_channel_merged),
        ..Tool::default()
    }
}

fn live_ai_agents_follow_ups_due_input() -> Schema {
    engine::due_event()
}

fn live_ai_agents_follow_ups_due_output() -> Schema {
    z::object([("queued", z::boolean())])
}

fn live_ai_agents_follow_ups_due_tool() -> Tool {
    Tool {
        name: "live-ai-agents.follow-ups.due",
        title: "Queue a conversation's follow-up",
        description: "For the platform's timers only: a conversation's follow-up, after the silence its agent waits waits as the agent's next turn.",
        input: live_ai_agents_follow_ups_due_input(),
        output: live_ai_agents_follow_ups_due_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_work"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "live-ai-agents.follow-up", "recordKind": "conversation", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "data": { "conversationId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }, "activityId": null, "occurredAt": "2027-01-04T09:00:00.000Z" }),
        ],
        handler: handler(live_ai_agents_follow_ups_due),
        ..Tool::default()
    }
}

fn live_ai_agents_rest_due_input() -> Schema {
    engine::due_event()
}

fn live_ai_agents_rest_due_output() -> Schema {
    z::object([("queued", z::boolean())])
}

fn live_ai_agents_rest_due_tool() -> Tool {
    Tool {
        name: "live-ai-agents.rest.due",
        title: "Queue a quiet conversation's summary",
        description: "For the platform's timers only: a conversation's summary, once it has rested waits as the agent's next turn.",
        input: live_ai_agents_rest_due_input(),
        output: live_ai_agents_rest_due_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_work"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "live-ai-agents.rest", "recordKind": "conversation", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "data": { "conversationId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }, "activityId": null, "occurredAt": "2027-01-04T09:00:00.000Z" }),
        ],
        handler: handler(live_ai_agents_rest_due),
        ..Tool::default()
    }
}

fn live_ai_agents_contacts_erased_input() -> Schema {
    event_job_input()
}

fn live_ai_agents_contacts_erased_output() -> Schema {
    z::object([("blanked", z::int())])
}

fn live_ai_agents_contacts_erased_tool() -> Tool {
    Tool {
        name: "live-ai-agents.contacts.erased",
        title: "Blank an erased Contact's conversations in agents' logs",
        description: "For the platform's event relay only: once a Contact is erased, their transcripts, recordings and summaries in every AI agent's log are blank, and so are the number and words of the agents' texts to them (one held is never sent); what each cost stays.",
        input: live_ai_agents_contacts_erased_input(),
        output: live_ai_agents_contacts_erased_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_log", "ai_agent_texts"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "contacts.erased", "recordKind": "contact", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        platform_calls: vec!["contacts.erasures.get"],
        on_events: vec!["contacts.erased"],
        handler: handler(live_ai_agents_contacts_erased),
        ..Tool::default()
    }
}

fn live_ai_agents_turns_run_input() -> Schema {
    z::object([("workId", z::uuid())])
}

fn live_ai_agents_turns_run_output() -> Schema {
    z::object([("replied", z::boolean()), ("reason", z::string().nullable()), ("logEntryId", z::uuid().nullable())])
}

fn live_ai_agents_turns_run_tool() -> Tool {
    Tool {
        name: "live-ai-agents.turns.run",
        title: "Run a Live AI agent turn",
        description: "For the agent runner only, as the Live AI agent itself: answers the Contact's message (or writes the follow-up or summary that came due) in the conversation it answers, from its live version, through the tools its author picked.",
        input: live_ai_agents_turns_run_input(),
        output: live_ai_agents_turns_run_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_threads", "ai_agent_log", "ai_agent_gaps", "ai_agent_work"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![json!({ "workId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec![
            "conversations.messages.list",
            "conversations.get",
            "contacts.get",
            "calendars.get",
            "custom-objects.get",
            "records.links.list",
            "custom-objects.records.get",
            "custom-values.list",
            "settings.business-hours.get",
            "records.files.content",
            "channel-accounts.get",
        ],
        handler: handler(live_ai_agents_turns_run),
        ..Tool::default()
    }
}

fn live_ai_agents_test_input() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("contactId", z::uuid()),
        ("mode", z::enumeration(&["chat", "voice"]).default(json!("chat"))),
        ("direction", z::enumeration(&["inbound", "outbound"]).default(json!("inbound"))),
        ("onPhone", z::boolean().optional()),
        ("message", z::string().max(4000).optional()),
        ("sessionId", z::uuid().optional()),
    ])
}

fn live_ai_agents_test_output() -> Schema {
    z::object([
        ("sessionId", z::uuid()),
        ("mode", z::enumeration(&["chat", "voice"])),
        ("replies", z::array(z::string())),
        (
            "toolCalls",
            z::array(z::object([
                ("tool", z::string()),
                ("input", z::unknown()),
                ("outcome", z::enumeration(&["done", "refused", "would-run"])),
                ("result", z::unknown()),
                ("error", z::object([("code", z::string()), ("message", z::string())]).nullable()),
            ])),
        ),
        ("knowledge", crate::schemas::knowledge()),
        ("room", z::object([("name", z::string()), ("token", z::string()), ("url", z::string().optional())]).nullable()),
        ("logEntryId", z::uuid()),
    ])
}

fn live_ai_agents_test_tool() -> Tool {
    Tool {
        name: "live-ai-agents.test",
        title: "Test an AI agent",
        description: "The test console: runs the agent's draft as if the chosen Contact wrote (or, with voice on, called in, or was called by the agent: direction outbound, run as a placed call is; with onPhone the draft rings the Contact's own phone instead of the browser), and shows each reply, the knowledge it used and every tool call. Changes and sends are shown as what it would do and never made. Charged like any AI use, and kept in the agent's log marked as a test. Pass the sessionId to go on.",
        input: live_ai_agents_test_input(),
        output: live_ai_agents_test_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        spends: Some(Spends { estimate: Arc::new(live_ai_agents_test_estimate), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "contactId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "message": "Can I get a quote?" })],
        not_shown_once: vec!["room.token"],
        includes: vec![
            "ai.gateway.call",
            "contacts.get",
            "calendars.get",
            "custom-objects.get",
            "records.links.list",
            "custom-objects.records.get",
            "custom-values.list",
            "knowledge-bases.search",
            "calendars.slots.list",
            "calendars.bookings.list",
            "calls.start",
        ],
        calls: Some(Calls::Only(vec!["ai.gateway.call", "knowledge-bases.search", "connectors.call"])),
        handler: handler(live_ai_agents_test),
        ..Tool::default()
    }
}

fn live_ai_agents_tasks_run_input() -> Schema {
    z::object([("task", z::string().trim().min(1).max(20000))])
}

fn live_ai_agents_tasks_run_output() -> Schema {
    z::object([
        ("outcome", z::enumeration(&["done", "failed"])),
        ("answer", z::string().nullable()),
        ("reason", z::string().nullable()),
        (
            "toolCalls",
            z::array(z::object([
                ("tool", z::string()),
                ("input", z::unknown()),
                ("outcome", z::enumeration(&["done", "refused", "would-run"])),
                ("result", z::unknown()),
                ("error", z::object([("code", z::string()), ("message", z::string())]).nullable()),
            ])),
        ),
        ("cost", z::object([("amountMicros", z::int()), ("currency", z::string())]).nullable()),
        ("conversationId", z::uuid().nullable()),
        ("logEntryId", z::uuid().nullable()),
    ])
}

fn live_ai_agents_tasks_run_tool() -> Tool {
    Tool {
        name: "live-ai-agents.tasks.run",
        title: "Take a task a workflow hands a Live AI agent",
        description: "For a workflow's agent step only, as the Live AI agent itself talking to the step's Contact: works on the task with the tools its author picked, then writes the Contact about it from its Channel account (SMS first), and answers each tool call, what it wrote and what it cost. That conversation is the agent's to answer from then on.",
        input: live_ai_agents_tasks_run_input(),
        output: live_ai_agents_tasks_run_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_threads", "ai_agent_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What the agent sent cannot be taken back; what its tools changed is in their own entries."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![json!({ "task": "Ada asked for a call back: book her one." })],
        includes: vec!["contacts.get", "calendars.get", "custom-objects.get", "records.links.list", "custom-objects.records.get", "custom-values.list", "channel-accounts.list"],
        handler: handler(live_ai_agents_tasks_run),
        ..Tool::default()
    }
}

fn live_ai_agents_feature_off_input() -> Schema {
    event_job_input()
}

fn live_ai_agents_feature_off_output() -> Schema {
    z::object([("stopped", z::int())])
}

fn live_ai_agents_feature_off_tool() -> Tool {
    Tool {
        name: "live-ai-agents.feature-off",
        title: "Stop AI agents switched off",
        description: "For the platform's event relay only: once AI agents are switched off in a Sub-account (by it or its Account), each of its live agents hands the conversations it answers to a person and stops (unpublished), staying stopped once they are on again until someone publishes it.",
        input: live_ai_agents_feature_off_input(),
        output: live_ai_agents_feature_off_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agents", "ai_agent_threads", "ai_agent_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A person publishes the agent again to start it."),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "clients.ai-features.switched", "recordKind": null, "recordId": null })],
        on_events: vec!["clients.ai-features.switched"],
        handler: handler(live_ai_agents_feature_off),
        ..Tool::default()
    }
}

pub fn runtime_tools() -> Vec<Tool> {
    vec![
        live_ai_agents_inbound_tool(),
        live_ai_agents_channel_health_tool(),
        live_ai_agents_channel_merged_tool(),
        live_ai_agents_follow_ups_due_tool(),
        live_ai_agents_rest_due_tool(),
        live_ai_agents_contacts_erased_tool(),
        live_ai_agents_turns_run_tool(),
        live_ai_agents_test_tool(),
        live_ai_agents_tasks_run_tool(),
        live_ai_agents_feature_off_tool(),
    ]
}
