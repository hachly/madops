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
use madops_base::tool::{ActionClass, Calls, CopyRule, CostEstimate, GuidePrice, Permission, RoleAction, Spends, Tool, ToolScope, UndoRule, handler, WhenPaused};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;
use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, CallResult, Caller, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Param, Row, TxOptions};
use madops_base::error::{ErrorCode, ToolError};
use madops_base::front::pdf::pdf_pages;
use madops_base::ids::{new_id, uuidv7_time};
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::OWN_FOR_MS;
use madops_base::record::access::beyond_a_test;
use madops_base::record::country::place_language;
use madops_base::record::{Place, changed, chat_made, confirmed_addresses, db_of, invalid, not_found, one, place_of, rows};
use madops_base::record::visitor_fields::{visitor_fields_of, visitor_merge_field};
use madops_base::runtime::{CallOptions, Runtime};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::seams::copying::stable_id;
use madops_base::seams::declared::platform::BusinessHoursOf;
use madops_base::seams::engine::{DueEntry, ScheduledEventInput, cancel_events, due_events, schedule_event, take_due};
use madops_base::shared::ai::AI_FEATURES_SWITCHED;
use madops_base::shared::open_hours::WeeklyHours;
use madops_base::shared::js::number;
use madops_base::shared::phone::normalise_phone;
use madops_base::shared::words::words;
use madops_base::tenant::{CHAT_WORK, Principal, TenantContext, Work};
use madops_base::tool::{Surface, estimate_at};
use base64::Engine;
use serde_json::Map;
use sha2::{Digest, Sha256};
use crate::adapters::{is_audio, reads};
use crate::agents::answers::{BACK_AFTER_MINUTES, Left, MODEL_AWAY, NOT_ANSWERED, Stop, Waiting, answers_now, answers_since, asked_of, by_person, conversation_asked, from_customer, last_inbound, last_person_at, leave, person_since, settle_left, someone_else, stop_of, taken_for_good, tell_people, thread_with, unanswered_in, user_name, waiting_of};
use crate::agents::actions::{LiveDefinition, forget_texts, live_definition, mark_replied, proven_by_code};
use crate::agents::definition::{CODE_CHECK, HAND_OFF, OPPORTUNITY, OPPORTUNITY_UPDATE, STOP_WRITING, hands_off, is_open, is_record_field, record_field, silence_ms, stops_writing};
use crate::agents::language::language_of;
use crate::agents::log::{Append, CALL_TRANSCRIPT, NewEntry, append_entry, call_did, note_on_entry, open_entry};
use crate::agents::prompt::{AgentClock, PromptContact, SystemPrompt, TranscriptLine, OWN_TOOL, agent_clock, bookable, business_profile, everyone_on, filled_prompt, month_name, offered_tools, system_prompt, transcript_messages, visits_known, wall_parts, weekday_name, VISITS_UNREAD};
use crate::agents::sender::{TASK_FROM_CHAT, own_address_only, proven, sender_thread, signed_in_member, unverified_sender};
use crate::agents::store::{Agent, answering, ids_of, load_agent, save_agent};
use crate::agents::tools::THREAD_KIND;
use crate::agents::turn::{Failure, TurnContext, TurnPorts, TurnResult, fields_given, for_channel, run_turn, sum_cost, unproven, wishes};
use crate::files::read_as;
use crate::gateway::{NO_ANSWER, VOICE_BLOCK_MINUTES, VOICE_ITEM};
use crate::items::{ai_place_of, delete_sealed, list_items};
use crate::ports::{ModelFile, ModelMessage, ModelReply, ModelToolSpec};
use crate::refusals::{js_slice, refusal_for_model};
use crate::shapes::{js_trim, reply_estimate};
use crate::tools::assistant::erased_here;
use crate::tools::connectors::{CONNECTOR_CALL, connected_specs};
use crate::tools::conversation::{entries_of, words_of};
use crate::knowledge::reading::{self, Known, WHOLE};
use crate::tools::gateway::GATEWAY_TOOL;
use crate::voice::parts::wanted_item;
use crate::voice::tools::{TestCall, voice_test_call};

pub const TURN_CALLS: i64 = 25;
pub const HELD_CALLS: i64 = 6;
pub(crate) const ENTRIES_READ: usize = 2_000;
const REST_MS: i64 = 30 * 60_000;
const SAID_TOGETHER_MS: i64 = 2 * 60_000;
const NOBODY_ANSWERED_MS: i64 = BACK_AFTER_MINUTES * 60_000;
const TRY_AGAIN_MS: i64 = 2 * 60_000;
const MOST_FILES: usize = 10;
const MOST_FILE_BYTES: f64 = 20.0 * 1024.0 * 1024.0;
const MOST_PDF_PAGES: usize = 20;
pub const TURN_TOOL: &str = "live-ai-agents.turns.run";
pub const TASK_TOOL: &str = "live-ai-agents.tasks.run";
const FOLLOW_UP_TOOL: &str = "live-ai-agents.follow-ups.due";
const MADE_BY: [&str; 5] = ["calendars.bookings.create", "calendars.waitlist.join", "contacts.update", "records.tags.remove", OPPORTUNITY_UPDATE];
const MOST_LINES: usize = 40;
const WAITING_TOOL: &str = "live-ai-agents.waiting.tell";
const REST_TOOL: &str = "live-ai-agents.rest.due";
const LAST_WORDS_MS: i64 = 30_000;
const TRANSCRIPT_READY: &str = "calls.transcript-ready";
const BACK_TOOL: &str = "live-ai-agents.back.due";
pub const LOST_TOOL: &str = "live-ai-agents.work.lost";
pub(crate) const SWITCHED_ON: &str = "live-ai-agents.switched-on";
const LINKED_RECORDS_SHOWN: usize = 20;
const WRITES_BY: [&str; 3] = ["sms", "whatsapp", "email"];

fn follow_up_key(conversation_id: &str) -> String {
    format!("ai-follow-up:{conversation_id}")
}

fn waiting_key(conversation_id: &str) -> String {
    format!("live-ai-agents.waiting:{conversation_id}")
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

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn email_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "subject": { "type": "string", "description": "The email's subject line." },
            "message": { "type": "string", "description": "The email's text." },
        },
        "required": ["subject", "message"],
    })
}

fn wants_subject(result: &CallResult) -> bool {
    matches!(result, CallResult::Err(error) if error.code == ErrorCode::InvalidInput && error.fields.as_ref().is_some_and(|fields| fields.iter().any(|f| f.path == "subject")))
}

pub(crate) async fn business_name(ctx: &Ctx) -> Result<String, Error> {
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

pub(crate) async fn widget_rules(ctx: &Ctx, channel_account_id: Option<&str>) -> Result<Option<Value>, Error> {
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
pub(crate) struct ThreadRow {
    pub(crate) conversation_id: String,
    pub(crate) contact_id: String,
    pub(crate) channel_account_id: Option<String>,
    pub(crate) agent_id: Option<String>,
    pub(crate) handed_to: Option<String>,
    pub(crate) state: String,
    pub(crate) log_id: Option<String>,
    pub(crate) last_agent_at: Option<i64>,
    pub(crate) handed_back_at: Option<i64>,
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

pub(crate) async fn thread_of(db: &Db, place: &Place, conversation_id: &str) -> Result<Option<ThreadRow>, Error> {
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

pub(crate) fn call_summary_id(log_id: &str) -> String {
    stable_id(&["call-summary", log_id])
}

pub async fn queue_call_summary(db: &Db, place: &Place, log_id: &str, agent_id: &str, contact_id: Option<&str>, said: Option<&[Value]>, at: i64) -> Result<(), Error> {
    let mut data = json!({ "logId": log_id });
    if let Some(said) = said {
        data["said"] = json!(said);
    }
    db.query(
        "INSERT INTO ai_agent_work (sub_account_id, account_id, id, kind, contact_id, agent_id, data, due_at)
     VALUES ($1, $2, $3, 'rest', $4, $5, $6, to_timestamp($7 / 1000.0)) ON CONFLICT DO NOTHING",
        madops_base::params![&place.sub_account_id, &place.account_id, call_summary_id(log_id), contact_id, agent_id, stringify(&data), at.to_string()],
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

pub(crate) async fn queue_work(db: &Db, place: &Place, id: &str, kind: &str, conversation_id: &str, contact_id: &str, message_id: Option<&str>, at: i64) -> Result<bool, Error> {
    let inserted = db.execute(
        "INSERT INTO ai_agent_work (sub_account_id, account_id, id, kind, conversation_id, contact_id, message_id, due_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, to_timestamp($8 / 1000.0)) ON CONFLICT DO NOTHING",
        madops_base::params![&place.sub_account_id, &place.account_id, id, kind, conversation_id, contact_id, message_id, at.to_string()],
    )
    .await?;
    Ok(inserted > 0)
}

pub(crate) fn by_agent(message: &Value) -> bool {
    message["writtenByAi"] == true && matches!(message["author"]["kind"].as_str(), Some("live-ai-agent" | "workflow-ai-step"))
}

struct Line {
    id: String,
    said: TranscriptLine,
    sent: Vec<Value>,
    files: Vec<ModelFile>,
}

fn transcript_of(entries: &[Value]) -> Vec<Line> {
    let line = |id: &str, from: &str, text: String, at: &str, sent: Vec<Value>| Line { id: id.to_owned(), said: TranscriptLine { from: from.to_owned(), text, at: at.to_owned() }, sent, files: Vec::new() };
    let mut lines: Vec<Line> = entries
        .iter()
        .filter(|m| m["kind"] == "message")
        .map(|m| {
            let inbound = m["direction"] == "inbound";
            line(
                m["id"].as_str().unwrap_or_default(),
                if inbound { "contact" } else if crate::agents::answers::sent_by_person(m) { "user" } else { "agent" },
                words_of(m),
                m["at"].as_str().unwrap_or_default(),
                if inbound { m["attachments"].as_array().cloned().unwrap_or_default() } else { Vec::new() },
            )
        })
        .filter(|l| !js_trim(&l.said.text).is_empty() || !l.sent.is_empty())
        .collect();
    let left_out = lines.len().saturating_sub(MOST_LINES);
    if left_out > 0 {
        lines.drain(..left_out);
        lines.insert(0, line("", "contact", format!("[{left_out} earlier messages are left out here]"), "", Vec::new()));
    }
    lines
}

fn file_name(sent: &Value) -> &str {
    sent["fileName"].as_str().unwrap_or("a file")
}

fn in_words(line: &Line) -> String {
    let words = Some(line.said.text.clone()).filter(|t| !js_trim(t).is_empty());
    words.into_iter().chain(line.sent.iter().map(|f| format!("[{}]", file_name(f)))).collect::<Vec<_>>().join("\n")
}

async fn sent_file(ctx: &Ctx, sent: &Value, runs_on: &(String, String), left: f64) -> Result<Option<ModelFile>, Error> {
    let Some(mime) = read_as(file_name(sent), sent["contentType"].as_str().unwrap_or_default()) else { return Ok(None) };
    let size = sent["sizeBytes"].as_f64().unwrap_or(f64::INFINITY);
    let Some(file_id) = sent["fileId"].as_str().filter(|_| sent["blocked"] != true && size <= left && (is_audio(&mime) || reads(&runs_on.0, &runs_on.1, &mime, size))) else { return Ok(None) };
    let CallResult::Ok { data, .. } = ctx.tools().call("records.files.content", json!({ "fileId": file_id })).await? else { return Ok(None) };
    let content_base64 = data["contentBase64"].as_str().unwrap_or_default().to_owned();
    if mime == "application/pdf" {
        let bytes = base64::engine::general_purpose::STANDARD.decode(&content_base64).unwrap_or_default();
        if pdf_pages(&bytes).is_none_or(|pages| pages > MOST_PDF_PAGES) {
            return Ok(None);
        }
    }
    Ok(Some(ModelFile { name: Some(file_name(sent).to_owned()), content_type: mime, content_base64 }))
}

async fn with_files(ctx: &Ctx, lines: &mut [Line], runs_on: &(String, String)) -> Result<Vec<(usize, ModelFile)>, Error> {
    let (mut room, mut left) = (MOST_FILES, MOST_FILE_BYTES);
    let mut unheard: Vec<(usize, ModelFile)> = Vec::new();
    for (i, line) in lines.iter_mut().enumerate().rev() {
        let mut said: Vec<String> = Some(line.said.text.clone()).filter(|t| !js_trim(t).is_empty()).into_iter().collect();
        for sent in &line.sent {
            let Some(file) = (if room > 0 { sent_file(ctx, sent, runs_on, left).await? } else { None }) else {
                said.push(format!("[Sent a file you cannot open: {}]", file_name(sent)));
                continue;
            };
            let size = sent["sizeBytes"].as_f64().unwrap_or(0.0);
            room -= 1;
            left -= size;
            if reads(&runs_on.0, &runs_on.1, &file.content_type, size) {
                line.files.push(file);
            } else {
                unheard.push((i, file));
            }
        }
        line.said.text = said.join("\n");
    }
    Ok(unheard)
}

async fn written_out(calls: &AgentCalls, note: &ModelFile) -> Result<String, Error> {
    let ask = json!({ "feature": "live-agents", "kind": "transcribe", "messages": [{ "role": "user", "content": "Transcribe this." }], "files": [note], "cacheSource": "voice-note" });
    Ok(match calls.model(ask).await {
        CallResult::Ok { data, .. } => format!("[Voice note] {}", js_trim(data["reply"]["text"].as_str().unwrap_or_default())),
        CallResult::Err(error) if error.code == ErrorCode::InvalidInput => format!("[Sent a file you cannot open: {}]", note.name.as_deref().unwrap_or("a voice note")),
        CallResult::Err(error) => return Err(error.into()),
    })
}

fn said_at(at: i64, zone: &str) -> String {
    let p = wall_parts(at, zone);
    format!("{}, {} {} {} at {:02}:{:02}", weekday_name(p.weekday), p.day, month_name(p.month), p.year, p.hour, p.minute)
}

fn greeting_of(def: &Value, first: bool) -> Option<String> {
    def["greeting"].as_str().filter(|g| first && !g.is_empty()).map(str::to_owned)
}

async fn never_talked(ctx: &Ctx, contact_id: &str, besides: Option<&str>) -> Result<bool, Error> {
    let threads = data_of(ctx.tools().call("conversations.list", json!({ "filter": { "contactId": contact_id }, "limit": 20 })).await?)?;
    Ok(!threads["conversations"].as_array().into_iter().flatten().any(|c| c["lastMessage"].is_object() && c["id"].as_str() != besides))
}

fn greeting_fact(greeting: Option<&str>) -> String {
    greeting.map(|g| format!("\nIn the same text, above your message, the customer reads the business's greeting: {}. It is said already, so start with your answer.", stringify(&json!(g)))).unwrap_or_default()
}

async fn add_visits(ctx: &Ctx, def: &Value, contact_id: &str, fields: &mut Map<String, Value>) -> Option<&'static str> {
    match visits_known(ctx, def, contact_id).await {
        Ok(visits) => {
            fields.extend(visits.map(|v| ("classVisits".to_owned(), json!(v))));
            None
        }
        Err(_) => Some(VISITS_UNREAD),
    }
}

async fn waiting_fact(ctx: &Ctx, waiting: &Waiting, why: &str, clock: &AgentClock) -> Result<String, Error> {
    let why = js_trim(why);
    let who = match &waiting.user_id {
        Some(id) => user_name(ctx, id).await?,
        None => None,
    };
    let who = who.map_or_else(|| "A person from the team".to_owned(), |name| format!("{name} from the team"));
    let because = if why.is_empty() { String::new() } else { format!(" The reason given: {}.", stringify(&json!(why))) };
    let open = match business_hours(ctx).await?.map(|h| WeeklyHours::from_value(&h)) {
        None => String::new(),
        Some(hours) if hours.is_open(ctx.now()) => " The business is open now.".to_owned(),
        Some(hours) => hours.next_open(ctx.now()).map(|at| format!(" The business opens next on {}.", said_at(at, &clock.zone))).unwrap_or_default(),
    };
    Ok(format!("\n{who} was asked to take over on {}, and nobody has written yet.{because}{open}", said_at(waiting.at, &clock.zone)))
}

fn own_of(value: &Value, key: &str) -> Option<Value> {
    value.as_object().and_then(|o| o.get(key)).cloned()
}

async fn opportunities_known(ctx: &Ctx, contact_id: &str, keys: &[String]) -> Result<Vec<Value>, Error> {
    let on = json!({ "all": [{ "field": "linked.contact", "op": "is", "value": contact_id }, { "field": "status", "op": "is", "value": ["open", "won"] }] });
    let ask = json!({ "filter": on, "sort": [{ "field": "createdAt", "direction": "desc" }], "limit": LINKED_RECORDS_SHOWN, "count": false });
    let CallResult::Ok { data, .. } = ctx.tools().call("opportunities.list", ask).await? else { return Ok(Vec::new()) };
    let pipelines = if keys.iter().any(|key| key == "stageId") { ctx.tools().call("pipelines.list", json!({})).await?.into_result().unwrap_or_default() } else { Value::Null };
    let stage = |id: &Value| pipelines["pipelines"].as_array().into_iter().flatten().flat_map(|p| p["stages"].as_array().into_iter().flatten()).find(|s| s["id"] == *id).map(|s| s["name"].clone());
    let told = |deal: &Value, key: &String| match key.as_str() {
        "stageId" => stage(&deal["stageId"]).map(|name| ("stage".to_owned(), name)),
        "value" => reading::money(&deal["value"]).map(|value| (key.clone(), json!(value))),
        "name" | "expectedCloseDate" => own_of(deal, key).map(|value| (key.clone(), value)),
        _ => own_of(&deal["fields"], key).map(|value| (key.clone(), value)),
    };
    let shown = data["opportunities"].as_array().into_iter().flatten().map(|deal| keys.iter().filter_map(|key| told(deal, key)).filter(|(_, value)| !value.is_null()).collect::<Map<_, _>>());
    Ok(shown.filter(|fields| !fields.is_empty()).map(Value::Object).collect())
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
    let mut out = Map::new();
    if let Some(at) = wanted.iter().position(|(key, _)| key == OPPORTUNITY) {
        let shown = opportunities_known(ctx, contact_id, &wanted.remove(at).1).await?;
        if !shown.is_empty() {
            out.insert("opportunities".into(), Value::Array(shown));
        }
    }
    if wanted.is_empty() {
        return Ok(out);
    }
    let CallResult::Ok { data: links, .. } = ctx.tools().call("records.links.list", json!({ "recordId": contact_id })).await? else { return Ok(out) };
    let linked: Vec<Value> = links["links"].as_array().into_iter().flatten().map(|l| l["other"].clone()).collect();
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
    pub row: Value,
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
    let place = place_of(&ctx.tenant)?;
    let marked = if check_visitor_fields { visitor_fields_of(db_of(ctx)?, &place, &c).await? } else { Default::default() };
    let mut addresses = confirmed_addresses(db_of(ctx)?, &place, contact_id).await?;
    addresses.extend(c["handles"].as_array().into_iter().flatten().filter(|h| h["channel"] != "live-chat").filter_map(|h| h["value"].as_str()).map(str::to_owned));
    addresses.push(format!("member-{contact_id}"));
    let mut keys: Vec<String> = vec!["firstName".into(), "timeZone".into()];
    keys.extend(fields.keys().cloned());
    let visitor_data = keys.iter().any(|key| visitor_merge_field(&c, &marked, &format!("record.{key}")));
    for (k, v) in linked_record_fields(ctx, contact_id, def).await? {
        fields.insert(k, v);
    }
    let text = |k: &str| c.get(k).and_then(Value::as_str).map(str::to_owned);
    Ok(ContactFor { visitor_data, prompt: PromptContact { first_name: text("firstName"), time_zone: text("timeZone"), fields }, email: text("email"), phone: text("phone"), addresses, row: c })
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
        self.call_as(tool, input, operation_id, None).await
    }

    async fn call_as(&self, tool: &str, input: Value, operation_id: String, answering: Option<String>) -> CallResult {
        let tenant = TenantContext { answering, ..self.tenant.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() };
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

    async fn keep(&self, conversation_id: &str, work_id: &str, made: &Value) -> Result<(), Error> {
        let tenant = self.tenant.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let place = place_of(&tenant)?;
        let database = self.runtime.database().ok_or_else(|| Error::other("Missing database"))?;
        database.with_tenant(&tenant, &TxOptions::default(), |db| async move { keep_made(&db, &place, conversation_id, Some((work_id, made))).await }).await
    }

    async fn reply(&self, input: Value, answering: Option<String>, operation_id: String) -> CallResult {
        self.call_as("conversations.send", input, operation_id, answering).await
    }

    fn learned(&self, tool: &str, data: &Value) {
        if tool == CODE_CHECK && data["action"]["tool"] == CODE_CHECK {
            self.proven("chat-code");
        }
        let mut tenant = self.tenant.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(id) = data["contactId"].as_str().filter(|id| tool == "live-chat.details.save" && tenant.talking_to.as_deref() != Some(*id)) {
            (tenant.talking_to, tenant.contact_proven) = (Some(id.to_owned()), None);
        }
    }

    fn answers_chat(&self, message: &str) {
        self.tenant.lock().unwrap_or_else(std::sync::PoisonError::into_inner).work = Some(Work { kind: CHAT_WORK.to_owned(), id: message.to_owned() });
    }

    pub fn proven(&self, by: &str) {
        self.tenant.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contact_proven = Some(by.to_owned());
    }
}

pub fn agent_tenant(account_id: &str, sub_account_id: &str, agent_id: &str, permission_version: i64, contact_id: &str) -> TenantContext {
    let mut tenant = TenantContext::new(account_id, Some(sub_account_id.to_owned()), Principal::new(PrincipalKind::LiveAiAgent, agent_id), permission_version);
    tenant.talking_to = Some(contact_id.to_owned()).filter(|id| !id.is_empty());
    tenant
}

pub fn registry_call(tool: &str, input: Value, connectors: &[String]) -> (String, Value) {
    if connectors.iter().any(|c| c == tool) {
        return (CONNECTOR_CALL.to_owned(), json!({ "name": tool, "input": input }));
    }
    if tool.starts_with(OWN_TOOL) {
        let mut input = obj(input);
        input.remove("name");
        return ("workflows.tools.use".to_owned(), Value::Object(input));
    }
    if let Some(key) = tool.strip_prefix("text.") {
        let mut m = obj(input);
        m.insert("key".into(), json!(key));
        return ("live-ai-agents.text.send".to_owned(), Value::Object(m));
    }
    (tool.to_owned(), input)
}

fn model_request(feature: &str, messages: &[ModelMessage], tools: &[ModelToolSpec], agent_id: &str, name: &str, turn_id: &str, max_calls: i64) -> Value {
    let mut request = Map::new();
    request.insert("feature".into(), json!(feature));
    request.insert("messages".into(), serde_json::to_value(messages).unwrap_or(Value::Null));
    if !tools.is_empty() {
        request.insert("tools".into(), serde_json::to_value(tools).unwrap_or(Value::Null));
    }
    request.insert("agent".into(), json!({ "kind": "live-ai-agent", "id": agent_id, "name": name }));
    request.insert("turn".into(), json!({ "id": turn_id, "maxCalls": (max_calls + 1).min(HELD_CALLS) }));
    Value::Object(request)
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

fn obj_extend(request: &mut Value, more: &Map<String, Value>) {
    if let Value::Object(request) = request {
        request.extend(more.clone());
    }
}

fn choice_of(def: &Value) -> Map<String, Value> {
    ["model", "thinking"].into_iter().filter(|key| def[*key].is_string()).map(|key| (key.to_owned(), def[key].clone())).collect()
}

struct Keeping {
    conversation_id: String,
    phone: Option<String>,
    after: Option<String>,
    at: i64,
    earlier: Vec<Value>,
}

struct AgentPorts {
    asker: Asker,
    choice: Map<String, Value>,
    runner: Runner,
    agent_id: String,
    name: String,
    turn_id: String,
    max_calls: i64,
    connectors: Vec<String>,
    dry_run: bool,
    subject: Option<std::sync::Mutex<Option<String>>>,
    keeping: Option<Keeping>,
}

const STILL_OPEN: &str = "Before you write: list what this customer asked for or told the business that still waits for an answer, each in a few words. What a person or an automatic message of the business has answered is settled; so are a thank-you, a goodbye, and a yes that was confirmed.";

impl AgentPorts {
    fn written_subject(&self) -> Option<String> {
        self.subject.as_ref()?.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    }
}

#[async_trait]
impl TurnPorts for AgentPorts {
    async fn model(&self, messages: &[ModelMessage], tools: &[ModelToolSpec], _files: &[ModelFile]) -> Result<(ModelReply, Option<Value>), Error> {
        let mut request = model_request("live-agents", messages, tools, &self.agent_id, &self.name, &self.turn_id, self.max_calls);
        obj_extend(&mut request, &self.choice);
        let Some(subject) = &self.subject else { return model_answer(self.asker.ask(request).await?) };
        request["responseSchema"] = email_schema();
        let (mut reply, cost) = model_answer(self.asker.ask(request).await?)?;
        let email: Value = reply.text().and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
        if email["message"].is_string() {
            *subject.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = email["subject"].as_str().map(|s| js_slice(js_trim(s), 150)).filter(|s| !s.is_empty());
            reply.0["text"] = email["message"].clone();
        }
        Ok((reply, cost))
    }

    async fn run(&self, tool: &str, input: Value) -> Result<Result<Value, Failure>, Error> {
        let (name, mut input) = registry_call(tool, input, &self.connectors);
        let result = match &self.runner {
            Runner::Agent { calls } => {
                let once = (name == "payments.payment-link.send").then(|| {
                    input["items"].as_array_mut().into_iter().flatten().filter(|i| i["quantity"].is_null()).for_each(|i| i["quantity"] = json!(1));
                    calls.op(&[json!(name), input.clone()])
                });
                let done = calls.run(&name, input, once).await;
                if let CallResult::Ok { data, .. } = &done {
                    calls.learned(&name, data);
                }
                done
            }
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

    async fn keep(&self, ctx: &TurnContext, made: &[ModelMessage], done: &TurnResult) -> bool {
        let (Some(k), Runner::Agent { calls }) = (&self.keeping, &self.runner) else { return false };
        let mut messages = k.earlier.clone();
        messages.extend(made.iter().map(|m| json!({ "after": k.after, "role": m.role, "content": m.content })));
        let kept = calls.keep(&k.conversation_id, &self.turn_id, &json!({ "at": k.at, "workId": self.turn_id, "agentId": self.agent_id, "contactId": ctx.contact_id, "phone": k.phone, "unverified": ctx.unverified, "calls": calls.seq.load(Ordering::SeqCst), "messages": messages, "done": turn_value(done) })).await;
        if let Err(error) = &kept {
            crate::report_failure("ai.agents", "ai.agents (turn)", &format!("the calls a Live AI agent turn made were not kept: {error}"));
        }
        kept.is_ok()
    }

    fn dry_run(&self) -> bool {
        self.dry_run
    }
}

enum Meanwhile {
    Person,
    Written(Vec<String>),
}

#[derive(Default)]
struct Watch {
    message_id: Option<String>,
    acted: bool,
    seen: Option<Meanwhile>,
    spent: Vec<Value>,
}

struct ReplyPorts {
    ports: AgentPorts,
    calls: Arc<AgentCalls>,
    conversation_id: String,
    watch: std::sync::Mutex<Watch>,
}

impl ReplyPorts {
    fn watch(&self) -> std::sync::MutexGuard<'_, Watch> {
        self.watch.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn cost(&self) -> Option<Value> {
        sum_cost(&self.watch().spent)
    }

    async fn meanwhile(&self) -> Result<Option<Meanwhile>, Error> {
        let ask = json!({ "conversationId": self.conversation_id, "messageId": self.watch().message_id });
        let now = data_of(self.calls.run("live-ai-agents.turns.check", ask, Some(self.calls.op(&[json!("check"), json!(madops_base::ids::new_id())]))).await)?;
        let written: Vec<String> = now["written"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        Ok(if now["person"] == true { Some(Meanwhile::Person) } else { (!written.is_empty()).then_some(Meanwhile::Written(written)) })
    }

    async fn still_open(&self, messages: &[ModelMessage]) -> Result<Vec<String>, Error> {
        let messages: Vec<ModelMessage> = messages.iter().cloned().chain([ModelMessage::new("user", STILL_OPEN)]).collect();
        let ports = &self.ports;
        let mut request = model_request("live-agents", &messages, &[], &ports.agent_id, &ports.name, &format!("{}:open", ports.turn_id), 1);
        obj_extend(&mut request, &ports.choice);
        request["responseSchema"] = json!({ "type": "object", "properties": { "open": { "type": "array", "items": { "type": "string" } } }, "required": ["open"] });
        let (reply, cost) = model_answer(ports.asker.ask(request).await?)?;
        self.watch().spent.extend(cost);
        let said: Value = reply.text().and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
        let open = said["open"].as_array().ok_or_else(|| ToolError::invalid("The AI model did not say what is still open."))?;
        Ok(open.iter().filter_map(Value::as_str).map(str::to_owned).collect())
    }
}

#[async_trait]
impl TurnPorts for ReplyPorts {
    async fn model(&self, messages: &[ModelMessage], tools: &[ModelToolSpec], files: &[ModelFile]) -> Result<(ModelReply, Option<Value>), Error> {
        let answered = self.ports.model(messages, tools, files).await?;
        self.watch().spent.extend(answered.1.clone());
        Ok(answered)
    }

    async fn keep(&self, ctx: &TurnContext, made: &[ModelMessage], done: &TurnResult) -> bool {
        self.ports.keep(ctx, made, done).await
    }

    async fn run(&self, tool: &str, input: Value) -> Result<Result<Value, Failure>, Error> {
        let first = !std::mem::replace(&mut self.watch().acted, true);
        if first {
            let seen = self.meanwhile().await?;
            let mut watch = self.watch();
            if seen.is_some() {
                watch.seen = seen;
                return Err(Error::other("someone else answered this customer meanwhile"));
            }
            watch.message_id = None;
        }
        self.ports.run(tool, input).await
    }

    fn dry_run(&self) -> bool {
        self.ports.dry_run()
    }
}

fn turn_value(r: &TurnResult) -> Value {
    json!({
        "text": r.text,
        "toolCalls": r.tool_calls,
        "knowledge": r.knowledge,
        "buttons": r.buttons,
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
        handoff: v["handoff"].as_object().map(|h| (h.get("to").and_then(Value::as_str).unwrap_or_default().to_owned(), h.get("outcome").and_then(Value::as_str).unwrap_or_default().to_owned())),
        cost: v.get("cost").cloned().filter(|c| !c.is_null()),
        failed: None,
    }
}

fn refused_by_channel(error: &ToolError) -> bool {
    error.code == ErrorCode::InvalidInput && error.fields.iter().flatten().any(|f| f.path == "channelAccountId")
}

fn answered_nothing(result: &TurnResult) -> bool {
    let stopped = result.tool_calls.iter().any(stops_writing);
    !stopped && result.handoff.is_none() && result.text.as_deref().is_none_or(|t| js_trim(t).is_empty())
}

fn written_to_them(m: &Value) -> bool {
    crate::agents::answers::answered_elsewhere(m) || m["kind"] == "message" && m["direction"] == "outbound" && !matches!(m["status"].as_str(), Some("scheduled" | "undelivered" | "failed" | "blocked" | "cancelled"))
}

pub(crate) fn written_since<'a>(entries: &'a [Value], message_id: &str) -> Vec<&'a Value> {
    entries.iter().filter(|m| written_to_them(m) && m["author"]["kind"] != "live-ai-agent" && m["id"].as_str().is_some_and(|id| id > message_id)).collect()
}

async fn connector_specs(db: &Db, ctx: &Ctx, agent_id: &str) -> Result<Vec<ModelToolSpec>, Error> {
    connected_specs(db, &ai_place_of(&ctx.tenant), &json!({ "kind": "live-ai-agent", "agentId": agent_id })).await
}

pub(crate) async fn switched_off(ctx: &Ctx) -> Result<Option<String>, Error> {
    crate::state::ai_of(ctx)?.gateway.switched_off(ctx, "live-agents").await
}

fn runtime_of(ctx: &Ctx) -> Result<Runtime, Error> {
    Ok(crate::state::ai_of(ctx)?.platform.runtime().clone())
}

async fn just_written(ctx: &Ctx, listed: &Value) -> Result<Option<(Value, Vec<Value>, Value)>, Error> {
    let at = |m: &Value| m["at"].as_str().and_then(date_parse).unwrap_or(0);
    let mut conversations: Vec<&Value> = listed["conversations"].as_array().into_iter().flatten().filter(|c| c["lastMessage"].is_object()).collect();
    conversations.sort_by_key(|c| std::cmp::Reverse(at(&c["lastMessage"])));
    let mut newest: Option<(Value, Vec<Value>, Value)> = None;
    for conversation in conversations {
        if newest.as_ref().is_some_and(|(.., said)| at(said) >= at(&conversation["lastMessage"])) {
            break;
        }
        let entries = entries_of(ctx, conversation["id"].as_str().unwrap_or_default(), ENTRIES_READ).await?;
        let last = &conversation["lastMessage"]["id"];
        let Some(said) = entries.iter().find(|m| from_customer(m) && m["id"] == *last).or_else(|| last_inbound(&entries)).cloned() else { continue };
        if newest.as_ref().is_none_or(|(.., found)| at(&said) > at(found)) {
            newest = Some((conversation.clone(), entries, said));
        }
    }
    Ok(newest)
}

async fn just_arrived(ctx: &Ctx, theirs: &[Value], event_id: &str) -> Result<Vec<Value>, Error> {
    let id = |m: &Value| m["id"].as_str().unwrap_or_default().to_owned();
    let mut came: Vec<&Value> = theirs.iter().filter(|m| from_customer(m) && id(m).as_str() < event_id).collect();
    came.sort_by_key(|m| std::cmp::Reverse(id(m)));
    let since = uuidv7_time(event_id).unwrap_or_default() - 2_000;
    let mut asking: Vec<Value> = Vec::new();
    for (n, m) in came.into_iter().enumerate() {
        if n > 0 && uuidv7_time(&id(m)).is_none_or(|at| at < since) {
            break;
        }
        if asking.iter().any(|a| !other_phone(a, m)) {
            continue;
        }
        let same = || theirs.iter().filter(|x| from_customer(x) && !other_phone(x, m));
        let (Some(written), Some(arrived)) = (same().next_back(), same().max_by_key(|x| id(x))) else { continue };
        let late = written["id"] != arrived["id"];
        let in_time = !late || arrived["at"].as_str().and_then(date_parse) > Some(answers_since(ctx, arrived["channel"].as_str().unwrap_or_default()).await?);
        asking.push(if in_time { arrived } else { written }.clone());
    }
    Ok(asking)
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
    let Some((conversation, entries, last)) = just_written(&ctx, &listed).await? else { return none(&ctx) };
    let conversation_id = conversation["id"].as_str().unwrap_or_default().to_owned();
    let theirs = thread_with(entries.clone(), input["data"]["messageId"].as_str());
    let newest = last_inbound(&theirs).cloned().unwrap_or(last);
    let asking = just_arrived(&ctx, &theirs, input["eventId"].as_str().unwrap_or_default()).await?;
    let last = asking.first().unwrap_or(&newest).clone();
    let last_id = last["id"].as_str().unwrap_or_default().to_owned();
    let channel_account_id = conversation["channelAccountId"].as_str().map(str::to_owned);
    mark_replied(&ctx, db, &place, &contact_id, &last_id).await?;
    if input["data"]["answersReminder"] == true || from_dispatch_number(&ctx, db, &last_id).await? {
        return none(&ctx);
    }
    let asked = asked_of(&ctx, &conversation, &entries).await?;
    let thread = thread_of(db, &place, &conversation_id).await?;
    if let Some(thread) = &thread {
        wake(&ctx, db, &place, thread, asked.person_at).await?;
    }
    let found = answers_now(&ctx, &asked).await?;
    let Some(agent_id) = found.agent.filter(|a| a.live || a.published).map(|a| a.id) else { return none(&ctx) };
    let off = found.stop.as_ref().is_some_and(Stop::off);
    if let Some(waiting) = &found.waiting {
        let named = conversation["assigneeId"].as_str().or(waiting.user_id.as_deref());
        ask_people(&ctx, &conversation_id, named, false, &waiting.why, told_again_at(&entries, waiting.at)).await?;
    } else if found.stop.as_ref().is_some_and(|s| matches!(s.code, "person" | "contact-off") && s.until.is_none()) {
        ask_people(&ctx, &conversation_id, None, true, "", ctx.now() + NOBODY_ANSWERED_MS).await?;
    }
    let answered = theirs.iter().rev().take_while(|m| m["id"] != last["id"]).any(by_person);
    let stop = found.stop.as_ref().filter(|s| s.ends_turn());
    if let (Some(stop), Some(thread)) = (stop.filter(|s| s.code != "person"), &thread) {
        unanswered(&ctx, db, &place, thread, &agent_id, &stop.why, true).await?;
    }
    let taken = thread.as_ref().is_some_and(|t| t.state != "agent");
    let back_at = found.stop.as_ref().and_then(|s| s.until);
    if (stop.is_some() && (taken || !off && back_at.is_none())) || answered {
        return none(&ctx);
    }
    let mut others: Vec<Value> = Vec::new();
    for other in asking.iter().skip(1) {
        if !theirs.iter().rev().take_while(|m| m["id"] != other["id"]).any(by_person) && !from_dispatch_number(&ctx, db, other["id"].as_str().unwrap_or_default()).await? {
            others.push(other.clone());
        }
    }
    let auto = found.stop.as_ref().is_none_or(|s| !off && !matches!(s.code, "suggests" | "person"));
    let updated = db.execute(
        "INSERT INTO ai_agent_threads (sub_account_id, account_id, conversation_id, contact_id, channel_account_id, agent_id, last_inbound_at, handed_back_at, follow_ups_sent)
         VALUES ($1, $2, $3, $4, $5, $6, $7, CASE WHEN $8::boolean THEN $7::timestamptz END, 0)
         ON CONFLICT (sub_account_id, account_id, conversation_id) DO UPDATE SET agent_id = EXCLUDED.agent_id, contact_id = EXCLUDED.contact_id,
           channel_account_id = coalesce(EXCLUDED.channel_account_id, ai_agent_threads.channel_account_id), last_inbound_at = EXCLUDED.last_inbound_at, follow_ups_sent = 0,
           handed_back_at = coalesce(ai_agent_threads.handed_back_at, CASE WHEN ai_agent_threads.last_agent_at IS NULL THEN EXCLUDED.handed_back_at END)
         WHERE (ai_agent_threads.agent_id, ai_agent_threads.contact_id, ai_agent_threads.channel_account_id, ai_agent_threads.last_inbound_at, ai_agent_threads.follow_ups_sent)
           IS DISTINCT FROM (EXCLUDED.agent_id, EXCLUDED.contact_id, coalesce(EXCLUDED.channel_account_id, ai_agent_threads.channel_account_id), EXCLUDED.last_inbound_at, 0)",
        madops_base::params![&place.sub_account_id, &place.account_id, &conversation_id, &contact_id, channel_account_id, &agent_id, newest["at"].as_str(), auto.to_string()],
    )
    .await?;
    let cancelled = cancel_events(db, &follow_up_key(&conversation_id)).await?;
    if off || back_at.is_some() {
        if let Some(at) = back_at {
            schedule_back(db, &conversation_id, ctx.now(), at).await?;
        }
        for m in std::iter::once(&last).chain(&others) {
            let text = |key: &str| m[key].as_str().unwrap_or_default();
            leave(db, &place, ctx.now(), Left { conversation_id: &conversation_id, contact_id: &contact_id, message_id: text("id"), at: text("at"), channel: text("channel") }).await?;
        }
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.message.left", obj(json!({ "agentId": agent_id, "conversationId": conversation_id }))));
        return none(&ctx);
    }
    let mut queued = queue_work(db, &place, input["eventId"].as_str().unwrap_or_default(), "reply", &conversation_id, &contact_id, Some(&last_id), ctx.now()).await?;
    for other in &others {
        queued |= queue_work(db, &place, &new_id(), "reply", &conversation_id, &contact_id, other["id"].as_str(), ctx.now()).await?;
    }
    if updated > 0 || cancelled > 0 || queued {
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.inbound.handled", obj(json!({ "agentId": agent_id, "conversationId": conversation_id }))));
    }
    let out = json!({ "queued": true });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn wake(ctx: &Ctx, db: &Db, place: &Place, thread: &ThreadRow, person_at: Option<i64>) -> Result<(), Error> {
    if thread.state != "person" || taken_for_good(db, place, thread, person_at).await?.is_none() {
        return Ok(());
    }
    let version = thread.version + 1;
    db.execute(
        "UPDATE ai_agent_threads SET state = 'agent', version = $4 WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3",
        madops_base::params![&place.sub_account_id, &place.account_id, &thread.conversation_id, version.to_string()],
    )
    .await?;
    changed(ctx, THREAD_KIND, &thread.conversation_id, Some((&json!({ "state": "person", "agentId": thread.agent_id }), thread.version)), (&json!({ "state": "agent", "agentId": thread.agent_id }), version));
    Ok(())
}

async fn unanswered(ctx: &Ctx, db: &Db, place: &Place, thread: &ThreadRow, agent_id: &str, reason: &str, told: bool) -> Result<(), Error> {
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.turn.skipped", obj(json!({ "agentId": agent_id, "conversationId": thread.conversation_id, "reason": reason }))));
    let Some(log_id) = thread.log_id.as_ref().filter(|_| thread.agent_id.as_deref() == Some(agent_id)) else { return Ok(()) };
    let warning = format!("No reply to the customer's message: {reason}{}", if told { " The team was told of the message." } else { "" });
    note_on_entry(db, place, log_id, agent_id, json!({ "at": iso_ms(ctx.now()), "kind": "warning", "warning": js_slice(&warning, 500) })).await?;
    Ok(())
}

async fn live_ai_agents_left_answer(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    answer_left(&ctx, None).await
}

async fn live_ai_agents_back_due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    match input["data"]["conversationId"].as_str() {
        Some(id) if take_due(db_of(&ctx)?, input["eventId"].as_str().unwrap_or_default()).await? => answer_left(&ctx, Some(id)).await,
        _ => Ok(kept(&ctx, json!({ "queued": 0 }))),
    }
}

async fn answer_left(ctx: &Ctx, conversation_id: Option<&str>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = |ctx: &Ctx| Ok(kept(ctx, json!({ "queued": 0 })));
    if switched_off(ctx).await?.is_some() {
        return none(ctx);
    }
    let left = rows(
        db,
        "SELECT w.id, w.data->'left'->>'at' AS at, w.data->'left'->>'channel' AS channel FROM ai_agent_work w
           JOIN ai_agent_threads t ON t.sub_account_id = w.sub_account_id AND t.account_id = w.account_id AND t.conversation_id = w.conversation_id
           JOIN ai_agents a ON a.sub_account_id = t.sub_account_id AND a.account_id = t.account_id AND a.id = t.agent_id AND a.live_version IS NOT NULL AND a.deleted_at IS NULL
          WHERE w.sub_account_id = $1 AND w.account_id = $2 AND w.kind = 'reply' AND w.data ? 'left' AND ($3::uuid IS NULL OR w.conversation_id = $3)
            AND NOT EXISTS (SELECT 1 FROM ai_agent_contacts_off o WHERE o.sub_account_id = w.sub_account_id AND o.account_id = w.account_id AND o.contact_id = w.contact_id AND o.off)
          ORDER BY w.created_at, w.id",
        madops_base::params![&place.sub_account_id, &place.account_id, conversation_id],
    )
    .await?;
    let mut since: HashMap<String, i64> = HashMap::new();
    let mut ids: Vec<String> = Vec::new();
    for row in &left {
        let channel = row.string("channel");
        let from = match since.get(&channel) {
            Some(from) => *from,
            None => answers_since(ctx, &channel).await?,
        };
        since.insert(channel, from);
        if row.str("at").and_then(|at| date_parse(&at)).is_some_and(|at| at > from) {
            ids.push(row.string("id"));
        }
    }
    if ids.is_empty() {
        return none(ctx);
    }
    let new_ids: Vec<String> = ids.iter().map(|_| madops_base::ids::new_id()).collect();
    db.execute(
        "UPDATE ai_agent_work w SET id = x.new_id, data = w.data - 'left', done_at = NULL, taken_at = NULL, attempts = 0, error = NULL
           FROM unnest($3::uuid[], $4::uuid[]) AS x(id, new_id) WHERE w.sub_account_id = $1 AND w.account_id = $2 AND w.id = x.id",
        madops_base::params![&place.sub_account_id, &place.account_id, Param::array(&ids), Param::array(&new_ids)],
    )
    .await?;
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.left.queued", obj(json!({ "queued": ids.len() }))));
    Ok(json!({ "queued": ids.len() }))
}

async fn live_ai_agents_waiting_end(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(id) = input["recordId"].as_str() else { return Ok(kept(&ctx, json!({ "ended": false }))) };
    let thread = thread_of(db, &place, id).await?;
    let left = settle_left(db, &place, id).await? as i64 + cancel_events(db, &waiting_key(id)).await?;
    let waited = thread.as_ref().is_none_or(|t| t.state != "person")
        && waiting_of(db, &place, id, None).await?.is_some()
        && waiting_of(db, &place, id, conversation_asked(&ctx, id).await?.person_at).await?.is_some();
    if waited {
        crate::agents::answers::end_waits(db, &place, id, ctx.now()).await?;
    }
    if !waited && left == 0 {
        return Ok(kept(&ctx, json!({ "ended": false })));
    }
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.waiting.ended", obj(json!({ "agentId": thread.and_then(|t| t.agent_id), "conversationId": id }))));
    Ok(json!({ "ended": true }))
}

async fn live_ai_agents_work_lost(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let work = one(db, "SELECT conversation_id, contact_id FROM ai_agent_work WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", madops_base::params![&place.sub_account_id, &place.account_id, input["workId"].as_str()]).await?;
    let Some((conversation_id, contact_id)) = work.and_then(|w| w.str("conversation_id").zip(w.str("contact_id"))) else { return Ok(kept(&ctx, json!({ "told": 0 }))) };
    let why = input["why"].as_str().unwrap_or_default();
    if let Some(thread) = thread_of(db, &place, &conversation_id).await? {
        unanswered(&ctx, db, &place, &thread, thread.agent_id.as_deref().unwrap_or_default(), why, true).await?;
    }
    if let Some(last) = unanswered_in(&entries_of(&ctx, &conversation_id, ENTRIES_READ).await?) {
        let text = |key: &str| last[key].as_str().unwrap_or_default();
        leave(db, &place, ctx.now(), Left { conversation_id: &conversation_id, contact_id: &contact_id, message_id: text("id"), at: text("at"), channel: text("channel") }).await?;
    }
    Ok(json!({ "told": tell_people(&ctx, &conversation_id, None, false, why).await? }))
}

async fn booked_or_paid(ctx: &Ctx, db: &Db, place: &Place, thread: &ThreadRow) -> Result<bool, Error> {
    let talk = one(db, "SELECT started_at FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", madops_base::params![&place.sub_account_id, &place.account_id, thread.log_id.clone()]).await?;
    let since = talk.and_then(|r| r.ms("started_at")).unwrap_or_else(|| ctx.now());
    let later = |at: &Value| at.as_str().and_then(date_parse).is_some_and(|at| at >= since);
    let from = &iso_ms(since - 24 * 60 * 60_000)[..10];
    let any = |found: CallResult, key: &str, counts: &dyn Fn(&Value) -> bool| matches!(found, CallResult::Ok { data, .. } if data[key].as_array().is_some_and(|all| all.iter().any(counts)));
    let booked = ctx.tools().call("calendars.bookings.list", json!({ "contactId": thread.contact_id, "filter": "all", "from": from, "expand": "occurrences", "sort": "-start" })).await?;
    if any(booked, "bookings", &|b| b["status"] != "held" && later(&b["start"])) {
        return Ok(true);
    }
    let paid = ctx.tools().call("payments.transactions.list", json!({ "contactId": thread.contact_id, "kind": "payment", "status": "succeeded", "from": from, "limit": 1 })).await?;
    Ok(any(paid, "transactions", &|t| later(&t["at"])))
}

async fn due(kind: &str, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let conversation_id = input["data"]["conversationId"].as_str().map(str::to_owned);
    if !take_due(db, input["eventId"].as_str().unwrap_or_default()).await? {
        return Ok(kept(&ctx, json!({ "queued": false })));
    }
    if input["data"]["logId"].is_string() {
        let sql = "INSERT INTO ai_agent_work (sub_account_id, account_id, id, kind, contact_id, agent_id, data, due_at)
            SELECT sub_account_id, account_id, $4, 'rest', contact_id, agent_id, $5::jsonb, now() FROM ai_agent_log
             WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND contact_id IS NOT NULL AND NOT erased ON CONFLICT DO NOTHING";
        let queued = db.execute(sql, madops_base::params![&place.sub_account_id, &place.account_id, input["data"]["logId"].as_str(), input["eventId"].as_str(), stringify(&input["data"])]).await?;
        return Ok(kept(&ctx, json!({ "queued": queued > 0 })));
    }
    let Some(conversation_id) = conversation_id else { return Ok(kept(&ctx, json!({ "queued": false }))) };
    if kind == "follow-up" && input["missed"] == true {
        return Ok(kept(&ctx, json!({ "queued": false })));
    }
    let Some(mut thread) = thread_of(db, &place, &conversation_id).await?.filter(|t| t.agent_id.is_some()) else { return Ok(kept(&ctx, json!({ "queued": false }))) };
    if kind == "follow-up" {
        if booked_or_paid(&ctx, db, &place, &thread).await? {
            return Ok(kept(&ctx, json!({ "queued": false })));
        }
        if let CallResult::Ok { data, .. } = ctx.tools().call("conversations.get", json!({ "id": conversation_id, "markRead": false })).await?
            && let Some(id) = data["contactId"].as_str().filter(|id| *id != thread.contact_id)
        {
            thread.contact_id = id.to_owned();
            if booked_or_paid(&ctx, db, &place, &thread).await? {
                return Ok(kept(&ctx, json!({ "queued": false })));
            }
        }
    }
    let queued = queue_work(db, &place, input["eventId"].as_str().unwrap_or_default(), kind, &conversation_id, &thread.contact_id, None, ctx.now()).await?;
    if !queued {
        return Ok(kept(&ctx, json!({ "queued": true })));
    }
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.work.queued", obj(json!({ "agentId": thread.agent_id, "conversationId": conversation_id, "kind": kind }))));
    Ok(json!({ "queued": true }))
}

fn told_again_at(entries: &[Value], asked_at: i64) -> i64 {
    let written = entries.iter().filter(|m| m["direction"] == "inbound").filter_map(|m| m["at"].as_str().and_then(date_parse));
    written.fold(asked_at, |told, at| if at > told { (at + SAID_TOGETHER_MS).max(told + NOBODY_ANSWERED_MS) } else { told })
}

pub(crate) async fn ask_people(ctx: &Ctx, conversation_id: &str, named: Option<&str>, team: bool, why: &str, at: i64) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let key = waiting_key(conversation_id);
    if at > ctx.now() && !due_events(db, &key).await?.is_empty() {
        return Ok(());
    }
    let data = obj(json!({ "conversationId": conversation_id, "userId": named, "team": team, "why": why }));
    schedule_event(
        db,
        &ScheduledEventInput { record_kind: Some("conversation".into()), record_id: Some(conversation_id.to_owned()), data: Some(data), now: Some(ctx.now()), tool: Some(WAITING_TOOL.into()), ..ScheduledEventInput::new(key, "live-ai-agents.waiting", at) },
    )
    .await
}

async fn waits_in(ctx: &Ctx, conversation_id: &str, team: bool) -> Result<Option<String>, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let joined = one(
        db,
        "SELECT m.conversation_id FROM conversations j JOIN messages m ON m.sub_account_id = j.sub_account_id AND m.account_id = j.account_id AND m.id = j.last_message_id
          WHERE j.sub_account_id = $1 AND j.account_id = $2 AND j.id = $3 AND j.deleted_at IS NOT NULL AND m.conversation_id <> j.id",
        madops_base::params![&place.sub_account_id, &place.account_id, conversation_id],
    )
    .await?;
    let Some(id) = joined.map(|j| j.string("conversation_id")) else { return Ok(Some(conversation_id.to_owned())) };
    let data = match ctx.tools().call("conversations.get", json!({ "id": id, "markRead": false })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
        CallResult::Err(error) => return Err(error.into()),
    };
    let stands = data["status"] != "closed" && (team || waiting_of(db, &place, &id, None).await?.is_some());
    Ok(stands.then_some(id))
}

async fn live_ai_agents_waiting_tell(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let data = &input["data"];
    let told = match data["conversationId"].as_str() {
        Some(id) if take_due(db_of(&ctx)?, input["eventId"].as_str().unwrap_or_default()).await? => match waits_in(&ctx, id, data["team"] == true).await? {
            Some(id) => {
                let db = db_of(&ctx)?;
                let place = place_of(&ctx.tenant)?;
                let joined = rows(
                    db,
                    "SELECT j.id FROM conversations j JOIN messages m ON m.sub_account_id = j.sub_account_id AND m.account_id = j.account_id AND m.id = j.last_message_id
                      WHERE j.sub_account_id = $1 AND j.account_id = $2 AND j.deleted_at IS NOT NULL AND m.conversation_id = $3",
                    madops_base::params![&place.sub_account_id, &place.account_id, &id],
                )
                .await?;
                for one in joined.iter().map(|j| j.string("id")).chain([id.clone()]) {
                    let key = waiting_key(&one);
                    let same = |due: &DueEntry| ["team", "userId"].iter().all(|of| due.data.get(*of).unwrap_or(&Value::Null) == &data[*of]);
                    if due_events(db, &key).await?.iter().any(same) {
                        cancel_events(db, &key).await?;
                    }
                }
                tell_people(&ctx, &id, data["userId"].as_str(), data["team"] == true, data["why"].as_str().unwrap_or_default()).await?
            }
            None => 0,
        },
        _ => 0,
    };
    let out = json!({ "told": told });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn live_ai_agents_follow_ups_due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    due("follow-up", input, ctx).await
}

async fn live_ai_agents_rest_due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    due("rest", input, ctx).await
}

const CONVERSATION_PURGED: &str = "conversations.trash.purged";

async fn blank_logs(db: &Db, place: &Place, of: &str, id: Option<String>) -> Result<u64, Error> {
    let done = db
        .execute(
            &format!(
                "UPDATE ai_agent_log SET erased = true, summary = NULL, recording = NULL, heard = NULL,
                    transcript = coalesce((SELECT jsonb_agg(jsonb_set(t, '{{text}}', '\"\"'::jsonb)) FROM jsonb_array_elements(transcript) t), '[]'::jsonb),
                    tool_calls = coalesce((SELECT jsonb_agg(c || '{{\"input\": null, \"result\": null, \"error\": null}}'::jsonb) FROM jsonb_array_elements(tool_calls) c), '[]'::jsonb),
                    handoffs = coalesce((SELECT jsonb_agg(h - 'why') FROM jsonb_array_elements(handoffs) h), '[]'::jsonb), knowledge = '[]'::jsonb
              WHERE sub_account_id = $1 AND account_id = $2 AND {of} AND NOT erased"
            ),
            madops_base::params![&place.sub_account_id, &place.account_id, id],
        )
        .await?;
    Ok(done)
}

async fn live_ai_agents_contacts_erased(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record_id = input["recordId"].as_str().map(str::to_owned);
    if input["type"] == CONVERSATION_PURGED {
        let purged = "conversation_id = $3 AND EXISTS (SELECT 1 FROM conversations c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $3 AND c.purged_at IS NOT NULL)";
        let done = blank_logs(db, &place, purged, record_id).await?;
        let out = json!({ "blanked": done });
        if done == 0 {
            return Ok(kept(&ctx, out));
        }
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.logs.erased", obj(json!({ "blanked": done, "texts": 0 }))));
        return Ok(out);
    }
    if let Some(id) = &record_id
        && !erased_here(&ctx, "live-ai-agents.contacts.erased", input["eventId"].as_str().unwrap_or_default(), id).await?
    {
        return Ok(kept(&ctx, json!({ "blanked": 0 })));
    }
    let forgotten = rows(
        db,
        "WITH theirs AS (
            UPDATE ai_agent_work w SET data = coalesce(data, '{}'::jsonb) - 'made' - 'said' || '{\"erased\": true}'::jsonb
             WHERE sub_account_id = $1 AND account_id = $2
               AND (contact_id = $3 AND (done_at IS NULL OR data ? 'made' OR data ? 'said') OR data->'made'->>'contactId' = $3::text
                    OR data ? 'made' AND NOT (EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = w.contact_id)
                      AND EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id::text = w.data->'made'->>'contactId')))
            RETURNING conversation_id)
         SELECT conversation_id::text FROM theirs WHERE conversation_id IS NOT NULL
         UNION SELECT conversation_id::text FROM ai_agent_threads WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3",
        madops_base::params![&place.sub_account_id, &place.account_id, record_id.clone()],
    )
    .await?;
    for row in &forgotten {
        keep_made(db, &place, &row.string("conversation_id"), None).await?;
    }
    let done = blank_logs(db, &place, "contact_id = $3", record_id.clone()).await?;
    let texts = match &record_id {
        Some(id) => forget_texts(db, &place, id).await?,
        None => 0,
    };
    let out = json!({ "blanked": done });
    if done == 0 && texts == 0 && forgotten.is_empty() {
        return Ok(kept(&ctx, out));
    }
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.logs.erased", obj(json!({ "blanked": done, "texts": texts }))));
    Ok(out)
}

async fn live_ai_agents_calls_words(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if input["type"] == TRANSCRIPT_READY {
        let sql = "SELECT l.id, l.agent_id, l.contact_id FROM ai_agent_log l JOIN ai_voice_calls c ON c.sub_account_id = l.sub_account_id AND c.account_id = l.account_id AND c.id = l.id
            WHERE l.sub_account_id = $1 AND l.account_id = $2 AND c.phone_call_id = $3 AND NOT l.test AND NOT l.erased AND l.contact_id IS NOT NULL AND c.joined_at IS NOT NULL";
        for log in rows(db, sql, madops_base::params![&place.sub_account_id, &place.account_id, input["recordId"].as_str()]).await? {
            queue_call_summary(db, &place, &log.string("id"), &log.string("agent_id"), log.str("contact_id").as_deref(), None, ctx.now()).await?;
        }
        return Ok(kept(&ctx, json!({ "blanked": 0 })));
    }
    let sql = "UPDATE ai_agent_log l SET summary = NULL FROM phone.objects o
        WHERE l.sub_account_id = $1 AND l.account_id = $2 AND NOT l.test AND l.summary IS NOT NULL AND o.sub_account_id = $1 AND o.account_id = $2 AND o.kind = 'call' AND o.id = l.call_id
          AND o.data #>> '{transcription,state}' = 'skipped' AND o.data #>> '{transcription,reason}' = 'Removed after its retention period.'";
    let blanked = db.execute(sql, madops_base::params![&place.sub_account_id, &place.account_id]).await?;
    if blanked == 0 {
        return Ok(kept(&ctx, json!({ "blanked": 0 })));
    }
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.logs.erased", obj(json!({ "blanked": blanked, "texts": 0 }))));
    Ok(json!({ "blanked": blanked }))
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
    run_agent_turn(&ctx, runtime, input["workId"].as_str().unwrap_or_default(), input["failed"].as_str(), input["again"] == true).await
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
    let mut contact = contact_for(&ctx, &contact_id, &def, false).await?;
    let visits_unread = add_visits(&ctx, &def, &contact_id, &mut contact.prompt.fields).await;
    if input["onPhone"] == true
        && let Some(customer) = beyond_a_test(&ctx, &contact_id).await?
    {
        return Err(invalid("contactId", format!("{customer} Without onPhone nobody's phone rings.")).into());
    }
    if mode == "voice" {
        let TestCall { room, log_entry_id, price_per_minute } = voice_test_call(&ctx, &agent.id, &contact_id, input["direction"].as_str().unwrap_or("inbound"), input["onPhone"] == true, &input["voice"]).await?;
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.tested", obj(json!({ "agentId": agent.id, "logEntryId": log_entry_id }))));
        return Ok(json!({ "sessionId": log_entry_id, "mode": mode, "replies": [], "toolCalls": [], "knowledge": [], "room": room, "logEntryId": log_entry_id, "pricePerMinute": price_per_minute }));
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
    let opening = greeting_of(&def, previous.is_none());
    let previous_calls = previous.as_ref().and_then(|p| p["tool_calls"].as_array().cloned()).unwrap_or_default();
    let stopped = previous_calls.iter().any(stops_writing);
    let previous_id = previous.as_ref().and_then(|p| p["id"].as_str().map(str::to_owned));
    if stopped || js_trim(&said).is_empty() {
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
    let handed = previous_calls.iter().rev().find(|c| c["tool"] == HAND_OFF && c["outcome"] != "refused" && c["input"]["to"].get("agentId").is_none());
    let waiting = handed.map(|c| Waiting { at: lines.last().and_then(|l| date_parse(&l.at)).unwrap_or(ctx.now()), why: c["input"]["reason"].as_str().unwrap_or_default().to_owned(), user_id: None });
    if let Some(o) = &opening {
        lines.push(TranscriptLine { from: "agent".into(), text: o.clone(), at: at.clone() });
    }
    lines.push(TranscriptLine { from: "contact".into(), text: said.clone(), at: at.clone() });
    let prompt = filled_prompt(&ctx, &def, Some(&contact.prompt)).await?;
    let clock = agent_clock(&ctx, &def).await?;
    let def = bookable(&def, !clock.calendars.is_empty(), &clock.own_tools);
    let profile = business_profile(&ctx).await?;
    let waiting = match &waiting {
        Some(waiting) if hands_off(&def) => waiting_fact(&ctx, waiting, &waiting.why, &clock).await?,
        _ => String::new(),
    };
    let knowledge = reading::known(&ctx, &ids_of(&def["knowledgeBaseIds"]), WHOLE).await?;
    let mut messages = vec![ModelMessage::new(
        "system",
        system_prompt(SystemPrompt { knowledge: &knowledge, name: &agent.name, def: &def, prompt: &prompt, contact: &contact.prompt, channel: "chat", live_chat: false, typed: &Value::Null, unverified: None, clock: Some(&clock), profile: &profile }) + &waiting + &greeting_fact(opening.as_deref()),
    )];
    messages.extend(transcript_messages(&lines));
    let runtime = crate::state::ai_of(&ctx)?.platform.runtime().clone();
    let connected = connector_specs(db, &ctx, &agent.id).await?;
    let connectors: Vec<String> = connected.iter().map(|c| c.name.clone()).collect();
    let turn_id = format!("test:{}:{}", session_id.clone().unwrap_or_else(|| ctx.activity.entry_id()), lines.len());
    let as_agent = agent_tenant(&ctx.tenant.account_id, &place.sub_account_id, &agent.id, agent.permission_version, &contact_id);
    let mut tools = offered_tools(runtime.registry(), &def, false, &knowledge);
    tools.extend(connected);
    let mut turn = TurnContext {
        agent_id: agent.id.clone(),
        agent_name: agent.name.clone(),
        definition: def.clone(),
        contact_id: contact_id.clone(),
        conversation_id: None,
        time_zone: contact.prompt.time_zone.clone(),
        live_chat: false,
        answers: None,
        visitor_id: None,
        call_id: None,
        unverified: None,
        on_file: Map::new(),
        phone: None,
        given_here: Map::new(),
        tool_of: None,
        messages,
        files: Vec::new(),
        tools,
        connectors: connectors.clone(),
        max_calls: TURN_CALLS,
        now: Some(ctx.now()),
        people: everyone_on(&clock.calendars),
        booked_here: Vec::new(),
        done: TurnResult::default(),
    };
    let (agent_id, agent_name, choice) = (agent.id.clone(), agent.name.clone(), choice_of(&def));
    let result = ctx
        .services
        .outside(
            Box::new(move |tools: Caller| {
                Box::pin(async move {
                    let ports = AgentPorts { asker: Asker::Tools(tools), choice, runner: Runner::Test { runtime: Some(runtime), tenant: as_agent }, agent_id, name: agent_name, turn_id, max_calls: TURN_CALLS, connectors, dry_run: true, subject: None, keeping: None };
                    let turned = run_turn(&mut turn, &ports).await?;
                    if let Some(why) = turned.failed {
                        return Err(ToolError::new(ErrorCode::Internal, why).into());
                    }
                    Ok(turn_value(&turned))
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
    let timeline = clock.unread.iter().copied().chain(visits_unread).map(|why| json!({ "at": at, "kind": "warning", "warning": why })).collect();
    append_entry(db, &place, &log_entry_id, Append { transcript, timeline, tool_calls: result.tool_calls.clone(), knowledge: result.knowledge.clone(), cost: result.cost.clone(), language, ..Append::default() }).await?;
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.tested", obj(json!({ "agentId": agent.id, "logEntryId": log_entry_id }))));
    let replies: Vec<String> = opening.into_iter().chain(reply).collect();
    Ok(json!({ "sessionId": log_entry_id, "mode": mode, "replies": replies, "toolCalls": result.tool_calls, "knowledge": result.knowledge, "room": null, "logEntryId": log_entry_id }))
}

async fn live_ai_agents_tasks_run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let runtime = runtime_of(&ctx)?;
    hand_off(&ctx, runtime, input["task"].as_str().unwrap_or_default()).await
}

async fn business_hours(ctx: &Ctx) -> Result<Option<Value>, Error> {
    let Some(hours) = ctx.services.seams().find::<dyn BusinessHoursOf>() else { return Ok(None) };
    let place = place_of(&ctx.tenant)?;
    Ok(Some(hours.of(db_of(ctx)?, &place.account_id, &place.sub_account_id, ctx.now()).await?).filter(Value::is_object))
}

pub async fn stays_quiet(ctx: &Ctx, def: &Value) -> Result<bool, Error> {
    if def["outsideHours"] != "silent" {
        return Ok(false);
    }
    let hours = if def["workingHours"].is_null() { business_hours(ctx).await? } else { Some(def["workingHours"].clone()) };
    Ok(!is_open(hours.as_ref(), ctx.now()))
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
        "UPDATE ai_agent_threads SET state = CASE WHEN state = 'person' THEN state ELSE coalesce($4, state) END, agent_id = coalesce($5, agent_id), log_id = coalesce($6, log_id),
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
    let after = json!({ "state": change.state.clone().filter(|_| current.state != "person").unwrap_or(current.state.clone()), "agentId": change.agent_id.clone().or(current.agent_id.clone()) });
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
        "INSERT INTO ai_agent_threads (sub_account_id, account_id, conversation_id, contact_id, channel_account_id, agent_id, log_id, last_agent_at, handed_back_at, follow_ups_sent)
     VALUES ($1, $2, $3, $4, $5, $6, $7, to_timestamp($8 / 1000.0), to_timestamp($8 / 1000.0), 0)
     ON CONFLICT (sub_account_id, account_id, conversation_id) DO UPDATE SET agent_id = EXCLUDED.agent_id, state = CASE WHEN ai_agent_threads.state = 'person' THEN 'person' ELSE 'agent' END,
       handed_back_at = coalesce(ai_agent_threads.handed_back_at, ai_agent_threads.last_agent_at, EXCLUDED.last_agent_at), log_id = EXCLUDED.log_id, last_agent_at = EXCLUDED.last_agent_at, version = ai_agent_threads.version + 1",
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

fn other_phone(a: &Value, b: &Value) -> bool {
    phone_of(a).zip(phone_of(b)).is_some_and(|(a, b)| a != b)
}

fn phone_of(m: &Value) -> Option<&str> {
    m["from"].as_str().filter(|from| from.starts_with('+'))
}

async fn seen_lasts(db: &Db, place: &Place, conversation_id: &str) -> Result<Vec<String>, Error> {
    let seen = rows(
        db,
        "SELECT data->>'seen' AS id FROM ai_agent_work WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND data->>'seen' IS NOT NULL ORDER BY data->>'seen' DESC LIMIT 50",
        madops_base::params![&place.sub_account_id, &place.account_id, conversation_id],
    )
    .await?;
    Ok(seen.iter().filter_map(|r| r.str("id")).collect())
}

const MOST_SEALED: usize = 64 * 1024;

fn made_calls(conversation_id: &str) -> String {
    format!("ai.turn-calls.{conversation_id}")
}

pub(crate) async fn keep_made(db: &Db, place: &Place, conversation_id: &str, made: Option<(&str, &Value)>) -> Result<(), Error> {
    let purpose = made_calls(conversation_id);
    delete_sealed(db, &place.account_id, &purpose).await?;
    let mut data = None;
    if let Some((_, made)) = made {
        let text = stringify(made);
        let (mut rest, mut sealed) = (text.as_str(), Vec::new());
        while !rest.is_empty() {
            let (part, more) = rest.split_at(rest.floor_char_boundary(MOST_SEALED));
            sealed.push(secrets::put(db, PutSecret { purpose: purpose.clone(), value: part.to_owned(), sub_account_id: None }).await?);
            rest = more;
        }
        data = Some(stringify(&json!({ "at": made["at"], "agentId": made["agentId"], "contactId": made["contactId"], "sealed": sealed })));
    }
    let kept = rows(
        db,
        "UPDATE ai_agent_work SET data = CASE WHEN id = $4 AND data->'erased' IS NULL THEN coalesce(data, '{}'::jsonb) || jsonb_build_object('made', $5::jsonb) ELSE data - 'made' END
          WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND (id = $4 OR data ? 'made') RETURNING data ? 'made' AS made",
        madops_base::params![&place.sub_account_id, &place.account_id, conversation_id, made.map(|(work_id, _)| work_id), data],
    )
    .await?;
    if !kept.iter().any(|r| r.bool("made") == Some(true)) {
        delete_sealed(db, &place.account_id, &purpose).await?;
    }
    Ok(())
}

async fn made_before(db: &Db, place: &Place, thread: &ThreadRow, agent_id: &str, person_at: Option<i64>) -> Result<Value, Error> {
    let made = one(
        db,
        "SELECT data->'made' AS made FROM ai_agent_work WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND data->'made'->>'agentId' = $4 LIMIT 1",
        madops_base::params![&place.sub_account_id, &place.account_id, &thread.conversation_id, agent_id],
    )
    .await?
    .map(|r| r.value("made"));
    let Some(made) = made else { return Ok(Value::Null) };
    if made["at"].as_i64() <= thread.handed_back_at.max(person_at) {
        keep_made(db, place, &thread.conversation_id, None).await?;
        return Ok(Value::Null);
    }
    let mut text = String::new();
    for id in ids_of(&made["sealed"]) {
        text += &secrets::get(db, &id, &made_calls(&thread.conversation_id)).await?.ok_or_else(|| Error::other("Another turn changed the calls kept for this conversation while they were read."))?;
    }
    Ok(serde_json::from_str(&text)?)
}

async fn leave_until(db: &Db, place: &Place, now: i64, conversation_id: &str, contact_id: &str, message: Option<&Value>, until: i64) -> Result<(), Error> {
    let text = |key: &str| message.and_then(|m| m[key].as_str()).unwrap_or_default();
    leave(db, place, now, Left { conversation_id, contact_id, message_id: text("id"), at: text("at"), channel: text("channel") }).await?;
    schedule_back(db, conversation_id, now, until).await
}

fn unread_in(entries: &[Value], seen: Option<&str>, asked: &str) -> Vec<String> {
    let at = |m: &Value| m["at"].as_str().and_then(date_parse);
    let person_at = last_person_at(entries);
    let last = entries.iter().rfind(|m| from_customer(m)).and_then(|m| m["id"].as_str());
    let new = |id: &str| seen.map_or(Some(id) == last || id == asked, |seen| id > seen);
    let (unread, read): (Vec<&Value>, Vec<&Value>) = entries.iter().filter(|m| from_customer(m)).partition(|m| m["id"].as_str().is_some_and(new));
    let recent = read.into_iter().filter_map(at).max().map(|read| read - 3_600_000);
    unread
        .into_iter()
        .filter(|m| person_at.is_none() || at(m) > person_at)
        .filter(|m| m["id"].as_str() == Some(asked) || at(m) > recent)
        .filter_map(|m| m["id"].as_str().map(str::to_owned))
        .collect()
}

async fn schedule_back(db: &Db, conversation_id: &str, now: i64, at: i64) -> Result<(), Error> {
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some("conversation".into()),
            record_id: Some(conversation_id.to_owned()),
            data: Some(obj(json!({ "conversationId": conversation_id }))),
            now: Some(now),
            tool: Some(BACK_TOOL.into()),
            ..ScheduledEventInput::new(format!("live-ai-agents.back:{conversation_id}"), "live-ai-agents.back", at)
        },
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

pub(crate) struct Stopped {
    pub code: String,
    pub why: String,
}

pub(crate) async fn consent_stops(ctx: &Ctx, contact_id: Option<&str>, channel: &str, purpose: Option<&str>, to: Option<&str>) -> Result<Option<Stopped>, Error> {
    let mut ask = json!({ "channel": channel, "purpose": purpose.unwrap_or("informational:conversation"), "ai": true });
    if let Some(contact_id) = contact_id {
        ask["contactId"] = json!(contact_id);
    }
    match (channel, to) {
        ("live-chat", Some(chat)) => ask["destination"] = json!({ "handle": { "channel": channel, "value": chat } }),
        ("email", Some(email)) => ask["destination"] = json!({ "email": email }),
        ("sms" | "mms" | "whatsapp", Some(phone)) if phone.starts_with('+') => ask["destination"] = json!({ "phone": phone }),
        _ => {}
    }
    Ok(match ctx.tools().call("consent.check", ask).await? {
        CallResult::Ok { data, .. } if data["allowed"] == true => None,
        CallResult::Ok { data, .. } => Some(Stopped { code: data["refusal"].as_str().unwrap_or("consent").to_owned(), why: data["message"].as_str().unwrap_or("The consent check stopped it.").to_owned() }),
        CallResult::Err(error) => Some(Stopped { code: "unchecked".to_owned(), why: format!("The consent check could not run ({}), and nothing is sent without it.", error.message) }),
    })
}

async fn run_agent_turn(ctx: &Ctx, runtime: Runtime, work_id: &str, failed: Option<&str>, again: bool) -> Result<Value, Error> {
    let ai = crate::state::ai_of(ctx)?;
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
        let mine = w.str("contact_id").unwrap_or_default() == contact_id && w.str("agent_id").as_deref() == Some(agent_id.as_str());
        if w.string("kind") == "outbound" && w.str("conversation_id").is_none() && mine {
            return outbound_turn(ctx, calls, w).await;
        }
        if w.string("kind") == "booking-text" && mine {
            return booking_text_turn(ctx, calls, w).await;
        }
        if w.string("kind") == "rest" && w.str("conversation_id").is_none() && mine {
            return call_rest_turn(ctx, calls, w, failed).await;
        }
    }
    let Some(work) = work.filter(|w| w.str("conversation_id").is_some() && w.str("contact_id").as_deref() == Some(contact_id.as_str())) else { return Err(not_found().into()) };
    let work_kind = work.string("kind");
    let conversation_id = work.string("conversation_id");
    let thread = thread_of(db, &place, &conversation_id).await?;
    let quiet = |reason: String| {
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.turn.skipped", obj(json!({ "agentId": agent_id, "conversationId": conversation_id, "reason": reason }))));
        Ok::<Value, Error>(turn_answer(false, Some(reason), thread.as_ref().and_then(|t| t.log_id.clone())))
    };
    let Some(thread) = thread.clone().filter(|t| t.agent_id.as_deref() == Some(agent_id.as_str())) else { return quiet("Another agent answers this conversation now.".into()) };
    let Some(live) = live_definition(db, &place, &agent_id).await? else { return quiet("The agent is gone.".into()) };
    let def = live.def.clone();
    let version = live.version;
    let now = ctx.now();
    let message_id = work.str("message_id");
    let everything = entries_of(ctx, &conversation_id, ENTRIES_READ).await?;
    let mut entries = thread_with(everything.clone(), message_id.as_deref());
    let conversation = data_of(ctx.tools().call("conversations.get", json!({ "id": conversation_id, "markRead": false })).await?)?;
    let answered = entries.iter().find(|m| message_id.is_some() && m["id"].as_str() == message_id.as_deref()).or_else(|| last_inbound(&entries)).cloned();
    let mut two_sides = false;
    if let Some(chat) = answered.as_ref().filter(|_| conversation["contactVerified"] == false).map(|m| m["channel"] == "live-chat") {
        two_sides = entries.iter().any(|m| from_customer(m) && (m["channel"] == "live-chat") != chat);
        entries.retain(|m| if chat { m["channel"] == "live-chat" || !from_customer(m) } else { m["channel"] != "live-chat" });
    }
    let last_inbound = last_inbound(&entries).cloned();
    let someone_else = last_inbound.as_ref().and_then(someone_else);
    let before = if someone_else.is_some() { Value::Null } else { made_before(db, &place, &thread, &agent_id, last_person_at(&everything)).await? };
    let last_agent = entries.iter().rev().find(|m| m["direction"] == "outbound" && by_agent(m)).cloned();
    let mut in_question = asked_of(ctx, &conversation, &everything).await?;
    in_question.from = last_inbound.as_ref().and_then(|m| m["from"].as_str()).map(str::to_owned);
    if let Some(asker) = answered.as_ref().filter(|a| def["mode"] != "suggest" && last_inbound.as_ref().is_some_and(|last| other_phone(a, last))) {
        in_question.from = asker["from"].as_str().map(str::to_owned);
        in_question.channel = asker["channel"].as_str().map(str::to_owned);
    }
    if work_kind == "follow-up" {
        in_question.follow_up = Some(def["followUps"]["purpose"].as_str().unwrap_or("informational:conversation").to_owned());
    }
    let stop = stop_of(ctx, db, &place, &agent_id, Some(&thread), &in_question).await?;
    if work_kind == "rest" {
        if let Some(stop) = stop.filter(|s| matches!(s.code, "not-live" | "switched-off" | "contact-off")) {
            return quiet(stop.why);
        }
        return rest_turn(ctx, calls, &agent_id, &live.name, &thread, &everything, work_id).await;
    }
    let message_id = message_id.filter(|_| work_kind == "reply");
    let asking = entries.iter().find(|m| m["id"].as_str() == message_id.as_deref()).filter(|m| from_customer(m) && def["mode"] != "suggest").cloned();
    let phone = asking.as_ref().and_then(phone_of).map(str::to_owned);
    let others = before["phone"].as_str().zip(phone.as_deref()).is_some_and(|(kept, phone)| kept != phone);
    let mine = |m: &Value| !from_customer(m) || asking.as_ref().is_none_or(|asking| !other_phone(m, asking));
    let own: Vec<Value> = entries.iter().filter(|m| mine(m)).cloned().collect();
    let seen = seen_lasts(db, &place, &conversation_id).await?.into_iter().find(|id| entries.iter().find(|m| m["id"] == id.as_str()).is_none_or(mine));
    let unread = message_id.as_deref().map_or_else(Vec::new, |asked| unread_in(&own, seen.as_deref(), asked));
    let was_read = |id: &str| seen.as_deref().is_some_and(|seen| id <= seen);
    if unread.is_empty() && message_id.as_deref().is_some_and(was_read) {
        return Ok(kept(ctx, turn_answer(false, None, thread.log_id.clone())));
    }
    let message_id = message_id.map(|id| if was_read(&id) { unread.last().cloned().unwrap_or(id) } else { id });
    let of_id = |id: Option<&str>| entries.iter().find(|m| id.is_some() && m["id"].as_str() == id).cloned();
    let talked = of_id(message_id.as_deref()).is_some_and(|m| crate::agents::answers::talked_since(&entries, &m));
    if talked || message_id.as_deref().is_some_and(|id| written_since(&entries, id).into_iter().any(by_person)) {
        return quiet("A person answered it.".into());
    }
    let last_inbound = of_id(unread.last().map(String::as_str)).or_else(|| own.iter().rfind(|m| from_customer(m)).cloned());
    in_question.from = last_inbound.as_ref().and_then(|m| m["from"].as_str()).map(str::to_owned);
    let asked = of_id(message_id.as_deref()).or_else(|| last_inbound.clone());
    let waiting = waiting_of(db, &place, &conversation_id, in_question.person_at).await?;
    let channel = last_inbound.as_ref().and_then(|m| m["channel"].as_str().map(str::to_owned)).or_else(|| in_question.channel.clone()).unwrap_or_else(|| "sms".to_owned());
    let live_chat = channel == "live-chat";
    if let Some(id) = last_inbound.as_ref().filter(|_| live_chat).and_then(|m| m["id"].as_str()) {
        calls.answers_chat(id);
    }
    match stop.filter(Stop::ends_turn) {
        Some(Stop { until: Some(until), why, .. }) if message_id.is_some() => {
            leave_until(db, &place, now, &conversation_id, &contact_id, asked.as_ref(), until).await?;
            return quiet(why);
        }
        Some(stop) if stop.code == "person" => {
            keep_made(db, &place, &conversation_id, None).await?;
            return quiet(stop.why);
        }
        Some(stop) if message_id.is_none() => return quiet(stop.why),
        Some(stop) if failed.is_none() => return Err(ToolError::new(ErrorCode::Forbidden, stop.why).into()),
        _ => {}
    }
    if let Some(reason) = failed {
        if again {
            let age = asked.as_ref().and_then(|m| m["at"].as_str().and_then(date_parse)).map_or(0, |at| now - at);
            leave_until(db, &place, now, &conversation_id, &contact_id, asked.as_ref(), now + TRY_AGAIN_MS.max(age / 4)).await?;
        }
        if waiting.is_some() || def["mode"] == "suggest" {
            if again && waiting.is_some() {
                return quiet(reason.to_owned());
            }
            unanswered(ctx, db, &place, &thread, &agent_id, reason, true).await?;
            return Ok(turn_answer(false, Some(reason.to_owned()), thread.log_id.clone()));
        }
        return give_up(ctx, calls, &thread, &live, live_chat, reason, again, someone_else.is_some() || others).await;
    }
    if work_kind == "follow-up" {
        if someone_else.is_some() {
            return quiet("Someone else wrote last.".into());
        }
        if waiting.is_some() {
            return quiet("The conversation waits for a person.".into());
        }
        if person_since(in_question.person_at, Some(&thread)) {
            return quiet("A person has written since.".into());
        }
        let follow_ups = &def["followUps"];
        if follow_ups.is_null() || thread.follow_ups_sent as f64 >= follow_ups["max"].as_f64().unwrap_or(0.0) {
            return quiet("No follow-up is due.".into());
        }
        if let (Some(i), Some(a)) = (&last_inbound, &last_agent) {
            let t = |m: &Value| m["at"].as_str().and_then(date_parse).map_or(f64::NAN, |t| t as f64);
            if t(i) > t(a) {
                return quiet("The Contact wrote since.".into());
            }
        }
    }
    if signed_in_member(last_inbound.as_ref(), &contact_id) {
        calls.proven("member-sign-in");
    }
    let known = contact_for(ctx, &contact_id, &def, false).await?;
    let by_code = live_chat && proven_by_code(ctx, &contact_id, &conversation_id, last_inbound.as_ref().and_then(|m| m["from"].as_str()).unwrap_or_default()).await?;
    if by_code {
        calls.proven("chat-code");
    }
    let unverified = unverified_sender(last_inbound.as_ref(), &known.addresses).filter(|_| !by_code);
    let hidden = others || !before.is_null() && before["unverified"].is_null() && (unverified.is_some() || before["contactId"] != contact_id.as_str());
    let before = if hidden { json!({ "workId": before["workId"], "contactId": before["contactId"], "calls": before["calls"] }) } else { before };
    if own_address_only(&everything, &known.addresses) {
        calls.proven("own-address");
    }
    let mut contact = if unverified.is_none() { known.prompt.clone() } else { PromptContact { first_name: None, time_zone: None, fields: Map::new() } };
    let visitor_id = last_inbound.as_ref().filter(|_| live_chat).and_then(|m| m["from"].as_str()?.strip_prefix("visitor-")).map(str::to_owned);
    let typed = match &visitor_id {
        Some(id) => ctx.tools().call("live-chat.details.get", json!({ "visitorId": id })).await?.into_result().unwrap_or_default(),
        None => Value::Null,
    };
    if let Some(name) = typed["firstName"].as_str() {
        contact.first_name = Some(name.to_owned());
    }
    for key in ["firstName", "lastName", "email", "phone"] {
        if let Some(field) = contact.fields.get_mut(key).filter(|_| typed[key].is_string()) {
            *field = typed[key].clone();
        }
    }
    let visits_unread = if unverified.is_none() { add_visits(ctx, &def, &contact_id, &mut contact.fields).await } else { None };
    let reply_account = if work_kind == "reply" { asked.as_ref() } else { last_inbound.as_ref() }.and_then(|m| m["channelAccountId"].as_str()).map(str::to_owned);
    let prompt = filled_prompt(ctx, &def, Some(&contact)).await?;
    let mut lines = transcript_of(&if unverified.is_none() && !by_code { entries.clone() } else { sender_thread(&entries, last_inbound.as_ref()) });
    let look = work_kind == "reply" && message_id.as_deref().is_none_or(|id| !written_since(&entries, id).is_empty());
    let agent_at = last_agent.as_ref().and_then(|a| a["at"].as_str().and_then(date_parse));
    let new_lines: Vec<Value> = lines
        .iter()
        .filter(|l| work_kind == "reply" && l.said.from == "contact" && own.iter().any(|m| m["id"] == l.id.as_str()) && date_parse(&l.said.at).is_some_and(|t| agent_at.is_none_or(|a| t > a) || unread.contains(&l.id)))
        .map(|l| json!({ "at": l.said.at, "from": l.said.from, "text": in_words(l) }))
        .collect();
    if work_kind == "reply" && !look {
        let open = |l: &Line| unread.contains(&l.id) && written_since(&entries, &l.id).is_empty();
        let last = lines.iter().rposition(open).or_else(|| lines.iter().rposition(|l| l.said.from == "contact"));
        let (open, before): (Vec<_>, Vec<_>) = lines.into_iter().enumerate().partition(|(i, l)| Some(*i) == last || open(l));
        lines = before.into_iter().chain(open).map(|(_, l)| l).collect();
    }
    let unheard = with_files(ctx, &mut lines, &ai.gateway.runs_on(ctx, def["model"].as_str()).await?).await?;
    let clock = agent_clock(ctx, &def).await?;
    let def = bookable(&def, !clock.calendars.is_empty(), &clock.own_tools);
    let profile = business_profile(ctx).await?;
    let waits = match &waiting {
        Some(waiting) if someone_else.is_none() && !waiting.agent_failed() && hands_off(&def) => waiting_fact(ctx, waiting, if two_sides { "" } else { &waiting.why }, &clock).await?,
        _ => String::new(),
    };
    let knowledge = reading::known(ctx, &ids_of(&def["knowledgeBaseIds"]), WHOLE).await?;
    let greeting = greeting_of(&def, !entries.iter().any(written_to_them) && (unverified.is_some() || never_talked(ctx, &contact_id, Some(&conversation_id)).await?));
    let system = system_prompt(SystemPrompt {
        knowledge: &knowledge,
        name: &live.name,
        def: &def,
        prompt: &prompt,
        contact: &contact,
        channel: &channel,
        live_chat,
        typed: &typed,
        unverified: unverified.as_deref(),
        clock: Some(&clock),
        profile: &profile,
    }) + &waits;
    let mut messages = vec![ModelMessage::new("system", system.clone() + &greeting_fact(greeting.as_deref()))];
    let said: Vec<TranscriptLine> = lines.iter().map(|l| l.said.clone()).collect();
    let after = lines.last().map(|l| l.id.clone());
    let same = |key: &str| Some(&before[key]).filter(|_| before["workId"] == work_id);
    calls.seq.store(same("calls").and_then(Value::as_i64).unwrap_or(0), Ordering::SeqCst);
    let earlier = before["messages"].as_array().cloned().unwrap_or_default();
    let made_after = |id: Option<&str>| -> Vec<ModelMessage> {
        earlier.iter().filter(|m| m["after"].as_str() == id).map(|m| ModelMessage::new(m["role"].as_str().unwrap_or_default(), m["content"].as_str().unwrap_or_default())).collect()
    };
    let mut places: Vec<usize> = Vec::new();
    for (message, line) in transcript_messages(&said).into_iter().zip(lines) {
        places.push(messages.len());
        messages.push(ModelMessage { files: line.files, ..message });
        if after.as_ref() != Some(&line.id) {
            messages.extend(made_after(Some(&line.id)));
        }
    }
    if work_kind == "follow-up" {
        messages.push(ModelMessage::new("user", "The customer has gone quiet. Write the follow-up message."));
    }
    messages.extend(made_after(after.as_deref()));
    let unheard: Vec<(usize, ModelFile)> = unheard.into_iter().map(|(line, note)| (places[line], note)).collect();
    let keeping = (someone_else.is_none() && !hidden).then(|| Keeping { conversation_id: conversation_id.clone(), phone, after, at: now, earlier });
    let registry = runtime.registry().clone();
    let connected = connector_specs(db, ctx, &agent_id).await?;
    let connectors: Vec<String> = connected.iter().map(|c| c.name.clone()).collect();
    let suggesting = def["mode"] == "suggest" && work_kind == "reply";
    let read = if work_kind == "reply" { own.iter().filter(|m| from_customer(m)).filter_map(|m| m["id"].as_str()).max().map(str::to_owned) } else { None };
    let notice = if last_agent.is_none() && live_chat {
        widget_rules(ctx, thread.channel_account_id.as_deref()).await?.and_then(|w| w["aiNotice"].as_str().map(|n| js_trim(n).to_owned())).filter(|n| !n.is_empty())
    } else {
        None
    };
    let mut tools = offered_tools(&registry, &def, live_chat, &knowledge);
    tools.extend(connected);
    let mut made: Vec<Value> = Vec::new();
    let mut noted: Vec<String> = Vec::new();
    if unverified.is_some() {
        let logged = rows(
            db,
            "SELECT c FROM ai_agent_log l, jsonb_array_elements(l.tool_calls) WITH ORDINALITY AS t(c, n)
             WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.conversation_id = $3 AND l.started_at >= $4::timestamptz - interval '1 hour'
               AND l.agent_id IN (SELECT id FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2) AND c->>'tool' = ANY ($5::text[]) ORDER BY l.started_at, l.id, n",
            madops_base::params![&place.sub_account_id, &place.account_id, &conversation_id, conversation["createdAt"].as_str().unwrap_or("-infinity"), Param::array(&MADE_BY.map(str::to_owned))],
        )
        .await?;
        made.extend(logged.iter().map(|r| r.value("c")));
        noted.extend(wishes(&made));
    }
    made.extend(turn_of(&before["done"]).tool_calls);
    made.retain(|call| call["outcome"] == "done");
    let of = |tools: &[&str], key: &str| -> Vec<String> { made.iter().filter(|c| tools.iter().any(|tool| c["tool"] == *tool)).filter_map(|c| c["result"][key].as_str().map(str::to_owned)).collect() };
    let booked_here = of(&["calendars.bookings.create", "calendars.waitlist.join"], "id");
    let mut given_here: Map<String, Value> = typed.as_object().into_iter().flatten().filter(|(_, v)| v.is_string()).map(|(k, v)| (k.clone(), v.clone())).collect();
    for call in &made {
        given_here.extend(call["tool"].as_str().filter(|t| ["contacts.update", OPPORTUNITY_UPDATE].contains(t)).map(|tool| fields_given(tool, &call["input"], &call["result"])).unwrap_or_default());
    }
    let from = last_inbound.as_ref().and_then(|m| m["from"].as_str()).unwrap_or_default();
    let made_contact = live_chat && same("contactId").is_none_or(|id| *id == contact_id.as_str()) && known.row["createdAt"].as_str().and_then(date_parse).is_some_and(|at| ctx.now() - at < OWN_FOR_MS) && chat_made(db, &place, &contact_id, Some(from)).await?;
    let mut on_file = Map::new();
    if made_contact {
        if tools.iter().any(|t| t.name == OPPORTUNITY_UPDATE) {
            let open = json!({ "all": [{ "field": "linked.contact", "op": "is", "value": contact_id }, { "field": "status", "op": "is", "value": "open" }] });
            let found = data_of(ctx.tools().call("opportunities.list", json!({ "filter": open, "limit": 2, "count": false })).await?)?;
            on_file.extend(found["opportunities"].as_array().filter(|all| all.len() == 1).map(|all| (OPPORTUNITY_UPDATE.to_owned(), all[0].clone())));
        }
        on_file.insert("contacts.update".into(), known.row.clone());
    }
    let mut turn = TurnContext {
        agent_id: agent_id.clone(),
        agent_name: live.name.clone(),
        definition: def.clone(),
        contact_id: contact_id.clone(),
        conversation_id: Some(conversation_id.clone()),
        time_zone: contact.time_zone.clone(),
        live_chat,
        answers: last_inbound.as_ref().filter(|m| m["mailboxId"].is_null() && !m["comment"].is_object()).and_then(|m| m["id"].as_str()).map(str::to_owned),
        visitor_id,
        call_id: None,
        unverified: unverified.clone().or_else(|| same("unverified").and_then(Value::as_str).map(str::to_owned)),
        on_file,
        phone: known.phone.clone(),
        given_here,
        tool_of: Some(registry.clone()),
        messages,
        files: Vec::new(),
        tools,
        connectors: connectors.clone(),
        max_calls: TURN_CALLS,
        now: Some(ctx.now()),
        people: everyone_on(&clock.calendars),
        booked_here,
        done: turn_of(&before["done"]),
    };
    let answered_at = in_question.from.clone().filter(|from| channel == "email" || (work_kind == "reply" && matches!(channel.as_str(), "sms" | "mms" | "whatsapp") && from.starts_with('+')));
    let answering = someone_else.clone().filter(|_| unverified.is_some() && last_inbound.as_ref().is_some_and(proven));
    let job = (calls.clone(), (answered_at, answering), agent_id.clone(), live.name.clone(), work_id.to_owned(), work_kind.clone(), conversation_id.clone(), unheard, notice.clone(), suggesting, greeting, def.clone(), channel.clone(), reply_account.clone(), version, (look, message_id.clone(), system, keeping), (read, last_inbound.as_ref().map(|m| m["id"].clone())));
    let done = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let (calls, (answered_at, answering), agent_id, name, work_id, work_kind, conversation_id, unheard, notice, suggesting, mut greeting, def, channel, reply_account, version, (mut look, message_id, system, keeping), (read, answers)) = job;
                    let ports = AgentPorts { asker: Asker::Calls(calls.clone()), choice: choice_of(&def), runner: Runner::Agent { calls: calls.clone() }, agent_id: agent_id.clone(), name: name.clone(), turn_id: work_id.clone(), max_calls: TURN_CALLS, connectors, dry_run: false, subject: None, keeping };
                    let did = turn.done.clone();
                    let watch = Watch { message_id: message_id.filter(|_| !look && work_kind == "reply"), spent: did.cost.iter().cloned().collect(), ..Watch::default() };
                    let ports = ReplyPorts { ports, calls: calls.clone(), conversation_id: conversation_id.clone(), watch: std::sync::Mutex::new(watch) };
                    for (place, note) in &unheard {
                        let heard = written_out(&calls, note).await?;
                        let content = &mut turn.messages[*place].content;
                        *content = if content.is_empty() { heard } else { format!("{content}\n{heard}") };
                    }
                    let held = |why: &str| Ok(json!({ "result": turn_value(&TurnResult { text: None, cost: ports.cost(), ..did.clone() }), "unsent": why, "held": true, "replied": false, "read": read }));
                    let result = loop {
                        if look {
                            let open = ports.still_open(&turn.messages).await?;
                            if open.is_empty() {
                                return held("Nothing the customer wrote still waited for an answer, so the agent wrote nothing.");
                            }
                            turn.messages.push(ModelMessage::new("user", format!("This customer still waits for an answer to: {}. Answer that; the rest is settled.", open.join("; "))));
                        }
                        let turned = run_turn(&mut turn, &ports).await;
                        let stopped = ports.watch().seen.take();
                        let meanwhile = match stopped {
                            Some(meanwhile) => meanwhile,
                            None => {
                                let result = TurnResult { cost: ports.cost(), ..turned? };
                                if answered_nothing(&result) {
                                    let why = match result.failed.as_deref() {
                                        None => "The AI model wrote no answer.",
                                        Some(NO_ANSWER) => "The AI model gave no answer.",
                                        Some(why) => why,
                                    };
                                    return Ok(json!({ "result": turn_value(&result), "failed": why, "held": true, "replied": false }));
                                }
                                if result.text.as_deref().is_none_or(|t| js_trim(t).is_empty()) {
                                    return Ok(json!({ "result": turn_value(&result), "replied": false, "read": read }));
                                }
                                match ports.meanwhile().await? {
                                    None => break result,
                                    Some(Meanwhile::Person) => return Ok(json!({ "result": turn_value(&result), "unsent": "A person answers here now, so the agent's reply was not sent.", "held": true, "replied": false, "read": read })),
                                    Some(written) => written,
                                }
                            }
                        };
                        let Meanwhile::Written(written) = meanwhile else { return held("A person answers here now, so the agent did nothing.") };
                        turn.messages[0].content.clone_from(&system);
                        turn.messages.extend(written.into_iter().filter(|text| !text.is_empty()).map(|text| ModelMessage::new("assistant", text)));
                        let spent = std::mem::take(&mut ports.watch().spent);
                        *ports.watch() = Watch { spent, ..Watch::default() };
                        (look, greeting) = (true, None);
                    };
                    let opening = greeting.map(|g| format!("{g}\n\n")).unwrap_or_default();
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
                        } else if channel == "email" {
                            m.insert("channel".into(), json!(channel));
                        }
                    };
                    if let Some(n) = notice.as_ref().filter(|_| !suggesting) {
                        let mut ask = obj(json!({ "conversationId": conversation_id }));
                        on_account(&mut ask);
                        ask.insert("body".into(), json!(n));
                        ask.insert("unproven".into(), json!(unproven(&turn)));
                        ask.insert("ai".into(), ai.clone());
                        let told = calls.run("conversations.send", Value::Object(ask), Some(calls.op(&[json!("notice"), json!(n)]))).await;
                        if let CallResult::Err(error) = told {
                            if !refused_by_channel(&error) {
                                return Err(error.into());
                            }
                        }
                    }
                    let sent = if suggesting {
                        calls.run("conversations.drafts.save", json!({ "conversationId": conversation_id, "body": body, "unproven": unproven(&turn), "answers": answers }), Some(calls.op(&[json!("draft"), json!(body), json!(answers)]))).await
                    } else {
                        let mut ask = obj(json!({ "conversationId": conversation_id }));
                        on_account(&mut ask);
                        if let Some(to) = answered_at {
                            ask.insert("to".into(), json!(to));
                        }
                        ask.insert("body".into(), json!(body));
                        ask.insert("unproven".into(), json!(unproven(&turn)));
                        ask.insert("ai".into(), ai);
                        if !result.buttons.is_empty() {
                            ask.insert("buttons".into(), Value::Array(result.buttons.clone()));
                        }
                        if work_kind == "follow-up" && !def["followUps"].is_null() {
                            if let Some(purpose) = def["followUps"].get("purpose") {
                                ask.insert("purpose".into(), purpose.clone());
                            }
                        }
                        calls.reply(Value::Object(ask), answering, calls.op(&[json!("reply"), json!(body)])).await
                    };
                    let sent = data_of(sent)?;
                    let unsent = (sent["statusReason"] == "consent").then(|| sent["statusDetail"].clone());
                    if unsent.is_none() && matches!(sent["status"].as_str(), Some("blocked" | "failed")) {
                        return Err(ToolError::invalid(sent["statusDetail"].as_str().unwrap_or("The reply could not be sent.")).into());
                    }
                    Ok(json!({ "result": turn_value(&result), "unsent": unsent, "replied": unsent.is_none() && (def["mode"] != "suggest" || work_kind != "reply"), "read": read }))
                })
            }),
            Some(OutsideOptions { limit_seconds: Some(10), again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    let result = turn_of(&done["result"]);
    let replied = done["replied"] == true;
    let tx = db_of(ctx)?;
    let log_id = thread_of(tx, &place, &conversation_id).await?.and_then(|t| t.log_id).or_else(|| thread.log_id.clone());
    let mine = match &log_id {
        None => None,
        Some(id) => one(
            tx,
            "SELECT id, tool_calls FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND agent_id = $4 AND contact_id IS NOT DISTINCT FROM $5::uuid",
            madops_base::params![&place.sub_account_id, &place.account_id, id, &agent_id, &contact_id],
        )
        .await?,
    };
    let did_before = call_did(mine.as_ref().and_then(|r| r.value("tool_calls").as_array().cloned()).unwrap_or_default().as_slice());
    let log_entry_id = match mine {
        Some(entry) => entry.string("id"),
        None => open_entry(tx, &place, NewEntry { id: None, agent_id: &agent_id, kind: "conversation", test: false, contact_id: Some(contact_id.clone()), conversation_id: Some(conversation_id.clone()), version, at: now }).await?,
    };
    let at = iso_ms(now);
    let did = call_did(&result.tool_calls);
    let reached = |goal: &Value, (booking, fields): &(Option<String>, Vec<String>)| {
        let has = |key: &str| fields.iter().any(|f| f == key || f.strip_prefix("fields.") == Some(key));
        match goal["kind"].as_str().unwrap_or_default() {
            "booking" => booking.is_some(),
            kind @ ("email" | "phone") => has(kind),
            "field" => goal["field"].as_str().is_some_and(has),
            _ => false,
        }
    };
    let all_goals = def["instructions"]["goals"].as_array().cloned().unwrap_or_default();
    let new_goals: Vec<&Value> = all_goals.iter().filter(|g| reached(g, &did) && !reached(g, &did_before)).collect();
    let mut transcript = if done["held"] == true { Vec::new() } else { new_lines };
    let unsent = done["unsent"].as_str().map(str::to_owned);
    if let Some(text) = result.text.as_ref().filter(|t| !t.is_empty() && unsent.is_none()) {
        transcript.push(json!({ "at": at, "from": "agent", "text": text }));
    }
    let timeline = unsent.iter().map(String::as_str).chain(clock.unread.iter().copied()).chain(visits_unread).map(|why| json!({ "at": at, "kind": "warning", "warning": js_slice(why, 500) })).collect();
    let words = last_inbound.as_ref().and_then(|m| m["body"].as_str()).filter(|b| !js_trim(b).is_empty()).unwrap_or_default();
    let language = if words.is_empty() { None } else { language_of(words).await };
    let outcome = result.handoff.as_ref().map(|(_, o)| o.as_str());
    let asked_person = matches!(outcome, Some("person" | "waiting" | "ticket"));
    let reason = result.tool_calls.iter().rev().find(|c| c["tool"] == HAND_OFF && c["outcome"] == "done").and_then(|c| c["input"]["reason"].as_str()).unwrap_or_default();
    append_entry(
        tx,
        &place,
        &log_entry_id,
        Append {
            transcript,
            timeline,
            tool_calls: result.tool_calls.clone(),
            knowledge: result.knowledge.clone(),
            goals: new_goals.iter().map(|g| json!({ "kind": g["kind"], "at": at })).collect(),
            handoffs: result.handoff.as_ref().map(|(to, _)| vec![if asked_person { json!({ "to": to, "at": at, "why": reason }) } else { json!({ "to": to, "at": at }) }]).unwrap_or_default(),
            cost: result.cost.clone(),
            language,
            ..Append::default()
        },
    )
    .await?;
    let mut asked: Vec<String> = Vec::new();
    for wish in wishes(&result.tool_calls) {
        if live_chat && unverified.is_some() && !noted.contains(&wish) && !asked.contains(&wish) {
            asked.push(wish);
        }
    }
    if !asked.is_empty() {
        let body = format!("Asked for in the website chat, and not changed on this Contact:\n{}", asked.join("\n"));
        ctx.tools().call("conversations.comments.add", json!({ "conversationId": conversation_id, "body": body })).await?;
    }
    let ended = new_goals.iter().any(|g| g["then"] == "end");
    let handed_to = if outcome == Some("agent") { result.handoff.as_ref().map(|(to, _)| to.clone()) } else { None };
    set_thread(
        ctx,
        tx,
        &place,
        &thread,
        ThreadChange {
            state: ended.then(|| "goal".to_owned()),
            agent_id: Some(handed_to.clone().unwrap_or_else(|| agent_id.clone())),
            handed_to: handed_to.clone(),
            log_id: Some(log_entry_id.clone()),
            last_agent_at: replied.then_some(now),
            follow_ups_sent: Some(if work_kind == "follow-up" { thread.follow_ups_sent + i64::from(replied) } else { 0 }),
        },
    )
    .await?;
    if someone_else.is_none() && !hidden {
        keep_made(tx, &place, &conversation_id, None).await?;
    }
    if let Some(why) = done["failed"].as_str() {
        let mut out = turn_answer(false, Some(why.to_owned()), Some(log_entry_id));
        out["failed"] = json!(why);
        return Ok(out);
    }
    if let Some(read) = done["read"].as_str() {
        tx.execute(
            "UPDATE ai_agent_work SET data = coalesce(data, '{}'::jsonb) || jsonb_build_object('seen', $4::text) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            madops_base::params![&place.sub_account_id, &place.account_id, work_id, read],
        )
        .await?;
    }
    if replied && someone_else.is_none() && !asked_person && waiting.as_ref().is_some_and(Waiting::agent_failed) {
        crate::agents::answers::end_waits(tx, &place, &conversation_id, now).await?;
        cancel_events(tx, &waiting_key(&conversation_id)).await?;
    }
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
        if !follow_ups.is_null() && !ended && !asked_person && waiting.as_ref().is_none_or(Waiting::agent_failed) && (sent_so_far as f64) < follow_ups["max"].as_f64().unwrap_or(0.0) {
            let after = follow_ups["after"].as_array().cloned().unwrap_or_default();
            let at_index = (sent_so_far as usize).min(after.len().saturating_sub(1));
            if let Some(silence) = after.get(at_index).filter(|s| !s.is_null()) {
                schedule_follow_up(tx, &conversation_id, now, silence_ms(silence)).await?;
            }
        } else {
            cancel_events(tx, &follow_up_key(&conversation_id)).await?;
        }
    }
    Ok(turn_answer(replied, unsent, Some(log_entry_id)))
}

async fn give_up(ctx: &Ctx, calls: Arc<AgentCalls>, thread: &ThreadRow, live: &LiveDefinition, live_chat: bool, reason: &str, again: bool, someone_else: bool) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let agent_id = ctx.tenant.principal.id.clone();
    let conversation_id = thread.conversation_id.clone();
    let ask = json!({ "conversationId": conversation_id, "to": "person", "reason": js_slice(reason, 1_000) });
    let message = if live_chat { Some(words(place_language(db, &place).await?, if hands_off(&live.def) { "server.agent.takeMessage" } else { "server.agent.cantAnswer" }, &[])) } else { None };
    let handed = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let handed = data_of(calls.run(HAND_OFF, ask, Some(calls.op(&[json!("over")]))).await)?;
                    if let Some(message) = message {
                        let said = calls.run("conversations.send", json!({ "conversationId": conversation_id, "channel": "live-chat", "body": message }), Some(calls.op(&[json!("over"), json!("message")]))).await;
                        if let CallResult::Err(error) = said
                            && matches!(error.code, ErrorCode::Internal | ErrorCode::OperationInProgress)
                        {
                            return Err(error.into());
                        }
                    }
                    Ok(handed)
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    let now = ctx.now();
    let entry = match &thread.log_id {
        Some(id) => one(db, "SELECT id FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND agent_id = $4", madops_base::params![&place.sub_account_id, &place.account_id, id, &agent_id]).await?.map(|r| r.string("id")),
        None => None,
    };
    let log_entry_id = match entry {
        Some(id) => id,
        None => open_entry(db, &place, NewEntry { id: None, agent_id: &agent_id, kind: "conversation", test: false, contact_id: Some(thread.contact_id.clone()), conversation_id: Some(thread.conversation_id.clone()), version: live.version, at: now }).await?,
    };
    let did = if again || someone_else { TurnResult::default() } else { turn_of(&made_before(db, &place, thread, &agent_id, None).await?["done"]) };
    let at = iso_ms(now);
    let warning = js_slice(&format!("No reply to the customer's message: {reason} A person was asked to answer."), 500);
    append_entry(
        db,
        &place,
        &log_entry_id,
        Append {
            handoffs: vec![json!({ "to": handed["assigneeId"].as_str().unwrap_or("person"), "at": at, "why": if again { MODEL_AWAY } else { NOT_ANSWERED } })],
            timeline: vec![json!({ "at": at, "kind": "warning", "warning": warning })],
            tool_calls: did.tool_calls,
            knowledge: did.knowledge,
            cost: did.cost,
            ..Append::default()
        },
    )
    .await?;
    set_thread(ctx, db, &place, thread, ThreadChange { log_id: Some(log_entry_id.clone()), ..ThreadChange::default() }).await?;
    if !again && !someone_else {
        keep_made(db, &place, &thread.conversation_id, None).await?;
    }
    Ok(turn_answer(false, Some(reason.to_owned()), Some(log_entry_id)))
}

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
    if let Some(why) = switched_off(ctx).await? {
        return Ok(quiet(&why));
    }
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
    if let Some(Stopped { why, .. }) = consent_stops(ctx, Some(&contact_id), &channel, work.str("purpose").as_deref(), None).await? {
        return Ok(quiet(&why));
    }
    let contact = contact_for(ctx, &contact_id, &def, false).await?;
    let prompt = filled_prompt(ctx, &def, Some(&contact.prompt)).await?;
    let clock = agent_clock(ctx, &def).await?;
    let def = bookable(&def, !clock.calendars.is_empty(), &clock.own_tools);
    let profile = business_profile(ctx).await?;
    let words = channel_words(&channel);
    let by_email = channel == "email";
    let greeting = greeting_of(&def, never_talked(ctx, &contact_id, None).await?);
    let opening = "The business enrolled this customer with you, and you write first. Write the opening message.";
    let messages = vec![
        ModelMessage::new("system", system_prompt(SystemPrompt { knowledge: &Known::Nothing, name: &live.name, def: &def, prompt: &prompt, contact: &contact.prompt, channel: &words, live_chat: false, typed: &Value::Null, unverified: None, clock: Some(&clock), profile: &profile }) + &greeting_fact(greeting.as_deref())),
        ModelMessage::new("user", opening),
    ];
    let fallback_subject = if by_email { format!("{} from {}", live.name, business_name(ctx).await?) } else { String::new() };
    let (name, work_id, purpose) = (live.name.clone(), work.string("id"), work.str("purpose"));
    let (send_channel, to_contact, from_account) = (channel.clone(), contact_id.clone(), channel_account_id.clone());
    let (agent, choice) = (agent_id.clone(), choice_of(&def));
    let wrote = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let ports = AgentPorts { asker: Asker::Calls(calls.clone()), choice, runner: Runner::Agent { calls: calls.clone() }, agent_id: agent, name, turn_id: work_id, max_calls: 1, connectors: Vec::new(), dry_run: false, subject: (send_channel == "email").then(Default::default), keeping: None };
                    let (reply, cost) = ports.model(&messages, &[], &[]).await?;
                    let text = if reply.kind() == "text" { js_trim(reply.text().unwrap_or_default()).to_owned() } else { String::new() };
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
                        let subject = ports.written_subject().unwrap_or(fallback_subject);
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
    for why in &clock.unread {
        note_on_entry(db_of(ctx)?, &place, &log_entry_id, &agent_id, json!({ "at": iso_ms(now), "kind": "warning", "warning": why })).await?;
    }
    Ok(turn_answer(true, None, Some(log_entry_id)))
}

async fn booking_text_turn(ctx: &Ctx, calls: Arc<AgentCalls>, work: &Row) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let data = work.value("data");
    let call_id = data["callId"].as_str().map(str::to_owned);
    let body = data["body"].as_str().map(str::to_owned);
    let (Some(call_id), Some(body), Some(contact_id), Some(account_id)) = (call_id.clone(), body, work.str("contact_id"), work.str("channel_account_id")) else {
        return Ok(kept(ctx, turn_answer(false, Some("Nothing to text.".into()), call_id)));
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
        if error.code == ErrorCode::Internal || error.code == ErrorCode::OperationInProgress {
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
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.booking.texted", obj(json!({ "agentId": work.str("agent_id"), "logEntryId": call_id, "sent": error.is_none() }))));
    db.query("UPDATE ai_agent_work SET data = data - 'body' WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", madops_base::params![&place.sub_account_id, &place.account_id, work.string("id")]).await?;
    Ok(turn_answer(error.is_none(), error, Some(call_id)))
}

async fn hand_off(ctx: &Ctx, runtime: Runtime, task: &str) -> Result<Value, Error> {
    let ai = crate::state::ai_of(ctx)?;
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
    if let Some(why) = switched_off(ctx).await? {
        return Ok(failed(why, Vec::new(), None));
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
    if let Some(Stopped { why, .. }) = consent_stops(ctx, Some(&contact_id), from["channel"].as_str().unwrap_or_default(), None, None).await? {
        return Ok(failed(why, Vec::new(), None));
    }
    let mut contact = contact_for(ctx, &contact_id, &def, true).await?;
    if contact.visitor_data {
        return Ok(failed("The Contact details used by this Live AI agent contain website visitor data. Use an agent step with tools so a person can approve writes.".into(), Vec::new(), None));
    }
    let visits_unread = add_visits(ctx, &def, &contact_id, &mut contact.prompt.fields).await;
    let prompt = filled_prompt(ctx, &def, Some(&contact.prompt)).await?;
    let from_channel = from["channel"].as_str().unwrap_or_default().to_owned();
    let channel = channel_words(&from_channel);
    let clock = agent_clock(ctx, &def).await?;
    let def = bookable(&def, !clock.calendars.is_empty(), &clock.own_tools);
    let profile = business_profile(ctx).await?;
    let greeting = greeting_of(&def, never_talked(ctx, &contact_id, None).await?);
    let knowledge = reading::known(ctx, &ids_of(&def["knowledgeBaseIds"]), WHOLE).await?;
    let unverified = ctx.tenant.work.as_ref().map(|_| TASK_FROM_CHAT);
    let messages = vec![
        ModelMessage::new("system", system_prompt(SystemPrompt { knowledge: &knowledge, name: &live.name, def: &def, prompt: &prompt, contact: &contact.prompt, channel: &channel, live_chat: false, typed: &Value::Null, unverified, clock: Some(&clock), profile: &profile }) + &greeting_fact(greeting.as_deref())),
        ModelMessage::new(
            "user",
            format!(
                "The business's workflow hands you this task about this customer:\n{task}\n\nDo it with your tools. Then write the message the customer gets from you by {channel} about it."
            ),
        ),
    ];
    let fallback_subject = if from_channel == "email" { format!("{} from {}", live.name, business_name(ctx).await?) } else { String::new() };
    let connected = connector_specs(db, ctx, &agent.id).await?;
    let connectors: Vec<String> = connected.iter().map(|c| c.name.clone()).collect();
    let calls = Arc::new(AgentCalls::new(runtime.clone(), ctx.tenant.clone(), &key));
    let mut tools = offered_tools(runtime.registry(), &def, false, &knowledge);
    tools.retain(|t| t.name != STOP_WRITING);
    tools.extend(connected);
    let mut turn = TurnContext {
        agent_id: agent.id.clone(),
        agent_name: live.name.clone(),
        definition: def.clone(),
        contact_id: contact_id.clone(),
        conversation_id: None,
        time_zone: contact.prompt.time_zone.clone(),
        live_chat: false,
        answers: None,
        visitor_id: None,
        call_id: None,
        unverified: unverified.map(str::to_owned),
        on_file: Map::new(),
        phone: None,
        given_here: Map::new(),
        tool_of: Some(runtime.registry().clone()),
        messages,
        files: Vec::new(),
        tools,
        connectors: connectors.clone(),
        max_calls: TURN_CALLS,
        now: Some(ctx.now()),
        people: everyone_on(&clock.calendars),
        booked_here: Vec::new(),
        done: TurnResult::default(),
    };
    let (name, agent_key, to_contact, from_id) = (live.name.clone(), agent.id.clone(), contact_id.clone(), from["id"].as_str().unwrap_or_default().to_owned());
    let (turn_key, choice) = (format!("task:{key}"), choice_of(&def));
    let done = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let ports = AgentPorts { asker: Asker::Calls(calls.clone()), choice, runner: Runner::Agent { calls: calls.clone() }, agent_id: agent_key, name, turn_id: turn_key, max_calls: TURN_CALLS, connectors, dry_run: false, subject: (from_channel == "email").then(Default::default), keeping: None };
                    let result = run_turn(&mut turn, &ports).await?;
                    let text = result.text.as_deref().map(js_trim).unwrap_or("").to_owned();
                    if text.is_empty() {
                        return Ok(json!({ "result": turn_value(&result), "text": text, "sent": null, "failed": result.failed }));
                    }
                    let body = for_channel(&greeting.map_or_else(|| text.clone(), |g| format!("{g}\n\n{text}")), &from_channel);
                    let mut sent = calls.run("conversations.send", json!({ "contactId": to_contact, "channelAccountId": from_id, "body": body }), Some(calls.op(&[json!("message"), json!(body)]))).await;
                    if wants_subject(&sent) {
                        let subject = ports.written_subject().unwrap_or(fallback_subject);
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
        let why = done["failed"].as_str().map_or_else(|| format!("{} wrote nothing to send the Contact.", live.name), str::to_owned);
        return Ok(failed(why, result.tool_calls, result.cost));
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
    for why in clock.unread.iter().copied().chain(visits_unread) {
        note_on_entry(db_of(ctx)?, &place, &log_entry_id, &agent.id, json!({ "at": iso_ms(ctx.now()), "kind": "warning", "warning": why })).await?;
    }
    Ok(json!({ "outcome": "done", "answer": text, "reason": null, "toolCalls": result.tool_calls, "cost": result.cost, "conversationId": conversation_id, "logEntryId": log_entry_id }))
}

async fn summary_of(ctx: &Ctx, calls: Arc<AgentCalls>, feature: &str, agent_id: &str, name: &str, work_id: &str, said: String, details: Option<Value>) -> Result<(Option<String>, Map<String, Value>, Option<Value>), Error> {
    let mut messages = [
        ModelMessage::new("system", "Summarise this conversation between a business and its customer in two sentences: what the customer wanted, with every request they made, and what was done. Then, only if there are any, list every name, number and email they gave, written out in full as they last confirmed it, and whose each is. Don't quote the conversation. Write it in the language the customer used."),
        ModelMessage::new("user", said),
    ];
    let asks = details.is_some();
    if asks {
        messages[0].content.push_str(" That is `summary`. In `details`, give only what the customer said about themselves, and leave out what they didn't say. What belongs to somebody else, such as a number to call their partner on, isn't a detail of theirs. If they corrected something, give it as corrected.");
    }
    let mut request = model_request(feature, &messages, &[], agent_id, name, &format!("{work_id}:summary"), 1);
    if let Some(details) = details {
        request["responseSchema"] = json!({ "type": "object", "properties": { "summary": { "type": "string" }, "details": details }, "required": ["summary", "details"] });
    }
    let answer = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let (reply, cost) = match model_answer(calls.model(request).await) {
                        Err(error) if error.as_tool().is_some_and(|e| e.code == ErrorCode::InvalidInput && e.message == NO_ANSWER) => return Ok(json!({ "reply": null, "cost": null })),
                        answered => answered?,
                    };
                    Ok(json!({ "reply": reply.0, "cost": cost }))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    let reply = ModelReply(answer["reply"].clone());
    let text = reply.text().map(js_trim).filter(|t| reply.kind() == "text" && !t.is_empty()).map(str::to_owned);
    let cost = answer.get("cost").cloned().filter(|c| !c.is_null());
    if !asks {
        return Ok((text, Map::new(), cost));
    }
    let mut both: Value = text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let summary = both["summary"].as_str().map(js_trim).filter(|t| !t.is_empty()).map(str::to_owned);
    Ok((summary, obj(both["details"].take()), cost))
}

async fn rest_turn(ctx: &Ctx, calls: Arc<AgentCalls>, agent_id: &str, name: &str, thread: &ThreadRow, entries: &[Value], work_id: &str) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let Some(log_id) = thread.log_id.clone() else { return Ok(kept(ctx, turn_answer(false, Some("Nothing to summarise.".into()), None))) };
    let said = transcript_of(entries).iter().map(|l| format!("{}: {}", l.said.from, in_words(l))).collect::<Vec<_>>().join("\n");
    let (summary, _, cost) = summary_of(ctx, calls, "live-agents", agent_id, name, work_id, said, None).await?;
    let summary = summary.unwrap_or_else(|| "A conversation with the customer.".to_owned());
    append_entry(db_of(ctx)?, &place, &log_id, Append { summary: Some(summary), cost, rested_at: Some(ctx.now()), ended: true, ..Append::default() }).await?;
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.summarised", obj(json!({ "agentId": agent_id, "conversationId": thread.conversation_id, "logEntryId": log_id }))));
    Ok(turn_answer(false, None, Some(log_id)))
}

async fn queue_after_call(ctx: &Ctx, place: &Place, log_id: &str, agent_id: &str, contact_id: Option<&str>, after: &Value) -> Result<(), Error> {
    let (Some(contact_id), Some(workflow_id)) = (contact_id, after["workflowId"].as_str()) else { return Ok(()) };
    db_of(ctx)?
        .query(
            "INSERT INTO ai_agent_work (sub_account_id, account_id, id, kind, contact_id, agent_id, data, due_at)
             VALUES ($1, $2, $3, 'rest', $4, $5, $6, to_timestamp($7 / 1000.0)) ON CONFLICT DO NOTHING",
            madops_base::params![&place.sub_account_id, &place.account_id, stable_id(&["after-call", log_id]), contact_id, agent_id, stringify(&json!({ "logId": log_id, "workflowId": workflow_id })), ctx.now().to_string()],
        )
        .await?;
    Ok(())
}

async fn start_after_call(ctx: &Ctx, place: &Place, work: &Row, workflow_id: &str) -> Result<Value, Error> {
    let log_id = work.value("data")["logId"].as_str().unwrap_or_default().to_owned();
    let input = json!({ "workflowId": workflow_id, "recordIds": [work.str("contact_id")] });
    let (outcome, error) = match ctx.tools().call("workflows.enrol", input.clone()).await? {
        CallResult::Ok { data, .. } => data["skipped"][0]["reason"].as_str().map_or(("done", Value::Null), |why| ("refused", json!({ "code": "conflict", "message": why }))),
        CallResult::Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
        CallResult::Err(error) => ("refused", json!({ "code": error.code.as_str(), "message": error.message })),
    };
    let tool_calls = vec![json!({ "tool": "workflows.enrol", "input": input, "outcome": outcome, "result": null, "error": error })];
    append_entry(db_of(ctx)?, place, &log_id, Append { tool_calls, ..Append::default() }).await?;
    let out = turn_answer(false, None, Some(log_id));
    Ok(if outcome == "done" { out } else { kept(ctx, out) })
}

async fn call_rest_turn(ctx: &Ctx, calls: Arc<AgentCalls>, work: &Row, failed: Option<&str>) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let quiet = |why: &str| Ok(kept(ctx, turn_answer(false, Some(why.to_owned()), None)));
    if !work.value("done_at").is_null() {
        return quiet("Done already.");
    }
    let data = work.value("data");
    if let Some(workflow_id) = data["workflowId"].as_str() {
        return if failed.is_some() { quiet("The workflow could not be started.") } else { start_after_call(ctx, &place, work, workflow_id).await };
    }
    let after = if data["said"].is_array() { crate::voice::tools::after_call_of(ctx, data["logId"].as_str().unwrap_or_default()).await? } else { Value::Null };
    let off = crate::state::ai_of(ctx)?.gateway.switched_off(ctx, "call-summaries").await?;
    if let Some(why) = failed.map(str::to_owned).or(off) {
        queue_after_call(ctx, &place, data["logId"].as_str().unwrap_or_default(), &work.string("agent_id"), work.str("contact_id").as_deref(), &after).await?;
        return quiet(&why);
    }
    let agent_id = work.string("agent_id");
    let log = one(
        db_of(ctx)?,
        "SELECT l.id, l.call_id, l.transcript, l.summary, l.tool_calls, a.name FROM ai_agent_log l JOIN ai_agents a ON a.sub_account_id = l.sub_account_id AND a.account_id = l.account_id AND a.id = l.agent_id
          WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.id = $3 AND l.agent_id = $4 AND NOT l.erased",
        madops_base::params![&place.sub_account_id, &place.account_id, work.value("data")["logId"].as_str().unwrap_or_default(), &agent_id],
    )
    .await?;
    let Some(log) = log else { return quiet("Nothing to summarise.") };
    let mut lines: Vec<String> = log.value("transcript").as_array().into_iter().flatten().map(|l| format!("{}: {}", l["from"].as_str().unwrap_or_default(), l["text"].as_str().unwrap_or_default())).collect();
    lines.extend(data["said"].as_array().into_iter().flatten().map(|l| format!("{}: {}", l["from"].as_str().unwrap_or_default(), l["text"].as_str().unwrap_or_default())));
    if let Some(call_id) = log.str("call_id").filter(|_| lines.is_empty()) {
        if data["waited"] != true {
            let (log_id, now) = (log.string("id"), ctx.now());
            let data = obj(json!({ "logId": log_id, "waited": true }));
            schedule_event(db_of(ctx)?, &ScheduledEventInput { data: Some(data), now: Some(now), tool: Some(REST_TOOL.into()), ..ScheduledEventInput::new(rest_key(&log_id), "live-ai-agents.rest", now + LAST_WORDS_MS) }).await?;
            return quiet("Waits for the last words of the call.");
        }
        let data = match ctx.tools().call(CALL_TRANSCRIPT, json!({ "callId": call_id })).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
            CallResult::Err(_) => return quiet("Nothing to summarise."),
        };
        let said = data["segments"].as_array().cloned().unwrap_or_default();
        if said.iter().any(|s| s["speaker"] == "contact") {
            lines = said.iter().map(|s| format!("{}: {}", if s["speaker"] == "contact" { "contact" } else { "agent" }, s["text"].as_str().unwrap_or_default())).collect();
        }
    }
    if lines.is_empty() {
        return quiet("Nothing to summarise.");
    }
    let used: Vec<String> = log
        .value("tool_calls")
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| format!("{} ({})", c["tool"].as_str().unwrap_or_default(), if c["outcome"] == "would-run" { "done, as a test" } else { c["outcome"].as_str().unwrap_or_default() }))
        .collect();
    let said = format!("{}\n\nRecorded on the call: {} Tools the agent used: {}.", lines.join("\n"), log.str("summary").unwrap_or_default(), if used.is_empty() { "none".to_owned() } else { used.join(", ") });
    let details = crate::voice::tools::details_schema(ctx, &after).await?;
    let asked = details.as_ref().map(|d| d["properties"].clone()).unwrap_or_default();
    let (summary, mut given, cost) = summary_of(ctx, calls, "call-summaries", &agent_id, &log.string("name"), &work.string("id"), said, details).await?;
    given.retain(|key, _| asked.get(key).is_some());
    let log_id = log.string("id");
    let (tool_calls, contact_id) = crate::voice::tools::keep_after_call(ctx, &log_id, given).await?;
    queue_after_call(ctx, &place, &log_id, &agent_id, contact_id.as_deref(), &after).await?;
    if summary.is_some() {
        let sql = "UPDATE ai_agent_work SET data = data || jsonb_build_object('before', $4::text) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3";
        db_of(ctx)?.query(sql, madops_base::params![&place.sub_account_id, &place.account_id, call_summary_id(&log_id), log.str("summary")]).await?;
    }
    append_entry(db_of(ctx)?, &place, &log_id, Append { summary, tool_calls, cost, ..Append::default() }).await?;
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.summarised", obj(json!({ "agentId": agent_id, "conversationId": null, "logEntryId": log_id }))));
    Ok(turn_answer(false, None, Some(log_id)))
}

fn live_ai_agents_test_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    if input["mode"] != "voice" {
        return estimate_at(price, &[(madops_base::pricing::NEON_ITEM, 1.0)], reply_estimate());
    }
    let minutes = VOICE_BLOCK_MINUTES as f64;
    let usual = estimate_at(price, &[(VOICE_ITEM, minutes)], reply_estimate());
    if input["voice"]["engine"].is_string() { estimate_at(price, &[(&wanted_item(&input["voice"]), minutes)], usual) } else { usual }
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
        description: "For the platform's event relay only: a message a Contact wrote to a Channel account a published AI agent answers (or in a conversation handed to one) waits as that agent's next turn. While the conversation waits for a person, the people asked are told of it again.",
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
        platform_calls: vec!["conversations.list", "conversations.messages.get", "conversations.messages.list", "channel-accounts.list", "channel-accounts.get", "channels.list", "consent.check"],
        on_events: vec!["conversations.message.received"],
        when_paused: Some(WhenPaused::Drop),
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
        when_paused: Some(WhenPaused::Hold),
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
        when_paused: Some(WhenPaused::Hold),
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
        platform_calls: vec!["conversations.get", "calendars.bookings.list", "payments.transactions.list"],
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

fn live_ai_agents_waiting_tell_tool() -> Tool {
    Tool {
        name: WAITING_TOOL,
        title: "Tell the people a conversation waits for",
        description: "For the platform's timers only: an AI agent asked for a person, or the Contact wrote again while nobody had answered. The person named, else the conversation's assignee, else who its Contact belongs to is told, as each chose.",
        input: madops_base::seams::engine::due_event(),
        output: z::object([("told", z::int())]),
        scope: ToolScope::SubAccount,
        tables: vec!["platform_notifications"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A notice sent stays sent."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "live-ai-agents.waiting", "recordKind": "conversation", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "data": { "conversationId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "userId": null, "why": "They asked for a person." }, "activityId": null, "occurredAt": "2027-01-04T09:00:00.000Z" }),
        ],
        platform_calls: vec!["notifications.send", "conversations.get"],
        includes: vec!["conversations.hearers.get"],
        handler: handler(live_ai_agents_waiting_tell),
        ..Tool::default()
    }
}

fn live_ai_agents_left_answer_tool() -> Tool {
    Tool {
        name: "live-ai-agents.left.answer",
        title: "Answer what came while an AI agent was off",
        description: "For the platform's event relay only: once AI agents, one agent, or AI replies for a Contact are switched on again, the agent answers the messages that came meanwhile and nobody answered, those of the last three days that their Channel still lets it answer. Older ones wait for a person.",
        input: event_job_input(),
        output: z::object([("queued", z::int())]),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_work"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An answer given stays given."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": SWITCHED_ON, "recordKind": null, "recordId": null })],
        platform_calls: vec!["channels.list"],
        on_events: vec![AI_FEATURES_SWITCHED, SWITCHED_ON],
        when_paused: Some(WhenPaused::Hold),
        handler: handler(live_ai_agents_left_answer),
        ..Tool::default()
    }
}

fn live_ai_agents_back_due_tool() -> Tool {
    Tool {
        name: BACK_TOOL,
        title: "Answer what came while a person had a conversation",
        description: "For the platform's timers only: the time a person has a conversation they wrote in is over, so its AI agent answers what the Contact wrote meanwhile and nobody answered.",
        input: madops_base::seams::engine::due_event(),
        output: z::object([("queued", z::int())]),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_work"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An answer given stays given."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "live-ai-agents.back", "recordKind": "conversation", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "data": { "conversationId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }, "activityId": null, "occurredAt": "2027-01-04T09:00:00.000Z" }),
        ],
        platform_calls: vec!["channels.list"],
        handler: handler(live_ai_agents_back_due),
        ..Tool::default()
    }
}

fn live_ai_agents_waiting_end_tool() -> Tool {
    Tool {
        name: "live-ai-agents.waiting.end",
        title: "End a closed conversation's wait for a person",
        description: "For the platform's event relay only: a conversation that waited for a person was closed, so it waits no more. The AI agent answers what the Contact writes next.",
        input: event_job_input(),
        output: z::object([("ended", z::boolean())]),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_threads", "ai_agent_work"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The agent answers what the Contact writes next, as it did while they waited."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "conversations.closed", "recordKind": "conversation", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        platform_calls: vec!["conversations.get", "conversations.messages.list", "channel-accounts.get", "channel-accounts.list"],
        on_events: vec!["conversations.closed"],
        when_paused: Some(WhenPaused::Hold),
        handler: handler(live_ai_agents_waiting_end),
        ..Tool::default()
    }
}

fn live_ai_agents_work_lost_tool() -> Tool {
    Tool {
        name: LOST_TOOL,
        title: "Tell people of a message its AI agent can no longer answer",
        description: "For the agent runner only: the AI agent that was to answer a Contact's message is gone, such as deleted meanwhile, so the people the conversation belongs to are told that it waits for one of them.",
        input: z::object([("workId", z::uuid()), ("why", z::string())]),
        output: z::object([("told", z::int())]),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_work", "ai_agent_log", "platform_notifications"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A notice sent stays sent."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![json!({ "workId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "why": "The AI agent was deleted before it answered." })],
        platform_calls: vec!["conversations.messages.list", "notifications.send"],
        includes: vec!["conversations.hearers.get"],
        handler: handler(live_ai_agents_work_lost),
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
        description: "For the platform's event relay only: once a Contact is erased, their transcripts, recordings and summaries in every AI agent's log are blank, and so are the number and words of the agents' texts to them (one held is never sent); what each cost stays. After a purge of the trash, the calls kept for an agent's unfinished turn with a purged Contact are gone too, and so are the words of a purged conversation.",
        input: live_ai_agents_contacts_erased_input(),
        output: live_ai_agents_contacts_erased_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_log", "ai_agent_texts", "ai_agent_work"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "contacts.erased", "recordKind": "contact", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        platform_calls: vec!["contacts.erasures.get"],
        on_events: vec!["contacts.erased", "records.trash.purged", CONVERSATION_PURGED],
        when_paused: Some(WhenPaused::Hold),
        handler: handler(live_ai_agents_contacts_erased),
        ..Tool::default()
    }
}

fn live_ai_agents_calls_words_tool() -> Tool {
    Tool {
        name: "live-ai-agents.calls.words",
        title: "Keep an AI agent's call summaries with the calls' transcripts",
        description: "For the platform's event relay only: once the transcript of a call an AI agent was on is ready, its summary is queued; once transcripts are removed after their retention, those calls' summaries in the agents' logs go too.",
        input: event_job_input(),
        output: z::object([("blanked", z::int())]),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_log", "ai_agent_work"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A summary goes for good with the words it was made from."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An agent at work, not setup.") },
        examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": TRANSCRIPT_READY, "recordKind": "call", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        on_events: vec![TRANSCRIPT_READY, "phone.retention.purged"],
        when_paused: Some(WhenPaused::Hold),
        handler: handler(live_ai_agents_calls_words),
        ..Tool::default()
    }
}

fn live_ai_agents_turns_run_input() -> Schema {
    z::object([("workId", z::uuid()), ("failed", z::string().min(1).max(2000).optional()), ("again", z::boolean().optional())])
}

fn live_ai_agents_turns_run_output() -> Schema {
    z::object([("replied", z::boolean()), ("reason", z::string().nullable()), ("logEntryId", z::uuid().nullable()), ("failed", z::string().optional().describe("Why the message still needs a person."))])
}

fn live_ai_agents_turns_run_tool() -> Tool {
    Tool {
        name: "live-ai-agents.turns.run",
        title: "Run a Live AI agent turn",
        description: "For the agent runner only, as the Live AI agent itself: answers the Contact's message (or writes the follow-up or summary that came due) in the conversation it answers, from its live version, through the tools its author picked. With `failed`, why the message got no answer, it asks a person instead; with `again` too, it still answers later if nobody has.",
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
            "conversations.comments.add",
            "conversations.get",
            "live-chat.details.get",
            "conversations.list",
            "contacts.get",
            "calendars.get",
            "memberships.visits.list",
            "payments.settings.get",
            "workflows.get",
            "custom-objects.get",
            "records.links.list",
            "custom-objects.records.get",
            "opportunities.list",
            "pipelines.list",
            "custom-values.list",
            "records.files.content",
            "channel-accounts.get",
            "channel-accounts.list",
            "consent.check", "phone-numbers.list",
            CALL_TRANSCRIPT,
            "custom-fields.list",
            "contacts.holders.find",
            "contacts.update",
            "contacts.upsert",
            "calls.contact.set",
            "workflows.enrol",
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
        ("voice", crate::voice::tools::voice_tried().optional().describe("Voice mode: what this one call runs on instead of the agent's own voice settings, which stay as they are.")),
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
        ("pricePerMinute", z::object([("amountMicros", z::number()), ("currency", z::string())]).nullable().optional()),
    ])
}

fn live_ai_agents_test_tool() -> Tool {
    Tool {
        name: "live-ai-agents.test",
        title: "Test an AI agent",
        description: "The test console: runs the agent's draft as if the chosen Contact wrote (or, with voice on, called in, or was called by the agent: direction outbound, run as a placed call is; with onPhone the draft rings the Contact's own phone instead of the browser, which for an agent is only its User's), and shows each reply, the knowledge it used and every tool call. `voice` tries other voice settings for one call without saving them, and pricePerMinute is what that call costs a minute. Changes and sends are shown as what it would do and never made. Charged like any AI use, and kept in the agent's log marked as a test. Pass the sessionId to go on.",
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
            "memberships.visits.list",
            "payments.settings.get",
            "workflows.get",
            "custom-objects.get",
            "records.links.list",
            "custom-objects.records.get",
            "opportunities.list",
            "pipelines.list",
            "custom-values.list",
            "knowledge-bases.search",
            "calendars.slots.list",
            "calendars.bookings.list",
            "sites.submissions.of-contact",
            "calls.start",
            "users.get", "phone-numbers.list"],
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
        includes: vec!["contacts.get", "conversations.list", "calendars.get", "memberships.visits.list", "payments.settings.get", "workflows.get", "custom-objects.get", "records.links.list", "custom-objects.records.get", "opportunities.list", "pipelines.list", "custom-values.list", "channel-accounts.list", "consent.check", "phone-numbers.list"],
        handler: handler(live_ai_agents_tasks_run),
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
        live_ai_agents_waiting_tell_tool(),
        live_ai_agents_left_answer_tool(),
        live_ai_agents_back_due_tool(),
        live_ai_agents_waiting_end_tool(),
        live_ai_agents_work_lost_tool(),
        live_ai_agents_contacts_erased_tool(),
        live_ai_agents_calls_words_tool(),
        live_ai_agents_turns_run_tool(),
        live_ai_agents_test_tool(),
        live_ai_agents_tasks_run_tool(),
    ]
}
