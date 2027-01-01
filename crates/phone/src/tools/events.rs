// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use futures::future::BoxFuture;
use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::db::{Database, Db};
use madops_base::error::{Error, ErrorCode};
use madops_base::identity::crypto::{hex, sha256};
use madops_base::js::{date_parse, node_base64, truthy};
use madops_base::json::{JsonObject, iso_ms};
use madops_base::kit::{HmacIngressOptions, event_job_input, find_provider_connection, fix_page, hmac_ingress, kept, uuidv7};
use madops_base::record::access::{contact_sight, user_in_sub_account};
use madops_base::record::attachments::{CreatedBy, OwnedFile, add_owned_file};
use madops_base::record::{invalid, not_found, place_of, staff_here};
use madops_base::secrets::secrets;
use madops_base::seams::declared::phone::{BrandFacts, CallControl, CarrierRef, NotDone};
use madops_base::seams::declared::Done;
use madops_base::seams::declared::records::FilePlace;
use madops_base::seams::engine::close_duty;
use madops_base::shared::delivery::reported_state;
use madops_base::shared::html::escape_html;
use madops_base::shared::js::{slice, trim};
use madops_base::shared::provider_details::split_details;
use madops_base::shared::open_hours::WeeklyHours;
use madops_base::shared::{UNPRICED, wallet_stopped};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, HeldReservation, Permission, ReserveRequest, RoleAction, Tool, ToolScope, handler, WhenPaused};
use madops_base::z;
use serde_json::{Value, json};

use crate::brands::{apply_facts, reached_registry};
use crate::calls::{
    CALL, DETECTION, LegEnd, OwnEnd, SIP_LEG, SOURCE, agents_ring, by_ai_agent, call_in_conversation, call_in_item, call_out, call_out_item, drop_in_conversation, end_patch, ended_event, is_agent_leg, is_recorded, is_toll_free, joined_later, left_by, leg_ended, minutes_of, only_agent_on, others_on,
    new_call, pay_recording, pay_transcript, placed_after_all, settings_of, settle_in, settle_out, settle_own_end, settle_sip_leg, sip_call, summary_of, transcript_at_end, voicemail_greeting, voicemail_users, awaited, awaiting_end, DropEntry,
};
use crate::campaigns::{campaign_status, stored_status};
use crate::common::{Deps, PRICE_CALL_BLOCK_MINUTES, RECORDING_FILE, call_tool, caller, carrier_for, charge, contact_with_phone, dialable, event, here, js_number_value, now_iso, phone_tool, platform, sender_contact};
use crate::decisions::decision_notice;
use crate::numbers::{DAY, NUMBER, close_channel, emergency_attention, gone, is_whats_app, lacks_emergency_address, kind_of, on_own_carrier, steps_of};
use crate::schemas;
use crate::store::{InsertOptions, LoadOptions, Obj, SaveOptions, Where, by_key, insert, list, list_where, load, number_service, outside_carrier, same, save};
use crate::tools::brands::{DECIDE as BRAND_REQUEST_DECIDE, confirms_by};
use crate::tools::calls::hold_leg;
use crate::tools::campaigns::{filing_key, unlink_numbers};
use crate::tools::forwarding::forwarding_user;
use crate::tools::menus::{PoolSource, menu_recording, pool_source_of};
use crate::tools::numbers::carrier_account_of;
use crate::tools::own_carrier::{OWN_CARRIER, OWN_CARRIER_PROVIDERS};
use crate::tools::registrations::{PortedRefs, complete_port, take_ported};
use crate::tools::whatsapp::connected;

const PHONE_EDIT: Permission = Permission { module: "phone", action: RoleAction::Edit };
const EARLY_REPORT_TRIES: usize = 10;
const ASKING_REPORT_TRIES: usize = 40;
const EARLY_REPORT_WAIT_MS: u64 = 200;
const BUSINESS_SIDE: &str = "business";
const CALL_FALLBACK_EVENT: &str = "phone.call.fallback";
pub const CALL_FALLBACK: &str = "calls.fallback";

struct CarrierEvent {
    id: String,
    type_: String,
    data: JsonObject,
}

fn parse(payload: &str) -> Option<CarrierEvent> {
    let value: Value = serde_json::from_str(payload).ok()?;
    let map = value.as_object()?;
    let id = map.get("id")?.as_str()?.to_owned();
    let type_ = map.get("type")?.as_str()?.to_owned();
    let data = map.get("data").and_then(Value::as_object).cloned().unwrap_or_default();
    Some(CarrierEvent { id, type_, data })
}

fn o(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    }
}

fn merged(base: &JsonObject, more: &JsonObject) -> JsonObject {
    let mut out = base.clone();
    for (k, v) in more {
        out.insert(k.clone(), v.clone());
    }
    out
}

fn nn(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null())
}

fn s<'a>(d: &'a JsonObject, key: &str) -> Option<&'a str> {
    d.get(key).and_then(Value::as_str)
}

fn on(d: &JsonObject, key: &str) -> bool {
    d.get(key).is_some_and(truthy)
}

fn is_null(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Null))
}

fn legs_of(d: &JsonObject) -> Vec<Value> {
    d.get("legs").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn leg_str<'a>(leg: &'a Value, key: &str) -> Option<&'a str> {
    leg.get(key).and_then(Value::as_str)
}

fn with_state(leg: &Value, state: &str) -> Value {
    let mut out = leg.as_object().cloned().unwrap_or_default();
    out.insert("state".into(), json!(state));
    Value::Object(out)
}

fn nested_str<'a>(d: &'a JsonObject, a: &str, b: &str) -> Option<&'a str> {
    d.get(a).and_then(|v| v.get(b)).and_then(Value::as_str)
}

fn rank(status: &str) -> Option<i32> {
    match status {
        "blocked" | "queued" => Some(0),
        "ringing" => Some(1),
        "in-progress" | "forwarded" => Some(2),
        "voicemail" => Some(3),
        "missed" | "completed" | "rejected" | "failed" | "busy" => Some(4),
        _ => None,
    }
}

fn finished(d: &JsonObject) -> bool {
    !is_null(d.get("endedAt")) && d.get("endedAt").is_some() && rank(s(d, "status").unwrap_or("")) == Some(4)
}

fn none() -> JsonObject {
    o(json!({ "action": "none", "legs": [], "greeting": null, "holdMusic": false, "notice": false }))
}

fn instruction_with(action: &str, more: Value) -> JsonObject {
    let mut out = none();
    for (k, v) in o(more) {
        out.insert(k, v);
    }
    out.insert("action".into(), json!(action));
    out
}

fn hangup() -> JsonObject {
    instruction_with("hangup", json!({}))
}

fn status_of(instruction: &JsonObject) -> &'static str {
    match action_of(instruction) {
        "voicemail" => "voicemail",
        "reject" => "rejected",
        "forward" => "forwarded",
        _ => "ringing",
    }
}

fn for_call(call: &JsonObject, mut instruction: JsonObject) -> JsonObject {
    let action = action_of(&instruction);
    if action == "connect" || (s(call, "direction") == Some("inbound") && !matches!(action, "none" | "bridge")) {
        instruction.insert("record".into(), json!(is_recorded(call)));
        instruction.insert("ringSeconds".into(), nn(call.get("ringSeconds")).cloned().unwrap_or(json!(20)));
    }
    instruction
}

fn notice_on(call: &JsonObject) -> Value {
    let told = call.get("recording").and_then(|r| r.get("noticePlayed")).is_some_and(truthy);
    match call.get("noticeWords") {
        Some(words) if told && !words.is_null() => words.clone(),
        Some(_) => json!(false),
        None => json!(told),
    }
}

fn action_of(instruction: &JsonObject) -> &str {
    s(instruction, "action").unwrap_or("")
}

fn instruction_of(d: &JsonObject) -> JsonObject {
    match nn(d.get("instruction")) {
        Some(Value::Object(map)) => map.clone(),
        _ => none(),
    }
}

fn js_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.as_f64() == y.as_f64(),
        (Some(Value::Object(_)), _) | (Some(Value::Array(_)), _) => false,
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

fn parse_ms(text: Option<&str>) -> f64 {
    text.and_then(date_parse).map_or(f64::NAN, |ms| ms as f64)
}

fn js_round(n: f64) -> f64 {
    (n + 0.5).floor()
}

fn num(n: f64) -> Value {
    if n.is_nan() { Value::Null } else { js_number_value(n) }
}

struct AiAnswer {
    answer: String,
    short: Option<String>,
    sip: Option<String>,
    agent_id: Value,
    agent_name: Option<Value>,
    recording: bool,
    transcripts: bool,
    notice: bool,
    notice_words: Value,
}

async fn ai_answer(ctx: &Ctx, call: JsonObject) -> Result<AiAnswer, Error> {
    match call_tool(ctx, "live-ai-agents.calls.answer", Value::Object(call), None).await? {
        CallResult::Ok { data, .. } => Ok(AiAnswer {
            answer: data.get("answer").and_then(Value::as_str).unwrap_or("").to_owned(),
            short: data.get("short").and_then(Value::as_str).map(str::to_owned),
            sip: data.get("sip").and_then(Value::as_str).map(str::to_owned),
            agent_id: nn(data.get("agentId")).cloned().unwrap_or(Value::Null),
            agent_name: nn(data.get("agentName")).cloned(),
            recording: data.get("recording").is_some_and(truthy),
            transcripts: data.get("transcripts").is_some_and(truthy),
            notice: data.get("notice").is_some_and(truthy),
            notice_words: data.get("noticeWords").cloned().unwrap_or(Value::Null),
        }),
        CallResult::Err(error) => Ok(AiAnswer { answer: if error.code == ErrorCode::Internal { "unreachable" } else { "none" }.into(), short: None, sip: None, agent_id: Value::Null, agent_name: None, recording: false, transcripts: false, notice: false, notice_words: Value::Null }),
    }
}

fn ai_patch(ai: &AiAnswer, now: &str, waits: bool) -> JsonObject {
    let legs = match &ai.sip {
        None => json!([]),
        Some(sip) => json!([{ "to": sip, "userId": null, "state": if waits { "ringing" } else { "connected" }, "kind": "original" }]),
    };
    let mut patch = o(json!({
        "status": if waits { "ringing" } else { "in-progress" },
        "answeredAt": if waits { Value::Null } else { json!(now) },
        "aiAgentId": ai.agent_id,
        "legs": legs,
        "recording": { "state": if ai.recording { "recording" } else { "off" }, "noticePlayed": ai.notice },
        "agentNotice": ai.notice_words,
        "transcription": { "state": if ai.transcripts { "pending" } else { "off" }, "reason": null },
    }));
    if let Some(name) = &ai.agent_name {
        patch.insert("aiAgentName".into(), name.clone());
    }
    patch
}

fn live_ask(call: &JsonObject, instruction: &JsonObject) -> bool {
    s(call, "direction") == Some("inbound")
        && nested_str(call, "transcription", "state") == Some("pending")
        && !call.contains_key("liveTranscript")
        && !crate::calls::agent_writes(call)
        && !on(call, "nativeTranscript")
        && !s(call, "carrierRef").unwrap_or("").starts_with("telnyx:")
        && ["ring", "forward", "voicemail"].contains(&action_of(instruction))
}

pub fn twiml(instruction: Option<&JsonObject>) -> Option<String> {
    let instruction = instruction?;
    let action = action_of(instruction);
    if action == "none" {
        return None;
    }
    let record = if on(instruction, "record") { " record=\"dual\"" } else { "" };
    let notice = crate::calls::notice_twiml(instruction.get("notice")).unwrap_or_default();
    let live = if instruction.get("transcribe") == Some(&Value::Bool(true)) { "<Start><Transcription/></Start>" } else { "" };
    let say = |text: Option<&str>| match text {
        Some(text) if !text.is_empty() => format!("<Say>{}</Say>", escape_html(text)),
        _ => String::new(),
    };
    let legs: Vec<String> = instruction.get("legs").and_then(Value::as_array).map(|l| l.iter().map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| madops_base::shared::js::stringify(v))).collect()).unwrap_or_default();
    let dial = |legs: &[String]| {
        format!(
            "<Dial{record} timeout=\"{}\">{}</Dial>",
            nn(instruction.get("ringSeconds")).and_then(Value::as_f64).unwrap_or(20.0).clamp(5.0, 600.0),
            legs.iter().map(|leg| if leg.starts_with("user:") { format!("<Client>{}</Client>", escape_html(leg)) } else { format!("<Number>{}</Number>", escape_html(leg)) }).collect::<String>()
        )
    };
    let greeting = match s(instruction, "greetingRecording").filter(|r| !r.is_empty()) {
        Some(recording) => format!("<Play>{}</Play>", escape_html(recording)),
        None => say(s(instruction, "greeting")),
    };
    let body = match action {
        "ring" => format!("{notice}{live}{}{}", if on(instruction, "holdMusic") { "<Play>hold-music</Play>" } else { "" }, dial(&legs)),
        "forward" => format!("{notice}{live}{}", dial(&legs)),
        "menu" => format!("{notice}<Gather numDigits=\"1\">{greeting}</Gather>"),
        "retry" => format!("<Gather numDigits=\"1\"><Say>Sorry, that is not an option.</Say>{greeting}</Gather>"),
        "voicemail" => format!("{notice}{greeting}{live}<Record/>"),
        "reject" => "<Reject/>".to_owned(),
        "not-in-service" => "<Say>The number you have called is not in service.</Say><Hangup/>".to_owned(),
        "hangup" => "<Hangup/>".to_owned(),
        "connect" => notice,
        "bridge" => format!(
            "<Dial{record}>{}</Dial>",
            legs.iter().map(|leg| format!("<Sip>{}</Sip>", escape_html(leg))).collect::<String>()
        ),
        "none" => String::new(),
        _ => "undefined".to_owned(),
    };
    Some(format!("<Response>{body}</Response>"))
}

fn carrier_control() -> z::Schema {
    z::object([
        ("ref", z::string()),
        ("change", z::union(vec![z::object([("kind", z::literal("hangup"))]), z::object([("kind", z::literal("bridge")), ("ref", z::string()), ("notice", z::boolean())]), z::object([("kind", z::literal("leave")), ("to", z::string())]), z::object([("kind", z::literal("hold")), ("on", z::boolean())])])),
    ])
}

fn control_hangup(reference: &str) -> Value {
    json!({ "ref": reference, "change": { "kind": "hangup" } })
}

fn review_kind() -> z::Schema {
    z::enumeration(&["regulatory-bundle", "a2p-brand", "a2p-campaign", "toll-free", "port", "display-name", "emergency-address", "caller-id"])
}

fn report_input() -> z::Schema {
    z::object([
        ("callId", schemas::id().optional()),
        ("carrierCallId", z::string().min(1)),
        ("leg", z::string().optional()),
        ("legRef", z::string().min(1).max(410).optional()),
        ("voicemailRecording", z::boolean().optional()),
        ("dial", z::boolean().optional()),
        ("moved", z::boolean().optional()),
        ("ring", z::number().int().positive().optional()),
        (
            "event",
            z::enumeration(&[
                "ringing",
                "answered",
                "completed",
                "no-answer",
                "busy",
                "failed",
                "digits",
                "speech",
                "voicemail",
                "recording",
                "recording-failed",
                "recording-started",
                "recording-not-started",
                "recording-not-stopped",
                "hold-not-lifted",
                "leave-not-done",
                "recording-transcript",
                "drop-delivered",
                "drop-failed",
                "machine",
                "leg-ended",
            ]),
        ),
        ("from", z::string().optional()),
        ("to", z::string().optional()),
        ("channel", z::enumeration(&["call", "whatsapp"]).optional()),
        ("spam", z::boolean().optional()),
        ("digits", z::string().optional()),
        ("words", z::string().optional()),
        ("recordingId", z::string().max(200).optional()),
        ("recording", z::object([("contentType", z::string()), ("contentBase64", z::string()), ("seconds", z::number().int().nonnegative()), ("endedAt", schemas::instant().optional())]).optional()),
        ("durationSeconds", z::number().int().nonnegative().optional()),
        ("reason", z::string().optional()),
        ("answeredBy", z::enumeration(&["human", "machine"]).optional()),
        ("conferenceRegion", z::enumeration(&["us1", "us2", "ie1", "de1", "sg1", "br1", "au1", "jp1"]).optional()),
        ("at", schemas::instant().optional()),
        ("room", z::string().max(200).optional()),
    ])
}

fn brand_facts_input() -> z::Schema {
    z::object([
        ("status", z::enumeration(&["pending", "in-review", "approved", "failed", "suspended", "deletion-pending", "deleted", "deletion-failed"])),
        ("identity", z::enumeration(&["self-declared", "unverified", "verified", "vetted-verified"]).nullable().optional()),
        ("score", z::number().int().min(0).max(100).nullable().optional()),
        ("registryId", z::string().max(100).nullable().optional()),
        ("russell3000", z::boolean().nullable().optional()),
        ("feedback", z::array(z::string().max(50)).max(20).optional()),
        ("reason", z::string().max(4000).nullable().optional()),
        ("errors", z::array(z::object([("errorCode", z::string().max(20).nullable()), ("description", z::string().max(2000))])).max(20).optional()),
        ("vetting", z::enumeration(&["pending", "vetted", "failed"]).nullable().optional()),
        ("authentication", z::enumeration(&["pending", "verified", "expired", "failed"]).nullable().optional()),
        ("confirmation", z::enumeration(&["sent", "confirmed"]).nullable().optional()),
        ("at", z::string().max(40).nullable().optional()),
    ])
}

fn review_input() -> z::Schema {
    z::object([
        ("kind", review_kind()),
        ("carrierId", z::string().min(1)),
        ("outcome", z::enumeration(&["approved", "rejected", "pending", "suspended", "expired"])),
        ("brand", brand_facts_input().optional()),
        ("notFiled", z::boolean().optional()),
        ("reason", z::string().trim().min(1).optional()),
        ("field", z::string().optional()),
        ("problems", z::array(z::object([("errorCode", z::string().max(40).nullable()), ("description", z::string().max(2000)), ("fields", z::array(z::string().max(200)).max(20))])).max(50).optional()),
        ("vetted", z::boolean().optional()),
        (
            "limits",
            z::array(z::object([
                ("carrier", z::string().min(1).max(60)),
                ("perSecond", z::number().nonnegative().nullable()),
                ("perMinute", z::number().nonnegative().nullable()),
                ("perDay", z::number().nonnegative().nullable()),
                ("tier", z::string().max(60).nullable().default(Value::Null)),
                ("shared", z::boolean().default(false)),
            ]))
            .max(20)
            .optional(),
        ),
        ("direction", z::enumeration(&["in", "out"]).optional()),
        ("number", z::string().optional()),
        ("numberRef", z::string().optional()),
        ("ported", z::array(z::object([("number", z::string()), ("ref", z::string().min(1))])).max(100).optional()),
        ("notPorted", z::array(z::object([("number", z::string()), ("reason", z::string().min(1))])).max(100).optional()),
        ("decidedAt", z::string().refine(|v: &Value| v.as_str().and_then(date_parse).is_some(), "a time").optional()),
    ])
}

fn routing_schema() -> z::Schema {
    z::object([
        ("action", z::enumeration(&["ring", "menu", "voicemail", "forward", "reject", "not-in-service", "retry", "hangup", "connect", "bridge", "none"])),
        ("legs", z::array(z::string())),
        ("greeting", z::string().nullable()),
        ("greetingRecording", z::string().nullable().optional()),
        ("holdMusic", z::boolean()),
        ("notice", z::union(vec![z::boolean(), schemas::notice_words()])),
        ("record", z::boolean().optional()),
        ("ringSeconds", z::number().int().positive().optional()),
    ])
}

struct Report {
    call_id: Option<String>,
    carrier_call_id: String,
    leg: Option<String>,
    leg_ref: Option<String>,
    voicemail_recording: Option<bool>,
    dial: Option<bool>,
    moved: Option<bool>,
    ring: Option<f64>,
    event: String,
    from: Option<String>,
    to: Option<String>,
    channel: Option<String>,
    spam: Option<bool>,
    digits: Option<String>,
    words: Option<String>,
    recording_id: Option<String>,
    recording: Option<JsonObject>,
    duration_seconds: Option<f64>,
    reason: Option<String>,
    answered_by: Option<String>,
    conference_region: Option<String>,
    at: Option<String>,
    room: Option<String>,
}

impl Report {
    fn of(input: &Value) -> Self {
        let text = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_owned);
        let flag = |k: &str| input.get(k).and_then(Value::as_bool);
        Self {
            call_id: text("callId"),
            carrier_call_id: text("carrierCallId").unwrap_or_default(),
            leg: text("leg"),
            leg_ref: text("legRef"),
            voicemail_recording: flag("voicemailRecording"),
            dial: flag("dial"),
            moved: flag("moved"),
            ring: input.get("ring").and_then(Value::as_f64),
            event: text("event").unwrap_or_default(),
            from: text("from"),
            to: text("to"),
            channel: text("channel"),
            spam: flag("spam"),
            digits: text("digits"),
            words: text("words"),
            recording_id: text("recordingId"),
            recording: input.get("recording").and_then(Value::as_object).cloned(),
            duration_seconds: input.get("durationSeconds").and_then(Value::as_f64),
            reason: text("reason"),
            answered_by: text("answeredBy"),
            conference_region: text("conferenceRegion"),
            at: text("at"),
            room: text("room"),
        }
    }
}

enum LegOr {
    Leg(JsonObject),
    Refused(String),
}

struct Routed {
    instruction: JsonObject,
    legs: Vec<Value>,
    ivr_id: Option<String>,
    detail: Option<String>,
}

struct Followed {
    routed: Routed,
    patch: JsonObject,
    then: Vec<Value>,
    short: bool,
}

struct Step {
    patch: JsonObject,
    instruction: JsonObject,
}

fn step(patch: Value, instruction: JsonObject) -> Step {
    Step { patch: o(patch), instruction }
}

async fn menu_instruction(deps: &Deps, ctx: &Ctx, menu_id: &str, menu: &JsonObject, action: &str) -> Result<JsonObject, Error> {
    let greeting = menu.get("greeting");
    let greeting_recording = menu_recording(deps, ctx, menu_id, greeting.and_then(|g| g.get("audio"))).await?;
    let mut out = JsonObject::new();
    out.insert("action".into(), json!(action));
    out.insert("legs".into(), json!([]));
    out.insert("greeting".into(), greeting.and_then(|g| nn(g.get("text"))).cloned().unwrap_or(Value::Null));
    if let Some(recording) = greeting_recording.filter(|r| !r.is_empty()) {
        out.insert("greetingRecording".into(), json!(recording));
    }
    out.insert("holdMusic".into(), if action == "menu" { menu.get("holdMusic").cloned().unwrap_or(Value::Null) } else { json!(false) });
    out.insert("notice".into(), json!(false));
    Ok(out)
}

async fn forward_leg(deps: &Deps, ctx: &Ctx, number: &Obj, to: &str, caller: &str) -> Result<LegOr, Error> {
    let item = call_out_item(deps, to, Some(caller));
    let mut leg = o(json!({ "to": to, "userId": null, "state": "ringing", "kind": "forward", "item": item, "at": now_iso(deps) }));
    if on_own_carrier(&number.data) {
        leg.insert("reservationId".into(), Value::Null);
        return Ok(LegOr::Leg(leg));
    }
    let held = ctx.services.reserve(ReserveRequest { item, units: PRICE_CALL_BLOCK_MINUTES as f64, sub_account_id: None, hold_days: None }).await?;
    match held {
        Some(HeldReservation::Refused { reason, .. }) => Ok(LegOr::Refused(reason)),
        Some(HeldReservation::Reserved { id, .. }) => {
            leg.insert("reservationId".into(), json!(id));
            Ok(LegOr::Leg(leg))
        }
        None => {
            leg.insert("reservationId".into(), Value::Null);
            Ok(LegOr::Leg(leg))
        }
    }
}

fn forwards_back(ctx: &Ctx, call_id: &str, legs: &[Value]) -> Result<(), Error> {
    for leg in legs {
        let Some(item) = leg.get("item") else { continue };
        let Some(reservation) = leg_str(leg, "reservationId").filter(|r| !r.is_empty()) else { continue };
        charge(ctx, &format!("call:{call_id}:forward-back:{reservation}"), o(json!({ "item": item, "quantity": 0, "reservationId": reservation })), None)?;
    }
    Ok(())
}

fn ringing(users: Vec<String>) -> Routed {
    let legs: Vec<String> = users.iter().map(|id| format!("user:{id}")).collect();
    Routed {
        legs: users.iter().map(|id| json!({ "to": format!("user:{id}"), "userId": id, "state": "ringing", "kind": "original" })).collect(),
        instruction: instruction_with("ring", json!({ "legs": legs })),
        ivr_id: None,
        detail: None,
    }
}

async fn own_forward(db: &Db, where_: &Where, user: &str, when: &str) -> Result<Option<String>, Error> {
    let settings = by_key(db, where_, "user-settings", user, false).await?;
    let forward = settings.as_ref().and_then(|s| nn(s.data.get("forwardCalls"))).filter(|f| f.get("when").and_then(Value::as_str) == Some(when));
    let Some(to) = forward.and_then(|f| f.get("to")).and_then(Value::as_str) else { return Ok(None) };
    Ok(if by_key(db, where_, NUMBER, to, false).await?.is_some() { None } else { Some(to.to_owned()) })
}

fn passed_over<'a>(gone: impl Iterator<Item = &'a String>) -> Vec<Value> {
    gone.map(|id| json!({ "to": format!("user:{id}"), "userId": id, "state": "no-answer", "kind": "original" })).collect()
}

fn route<'a>(deps: &'a Deps, ctx: &'a Ctx, number: &'a Obj, target: Value, caller: &'a str, shut: Vec<String>) -> BoxFuture<'a, Result<Routed, Error>> {
    Box::pin(async move {
        let place = here(ctx)?;
        let (db, where_) = (place.db, place.where_.clone());
        let forwarded = |to: String, leg: JsonObject| Routed { instruction: instruction_with("forward", json!({ "legs": [to] })), legs: vec![Value::Object(leg)], ivr_id: None, detail: None };
        let mut detail = None;
        match target.get("kind").and_then(Value::as_str).unwrap_or("") {
            "user" => {
                let user = target.get("userId").and_then(Value::as_str).unwrap_or("").to_owned();
                if staff_here(db, &place.place, std::slice::from_ref(&user)).await?.is_empty() {
                    return to_voicemail(deps, db, &where_, number, passed_over([&user].into_iter()), None).await;
                }
                if let Some(to) = own_forward(db, &where_, &user, "always").await?
                    && let LegOr::Leg(leg) = forward_leg(deps, ctx, number, &to, caller).await?
                {
                    let mut routed = forwarded(to, leg);
                    routed.legs.extend(passed_over([&user].into_iter()));
                    return Ok(routed);
                }
                return Ok(ringing(vec![user]));
            }
            "users" => {
                let ids: Vec<String> = target.get("userIds").and_then(Value::as_array).map(|l| l.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
                let staff: Vec<String> = staff_here(db, &place.place, &ids).await?.into_iter().map(|(id, _)| id).collect();
                let gone = passed_over(ids.iter().filter(|id| !staff.contains(id)));
                if staff.is_empty() {
                    return to_voicemail(deps, db, &where_, number, gone, None).await;
                }
                if target.get("mode").and_then(Value::as_str) != Some("round-robin") {
                    let mut routed = ringing(staff);
                    routed.legs.extend(gone);
                    return Ok(routed);
                }
                let last = number.data.get("lastRang").and_then(Value::as_str);
                let at = last.and_then(|l| ids.iter().position(|id| id == l)).map_or(0, |p| p + 1);
                if let Some(next) = ids.iter().cycle().skip(at).take(ids.len()).find(|id| staff.contains(id)) {
                    let mut data = number.data.clone();
                    data.insert("lastRang".into(), json!(next));
                    save_number(ctx, number, &data).await?;
                    let mut routed = route(deps, ctx, number, json!({ "kind": "user", "userId": next }), caller, shut).await?;
                    routed.legs.extend(gone);
                    return Ok(routed);
                }
            }
            "number" => {
                let to = target.get("number").and_then(Value::as_str).unwrap_or("").to_owned();
                match forward_leg(deps, ctx, number, &to, caller).await? {
                    LegOr::Leg(leg) => return Ok(forwarded(to, leg)),
                    LegOr::Refused(refused) => {
                        detail = Some(if refused == UNPRICED { format!("Not forwarded: calls to {to} have no price here yet.") } else { wallet_stopped("Not forwarded", &refused, None) });
                    }
                }
            }
            "menu" => {
                let ivr_id = target.get("ivrId").and_then(Value::as_str).unwrap_or("");
                let ivr = load(db, &where_, "ivr", ivr_id, LoadOptions::default()).await?;
                if let Some(ivr) = ivr
                    && let Some(Value::Object(live)) = nn(ivr.data.get("live")).cloned()
                {
                    if let Some(hours) = nn(live.get("hours"))
                        && !WeeklyHours::from_value(hours).is_open(deps.now())
                    {
                        if !shut.contains(&ivr.id) {
                            let outside = nn(live.get("outsideHours")).cloned().unwrap_or_else(|| json!({ "kind": "voicemail" }));
                            let mut more = shut.clone();
                            more.push(ivr.id.clone());
                            return route(deps, ctx, number, outside, caller, more).await;
                        }
                    } else {
                        return Ok(Routed { instruction: menu_instruction(deps, ctx, &ivr.id, &live, "menu").await?, legs: vec![], ivr_id: Some(ivr.id.clone()), detail });
                    }
                }
            }
            "reject" => return Ok(Routed { instruction: instruction_with("reject", json!({})), legs: vec![], ivr_id: None, detail }),
            _ => {}
        }
        to_voicemail(deps, db, &where_, number, Vec::new(), detail).await
    })
}

async fn to_voicemail(deps: &Deps, db: &Db, where_: &Where, number: &Obj, legs: Vec<Value>, detail: Option<String>) -> Result<Routed, Error> {
    let mut instruction = instruction_with("voicemail", json!({}));
    for (k, v) in voicemail_greeting(db, where_, Some(&number.id), None, deps.links()).await? {
        instruction.insert(k, v);
    }
    Ok(Routed { instruction, legs, ivr_id: None, detail })
}

async fn or_unanswered(deps: &Deps, ctx: &Ctx, number: &Obj, call_id: &str, d: &JsonObject, routed: Routed, short: bool) -> Result<(Routed, JsonObject), Error> {
    if action_of(&routed.instruction) != "voicemail" || (routed.legs.is_empty() && !short) {
        return Ok((routed, JsonObject::new()));
    }
    let mut fresh = d.clone();
    fresh.remove("carrierRef");
    let tried: Vec<Value> = legs_of(d).into_iter().chain(routed.legs.iter().cloned()).collect();
    Ok(match next_try(deps, ctx, number, call_id, &fresh, &tried).await? {
        Some((mut next, patch)) if action_of(&next.instruction) != "reject" => {
            next.legs.extend(routed.legs);
            (next, patch)
        }
        _ => (routed, JsonObject::new()),
    })
}

async fn owner_of(ctx: &Ctx, contact_id: Option<&str>) -> Result<Option<String>, Error> {
    let Some(contact_id) = contact_id else { return Ok(None) };
    let CallResult::Ok { data, .. } = call_tool(ctx, "contacts.get", json!({ "id": contact_id }), None).await? else { return Ok(None) };
    let Some(owner) = data.get("ownerId").and_then(Value::as_str) else { return Ok(None) };
    let place = here(ctx)?;
    Ok(user_in_sub_account(place.db, &place.place, owner).await?.ok.then(|| owner.to_owned()))
}

async fn ivr_live(ctx: &Ctx, ivr_id: &str) -> Result<bool, Error> {
    let place = here(ctx)?;
    Ok(load(place.db, &place.where_, "ivr", ivr_id, LoadOptions::default()).await?.is_some_and(|ivr| nn(ivr.data.get("live")).is_some()))
}

async fn follow(deps: &Deps, ctx: &Ctx, number: &Obj, steps: &[Value], call_id: &str, d: &JsonObject, room: Option<&str>) -> Result<Followed, Error> {
    let from = s(d, "from").unwrap_or("");
    let mut patch = JsonObject::new();
    let mut gone: Vec<Value> = Vec::new();
    let mut short = false;
    for (i, step) in steps.iter().enumerate() {
        let more = i + 1 < steps.len();
        let target = match kind_of(step) {
            "agent" => {
                let mut ask = o(json!({ "callId": call_id, "direction": "inbound", "channelAccountId": number.id, "agentId": step.get("agentId") }));
                for key in ["channel", "from", "to", "contactId"] {
                    ask.insert(key.into(), d.get(key).cloned().unwrap_or(Value::Null));
                }
                if let Some(room) = room {
                    ask.insert("room".into(), json!(room));
                }
                let ai = ai_answer(ctx, ask).await?;
                if ai.answer == "wallet-empty" {
                    short = true;
                    patch.insert("statusDetail".into(), json!(wallet_stopped("The AI agent did not answer", ai.short.as_deref().unwrap_or("wallet_empty"), None)));
                }
                if ai.answer == "unreachable" {
                    patch.insert("statusDetail".into(), json!("The AI agent could not be reached, so the call went on as if it had none."));
                }
                let Some(sip) = ai.sip.as_ref().filter(|_| ai.answer == "ai") else { continue };
                let mut patch = ai_patch(&ai, &now_iso(deps), true);
                if on(d, "voicemailWords") {
                    patch.insert("voicemailWords".into(), json!(false));
                }
                let mut legs = patch.remove("legs").and_then(|legs| legs.as_array().cloned()).unwrap_or_default();
                legs.extend(gone);
                let routed = Routed { instruction: instruction_with("bridge", json!({ "legs": [sip], "record": ai.recording })), legs, ivr_id: None, detail: None };
                return Ok(Followed { routed, patch, then: Vec::new(), short: false });
            }
            "owner" => match owner_of(ctx, s(d, "contactId")).await? {
                Some(user) => json!({ "kind": "user", "userId": user }),
                None => continue,
            },
            "menu" if more && !ivr_live(ctx, step.get("ivrId").and_then(Value::as_str).unwrap_or("")).await? => continue,
            "reject" if short => break,
            _ => step.clone(),
        };
        let menu = kind_of(&target) == "menu";
        let mut routed = route(deps, ctx, number, target, from, Vec::new()).await?;
        if more && !menu && action_of(&routed.instruction) == "voicemail" {
            gone.extend(routed.legs);
            continue;
        }
        routed.legs.extend(gone);
        let then = if ["ring", "forward"].contains(&action_of(&routed.instruction)) && !menu { steps[i + 1..].to_vec() } else { Vec::new() };
        return Ok(Followed { routed, patch, then, short });
    }
    let mut routed = route(deps, ctx, number, json!({ "kind": "voicemail" }), from, Vec::new()).await?;
    routed.legs.extend(gone);
    Ok(Followed { routed, patch, then: Vec::new(), short })
}

async fn next_try(deps: &Deps, ctx: &Ctx, number: &Obj, call_id: &str, d: &JsonObject, legs: &[Value]) -> Result<Option<(Routed, JsonObject)>, Error> {
    let place = here(ctx)?;
    let mut steps = d.get("then").and_then(Value::as_array).cloned().unwrap_or_default();
    let waiting = steps.len();
    if let [user] = users_rung(ctx, legs).await?.as_slice() {
        steps.extend(own_forward(place.db, &place.where_, user, "unanswered").await?.map(|to| json!({ "kind": "number", "number": to })));
    }
    if let Some(unanswered) = number.data.get("routing").and_then(|r| nn(r.get("unanswered"))) {
        steps.extend(steps_of(unanswered));
    }
    for (i, step) in steps.iter().enumerate() {
        let step = match kind_of(step) {
            "owner" => match owner_of(ctx, s(d, "contactId")).await? {
                Some(user) => json!({ "kind": "user", "userId": user }),
                None => continue,
            },
            _ => step.clone(),
        };
        if already_tried(d, legs, &step) {
            continue;
        }
        let Followed { routed, mut patch, .. } = follow(deps, ctx, number, std::slice::from_ref(&step), call_id, d, None).await?;
        match action_of(&routed.instruction) {
            "voicemail" => continue,
            "ring" if off_softphone(d) => continue,
            "ring" | "forward" if waiting > 0 => {
                patch.insert("then".into(), json!(steps[(i + 1).min(waiting)..waiting]));
            }
            _ if waiting > 0 => {
                patch.insert("then".into(), json!([]));
            }
            _ => {}
        }
        return Ok(Some((routed, patch)));
    }
    Ok(None)
}

async fn users_rung(ctx: &Ctx, legs: &[Value]) -> Result<Vec<String>, Error> {
    let mut rang: Vec<String> = Vec::new();
    for leg in legs {
        if let Some(user) = leg_str(leg, "userId")
            && !rang.iter().any(|r| r == user)
        {
            rang.push(user.to_owned());
        }
    }
    let place = here(ctx)?;
    Ok(staff_here(place.db, &place.place, &rang).await?.into_iter().map(|(id, _)| id).collect())
}

async fn save_number(ctx: &Ctx, number: &Obj, data: &JsonObject) -> Result<(), Error> {
    let place = here(ctx)?;
    if let Some(locked) = load(place.db, &number.where_(), NUMBER, &number.id, LoadOptions { lock: true, trash: false }).await? {
        save(ctx, place.db, &locked, data, SaveOptions::default()).await?;
    }
    Ok(())
}

async fn tracked_contact(ctx: &Ctx, phone: &str, source: Option<&str>) -> Result<String, Error> {
    match call_tool(ctx, "contacts.upsert", json!({ "phone": phone, "source": source.unwrap_or("Call tracking"), "attribution": { "via": "call" } }), None).await? {
        CallResult::Ok { data, .. } => Ok(data.get("contact").and_then(|c| c.get("id")).and_then(Value::as_str).unwrap_or("").to_owned()),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn users_phone(ctx: &Ctx, db: &Db, where_: &Where, phone: &str) -> Result<bool, Error> {
    if forwarding_user(db, where_, phone).await?.is_some() || by_key(db, where_, NUMBER, phone, false).await?.is_some() {
        return Ok(true);
    }
    Ok(match call_tool(ctx, "users.addresses.held", json!({ "address": phone }), None).await? {
        CallResult::Ok { data, .. } => data.get("held") == Some(&Value::Bool(true)),
        CallResult::Err(_) => false,
    })
}

async fn caller_contact(ctx: &Ctx, report: &Report, phone: &str, source: &str) -> Result<Option<String>, Error> {
    Ok(match call_tool(ctx, "contacts.upsert", json!({ "phone": phone, "source": source, "attribution": { "via": "call" }, "unproven": true }), Some(format!("caller:{}", report.carrier_call_id))).await? {
        CallResult::Ok { data, .. } => data.get("contact").and_then(|c| c.get("id")).and_then(Value::as_str).map(str::to_owned),
        CallResult::Err(_) => None,
    })
}

struct Ringing<'a> {
    id: String,
    from: &'a str,
    to: &'a str,
    number_id: &'a str,
    spam: bool,
    staff: bool,
    pooled: Option<&'a PoolSource>,
}

fn make<'a>(deps: &'a Deps, ctx: &'a Ctx, where_: &'a Where, r: &'a Ringing<'_>, fields: &'a JsonObject, patch: Value, mut instruction: JsonObject) -> BoxFuture<'a, Result<Obj, Error>> {
    Box::pin(async move {
        let db = here(ctx)?.db;
        let mut data = merged(fields, &o(patch));
        let said = if ["ring", "forward", "menu", "voicemail"].contains(&action_of(&instruction)) { notice_on(&data) } else { json!(false) };
        instruction.insert("notice".into(), said);
        let instruction = for_call(&data, instruction);
        data.insert("instruction".into(), Value::Object(instruction.clone()));
        if live_ask(&data, &instruction) {
            data.insert("liveTranscript".into(), json!(now_iso(deps)));
            let mut asked = instruction.clone();
            asked.insert("transcribe".into(), json!(true));
            data.insert("instruction".into(), Value::Object(asked));
        }
        let rejected = s(&data, "status") == Some("rejected");
        if !rejected
            && is_null(data.get("contactId"))
            && let Some(pooled) = r.pooled
            && !r.staff
            && dialable(r.from)
        {
            let contact = tracked_contact(ctx, r.from, pooled.source.as_deref()).await?;
            data.insert("contactId".into(), json!(contact));
        }
        if !rejected {
            let conversation = call_in_conversation(ctx, &r.id, &data).await?;
            data.insert("conversationId".into(), json!(conversation));
        }
        let made = insert(ctx, db, where_, CALL, &data, InsertOptions { id: Some(r.id.clone()), ..InsertOptions::default() }).await?;
        event(
            ctx,
            "phone.call.received",
            json!({
                "callId": made.id,
                "from": r.from,
                "to": r.to,
                "numberId": r.number_id,
                "contactId": made.data.get("contactId").cloned().unwrap_or(Value::Null),
                "status": made.data.get("status").cloned().unwrap_or(Value::Null),
                "spam": r.spam,
                "direction": "inbound",
                "ivrId": nn(made.data.get("ivrId")).cloned().unwrap_or(Value::Null),
            }),
            Some(&made.id),
        );
        Ok(made)
    })
}

async fn incoming(deps: &Deps, ctx: &Ctx, where_: &Where, report: &Report) -> Result<Obj, Error> {
    let db = here(ctx)?.db;
    let from = caller(report.from.as_deref().unwrap_or_default()).to_owned();
    let to = report.to.clone().unwrap_or_default();
    let spam = report.spam == Some(true);
    let Some(number) = by_key(db, where_, NUMBER, &to, false).await? else { return Err(invalid("to", format!("{to} is not one of this Sub-account's numbers.")).into()) };
    let holder = contact_with_phone(ctx, &from).await?;
    let mut holder_id = holder.id.clone();
    if holder_id.is_none() && !holder.nobody {
        holder_id = sender_contact(ctx, &from).await?;
    }
    let staff = holder.nobody && users_phone(ctx, db, where_, &from).await?;
    let tracked = list_where(db, where_, SOURCE, "numberId", &number.id).await?.into_iter().next();
    let pooled = pool_source_of(db, where_, &number.id).await?;
    let own = on_own_carrier(&number.data);
    let recording_settings = number.data.get("recording").cloned().unwrap_or(Value::Null);
    let record = recording_settings.get("record").is_some_and(truthy);
    let transcribe = recording_settings.get("transcribe").is_some_and(truthy);
    let mut asked = o(json!({
        "direction": "inbound",
        "channel": report.channel.clone().unwrap_or_else(|| "call".to_owned()),
        "from": from,
        "to": to,
        "callerId": from,
        "status": "ringing",
        "channelAccountId": number.id,
        "carrierRef": report.carrier_call_id,
        "spam": spam,
        "contactId": holder_id,
        "ownCarrier": own,
        "ringSeconds": number.data.get("routing").and_then(|r| r.get("ringSeconds")).cloned().unwrap_or(Value::Null),
    }));
    if own && report.carrier_call_id.starts_with("telnyx:") && transcribe {
        asked.insert("nativeTranscript".into(), json!({}));
    }
    asked.insert("trackingSourceId".into(), tracked.as_ref().map_or(Value::Null, |t| json!(t.id)));
    asked.insert(
        "source".into(),
        pooled.as_ref().map_or(Value::Null, |p| json!({ "poolId": p.pool_id, "source": p.source, "page": p.page, "uncertain": p.uncertain })),
    );
    let mut fields = new_call(deps, asked);
    let r = Ringing { id: uuidv7(), from: &from, to: &to, number_id: &number.id, spam, staff, pooled: pooled.as_ref() };
    let ended = now_iso(deps);
    let greeting = |instruction: JsonObject| {
        let number_id = number.id.clone();
        async move {
            let mut out = instruction;
            for (k, v) in voicemail_greeting(db, where_, Some(&number_id), None, deps.links()).await? {
                out.insert(k, v);
            }
            out.insert("action".into(), json!("voicemail"));
            Ok::<JsonObject, Error>(out)
        }
    };
    if s(&number.data, "status") != Some("active") || gone(&number.data, deps.now()) {
        return make(deps, ctx, where_, &r, &fields, json!({ "status": "rejected", "statusDetail": "The number is not in service.", "endedAt": ended }), instruction_with("not-in-service", json!({}))).await;
    }
    let settings = settings_of(db, where_).await?;
    let likely_spam = s(&settings, "likelySpam").unwrap_or("");
    if by_key(db, where_, "block", &from, false).await?.is_some() {
        return make(deps, ctx, where_, &r, &fields, json!({ "status": "rejected", "statusDetail": "The number is blocked.", "endedAt": ended }), instruction_with("reject", json!({}))).await;
    }
    if spam && likely_spam == "reject" {
        return make(deps, ctx, where_, &r, &fields, json!({ "status": "rejected", "statusDetail": "The carrier marked it likely spam.", "endedAt": ended }), instruction_with("reject", json!({}))).await;
    }
    let known = async |fields: &mut JsonObject| -> Result<(), Error> {
        if holder.nobody && !staff && !spam && dialable(&from) {
            let source = match &pooled {
                None => tracked.as_ref().and_then(|t| t.str("name")).unwrap_or("Phone call").to_owned(),
                Some(p) => p.source.clone().unwrap_or_else(|| "Call tracking".to_owned()),
            };
            let contact = caller_contact(ctx, report, &from, &source).await?;
            fields.insert("contactId".into(), json!(contact));
        }
        Ok(())
    };
    let turned_away = |detail: String| json!({ "status": "missed", "statusDetail": detail, "endedAt": ended });
    if is_whats_app(&number.data) && !connected(ctx, &number.id).await? {
        known(&mut fields).await?;
        let name = number.data.get("name").and_then(Value::as_str).unwrap_or("");
        let detail = format!("{name} is disconnected; reconnect it in Channels to take WhatsApp calls.");
        return make(deps, ctx, where_, &r, &fields, turned_away(detail), instruction_with("reject", json!({}))).await;
    }
    if fields.get("ownCarrier") != Some(&Value::Bool(true)) {
        let item = call_in_item(deps, &to, s(&number.data, "country"), s(&number.data, "type"));
        fields.insert("item".into(), json!(item));
        let held = ctx.services.reserve(ReserveRequest { item, units: PRICE_CALL_BLOCK_MINUTES as f64, sub_account_id: None, hold_days: None }).await?;
        match held {
            Some(HeldReservation::Refused { reason, .. }) => {
                known(&mut fields).await?;
                let detail = if reason == UNPRICED {
                    format!("Rejected unanswered: calls to {to} have no price here yet.")
                } else {
                    wallet_stopped("Rejected unanswered", &reason, Some("calls in are answered again"))
                };
                return make(deps, ctx, where_, &r, &fields, turned_away(detail), instruction_with("reject", json!({}))).await;
            }
            Some(HeldReservation::Reserved { id, .. }) => {
                fields.insert("reservationId".into(), json!(id));
            }
            None => {
                fields.insert("reservationId".into(), Value::Null);
            }
        }
    }
    let words = crate::calls::notice_words(&number.data);
    let recording = o(json!({
        "recording": { "state": if record { "recording" } else { "off" }, "noticePlayed": !words.is_null() },
        "noticeWords": words,
        "transcription": { "state": if transcribe { "pending" } else { "off" }, "reason": null },
    }));
    let with_recording = |more: Value| Value::Object(merged(&recording, &o(more)));
    if spam && likely_spam == "voicemail" {
        let instruction = greeting(instruction_with("voicemail", json!({}))).await?;
        return make(deps, ctx, where_, &r, &fields, with_recording(json!({ "status": "voicemail" })), instruction).await;
    }
    known(&mut fields).await?;
    let routing = number.data.get("routing").cloned().unwrap_or(Value::Null);
    let closed = nn(routing.get("hours")).is_some_and(|hours| !WeeklyHours::from_value(hours).is_open(deps.now()));
    let target = if closed { nn(routing.get("outsideHours")).cloned().unwrap_or_else(|| json!({ "kind": "voicemail" })) } else { routing.get("ring").cloned().unwrap_or(Value::Null) };
    let mut steps = steps_of(&target);
    if report.carrier_call_id.starts_with("sip:") {
        steps.extend(steps_of(routing.get("unanswered").unwrap_or(&Value::Null)).into_iter().filter(|step| kind_of(step) == "agent"));
        steps.sort_by_key(|step| kind_of(step) != "agent");
    }
    let Followed { routed, patch: mut more, then, short } = follow(deps, ctx, &number, &steps, &r.id, &fields, report.room.as_deref()).await?;
    let (routed, next) = or_unanswered(deps, ctx, &number, &r.id, &fields, routed, short).await?;
    more.extend(next);
    if !then.is_empty() {
        more.insert("then".into(), json!(then));
    }
    if let Some(detail) = routed.detail.as_ref().filter(|_| !short) {
        more.insert("statusDetail".into(), json!(detail));
    }
    let base = with_recording(json!({ "status": status_of(&routed.instruction), "legs": routed.legs, "ivrId": routed.ivr_id }));
    make(deps, ctx, where_, &r, &fields, Value::Object(merged(&o(base), &more)), routed.instruction).await
}

pub fn off_softphone(call: &JsonObject) -> bool {
    s(call, "carrierRef").is_some_and(|r| r.starts_with("telnyx:") || r.starts_with("sip:"))
}

fn already_tried(call: &JsonObject, legs: &[Value], target: &Value) -> bool {
    let rang = |to: &str| legs.iter().any(|leg| leg_str(leg, "to") == Some(to));
    let text = |key: &str| target.get(key).and_then(Value::as_str).unwrap_or("");
    match text("kind") {
        "user" => rang(&format!("user:{}", text("userId"))),
        "users" => target.get("userIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).all(|id| rang(&format!("user:{id}"))),
        "number" => rang(text("number")),
        "menu" => s(call, "ivrId") == Some(text("ivrId")),
        "agent" => s(call, "aiAgentId") == Some(text("agentId")),
        _ => false,
    }
}

fn offered_agent(d: &JsonObject, leg: &Value) -> bool {
    s(d, "direction") == Some("inbound") && on(d, "aiAgentId") && leg_str(leg, "state") == Some("ringing") && crate::calls::agent_leg(leg)
}

async fn unanswered(deps: &Deps, ctx: &Ctx, db: &Db, where_: &Where, call: &Obj, missed_leg: Option<&str>, now: &str) -> Result<Step, Error> {
    let d = &call.data;
    let all = legs_of(d);
    let mut legs: Vec<Value> = all
        .iter()
        .map(|leg| match leg_str(leg, "state") {
            Some("ringing") => with_state(leg, if offered_agent(d, leg) { "ended" } else { "no-answer" }),
            _ => leg.clone(),
        })
        .collect();
    let transfer_ringing = all.iter().any(|leg| leg_str(leg, "kind") == Some("transfer") && leg_str(leg, "state") == Some("ringing"));
    if s(d, "direction") == Some("outbound") && !transfer_ringing {
        return Ok(step(json!({ "legs": legs, "status": "missed", "statusDetail": "Nobody answered.", "endedAt": now }), hangup()));
    }
    if transfer_ringing {
        let connected: Vec<Value> = all.iter().filter(|l| leg_str(l, "state") == Some("connected")).map(|l| l.get("to").cloned().unwrap_or(Value::Null)).collect();
        return Ok(step(json!({ "legs": legs }), instruction_with("ring", json!({ "legs": connected }))));
    }
    let number = match s(d, "channelAccountId") {
        None => None,
        Some(id) => load(db, where_, NUMBER, id, LoadOptions::default()).await?,
    };
    let instruction = nn(d.get("instruction")).and_then(Value::as_object);
    let missed_forward = missed_leg.filter(|m| !m.is_empty()).is_some_and(|missed| {
        instruction.is_some_and(|i| s(i, "action") == Some("forward") && i.get("legs").and_then(Value::as_array).is_some_and(|l| l.iter().any(|v| v.as_str() == Some(missed))))
    });
    if missed_forward
        && let Some(missed) = missed_leg
        && !legs.iter().any(|leg| leg_str(leg, "kind") == Some("forward") && leg_str(leg, "to") == Some(missed))
    {
        legs.push(json!({ "kind": "forward", "to": missed, "userId": null, "state": "no-answer" }));
    }
    let rang = users_rung(ctx, &legs).await?;
    if let Some(number) = &number
        && let Some((routed, more)) = next_try(deps, ctx, number, &call.id, d, &legs).await?
    {
        if action_of(&routed.instruction) == "reject" {
            return Ok(step(json!({ "legs": legs }), hangup()));
        }
        legs.extend(routed.legs);
        let mut patch = o(json!({ "status": status_of(&routed.instruction), "legs": legs }));
        if let Some(ivr) = routed.ivr_id {
            patch.insert("ivrId".into(), json!(ivr));
            patch.insert("menuTries".into(), json!(0));
            patch.insert("menuRevision".into(), num(d.get("menuRevision").and_then(Value::as_f64).unwrap_or(0.0) + 1.0));
        }
        let mut instruction = routed.instruction;
        let agents = s(d, "direction") == Some("inbound") && on(d, "aiAgentId") && !on(d, "answeredAt") && !on(d, "voicemailWords");
        if agents && action_of(&instruction) != "bridge" {
            patch.insert("voicemailWords".into(), json!(true));
            if nn(d.get("recordingStoppedAt")).is_none() && nested_str(d, "recording", "state") != Some("not-consented") {
                let set = |key: &str| number.data.get("recording").and_then(|r| r.get(key)).is_some_and(truthy);
                let (record, transcribe) = (set("record"), set("transcribe"));
                let words = crate::calls::notice_words(&number.data);
                patch.insert("recording".into(), json!({ "state": if record { "recording" } else { "off" }, "noticePlayed": !words.is_null() }));
                patch.insert("noticeWords".into(), words);
                patch.insert("transcription".into(), json!({ "state": if transcribe { "pending" } else { "off" }, "reason": null }));
                instruction.insert("notice".into(), notice_on(&patch));
            }
        }
        return Ok(Step { patch: merged(&patch, &more), instruction });
    }
    let greeting = voicemail_greeting(db, where_, number.as_ref().map(|n| n.id.as_str()), if rang.len() == 1 { rang.first().map(String::as_str) } else { None }, deps.links()).await?;
    let mut instruction = none();
    for (k, v) in greeting {
        instruction.insert(k, v);
    }
    instruction.insert("action".into(), json!("voicemail"));
    let mut patch = json!({ "status": "voicemail", "legs": legs });
    let transcribes = number.as_ref().and_then(|n| n.data.get("recording")).and_then(|r| r.get("transcribe")).is_some_and(truthy);
    if transcribes && by_ai_agent(d) && !off_softphone(d) && crate::calls::segments_of(d).is_empty() && nn(d.get("recordingStoppedAt")).is_none() && nested_str(d, "recording", "state") != Some("not-consented") {
        patch["voicemailWords"] = json!(true);
        patch["transcription"] = json!({ "state": "pending", "reason": null });
        patch["recording"] = d.get("recording").cloned().unwrap_or(json!({}));
        let words = number.as_ref().map_or(Value::Null, |n| crate::calls::notice_words(&n.data));
        if !words.is_null() {
            patch["recording"]["noticePlayed"] = json!(true);
            patch["noticeWords"] = words.clone();
            if !d.contains_key("liveTranscript") {
                instruction.insert("notice".into(), words);
            }
        }
    }
    Ok(step(patch, instruction))
}

fn ring_first_step(ctx: &Ctx, call: &Obj, report: &Report, contact_side: bool, now: &str, controls: &mut Vec<Value>) -> Option<Step> {
    let d = &call.data;
    let ring_first = d.get("ringFirst")?;
    let legs = legs_of(d);
    if !contact_side {
        if report.event == "answered" {
            return Some(step(json!({}), none()));
        }
        if report.event != "no-answer" || nn(d.get("contactRef")).is_some() {
            return None;
        }
        let legs: Vec<Value> = legs.iter().map(|leg| if leg_str(leg, "state") == Some("ringing") { with_state(leg, "no-answer") } else { leg.clone() }).collect();
        return Some(step(json!({ "legs": legs, "status": "missed", "statusDetail": "The User did not answer, so the Contact was not called.", "endedAt": now }), hangup()));
    }
    let to = d.get("to").cloned().unwrap_or(Value::Null);
    let contact_leg = |state: &str| -> Vec<Value> { legs.iter().map(|leg| if nn(leg.get("userId")).is_none() && leg.get("to") == Some(&to) { with_state(leg, state) } else { leg.clone() }).collect() };
    if report.event == "no-answer" {
        return Some(step(json!({ "legs": contact_leg("no-answer"), "status": "missed", "statusDetail": "The Contact did not answer.", "endedAt": now }), hangup()));
    }
    if report.event != "answered" {
        return None;
    }
    if report.answered_by.as_deref() == Some("machine") && ring_first.get("detectVoicemail").is_some_and(truthy) {
        return Some(step(json!({ "legs": contact_leg("ended"), "status": "voicemail", "statusDetail": "An answering machine picked up, so the call ended without connecting.", "endedAt": now }), hangup()));
    }
    if !is_null(d.get("answeredAt")) {
        return Some(step(json!({}), none()));
    }
    let notice = d.get("recording").and_then(|r| r.get("noticePlayed")).is_some_and(truthy);
    if let Some(reference) = s(d, "carrierRef") {
        controls.push(json!({ "ref": reference, "change": { "kind": "bridge", "ref": report.carrier_call_id, "notice": notice } }));
    }
    let user = ring_first.get("userId").cloned().unwrap_or(Value::Null);
    event(ctx, "phone.call.answered", json!({ "callId": call.id, "answeredBy": user, "contactId": d.get("contactId").cloned().unwrap_or(Value::Null) }), Some(&call.id));
    Some(step(
        json!({ "legs": contact_leg("connected"), "status": "in-progress", "answeredAt": now, "answeredBy": user }),
        if notice { instruction_with("connect", json!({ "notice": notice_on(d) })) } else { none() },
    ))
}

async fn digits(deps: &Deps, ctx: &Ctx, call: &Obj, pressed: &str) -> Result<Step, Error> {
    let place = here(ctx)?;
    let (db, where_) = (place.db, place.where_.clone());
    let d = &call.data;
    let ivr = match s(d, "ivrId") {
        None => None,
        Some(id) => load(db, &where_, "ivr", id, LoadOptions::default()).await?,
    };
    let Some(ivr) = ivr else { return Ok(step(json!({}), none())) };
    let Some(Value::Object(menu)) = nn(ivr.data.get("live")).cloned() else { return Ok(step(json!({}), none())) };
    let number = match s(d, "channelAccountId") {
        None => None,
        Some(id) => load(db, &where_, NUMBER, id, LoadOptions::default()).await?,
    };
    let option = if pressed.is_empty() { None } else { menu.get("options").and_then(Value::as_array).and_then(|l| l.iter().find(|o| o.get("key").and_then(Value::as_str) == Some(pressed))).cloned() };
    let revision = d.get("menuRevision").and_then(Value::as_f64).unwrap_or(0.0);
    let enter_menu = |patch: &mut JsonObject, id: Option<&String>| {
        if let Some(id) = id.filter(|i| !i.is_empty()) {
            patch.insert("ivrId".into(), json!(id));
            patch.insert("menuTries".into(), json!(0));
            patch.insert("menuRevision".into(), num(revision + if *id == ivr.id { 0.0 } else { 1.0 }));
        }
    };
    let from = s(d, "from").unwrap_or("").to_owned();
    if let (Some(option), Some(number)) = (&option, &number) {
        let routed = route(deps, ctx, number, option.get("target").cloned().unwrap_or(Value::Null), &from, Vec::new()).await?;
        let (routed, more) = or_unanswered(deps, ctx, number, &call.id, d, routed, false).await?;
        let status = status_of(&routed.instruction);
        let mut legs = legs_of(d);
        legs.extend(routed.legs.iter().cloned());
        let mut patch = o(json!({ "menuOption": option.get("key").cloned().unwrap_or(Value::Null), "status": status, "legs": legs }));
        enter_menu(&mut patch, routed.ivr_id.as_ref());
        let mut instruction = routed.instruction;
        instruction.insert("holdMusic".into(), menu.get("holdMusic").cloned().unwrap_or(Value::Null));
        return Ok(Step { patch: merged(&patch, &more), instruction });
    }
    let tries = d.get("menuTries").and_then(Value::as_f64).unwrap_or(f64::NAN) + 1.0;
    let retries = menu.get("retries").and_then(Value::as_f64).unwrap_or(f64::NAN);
    if tries <= retries {
        return Ok(step(json!({ "menuTries": num(tries) }), menu_instruction(deps, ctx, &ivr.id, &menu, "retry").await?));
    }
    let Some(number) = number else { return Ok(step(json!({ "menuTries": num(tries) }), none())) };
    let routed = route(deps, ctx, &number, menu.get("noInput").cloned().unwrap_or(Value::Null), &from, Vec::new()).await?;
    let (routed, more) = or_unanswered(deps, ctx, &number, &call.id, d, routed, false).await?;
    let status = status_of(&routed.instruction);
    let mut patch = o(json!({ "menuTries": num(tries) }));
    enter_menu(&mut patch, routed.ivr_id.as_ref());
    let mut legs = legs_of(d);
    legs.extend(routed.legs.iter().cloned());
    patch.insert("status".into(), json!(status));
    patch.insert("legs".into(), Value::Array(legs));
    Ok(Step { patch: merged(&patch, &more), instruction: routed.instruction })
}

async fn own_signer_of(db: &Db, where_: &Where, ctx: &Ctx) -> Result<Option<Obj>, Error> {
    Ok(list(db, where_, OWN_CARRIER, false).await?.into_iter().find(|o| o.data.get("connectionId").and_then(Value::as_str) == Some(ctx.tenant.principal.id.as_str())))
}

async fn signer_holds(db: &Db, where_: &Where, ctx: &Ctx, number_id: Option<&str>) -> Result<bool, Error> {
    let Some(own) = own_signer_of(db, where_, ctx).await? else { return Ok(true) };
    let number = match number_id {
        None => None,
        Some(id) => load(db, where_, NUMBER, id, LoadOptions::default()).await?,
    };
    Ok(number.is_some_and(|n| js_eq(n.data.get("ownProviderId"), own.data.get("ownProviderId"))))
}

async fn drop_report(deps: &Deps, ctx: &Ctx, db: &Db, where_: &Where, report: &Report) -> Result<Value, Error> {
    let found = list_where(db, where_, "drop", "carrierRef", &report.carrier_call_id).await?.into_iter().last();
    let Some(found) = found else { return Err(not_found().into()) };
    if !signer_holds(db, where_, ctx, s(&found.data, "channelAccountId")).await? {
        return Err(not_found().into());
    }
    let Some(drop) = load(db, where_, "drop", &found.id, LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let current = match drop.data.get("status") {
        Some(Value::String(text)) => text.clone(),
        None => "undefined".to_owned(),
        Some(other) => madops_base::shared::js::stringify(other),
    };
    let status = reported_state(&["queued"], &current, if report.event == "drop-delivered" { "delivered" } else { "failed" }, &["delivered", "failed", "blocked"]);
    let delivered = status == "delivered";
    let changed = s(&drop.data, "status") != Some(status.as_str());
    let saved = if changed {
        let mut data = drop.data.clone();
        data.insert("status".into(), json!(status));
        data.insert("statusDetail".into(), if delivered { Value::Null } else { json!(report.reason.clone().unwrap_or_else(|| "The carrier could not deliver it.".to_owned())) });
        save(ctx, db, &drop, &data, SaveOptions::default()).await?
    } else {
        drop.clone()
    };
    if delivered && changed {
        event(ctx, "phone.drop.delivered", json!({ "dropId": drop.id }), Some(&drop.id));
    }
    if changed {
        let held = |key: &str| s(&drop.data, key).map(str::to_owned);
        let reservation = held("reservationId");
        let with_reservation = |mut usage: JsonObject, id: &Option<String>| {
            if let Some(id) = id {
                usage.insert("reservationId".into(), json!(id));
            }
            usage
        };
        match held("item") {
            None => {
                if delivered || reservation.is_some() {
                    let usage = o(json!({ "item": "voice.drop", "quantity": if delivered { 1 } else { 0 }, "providerRef": report.carrier_call_id }));
                    charge(ctx, &format!("drop:{}", drop.id), with_reservation(usage, &reservation), None)?;
                }
            }
            Some(item) => {
                let minutes = minutes_of(report.duration_seconds.unwrap_or(0.0));
                let amd = held("amdReservationId");
                let own = drop.data.get("ownCarrier") == Some(&Value::Bool(true));
                let with_own = |mut usage: JsonObject| {
                    if own {
                        usage.insert("ownAccount".into(), json!(true));
                    }
                    usage
                };
                if reservation.is_some() || minutes > 0 {
                    let usage = o(json!({ "item": item, "quantity": minutes, "providerRef": report.carrier_call_id }));
                    charge(ctx, &format!("drop:{}", drop.id), with_own(with_reservation(usage, &reservation)), None)?;
                }
                if amd.is_some() || minutes > 0 {
                    let usage = o(json!({ "item": DETECTION, "quantity": if minutes > 0 { 1 } else { 0 } }));
                    charge(ctx, &format!("drop:{}:amd", drop.id), with_own(with_reservation(usage, &amd)), None)?;
                }
            }
        }
    }
    let d = &saved.data;
    let text = |key: &str| s(d, key).map(str::to_owned);
    let at = text("at").unwrap_or_else(|| saved.created_at.clone());
    if changed
        && let Some(contact_id) = text("contactId")
        && text("messageId").is_some()
    {
        let channel = text("channelAccountId");
        let (from, to) = (text("from").unwrap_or_default(), text("to").unwrap_or_default());
        let detail = text("statusDetail");
        let placed_by = text("placedBy");
        drop_in_conversation(
            ctx,
            &DropEntry {
                id: &drop.id,
                contact_id: &contact_id,
                channel_account_id: channel.as_deref(),
                from: &from,
                to: &to,
                at: &at,
                status: &status,
                status_detail: detail.as_deref(),
                placed_by: placed_by.as_deref(),
            },
        )
        .await?;
    }
    let fake = Obj { kind: CALL.to_owned(), data: new_call(deps, o(json!({ "direction": "outbound", "from": "", "to": "", "callerId": "", "status": if delivered { "voicemail" } else { "failed" } }))), ..saved.clone() };
    let mut out = o(call_out(db, &fake, &contact_sight(&ctx, &place_of(&ctx.tenant)?).await?).await?);
    out.insert("contactId".into(), json!(text("contactId")));
    out.insert("channelAccountId".into(), json!(text("channelAccountId")));
    out.insert("statusDetail".into(), json!(text("statusDetail")));
    out.insert("startedAt".into(), json!(at));
    out.insert("endedAt".into(), json!(at));
    let out = Value::Object(out);
    Ok(if changed { out } else { kept(ctx, out) })
}

fn leg_apart_of(deps: &Deps, data: &JsonObject) -> bool {
    let item = match s(data, "item") {
        Some(item) => item.to_owned(),
        None => {
            if s(data, "direction") == Some("inbound") {
                if is_toll_free(s(data, "to").unwrap_or("")) { "voice.tollfree.in".to_owned() } else { "voice.in".to_owned() }
            } else {
                "voice.out".to_owned()
            }
        }
    };
    let at = s(data, "startedAt").unwrap_or("").to_owned();
    deps.with_prices(|routes| routes.and_then(|r| r.leg_apart(&item, &at)).unwrap_or(true))
}

async fn out_of(db: &Db, obj: &Obj, ctx: &Ctx) -> Result<Value, Error> {
    call_out(db, obj, &contact_sight(ctx, &place_of(&ctx.tenant)?).await?).await
}

fn with_controls(out: Value, controls: &[Value]) -> Value {
    if controls.is_empty() {
        return out;
    }
    let mut map = o(out);
    map.insert("controls".into(), Value::Array(controls.to_vec()));
    Value::Object(map)
}

async fn status_report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let report = Report::of(&input);
    if report.call_id.is_some() || report.event != "ringing" {
        return Box::pin(update_call(ctx, deps, report)).await;
    }
    let place = here(&ctx)?;
    let (db, where_) = (place.db, place.where_);
    let by_ref = list_where(db, &where_, CALL, "carrierRef", &report.carrier_call_id).await?.into_iter().last();
    let rung = match &by_ref {
        Some(found) => s(&found.data, "channelAccountId").map(str::to_owned),
        None => by_key(db, &where_, NUMBER, report.to.as_deref().unwrap_or(""), false).await?.map(|n| n.id),
    };
    if !signer_holds(db, &where_, &ctx, rung.as_deref()).await? {
        return Err(not_found().into());
    }
    match by_ref {
        Some(found) => Ok(kept(&ctx, out_of(db, &found, &ctx).await?)),
        None => {
            let made = incoming(&deps, &ctx, &where_, &report).await?;
            out_of(db, &made, &ctx).await
        }
    }
}

async fn update_call(ctx: Ctx, deps: Deps, report: Report) -> Result<Value, Error> {
    let place = here(&ctx)?;
    let (db, where_) = (place.db, place.where_.clone());
    if report.event == "drop-delivered" || report.event == "drop-failed" {
        return drop_report(&deps, &ctx, db, &where_, &report).await;
    }
    let look = || async {
        let held = match list_where(db, &where_, CALL, "carrierRef", &report.carrier_call_id).await?.into_iter().last() {
            Some(found) => Some(found),
            None => list_where(db, &where_, CALL, "contactRef", &report.carrier_call_id).await?.into_iter().last(),
        };
        let Some(call_id) = &report.call_id else { return Ok::<Option<Obj>, Error>(held) };
        if held.is_some() {
            return Ok(held);
        }
        let named = load(db, &where_, CALL, call_id, LoadOptions::default()).await?;
        Ok(named.filter(|n| awaited(&n.data, deps.now()).is_some()))
    };
    let mut found = look().await?;
    let mut tries = 0;
    let own_line_over = report.event == "completed" && report.dial != Some(true) && report.leg_ref.is_none();
    let waits = |call: &Obj| {
        on(&call.data, "asking")
            && (report.event == "leg-ended" || (report.event == "answered" && report.leg.is_some()) || (own_line_over && s(&call.data, "direction") != Some("inbound")))
    };
    while found.as_ref().map_or(tries < EARLY_REPORT_TRIES, |call| tries < ASKING_REPORT_TRIES && waits(call)) {
        tokio::time::sleep(std::time::Duration::from_millis(EARLY_REPORT_WAIT_MS)).await;
        found = look().await?;
        tries += 1;
    }
    let Some(found) = found else { return Err(not_found().into()) };
    if !signer_holds(db, &where_, &ctx, s(&found.data, "channelAccountId")).await? {
        return Err(not_found().into());
    }
    let Some(stored) = load(db, &where_, CALL, &found.id, LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let reference = report.carrier_call_id.as_str();
    let holds = s(&stored.data, "carrierRef") == Some(reference) || s(&stored.data, "contactRef") == Some(reference);
    let waited = if holds || report.call_id.as_deref() != Some(stored.id.as_str()) { None } else { awaited(&stored.data, deps.now()) };
    if !holds && waited.is_none() {
        return Err(not_found().into());
    }
    let call = match waited {
        None => stored.clone(),
        Some(waited) => Obj { data: placed_after_all(&stored.data, waited, reference), ..stored.clone() },
    };
    let d = call.data.clone();
    let rung = report.ring.and_then(|ring| legs_of(&d).iter().position(|leg| parse_ms(leg_str(leg, "ringsUntil")) == ring));
    if report.event == "leg-ended" && report.leg.as_deref() == Some(SIP_LEG) {
        if d.contains_key("sipSeconds") {
            return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
        }
        let seconds = report.duration_seconds.unwrap_or(0.0);
        settle_sip_leg(&ctx, &call.id, &d, seconds, leg_apart_of(&deps, &d))?;
        let moved = report.moved == Some(true) || nn(d.get("conferenceAt")).is_some();
        let legs = legs_of(&d);
        let agent = legs.iter().find(|leg| is_agent_leg(leg)).and_then(|leg| leg_str(leg, "to")).filter(|_| seconds > 0.0 || moved);
        let mut next = agent.map_or_else(|| d.clone(), |to| left_by(&d, to, &report.at.clone().unwrap_or_else(|| now_iso(&deps))));
        next.insert("sipSeconds".into(), num(seconds));
        let saved = save(&ctx, db, &stored, &next, SaveOptions::default()).await?;
        let alone = moved && s(&next, "status") == Some("in-progress") && !others_on(&next, None);
        let controls: Vec<Value> = s(&next, "carrierRef").filter(|_| alone).map(control_hangup).into_iter().collect();
        return Ok(with_controls(out_of(db, &saved, &ctx).await?, &controls));
    }
    if report.event == "hold-not-lifted" || report.event == "leave-not-done" {
        if s(&d, "status") != Some("in-progress") {
            return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
        }
        let mut next = d.clone();
        let mut legs = legs_of(&d);
        if report.event == "hold-not-lifted" {
            next.insert("onHold".into(), json!(true));
        } else if let Some(n) = rung {
            let agent_on = !d.contains_key("sipSeconds") && !d.contains_key("ownLeft");
            for (i, leg) in legs.iter_mut().enumerate() {
                if i == n && leg.get("seconds").is_none() {
                    let mut gone = o(with_state(leg, "ended"));
                    gone.shift_remove("at");
                    *leg = Value::Object(gone);
                } else if agent_on && is_agent_leg(leg) && leg_str(leg, "state") == Some("ended") {
                    *leg = with_state(leg, "connected");
                }
            }
            next.insert("legs".into(), Value::Array(legs));
            next.shift_remove("conferenceAt");
            if agent_on {
                next.shift_remove("answererLeftAt");
            }
        } else if let Some(n) = legs.iter().rposition(|leg| leg_str(leg, "to") == report.leg.as_deref() && leg_str(leg, "state") == Some("ended")) {
            legs[n] = with_state(&legs[n], "connected");
            if !joined_later(&legs[n]) {
                next.shift_remove("answererLeftAt");
            }
            next.insert("legs".into(), Value::Array(legs));
        }
        let saved = save(&ctx, db, &stored, &next, SaveOptions::default()).await?;
        let alone = rung.is_some() && !others_on(&next, None);
        let controls: Vec<Value> = s(&next, "carrierRef").filter(|_| alone).map(control_hangup).into_iter().collect();
        return Ok(with_controls(out_of(db, &saved, &ctx).await?, &controls));
    }
    if report.event == "leg-ended" && let Some(user) = report.leg.as_deref().and_then(|leg| leg.strip_prefix("first:")) {
        if finished(&d) || report.duration_seconds.unwrap_or(0.0) == 0.0 || (report.at.is_none() && !others_on(&d, Some(user))) {
            return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
        }
        let mut next = left_by(&d, user, &report.at.clone().unwrap_or_else(|| now_iso(&deps)));
        let legs: Vec<Value> = legs_of(&next).into_iter().zip(legs_of(&d)).map(|(now, was)| if joined_later(&was) { was } else { now }).collect();
        next.insert("legs".into(), Value::Array(legs));
        let saved = save(&ctx, db, &stored, &next, SaveOptions::default()).await?;
        return out_of(db, &saved, &ctx).await;
    }
    if report.event == "leg-ended" {
        let ended = match report.ring {
            Some(_) => rung.filter(|n| legs_of(&d)[*n].get("seconds").is_none()),
            None => awaiting_end(&d, &["forward", "transfer", "participant"], report.leg.as_deref(), report.leg_ref.as_deref()),
        };
        let Some(n) = ended else { return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?)) };
        let seconds = report.duration_seconds.unwrap_or(0.0);
        let legs = leg_ended(
            &ctx,
            &call.id,
            &d,
            n,
            &LegEnd { seconds, state: if seconds > 0.0 { "ended" } else { "no-answer" }, reference: report.leg_ref.as_deref(), conference_region: report.conference_region.as_deref() },
        )?;
        let mut next = d.clone();
        next.insert("legs".into(), Value::Array(legs));
        let goes_on = joined_later(&legs_of(&d)[n]) && s(&next, "status") == Some("in-progress");
        let alone = goes_on && !others_on(&next, None);
        let left_held = goes_on && on(&d, "onHold") && only_agent_on(&next);
        if left_held {
            next.insert("onHold".into(), json!(false));
        }
        let saved = save(&ctx, db, &stored, &next, SaveOptions::default()).await?;
        let off_hold = |reference: &str| json!({ "ref": reference, "change": { "kind": "hold", "on": false } });
        let controls: Vec<Value> = s(&next, "carrierRef").and_then(|r| if alone { Some(control_hangup(r)) } else { left_held.then(|| off_hold(r)) }).into_iter().collect();
        return Ok(with_controls(out_of(db, &saved, &ctx).await?, &controls));
    }
    if report.event == "answered" && report.ring.is_some() {
        let legs = legs_of(&d);
        let live = s(&d, "status") == Some("in-progress");
        if live && nn(d.get("conferenceAt")).is_some() && rung.is_some_and(|n| leg_str(&legs[n], "state") == Some("connected") && legs[n].get("at").is_some()) {
            return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
        }
        let open = agents_ring(&d, ctx.now()).is_some_and(|leg| parse_ms(leg_str(leg, "ringsUntil")) == report.ring.unwrap_or(0.0));
        let agent_on = legs.iter().any(|leg| is_agent_leg(leg) && leg_str(leg, "state") == Some("connected"));
        let Some(n) = rung.filter(|_| live && open && agent_on) else { return Err(invalid("ring", "This call is no longer ringing for them.").into()) };
        let at = report.at.clone().unwrap_or_else(|| now_iso(&deps));
        let agents = legs.iter().filter(|leg| is_agent_leg(leg)).filter_map(|leg| leg_str(leg, "to"));
        let mut next = agents.fold(d.clone(), |next, to| left_by(&next, to, &at));
        let mut taken = o(with_state(&legs[n], "connected"));
        taken.insert("at".into(), json!(at));
        taken.insert("ref".into(), json!(report.leg_ref));
        if taken.contains_key("item") {
            let refused = |error: Error| if error.as_tool().is_some_and(|e| e.code == ErrorCode::QuotaExceeded) { invalid("ring", "The Wallet does not cover this call.").into() } else { error };
            taken.extend(hold_leg(&ctx, &deps, &call, leg_str(&legs[n], "to").unwrap_or("")).await.map_err(refused)?);
        }
        let mut legs = legs_of(&next);
        legs[n] = Value::Object(taken);
        next.insert("legs".into(), Value::Array(legs));
        next.insert("conferenceAt".into(), json!(at));
        let saved = save(&ctx, db, &stored, &next, SaveOptions::default()).await?;
        return out_of(db, &saved, &ctx).await;
    }
    let taken = |leg: &Value| leg_str(leg, "kind") == Some("transfer") && leg_str(leg, "to") == report.leg.as_deref();
    let taken = if report.event == "answered" { legs_of(&d).iter().rposition(taken) } else { None };
    if let Some(n) = taken {
        let legs = legs_of(&d);
        if s(&d, "status") != Some("in-progress") || !matches!(leg_str(&legs[n], "state"), Some("ringing" | "connected")) {
            return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
        }
        let warm = legs[n].get("warm").is_some_and(truthy);
        let to_user = nn(legs[n].get("userId")).is_some();
        let user = |leg: &Value| nn(leg.get("userId")).is_some();
        let by = nn(legs[n].get("by"));
        let hands_over = |leg: &Value| by.map_or(leg_str(leg, "kind") != Some("participant"), |by| leg.get("userId") == Some(by));
        let leaves = |leg: &Value| {
            leg_str(leg, "state") == Some("connected") && !warm && ((is_agent_leg(leg) && (by.is_none() || to_user)) || (user(leg) && !to_user && hands_over(leg)))
        };
        let left_held = !to_user && on(&d, "onHold") && !legs.iter().any(|leg| user(leg) && leg_str(leg, "state") == Some("connected") && !leaves(leg));
        let changes = left_held.then(|| json!({ "kind": "hold", "on": false })).into_iter();
        let changes = changes.chain(legs.iter().filter(|leg| leaves(leg)).map(|leg| json!({ "kind": "leave", "to": leg.get("to") })));
        let controls: Vec<Value> = s(&d, "carrierRef").map(|reference| changes.map(|change| json!({ "ref": reference, "change": change })).collect()).unwrap_or_default();
        if to_user {
            return Ok(with_controls(kept(&ctx, out_of(db, &stored, &ctx).await?), &controls));
        }
        let at = report.at.clone().unwrap_or_else(|| now_iso(&deps));
        let mut next = legs.iter().filter(|leg| leaves(leg)).filter_map(|leg| leg_str(leg, "to")).fold(d.clone(), |next, to| left_by(&next, to, &at));
        if left_held {
            next.insert("onHold".into(), json!(false));
        }
        let mut legs = legs_of(&next);
        legs[n] = with_state(&legs[n], "connected");
        next.insert("legs".into(), Value::Array(legs));
        let saved = save(&ctx, db, &stored, &next, SaveOptions::default()).await?;
        return Ok(with_controls(out_of(db, &saved, &ctx).await?, &controls));
    }
    let has_ring_first = d.contains_key("ringFirst");
    let contact_side = has_ring_first && s(&d, "contactRef") == Some(reference);
    let inbound = s(&d, "direction") == Some("inbound");
    let dialled = inbound && report.dial == Some(true);
    let terminal = ["completed", "busy", "no-answer", "failed"].contains(&report.event.as_str());
    let own = report.dial != Some(true) && report.leg_ref.is_none() && s(&d, "carrierRef") == Some(reference) && terminal;
    let own_end = inbound && own;
    let room_first = d.get("roomFirst") == Some(&Value::Bool(true));
    let contact_leg = match nn(d.get("contactLeg")).and_then(Value::as_str) {
        Some(leg) => leg.to_owned(),
        None => {
            if has_ring_first {
                "participant".to_owned()
            } else if room_first || s(&d, "callType") != Some("ai") {
                "child".to_owned()
            } else {
                "self".to_owned()
            }
        }
    };
    if own && !inbound && contact_leg != "self" && report.event == "completed" && !finished(&d)
        && let Some(mine) = legs_of(&d).iter().find(|leg| !joined_later(leg) && (nn(leg.get("userId")).is_some() || is_agent_leg(leg))).and_then(|leg| leg_str(leg, "to"))
        && others_on(&d, Some(mine))
    {
        let mut next = left_by(&d, mine, &report.at.clone().unwrap_or_else(|| now_iso(&deps)));
        next.insert("ownLeft".into(), json!({ "seconds": num(report.duration_seconds.unwrap_or(0.0)), "region": report.conference_region }));
        let saved = save(&ctx, db, &stored, &next, SaveOptions::default()).await?;
        return out_of(db, &saved, &ctx).await;
    }
    let contact_end = !inbound
        && report.dial != Some(true)
        && terminal
        && match contact_leg.as_str() {
            "participant" => contact_side,
            "child" => (report.leg_ref.is_some() && report.leg.as_deref() != Some("room")) || (room_first && own && report.leg.is_none()),
            _ => own,
        };
    let unreached = !inbound
        && own
        && match contact_leg.as_str() {
            "participant" => nn(d.get("contactRef")).is_none(),
            "child" => is_null(d.get("answeredAt")),
            _ => false,
        };
    let reported = if own_end && report.event == "no-answer" {
        "completed".to_owned()
    } else if dialled && (report.event == "busy" || report.event == "failed") {
        "no-answer".to_owned()
    } else {
        report.event.clone()
    };
    let stored_instruction = nn(stored.data.get("instruction")).and_then(Value::as_object).map(|i| action_of(i).to_owned());
    if report.event == "digits" && stored.data.get("menuRevision").is_some_and(truthy) && stored_instruction.as_deref() != Some("menu") && stored_instruction.as_deref() != Some("retry") {
        return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
    }
    let made = waited == Some("call") && is_null(stored.data.get("statusDetail"));
    let now = report.at.clone().unwrap_or_else(|| now_iso(&deps));
    let sip_length = if report.duration_seconds.is_none() && sip_call(s(&d, "carrierRef")) && terminal {
        Some(if is_null(d.get("answeredAt")) { 0.0 } else { js_round((parse_ms(Some(&now)) - parse_ms(s(&d, "answeredAt"))) / 1000.0).max(0.0) })
    } else {
        None
    };
    let talked = report.duration_seconds.or(sip_length).unwrap_or_else(|| d.get("talkedSeconds").and_then(Value::as_f64).unwrap_or(0.0));
    let mut controls: Vec<Value> = Vec::new();
    let files = deps.file_put();
    let keep_audio = |audio: Option<JsonObject>| {
        let files = files.clone();
        let place = place.place.clone();
        let call_id = call.id.clone();
        async move {
            let Some(audio) = audio else { return Ok::<Option<String>, Error>(None) };
            let content = s(&audio, "contentBase64").unwrap_or("");
            let Some(files) = files.filter(|_| !content.is_empty()) else { return Ok(None) };
            let content_type = s(&audio, "contentType").unwrap_or("").to_owned();
            let bytes = node_base64(content);
            let name = format!("call-{call_id}.{}", if content_type == "audio/wav" { "wav" } else { "mp3" });
            let stored = add_owned_file(
                db,
                &place,
                files.as_ref(),
                OwnedFile { owner_kind: RECORDING_FILE, owner_id: &call_id, name: &name, content_type: &content_type, content: &bytes, created_by: CreatedBy { kind: "provider".to_owned(), id: "carrier".to_owned() } },
            )
            .await?;
            Ok(Some(stored.id))
        }
    };
    let recorded_origin = |patch: &mut JsonObject| {
        if let Some(Value::Object(native)) = d.get("nativeTranscript").filter(|v| truthy(v)) {
            let mut native = native.clone();
            match &report.recording_id {
                Some(id) => native.insert("recordingId".into(), json!(id)),
                None => native.shift_remove("recordingId"),
            };
            match report.recording.as_ref().and_then(|r| nn(r.get("endedAt"))) {
                Some(end) => native.insert("recordingEnd".into(), end.clone()),
                None => native.shift_remove("recordingEnd"),
            };
            patch.insert("nativeTranscript".into(), Value::Object(native));
        }
    };
    let ring_first = if finished(&d) { None } else { ring_first_step(&ctx, &call, &report, contact_side, &now, &mut controls) };
    let ran_ring_first = ring_first.is_some();
    let mut st = ring_first.unwrap_or_else(|| step(json!({}), none()));
    if !ran_ring_first {
        match reported.as_str() {
            "answered" if report.leg.is_none() && !reference.starts_with("sip:") && legs_of(&d).iter().any(|leg| offered_agent(&d, leg)) => {}
            "answered" => {
                if !finished(&d) {
                    let joined_by_carrier = room_first && report.leg_ref.is_some();
                    let legs: Vec<Value> = legs_of(&d)
                        .iter()
                        .map(|leg| {
                            let hit = match &report.leg {
                                None => leg_str(leg, "state") == Some("ringing") && nn(leg.get("userId")).is_none(),
                                Some(target) => leg_str(leg, "to") == Some(target.as_str()) && !matches!(leg_str(leg, "state"), Some("ended" | "no-answer")),
                            };
                            if hit { with_state(leg, "connected") } else { leg.clone() }
                        })
                        .collect();
                    let mut decided = false;
                    if s(&d, "direction") == Some("outbound") && is_null(d.get("answeredAt")) && s(&d, "callType") == Some("ai") {
                        let stopped = nn(d.get("recordingStoppedAt")).is_some();
                        let mut ask = JsonObject::new();
                        if stopped {
                            ask.insert("recordingStopped".into(), json!(true));
                        }
                        for key in ["callId", "direction", "channel", "channelAccountId", "from", "to", "contactId"] {
                            let value = match key {
                                "callId" => json!(call.id),
                                "direction" => json!("outbound"),
                                _ => d.get(key).cloned().unwrap_or(Value::Null),
                            };
                            ask.insert(key.into(), value);
                        }
                        let ai = ai_answer(&ctx, ask).await?;
                        if ai.answer == "ai"
                            && let Some(sip) = &ai.sip
                        {
                            let patch = ai_patch(&ai, &now, false);
                            let mut out = patch.clone();
                            if stopped {
                                out.insert("recording".into(), d.get("recording").cloned().unwrap_or(Value::Null));
                                out.insert("transcription".into(), d.get("transcription").cloned().unwrap_or(Value::Null));
                            }
                            let mut all = legs.clone();
                            all.extend(patch.get("legs").and_then(Value::as_array).cloned().unwrap_or_default());
                            out.insert("legs".into(), Value::Array(all));
                            let instruction = if joined_by_carrier {
                                none()
                            } else {
                                let mut i = instruction_with("bridge", json!({ "legs": [sip] }));
                                if on(&d, "nativePhoneFirst") {
                                    i.insert("record".into(), json!(!stopped && ai.recording));
                                }
                                i
                            };
                            st = Step { patch: out, instruction };
                            decided = true;
                        } else if (joined_by_carrier || on(&d, "nativePhoneFirst"))
                            && let Some(carrier_ref) = s(&d, "carrierRef")
                        {
                            if joined_by_carrier {
                                controls.push(control_hangup(carrier_ref));
                            }
                            let ended: Vec<Value> = legs.iter().map(|leg| if matches!(leg_str(leg, "state"), Some("connected" | "ringing")) { with_state(leg, "ended") } else { leg.clone() }).collect();
                            st = step(
                                json!({ "status": "failed", "statusDetail": "The AI agent could not take the call, so it was ended as the person answered.", "endedAt": now, "legs": ended }),
                                if joined_by_carrier { none() } else { hangup() },
                            );
                            decided = true;
                        }
                    }
                    if !decided {
                        let notice = s(&d, "direction") == Some("outbound") && is_null(d.get("answeredAt")) && d.get("recording").and_then(|r| r.get("noticePlayed")).is_some_and(truthy);
                        let answered_at = nn(d.get("answeredAt")).cloned().unwrap_or_else(|| json!(now));
                        st = step(json!({ "status": "in-progress", "answeredAt": answered_at, "legs": legs }), if notice { instruction_with("connect", json!({ "notice": notice_on(&d) })) } else { none() });
                    }
                }
            }
            "no-answer" => {
                if !finished(&d) {
                    st = unanswered(&deps, &ctx, db, &where_, &call, report.leg.as_deref(), &now).await?;
                }
            }
            "machine" => {
                if !finished(&d) && s(&d, "callType") == Some("ai") {
                    call_tool(&ctx, "live-ai-agents.calls.machine", json!({ "callId": call.id }), None).await?;
                }
                st = step(json!({}), instruction_of(&d));
            }
            "busy" | "failed" => {
                if !finished(&d) {
                    let detail = report.reason.clone().unwrap_or_else(|| if reported == "busy" { "The line was busy.".to_owned() } else { "The carrier could not connect the call.".to_owned() });
                    st = step(json!({ "status": reported, "statusDetail": detail, "endedAt": now }), hangup());
                }
            }
            "digits" => {
                st = digits(&deps, &ctx, &call, report.digits.as_deref().unwrap_or("")).await?;
                let option = match st.patch.get("menuOption") {
                    Some(option) if !option.is_null() => Some(option.clone()),
                    _ => {
                        if st.patch.contains_key("status") {
                            Some(json!("no-input"))
                        } else {
                            None
                        }
                    }
                };
                if let Some(option) = option
                    && let Some(ivr) = nn(d.get("ivrId"))
                {
                    let data = o(json!({
                        "callId": call.id,
                        "contactId": d.get("contactId").cloned().unwrap_or(Value::Null),
                        "channelAccountId": d.get("channelAccountId").cloned().unwrap_or(Value::Null),
                        "ivrId": ivr,
                        "menuRevision": nn(d.get("menuRevision")).cloned().unwrap_or(json!(0)),
                        "option": option,
                    }));
                    let mut business = BusinessEventInput::new("calls.menu-option", data);
                    business.record_kind = Some(CALL.to_owned());
                    business.record_id = Some(call.id.clone());
                    ctx.activity.event(business);
                }
            }
            "speech" => {
                let words = trim(report.words.as_deref().unwrap_or("")).to_owned();
                if words.is_empty() || (crate::calls::agent_writes(&d) && d.contains_key("liveTranscript")) {
                    return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
                }
                let leg = report.leg.as_deref();
                let user = leg.is_some_and(|l| l.starts_with("user:"));
                let business = user || leg == Some(BUSINESS_SIDE);
                let legs = legs_of(&d);
                let connected: Vec<&Value> = legs.iter().filter(|l| nn(l.get("userId")).is_some() && leg_str(l, "state") == Some("connected")).collect();
                let ours: Value = if leg != Some(BUSINESS_SIDE) || connected.len() > 1 {
                    Value::Null
                } else if connected.len() == 1 {
                    connected[0].get("userId").cloned().unwrap_or(Value::Null)
                } else {
                    nn(d.get("answeredBy")).cloned().unwrap_or_else(|| d.get("userId").cloned().unwrap_or(Value::Null))
                };
                let status = s(&d, "status").unwrap_or("");
                let answered_at = nn(d.get("answeredAt")).filter(|_| !on(&d, "voicemailWords") || status != "voicemail");
                let said = answered_at.is_some() || status == "forwarded" || (status == "voicemail" && !business);
                let recording_state = nested_str(&d, "recording", "state");
                let transcription_state = nested_str(&d, "transcription", "state");
                let keep = said
                    && (recording_state == Some("recording")
                        || transcription_state == Some("pending")
                        || (!is_null(d.get("endedAt")) && transcription_state == Some("ready") && is_null(d.get("recordingStoppedAt"))));
                let at_second = match &report.at {
                    None => talked,
                    Some(at) => js_round((parse_ms(Some(at)) - parse_ms(answered_at.and_then(Value::as_str).or(s(&d, "startedAt")))) / 1000.0).max(0.0),
                };
                let added = legs.iter().any(|l| leg_str(l, "kind") == Some("participant") && !l.as_object().is_some_and(|m| m.contains_key("seconds")) && !matches!(leg_str(l, "state"), Some("no-answer" | "ended")));
                let shared = added && if inbound { leg == Some(BUSINESS_SIDE) } else { leg.is_none() };
                let segment = if shared {
                    json!({ "speaker": "other", "userId": null, "text": words, "atSecond": num(at_second) })
                } else {
                    let speaker = if business { if user || !ours.is_null() { "user" } else { "other" } } else { "contact" };
                    let user_id = if user { json!(slice(leg.unwrap_or(""), 5, None)) } else { ours.clone() };
                    json!({ "speaker": speaker, "userId": user_id, "text": words, "atSecond": num(at_second) })
                };
                let mut segments = d.get("segments").and_then(Value::as_array).cloned().unwrap_or_default();
                if keep {
                    segments.push(segment);
                }
                let mut patch = o(json!({ "segments": segments, "talkedSeconds": num(talked) }));
                if keep && !is_null(d.get("endedAt")) {
                    let mut with_segments = d.clone();
                    with_segments.insert("segments".into(), patch.get("segments").cloned().unwrap_or(Value::Null));
                    for (k, v) in transcript_at_end(&with_segments) {
                        patch.insert(k, v);
                    }
                }
                st = Step { patch, instruction: instruction_of(&d) };
            }
            "recording-failed" => {
                let state = nested_str(&d, "recording", "state").unwrap_or("");
                let lost = report.voicemail_recording == Some(true) && s(&d, "status") == Some("voicemail") && is_null(d.get("voicemail")) && state != "expired";
                if !lost && (on(&d, "recordingFileId") || on(&d, "recordingFailed") || state == "expired" || state == "not-consented" || (state == "off" && report.voicemail_recording != Some(true))) {
                    return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
                }
                let mut patch = o(json!({ "recordingFailed": true }));
                if lost {
                    patch.insert("voicemail".into(), json!({ "seconds": 0, "words": "" }));
                }
                st = Step { patch, instruction: none() };
            }
            "recording-started" | "recording-not-started" => {
                if nested_str(&d, "recording", "state") != Some("recording") || on(&d, "recordingFileId") || d.get("recordingFailed") == Some(&Value::Bool(false)) {
                    return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
                }
                st = Step { patch: o(json!({ "recordingFailed": report.event == "recording-not-started" })), instruction: none() };
            }
            "recording-not-stopped" => {
                if nested_str(&d, "recording", "state") != Some("stopped") || !is_null(d.get("endedAt")) {
                    return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
                }
                let mut recording = d.get("recording").cloned().unwrap_or(json!({}));
                recording["state"] = json!("recording");
                st = Step { patch: o(json!({ "recording": recording, "recordingStoppedAt": null })), instruction: none() };
            }
            "recording-transcript" => {
                let origin = d.get("nativeTranscript").and_then(Value::as_object);
                let origin_id = origin.and_then(|o| o.get("recordingId")).filter(|v| truthy(v));
                let state = nested_str(&d, "recording", "state");
                let transcription_state = nested_str(&d, "transcription", "state");
                if origin_id.is_none()
                    || origin_id.and_then(Value::as_str) != report.recording_id.as_deref()
                    || !on(&d, "recordingFileId")
                    || by_ai_agent(&d)
                    || state == Some("expired")
                    || state == Some("not-consented")
                    || (transcription_state != Some("pending") && transcription_state != Some("stopped"))
                {
                    return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
                }
                let stopped_at = origin.and_then(|o| o.get("stoppedAt")).filter(|v| truthy(v)).and_then(Value::as_str);
                let recording_end = origin.and_then(|o| o.get("recordingEnd")).filter(|v| truthy(v)).and_then(Value::as_str);
                if let Some(stopped_at) = stopped_at
                    && recording_end.is_none_or(|end| end > stopped_at)
                {
                    return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
                }
                let words = report.words.clone().unwrap_or_default();
                let summary = summary_of(&words);
                let voicemail = d.get("voicemail").filter(|v| truthy(v)).and_then(Value::as_object).cloned();
                let patch = if !trim(&words).is_empty() {
                    let mut patch = o(json!({
                        "segments": [{ "speaker": if voicemail.is_some() { "contact" } else { "other" }, "userId": null, "atSecond": 0, "text": words }],
                        "transcription": { "state": "ready", "reason": d.get("transcription").and_then(|t| t.get("reason")).cloned().unwrap_or(Value::Null) },
                        "summary": summary,
                    }));
                    if let Some(mut voicemail) = voicemail {
                        voicemail.insert("words".into(), json!(words));
                        patch.insert("voicemail".into(), Value::Object(voicemail));
                    }
                    patch
                } else {
                    o(json!({ "transcription": { "state": "skipped", "reason": "The carrier found no speech in the recording." } }))
                };
                st = Step { patch, instruction: instruction_of(&d) };
            }
            "recording" => {
                let state = nested_str(&d, "recording", "state");
                if state == Some("expired") || state == Some("not-consented") {
                    return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
                }
                if on(&d, "voicemail") && on(&d, "recordingFileId") {
                    return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
                }
                let audio = report.recording.clone();
                let audio_seconds = audio.as_ref().and_then(|a| a.get("seconds")).and_then(Value::as_f64);
                let file = keep_audio(audio.clone()).await?;
                let mut patch = o(json!({ "talkedSeconds": num(talked.max(audio_seconds.unwrap_or(0.0))) }));
                if let (Some(file), Some(_)) = (&file, &audio) {
                    patch.insert("recordingFileId".into(), json!(file));
                    patch.insert("recordingFileSeconds".into(), audio_seconds.map_or(Value::Null, num));
                    pay_recording(&ctx, &call.id, &d, file, audio_seconds.unwrap_or(0.0))?;
                    recorded_origin(&mut patch);
                    if on(&d, "recordingFailed") {
                        patch.insert("recordingFailed".into(), json!(false));
                    }
                }
                st = Step { patch, instruction: none() };
                if let Some(file) = &file
                    && crate::calls::agent_writes(&d)
                {
                    let told = call_tool(&ctx, "live-ai-agents.calls.recorded", json!({ "callId": call.id, "fileId": file, "seconds": num(audio_seconds.unwrap_or(0.0)) }), None).await?;
                    if let CallResult::Err(error) = told
                        && error.code == ErrorCode::Internal
                    {
                        return Err(error.into());
                    }
                }
            }
            "voicemail" => {
                if nested_str(&d, "recording", "state") == Some("expired") {
                    return Ok(kept(&ctx, out_of(db, &stored, &ctx).await?));
                }
                let seconds = report.recording.as_ref().and_then(|r| r.get("seconds")).and_then(Value::as_f64).or(report.duration_seconds).unwrap_or(0.0);
                let words = report.words.clone().unwrap_or_default();
                let mut segments = d.get("segments").and_then(Value::as_array).cloned().unwrap_or_default();
                if nested_str(&d, "transcription", "state") == Some("pending") && !words.is_empty() {
                    segments.push(json!({ "speaker": "contact", "userId": null, "text": words, "atSecond": 0 }));
                }
                let file = keep_audio(report.recording.clone()).await?;
                let mut patch = o(json!({ "status": "voicemail", "voicemail": { "seconds": num(seconds), "words": words }, "segments": segments, "endedAt": now, "durationSeconds": num(seconds) }));
                if !is_null(d.get("endedAt")) {
                    let mut with_words = d.clone();
                    for key in ["voicemail", "segments"] {
                        with_words.insert(key.into(), patch.get(key).cloned().unwrap_or(Value::Null));
                    }
                    for (k, v) in transcript_at_end(&with_words) {
                        patch.insert(k, v);
                    }
                }
                if let Some(file) = &file {
                    patch.insert("recordingFileId".into(), json!(file));
                    patch.insert("recordingFileSeconds".into(), num(seconds));
                    pay_recording(&ctx, &call.id, &d, file, seconds)?;
                    recorded_origin(&mut patch);
                    if on(&d, "recordingFailed") {
                        patch.insert("recordingFailed".into(), json!(false));
                    }
                }
                st = Step { patch, instruction: none() };
                let users = voicemail_users(db, &where_, &d).await?;
                let mut left = d.clone();
                left.extend(st.patch.clone());
                let written_later = nested_str(&left, "transcription", "state") == Some("pending") && !crate::calls::heard_words(&left);
                let mut data = o(json!({ "callId": call.id, "seconds": num(seconds), "writtenLater": written_later, "contactId": d.get("contactId").cloned().unwrap_or(Value::Null) }));
                data.insert(
                    "notify".into(),
                    json!({ "userIds": users, "module": "phone", "kind": "message.new", "title": "New voicemail", "body": format!("{} seconds", madops_base::shared::js::number_string(seconds)), "recordId": call.id, "recordKind": CALL }),
                );
                event(&ctx, "phone.voicemail.left", Value::Object(data), Some(&call.id));
            }
            "completed" => {
                if dialled {
                    st = step(json!({}), hangup());
                } else if !finished(&d) {
                    let length = if room_first && report.leg.as_deref() == Some("room") {
                        if is_null(d.get("answeredAt")) { 0.0 } else { js_round((parse_ms(Some(&now)) - parse_ms(s(&d, "answeredAt"))) / 1000.0).max(0.0) }
                    } else {
                        talked
                    };
                    let patch = end_patch(&d, &now, length);
                    let status = patch.get("status").and_then(Value::as_str).or(s(&d, "status")).unwrap_or("").to_owned();
                    st = Step { patch, instruction: hangup() };
                    ended_event(&ctx, &call.id, &d, &status, length);
                }
            }
            _ => {}
        }
    }
    if room_first && report.leg_ref.is_some() && nn(d.get("personRef")).is_none() && !finished(&d) {
        st.patch.insert("personRef".into(), json!(report.leg_ref));
    }
    if dialled && rank(st.patch.get("status").and_then(Value::as_str).unwrap_or("")).unwrap_or(0) >= 4 {
        st.patch.insert("status".into(), d.get("status").cloned().unwrap_or(Value::Null));
    }
    if live_ask(&merged(&d, &st.patch), &st.instruction) {
        st.patch.insert("liveTranscript".into(), json!(now));
        st.instruction.insert("transcribe".into(), json!(true));
    }
    let mut asked = merged(&d, &st.patch);
    let instruction = for_call(&asked, st.instruction);
    asked.insert("instruction".into(), Value::Object(instruction));
    let mut next = pay_transcript(&ctx, &call.id, &d, asked).await?;
    if next.get("minutesSettled") != Some(&Value::Bool(true)) && (own_end || contact_end || unreached) {
        if inbound {
            settle_in(&ctx, &call.id, &next, talked)?;
        } else {
            settle_out(&ctx, &call.id, &next, if contact_end { report.duration_seconds.unwrap_or(0.0) } else { 0.0 }, report.conference_region.as_deref())?;
        }
        next.insert("minutesSettled".into(), json!(true));
    }
    if (own || (contact_end && next.contains_key("ownLeft"))) && next.get("ownEndSettled") != Some(&Value::Bool(true)) {
        let leg_apart = leg_apart_of(&deps, &next);
        settle_own_end(
            &ctx,
            &call.id,
            &mut next,
            &OwnEnd {
                seconds: if inbound { talked } else { report.duration_seconds.unwrap_or(0.0) },
                completed: report.event == "completed" || (inbound && report.event == "no-answer"),
                at: &now,
                contact_leg: &contact_leg,
                leg_apart,
                conference_region: report.conference_region.as_deref(),
            },
        )?;
    }
    if room_first && is_null(d.get("endedAt")) && !is_null(next.get("endedAt")) && is_null(next.get("answeredAt")) {
        let reason = match nn(next.get("statusDetail")).and_then(Value::as_str) {
            Some(detail) => detail.to_owned(),
            None => {
                let status = next.get("status").map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| madops_base::shared::js::stringify(v))).unwrap_or_else(|| "undefined".to_owned());
                if status == "missed" { "Nobody answered.".to_owned() } else { format!("The call ended {status}.") }
            }
        };
        call_tool(&ctx, "live-ai-agents.calls.unanswered", json!({ "callId": call.id, "reason": slice(&reason, 0, Some(500)) }), None).await?;
    }
    if has_ring_first && is_null(d.get("endedAt")) && !is_null(next.get("endedAt")) {
        let other = if contact_side { s(&d, "carrierRef") } else { nn(d.get("contactRef")).and_then(Value::as_str) };
        if let Some(other) = other {
            controls.push(control_hangup(other));
        }
    }
    if own && !inbound && contact_leg == "child" && !finished(&d) && nn(d.get("conferenceAt")).is_some() {
        controls.push(control_hangup(reference));
    }
    let rings_on = s(&d, "status") == Some("forwarded") && s(&next, "status") == Some("ringing") && !on(&next, "answeredAt") && !on(&next, "endedAt");
    if !rings_on && rank(s(&next, "status").unwrap_or("")).unwrap_or(0) < rank(s(&d, "status").unwrap_or("")).unwrap_or(0) {
        next.insert("status".into(), d.get("status").cloned().unwrap_or(Value::Null));
    }
    if same(&Value::Object(next.clone()), &Value::Object(stored.data.clone())) {
        let out = out_of(db, &stored, &ctx).await?;
        return Ok(kept(&ctx, with_controls(out, &controls)));
    }
    let transcription_state = |x: &JsonObject| x.get("transcription").and_then(|t| t.get("state")).cloned();
    if !is_null(next.get("endedAt"))
        || next.get("status") != stored.data.get("status")
        || next.get("answeredAt") != stored.data.get("answeredAt")
        || next.get("recordingFailed") != stored.data.get("recordingFailed")
        || transcription_state(&next) != transcription_state(&stored.data)
    {
        let conversation = call_in_conversation(&ctx, &call.id, &next).await?;
        next.insert("conversationId".into(), json!(conversation));
    }
    let saved = save(&ctx, db, &stored, &next, SaveOptions { made, ..SaveOptions::default() }).await?;
    let out = out_of(db, &saved, &ctx).await?;
    Ok(with_controls(out, &controls))
}

async fn reviewed(db: &Db, where_: &Where, kind: &str, carrier_id: &str) -> Result<Option<Obj>, Error> {
    let own = match kind {
        "regulatory-bundle" => Some("bundle"),
        "a2p-brand" => Some("brand"),
        "a2p-campaign" => Some("campaign"),
        "port" => Some("port"),
        "caller-id" => Some("verified-number"),
        _ => None,
    };
    if let Some(own) = own {
        let found = list_where(db, where_, own, "ref", carrier_id).await?.into_iter().last();
        return match found {
            Some(found) => load(db, where_, own, &found.id, LoadOptions { lock: true, trash: false }).await,
            None => Ok(None),
        };
    }
    for number in list(db, where_, NUMBER, false).await? {
        let d = &number.data;
        let matches = (kind == "toll-free" && nested_str(d, "tollFree", "ref") == Some(carrier_id))
            || (kind == "display-name" && nested_str(d, "displayName", "ref") == Some(carrier_id))
            || (kind == "emergency-address" && s(d, "carrierRef") == Some(carrier_id));
        if matches {
            return load(db, where_, NUMBER, &number.id, LoadOptions { lock: true, trash: false }).await;
        }
    }
    Ok(None)
}

async fn ported_out(ctx: &Ctx, db: &Db, where_: &Where, input: &Value) -> Result<Value, Error> {
    let kind = input.get("kind").cloned().unwrap_or(Value::Null);
    let by_ref = match input.get("numberRef").and_then(Value::as_str) {
        None => None,
        Some(reference) => list_where(db, where_, NUMBER, "carrierRef", reference).await?.into_iter().last(),
    };
    let found = match by_ref {
        Some(found) => Some(found),
        None => match input.get("number").and_then(Value::as_str) {
            None => None,
            Some(number) => by_key(db, where_, NUMBER, number, false).await?,
        },
    };
    let number = match found {
        Some(found) => load(db, where_, NUMBER, &found.id, LoadOptions { lock: true, trash: false }).await?,
        None => None,
    };
    let Some(number) = number else { return Err(not_found().into()) };
    let outcome = input.get("outcome").and_then(Value::as_str).unwrap_or("");
    let answer = json!({ "kind": kind, "id": number.id, "status": outcome, "rejectionReason": null, "rejectedField": null });
    if outcome != "approved" || s(&number.data, "status") == Some("closed") {
        event(ctx, "phone.review.kept", json!({ "kind": kind, "id": number.id }), None);
        return Ok(answer);
    }
    let mut data = number.data.clone();
    data.insert("status".into(), json!("closed"));
    data.insert("default".into(), json!(false));
    let closed = save(ctx, db, &number, &data, SaveOptions::default()).await?;
    number_service(db, &number.id, false).await?;
    close_channel(ctx, &closed).await?;
    event(
        ctx,
        "phone.number.ported-out",
        json!({ "numberId": number.id, "number": number.data.get("number").cloned().unwrap_or(Value::Null), "fix": "The number now belongs to another carrier. Buy or port in a new number for its calls and texts." }),
        Some(&number.id),
    );
    Ok(answer)
}

pub fn attention(key: String, kind: &str, title: &str, detail: String, id: &str, label: &str, url: String) -> Value {
    json!({
        "key": key,
        "kind": kind,
        "title": title,
        "detail": detail,
        "about": { "kind": "campaign", "id": id },
        "fix": { "label": label, "tool": null, "input": null, "url": url },
        "deadline": null,
        "right": { "module": "phone", "action": "manage-settings" },
    })
}

async fn review_report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let place = here(&ctx)?;
    let (db, where_) = (place.db, place.where_.clone());
    let kind = input.get("kind").and_then(Value::as_str).unwrap_or("").to_owned();
    let outcome_in = input.get("outcome").and_then(Value::as_str).unwrap_or("").to_owned();
    let reason = input.get("reason").and_then(Value::as_str).map(str::to_owned);
    let field = input.get("field").and_then(Value::as_str).map(str::to_owned);
    let brand_in = input.get("brand").filter(|b| b.is_object()).cloned();
    if outcome_in == "pending" && !matches!(kind.as_str(), "a2p-brand" | "emergency-address") {
        return Err(invalid("outcome", "Only an A2P brand or an emergency address is reported while it is still with the carriers.").into());
    }
    if outcome_in == "rejected" && reason.is_none() && brand_in.is_none() {
        return Err(invalid("reason", "A rejection needs the carrier's reason.").into());
    }
    if (outcome_in == "suspended" || outcome_in == "expired") && kind != "a2p-campaign" {
        return Err(invalid("outcome", "Only an A2P campaign is suspended or expires.").into());
    }
    if kind == "port" && input.get("direction").and_then(Value::as_str) == Some("out") {
        return ported_out(&ctx, db, &where_, &input).await;
    }
    let carrier_id = input.get("carrierId").and_then(Value::as_str).unwrap_or("");
    let Some(obj) = reviewed(db, &where_, &kind, carrier_id).await? else { return Err(not_found().into()) };
    let approved = outcome_in == "approved";
    let review = o(json!({
        "rejectionReason": if approved { Value::Null } else { json!(reason) },
        "rejectedField": if approved { Value::Null } else { json!(field) },
    }));
    let mut next = obj.data.clone();
    if obj.kind == NUMBER {
        let d = &obj.data;
        if kind == "toll-free"
            && let Some(Value::Object(toll_free)) = d.get("tollFree").filter(|v| truthy(v))
        {
            let mut t = toll_free.clone();
            t.insert("status".into(), json!(if approved { "verified" } else { "rejected" }));
            for (k, v) in &review {
                t.insert(k.clone(), v.clone());
            }
            next = d.clone();
            next.insert("tollFree".into(), Value::Object(t));
        }
        if kind == "display-name"
            && let Some(Value::Object(display)) = d.get("displayName").filter(|v| truthy(v))
        {
            let mut t = display.clone();
            t.insert("status".into(), json!(if approved { "approved" } else { "rejected" }));
            next = d.clone();
            next.insert("displayName".into(), Value::Object(t));
        }
        if kind == "emergency-address"
            && let Some(Value::Object(address)) = d.get("emergencyAddress").filter(|v| truthy(v))
            && !(outcome_in == "rejected" && address.get("status").and_then(Value::as_str) == Some("rejected"))
        {
            let mut t = address.clone();
            t.insert("status".into(), json!(outcome_in));
            t.insert("rejectionReason".into(), review.get("rejectionReason").cloned().unwrap_or(Value::Null));
            next = d.clone();
            next.insert("emergencyAddress".into(), Value::Object(t));
        }
    } else if kind == "caller-id" {
        let d = &obj.data;
        next = d.clone();
        if s(d, "status") == Some("pending") {
            next.insert("status".into(), json!(if approved { "verified" } else { "failed" }));
            next.insert("reason".into(), if approved { Value::Null } else { json!(reason) });
            if let Some(Value::String(id)) = next.remove("codeId") {
                secrets::delete(db, &id).await?;
            }
        }
    } else if kind == "a2p-brand" {
        let facts_value = brand_in.clone().unwrap_or_else(|| json!({ "status": if approved { "approved" } else if outcome_in == "rejected" { "failed" } else { "pending" } }));
        let facts: BrandFacts = serde_json::from_value(facts_value).map_err(|e| Error::other(e.to_string()))?;
        let mut brand = apply_facts(&obj.data, &facts, &now_iso(&deps), confirms_by(&deps), reason.as_deref(), field.as_deref());
        if let Some(hold) = nn(brand.get("feeHold")).cloned() {
            let reached = match &brand_in {
                None => outcome_in != "pending",
                Some(_) => reached_registry(&facts),
            };
            let given = brand_in.as_ref().and_then(|b| b.get("status")).and_then(Value::as_str);
            let ended = matches!(given, Some("failed" | "deleted" | "deletion-pending"));
            let never = input.get("notFiled") == Some(&Value::Bool(true)) || (!reached && ended);
            if reached || never {
                let owed = reached && !never;
                let reservation = nn(hold.get("reservationId")).cloned();
                if owed || reservation.is_some() {
                    let mut usage = o(json!({ "item": hold.get("item").cloned().unwrap_or(Value::Null), "quantity": if owed { 1 } else { 0 } }));
                    if let Some(reservation) = reservation {
                        usage.insert("reservationId".into(), reservation);
                    }
                    charge(&ctx, hold.get("key").and_then(Value::as_str).unwrap_or(""), usage, None)?;
                }
                brand.insert("feeHold".into(), Value::Null);
                brand.insert("feeCharged".into(), json!(owed));
            }
        }
        if let Some(Value::Object(open)) = nn(brand.get("request")).cloned()
            && s(&open, "status") == Some("with-support")
        {
            let open_kind = s(&open, "kind").unwrap_or("");
            let vetting = nested_str(&brand, "vetting", "status");
            let done = (open_kind == "vet" && matches!(vetting, Some("vetted" | "failed")))
                || (open_kind == "appeal" && nested_str(&brand, "appeal", "status") == Some("accepted"))
                || (open_kind == "delete" && s(&brand, "status") == Some("deleted"));
            let declined = open_kind == "delete" && facts.status == "deletion-failed";
            if done || declined {
                let mut request = open.clone();
                request.insert("status".into(), json!(if done { "done" } else { "declined" }));
                request.insert("reason".into(), if declined { json!("The carrier could not delete the brand.") } else { Value::Null });
                request.insert("decidedAt".into(), json!(now_iso(&deps)));
                brand.insert("request".into(), Value::Object(request));
                close_duty(db, BRAND_REQUEST_DECIDE, &obj.id).await?;
            }
        }
        next = brand;
    } else if kind == "a2p-campaign" {
        let limits = if approved {
            input.get("limits").cloned().unwrap_or_else(|| json!([]))
        } else if outcome_in == "rejected" {
            json!([])
        } else {
            nn(next.get("limits")).cloned().unwrap_or_else(|| json!([]))
        };
        for (k, v) in &review {
            next.insert(k.clone(), v.clone());
        }
        for (k, v) in stored_status(&outcome_in) {
            next.insert(k, v);
        }
        next.insert("problems".into(), if approved { json!([]) } else { input.get("problems").cloned().unwrap_or_else(|| json!([])) });
        next.insert("limits".into(), limits);
        let was = campaign_status(&obj.data);
        if approved && was != "approved" && was != "suspended" {
            let now = ctx.now() as f64;
            let decided = match input.get("decidedAt").and_then(Value::as_str) {
                None => now,
                Some(at) => now.min(parse_ms(Some(at)).max(parse_ms(Some(&obj.created_at)))),
            };
            if decided.is_nan() {
                return Err(Error::other("Invalid time value"));
            }
            next.insert("approvedAt".into(), json!(iso_ms(decided as i64)));
        }
        if let Some(hold) = obj.data.get("vettingHold").filter(|v| truthy(v)) {
            let vetted = input.get("vetted").and_then(Value::as_bool).unwrap_or(input.get("notFiled") != Some(&Value::Bool(true)));
            let filing = hold.get("filing").and_then(Value::as_i64).unwrap_or(0);
            charge(
                &ctx,
                &filing_key(&obj.id, filing),
                o(json!({ "item": "a2p.campaign", "quantity": if vetted { 1 } else { 0 }, "reservationId": hold.get("reservationId").cloned().unwrap_or(Value::Null) })),
                None,
            )?;
            next.insert("vettingHold".into(), Value::Null);
        }
    } else {
        for (k, v) in &review {
            next.insert(k.clone(), v.clone());
        }
        next.insert("status".into(), json!(if approved { if kind == "port" { "completed" } else { "approved" } } else { "rejected" }));
        if kind == "port" && approved && s(&obj.data, "status") != Some("completed") {
            let numbers: Vec<String> = obj.data.get("numbers").and_then(Value::as_array).map(|l| l.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            let mut refs = PortedRefs::new();
            for p in input.get("notPorted").and_then(Value::as_array).into_iter().flatten() {
                let number = p.get("number").and_then(Value::as_str).unwrap_or("").to_owned();
                let reason = p.get("reason").and_then(Value::as_str).unwrap_or("").to_owned();
                refs.insert(number, Done::Not(NotDone { reason, unknown: None, retryable: None, credentials_refused: None, moved: None }));
            }
            for p in input.get("ported").and_then(Value::as_array).into_iter().flatten() {
                let number = p.get("number").and_then(Value::as_str).unwrap_or("").to_owned();
                let reference = p.get("ref").and_then(Value::as_str).unwrap_or("").to_owned();
                refs.insert(number, Done::Ok(CarrierRef { reference }));
            }
            next = complete_port(&ctx, &where_, &numbers, &merged(&obj.data, &review), &deps, &refs).await?;
        }
    }
    let brand_status = if kind == "a2p-brand" { Some(next.get("status").map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| madops_base::shared::js::stringify(v))).unwrap_or_else(|| "undefined".to_owned())) } else { None };
    let outcome = if obj.kind == "port" && s(&next, "status") == Some("rejected") {
        "rejected".to_owned()
    } else {
        match brand_status.as_deref() {
            None => outcome_in.clone(),
            Some("approved") => "approved".to_owned(),
            Some("rejected" | "suspended") => "rejected".to_owned(),
            Some(_) => "pending".to_owned(),
        }
    };
    if kind == "a2p-campaign" && outcome == "expired" && campaign_status(&obj.data) != "expired" {
        unlink_numbers(&ctx, db, &where_, &obj.id).await?;
    }
    let suspended = format!("a2p-campaign-suspended:campaign:{}", obj.id);
    let said = reason.as_deref().map(|r| split_details(r).plain);
    let page = fix_page(where_.sub_account_id.as_deref(), "settings/phone-registration");
    let mut notice = JsonObject::new();
    if kind == "a2p-campaign" {
        if outcome == "expired" {
            notice.insert("attentionResolved".into(), json!(suspended));
            notice.insert(
                "attention".into(),
                attention(
                    format!("a2p-campaign-ended:campaign:{}", obj.id),
                    "a2p-campaign-ended",
                    "The carriers ended your US texting registration",
                    format!("Texts from its numbers to US numbers stop until you register again{}", said.as_ref().map_or(String::new(), |p| format!(": {p}"))),
                    &obj.id,
                    "Register again",
                    page.clone(),
                ),
            );
        } else if outcome == "suspended" {
            notice.insert(
                "attention".into(),
                attention(
                    suspended.clone(),
                    "a2p-campaign-suspended",
                    "The carriers suspended your US texting registration",
                    format!("Texts from its numbers to US numbers stop until the carriers lift the suspension{}", said.as_ref().map_or(String::new(), |p| format!(": {p}"))),
                    &obj.id,
                    "Open texting registration",
                    page.clone(),
                ),
            );
        } else if outcome == "approved" {
            notice.insert("attentionResolved".into(), json!(suspended));
        }
    }
    let result = if outcome == outcome_in && brand_status.is_none() {
        review.clone()
    } else {
        o(json!({ "rejectionReason": nn(next.get("rejectionReason")).cloned().unwrap_or(Value::Null), "rejectedField": nn(next.get("rejectedField")).cloned().unwrap_or(Value::Null) }))
    };
    let feedback = next.get("feedback").and_then(Value::as_array).cloned().unwrap_or_default();
    let fix: Value = match outcome.as_str() {
        "suspended" => json!("Read the carriers' reason: its numbers text again once they lift the suspension."),
        "expired" => json!("Register a new campaign for its numbers."),
        "rejected" => match brand_status.as_deref() {
            Some("suspended") => json!("Contact support: only the carrier can lift a suspension."),
            Some(_) => feedback.first().and_then(|f| nn(f.get("message"))).cloned().unwrap_or_else(|| json!("Correct the brand and resubmit it.")),
            None => json!(format!("Correct {} and submit it again.", nn(result.get("rejectedField")).and_then(Value::as_str).unwrap_or("the submission"))),
        },
        _ => Value::Null,
    };
    let unchanged = same(&Value::Object(next.clone()), &Value::Object(obj.data.clone()));
    if unchanged {
        event(&ctx, "phone.review.kept", json!({ "kind": kind, "id": obj.id }), None);
    } else {
        save(&ctx, db, &obj, &next, SaveOptions::default()).await?;
        let told = decision_notice(db, &where_, &kind, &obj.id, &obj.data, &next).await?;
        let mut data = o(json!({
            "kind": kind,
            "id": obj.id,
            "reason": result.get("rejectionReason").cloned().unwrap_or(Value::Null),
            "field": result.get("rejectedField").cloned().unwrap_or(Value::Null),
            "fix": fix,
        }));
        if brand_status.as_deref() == Some("approved") {
            let campaigns: Vec<String> = list(db, &where_, "campaign", false).await?.into_iter().filter(|c| c.str("brandId") == Some(obj.id.as_str())).map(|c| c.id).collect();
            let numbers = list(db, &where_, NUMBER, false).await?;
            let keys: Vec<String> = numbers.iter().filter(|n| n.str("campaignId").is_some_and(|c| campaigns.iter().any(|id| id == c))).map(|n| format!("brand-cannot-text:phone-number:{}", n.id)).collect();
            if !keys.is_empty() {
                data.insert("attentionResolved".into(), json!(keys));
            }
        }
        if kind == "toll-free" && outcome == "approved" {
            data.insert("attentionResolved".into(), json!(format!("toll-free-unverified:phone-number:{}", obj.id)));
        }
        for (k, v) in notice {
            data.insert(k, v);
        }
        for (k, v) in told {
            data.insert(k, v);
        }
        let type_ = if outcome == "pending" { "phone.review.changed".to_owned() } else { format!("phone.review.{outcome}") };
        event(&ctx, &type_, Value::Object(data), Some(&obj.id));
    }
    if obj.kind == NUMBER && (lacks_emergency_address(&obj.data) || lacks_emergency_address(&next)) {
        emergency_attention(&ctx, db, &where_).await?;
    }
    let mut out = o(json!({ "kind": kind, "id": obj.id, "status": outcome }));
    for (k, v) in result {
        out.insert(k, v);
    }
    Ok(Value::Object(out))
}

async fn ported_now(deps: &Deps, ctx: &Ctx, data: JsonObject) -> Result<JsonObject, Error> {
    if s(&data, "kind") != Some("port") || s(&data, "outcome") != Some("approved") || s(&data, "direction") == Some("out") || data.get("ported").is_some_and(Value::is_array) {
        return Ok(data);
    }
    let Some(carrier_id) = s(&data, "carrierId").map(str::to_owned) else { return Ok(data) };
    let place = here(ctx)?;
    let (db, where_) = (place.db, place.where_.clone());
    let port = list_where(db, &where_, "port", "ref", &carrier_id).await?.into_iter().last();
    let numbers: Vec<String> = port.as_ref().and_then(|p| p.data.get("numbers")).and_then(Value::as_array).map(|l| l.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let account = carrier_account_of(db, &where_, deps).await?;
    let (Some(port), Some(account)) = (port, account) else { return Ok(data) };
    if s(&port.data, "status") == Some("completed") || numbers.is_empty() {
        return Ok(data);
    }
    let apart = deps.clone();
    let refs: PortedRefs = outside_carrier(ctx, move || async move { take_ported(&apart, &account, &numbers).await }).await?;
    let mut out = data.clone();
    let mut ported = Vec::new();
    let mut not_ported = Vec::new();
    for (number, r) in refs {
        match r {
            Done::Ok(CarrierRef { reference }) => ported.push(json!({ "number": number, "ref": reference })),
            Done::Not(not) => not_ported.push(json!({ "number": number, "reason": not.reason })),
        }
    }
    out.insert("ported".into(), Value::Array(ported));
    out.insert("notPorted".into(), Value::Array(not_ported));
    Ok(out)
}

fn received(event_id: &str, type_: &str, applied: bool, call_id: Value, review: Value, instructions: Value) -> JsonObject {
    o(json!({ "eventId": event_id, "type": type_, "applied": applied, "callId": call_id, "review": review, "instructions": instructions }))
}

async fn receive(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let provider = input.get("provider").and_then(Value::as_str).unwrap_or("").to_owned();
    let carrier_event = parse(input.get("payload").and_then(Value::as_str).unwrap_or(""));
    match carrier_event {
        Some(e) if e.type_ == "call" => Box::pin(receive_call(ctx, provider, e)).await,
        other => Box::pin(receive_notice(ctx, deps, provider, other)).await,
    }
}

async fn recording_held(deps: &Deps, db: &Db, place: &madops_base::record::Place, call_id: &str, sum: &str) -> Result<bool, Error> {
    let Some(files) = deps.files() else { return Ok(false) };
    let rows = db
        .query(
            "SELECT storage_key, deleted_at IS NOT NULL AS gone FROM owned_files WHERE account_id = $1 AND sub_account_id = $2 AND owner_kind = $3 AND owner_id = $4::text::uuid",
            madops_base::params![place.account_id.as_str(), place.sub_account_id.as_str(), RECORDING_FILE, call_id],
        )
        .await?;
    let at = FilePlace { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() };
    for row in rows {
        if row.bool("gone") == Some(true) || files.get(&at, &row.string("storage_key")).await?.is_some_and(|content| hex(&sha256(&content)) == sum) {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn receive_notice(ctx: Ctx, deps: Deps, provider: String, carrier_event: Option<CarrierEvent>) -> Result<Value, Error> {
    let place = here(&ctx)?;
    let (db, where_) = (place.db, place.where_);
    if let Some(e) = &carrier_event
        && e.type_ == "credentials-refused"
    {
        let number_id = e.data.get("numberId").and_then(Value::as_str).filter(|id| schemas::id().parse(&json!(id)).is_ok());
        let Some(number_id) = number_id.filter(|_| provider == "telnyx") else { return Err(not_found().into()) };
        let n = load(db, &where_, NUMBER, number_id, LoadOptions::default()).await?;
        let id = n.as_ref().and_then(|n| s(&n.data, "ownProviderId")).filter(|id| !id.is_empty()).map(str::to_owned);
        let own = match &id {
            Some(id) => by_key(db, &where_, OWN_CARRIER, id, false).await?,
            None => None,
        };
        let principal = ctx.tenant.principal.id.as_str();
        let refused = id.is_none()
            || n.as_ref().and_then(|n| s(&n.data, "status")) != Some("active")
            || own.as_ref().and_then(|o| s(&o.data, "provider")) != Some("telnyx")
            || own.as_ref().and_then(|o| s(&o.data, "status")) != Some("connected")
            || own.as_ref().and_then(|o| s(&o.data, "connectionId")) != Some(principal);
        let Some(id) = id.filter(|_| !refused) else { return Err(not_found().into()) };
        let mut business = BusinessEventInput::new("provider.credentials-refused", JsonObject::new());
        business.record_kind = Some("own-provider".to_owned());
        business.record_id = Some(id);
        ctx.activity.event(business);
        return Ok(Value::Object(received(&e.id, "credentials-refused", true, Value::Null, Value::Null, Value::Null)));
    }
    if let Some(e) = carrier_event.as_ref().filter(|e| e.type_ == "recording") {
        let held = recording_held(&deps, db, &place.place, s(&e.data, "callId").unwrap_or(""), s(&e.data, "sha256").unwrap_or("")).await?;
        ctx.activity.keep();
        return Ok(json!({ "eventId": e.id, "type": "recording", "held": held, "applied": true, "callId": null, "review": null, "instructions": null }));
    }
    let Some(e) = carrier_event.filter(|e| ["review", "number", "registration"].contains(&e.type_.as_str())) else { return Err(not_found().into()) };
    if own_signer_of(db, &where_, &ctx).await?.is_some() {
        return Err(not_found().into());
    }
    if e.type_ == "registration" {
        let reference = s(&e.data, "numberRef").unwrap_or("").to_owned();
        let status = match s(&e.data, "status") {
            Some(said @ ("registered" | "failed" | "pending" | "unregistered")) => Some(said.to_owned()),
            _ => None,
        };
        let found = if reference.is_empty() || status.is_none() { None } else { list_where(db, &where_, NUMBER, "carrierRef", &reference).await?.into_iter().last() };
        let number = match found {
            Some(found) => load(db, &where_, NUMBER, &found.id, LoadOptions { lock: true, trash: false }).await?,
            None => None,
        };
        let (Some(number), Some(status)) = (number, status) else { return Err(not_found().into()) };
        let was = nn(number.data.get("registration")).cloned();
        let named = match s(&e.data, "campaignRef") {
            Some(campaign) => list_where(db, &where_, "campaign", "ref", campaign).await?.into_iter().last(),
            None => None,
        };
        if status == "unregistered" {
            let waits = was.as_ref().and_then(|w| w.get("status")).and_then(Value::as_str) == Some("pending");
            if waits {
                let mut data = number.data.clone();
                data["registration"]["since"] = json!(ctx.now());
                save(&ctx, db, &number, &data, SaveOptions::default()).await?;
            } else {
                event(&ctx, "phone.number.registration-kept", json!({ "numberId": number.id }), None);
            }
            return Ok(Value::Object(received(&e.id, "registration", waits, Value::Null, Value::Null, Value::Null)));
        }
        let campaign_id: Option<Value> = match &named {
            Some(named) => Some(json!(named.id)),
            None => number.data.get("campaignId").cloned(),
        };
        let at = e.data.get("at").and_then(Value::as_f64).filter(|a| a.is_finite());
        let was_campaign = was.as_ref().and_then(|w| w.get("campaignId")).cloned();
        let same_campaign = was.is_some() && js_eq(was_campaign.as_ref(), campaign_id.as_ref()) || (was.is_none() && campaign_id.is_none());
        let was_at = was.as_ref().and_then(|w| nn(w.get("at"))).and_then(Value::as_f64);
        let older = same_campaign && was.is_some() && at.is_some_and(|at| was_at.is_some_and(|w| at < w));
        let same_status = was.as_ref().and_then(|w| w.get("status")).and_then(Value::as_str) == Some(status.as_str());
        if matches!(campaign_id, Some(Value::Null)) || older || (was.is_some() && same_campaign && same_status) {
            event(&ctx, "phone.number.registration-kept", json!({ "numberId": number.id }), None);
            return Ok(Value::Object(received(&e.id, "registration", false, Value::Null, Value::Null, Value::Null)));
        }
        let reason = if status == "failed" { s(&e.data, "reason").map(|r| slice(r, 0, Some(500))) } else { None };
        let mut registration = JsonObject::new();
        if let Some(campaign) = &campaign_id {
            registration.insert("campaignId".into(), campaign.clone());
        }
        registration.insert("status".into(), json!(status));
        registration.insert("reason".into(), json!(reason));
        if let Some(at) = at {
            registration.insert("at".into(), num(at));
        }
        let mut data = number.data.clone();
        data.insert("registration".into(), Value::Object(registration));
        save(&ctx, db, &number, &data, SaveOptions::default()).await?;
        let about = format!("phone-number:{}", number.id);
        let name = number.data.get("name").and_then(Value::as_str).unwrap_or("undefined").to_owned();
        let mut said = o(json!({ "numberId": number.id }));
        if let Some(campaign) = &campaign_id {
            said.insert("campaignId".into(), campaign.clone());
        }
        said.insert(
            "attentionResolved".into(),
            if status == "registered" { json!([format!("number-registering:{about}"), format!("number-registration-failed:{about}"), format!("number-not-in-campaign:{about}")]) } else { json!(format!("number-registering:{about}")) },
        );
        if status == "failed" {
            let tail = reason.as_ref().map_or(String::new(), |r| format!(". {}", split_details(r).plain));
            let mut fix_input = o(json!({ "id": number.id }));
            if let Some(campaign) = &campaign_id {
                fix_input.insert("campaignId".into(), campaign.clone());
            }
            said.insert(
                "attention".into(),
                json!({
                    "key": format!("number-registration-failed:{about}"),
                    "kind": "number-registration-failed",
                    "title": format!("The carriers did not register {name} for texting US phones"),
                    "detail": format!("Texts from {name} to US numbers stop until it is registered{tail}"),
                    "about": { "kind": "phone-number", "id": number.id },
                    "fix": { "label": format!("Add {name} to the texting registration again"), "tool": "phone-numbers.link-campaign", "input": fix_input, "url": null },
                    "deadline": null,
                    "right": { "module": "phone", "action": "manage-settings" },
                }),
            );
        }
        event(&ctx, &format!("phone.number.registration-{status}"), Value::Object(said), Some(&number.id));
        return Ok(Value::Object(received(&e.id, "registration", true, Value::Null, Value::Null, Value::Null)));
    }
    if e.type_ == "number" {
        let reference = s(&e.data, "carrierRef").unwrap_or("").to_owned();
        let kept = if reference.is_empty() { Vec::new() } else { list_where(db, &where_, NUMBER, "carrierRef", &reference).await? };
        let held = kept.iter().any(|n| s(&n.data, "status") != Some("released"));
        ctx.activity.keep();
        let mut answer = json!({ "eventId": e.id, "type": "number", "applied": true, "callId": null, "review": null, "instructions": null });
        if held || kept.iter().all(|n| gone(&n.data, deps.now() - DAY)) {
            answer["held"] = json!(held);
        }
        return Ok(answer);
    }
    if e.type_ == "review" {
        let reported = ported_now(&deps, &ctx, e.data.clone()).await?;
        let data = match call_tool(&ctx, "registrations.review.report", Value::Object(reported), None).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) => return Err(error.into()),
        };
        let review = json!({ "kind": data.get("kind").cloned().unwrap_or(Value::Null), "id": data.get("id").cloned().unwrap_or(Value::Null) });
        return Ok(Value::Object(received(&e.id, "review", true, Value::Null, review, Value::Null)));
    }
    Err(not_found().into())
}

async fn receive_call(ctx: Ctx, provider: String, mut e: CarrierEvent) -> Result<Value, Error> {
    let place = here(&ctx)?;
    let (db, where_) = (place.db, place.where_);
    let revision = e.data.get("menuRevision").cloned();
    let target = e.data.get("leg").and_then(Value::as_str).map(str::to_owned);
    let digit = s(&e.data, "event") == Some("digits") && revision.is_some();
    let unanswered_number = s(&e.data, "event") == Some("no-answer") && target.as_deref().is_some_and(dialable);
    if provider == "telnyx" && (digit || unanswered_number) {
        let id = e.data.get("callId").and_then(Value::as_str).filter(|id| schemas::id().parse(&json!(id)).is_ok()).map(str::to_owned);
        let Some(id) = id else { return Err(not_found().into()) };
        let current = load(db, &where_, CALL, &id, LoadOptions { lock: true, trash: false }).await?;
        let Some(current) = current.filter(|c| js_eq(c.data.get("carrierRef"), e.data.get("carrierCallId"))) else { return Err(not_found().into()) };
        let call = &current.data;
        let instruction = nn(call.get("instruction")).and_then(Value::as_object);
        let stale_digit = digit && !js_eq(Some(nn(call.get("menuRevision")).unwrap_or(&json!(0))), revision.as_ref());
        let stale_leg = unanswered_number
            && (s(call, "direction") != Some("inbound")
                || on(call, "endedAt")
                || on(call, "answeredAt")
                || instruction.map(action_of) != Some("forward")
                || !instruction.and_then(|i| i.get("legs")).and_then(Value::as_array).is_some_and(|l| l.iter().any(|v| v.as_str() == target.as_deref())));
        if stale_digit || stale_leg {
            ctx.activity.keep();
            return Ok(Value::Object(received(&e.id, "call", false, json!(id), Value::Null, Value::Null)));
        }
        if digit {
            e.data.shift_remove("menuRevision");
        }
    }
    let data = match call_tool(&ctx, "calls.status.report", Value::Object(e.data.clone()), None).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    let call_id = data.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let controls = data.get("controls").and_then(Value::as_array).cloned().unwrap_or_default();
    let call = load(db, &where_, CALL, &call_id, LoadOptions::default()).await?;
    let instruction = call.as_ref().and_then(|c| nn(c.data.get("instruction"))).and_then(Value::as_object).cloned();
    let mut out = received(&e.id, "call", true, if call.is_some() { json!(call_id) } else { Value::Null }, Value::Null, json!(twiml(instruction.as_ref())));
    if (provider == "telnyx" || provider == "sip")
        && let (Some(instruction), Some(call)) = (&instruction, &call)
    {
        out.insert("routing".into(), Value::Object(instruction.clone()));
        out.insert("menuRevision".into(), nn(call.data.get("menuRevision")).cloned().unwrap_or(json!(0)));
    }
    if !controls.is_empty() {
        out.insert("controls".into(), Value::Array(controls));
    }
    Ok(Value::Object(out))
}

async fn fallback(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let place = here(&ctx)?;
    let (db, where_) = (place.db, place.where_.clone());
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let Some(call) = load(db, &where_, CALL, id, LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let d = call.data.clone();
    if !is_null(d.get("endedAt")) || finished(&d) || is_null(d.get("carrierRef")) {
        return Ok(kept(&ctx, out_of(db, &call, &ctx).await?));
    }
    let origin = input.get("fromMenu").filter(|v| v.is_object());
    let revision = d.get("menuRevision").and_then(Value::as_f64).unwrap_or(0.0);
    let origin_revision = origin.and_then(|o| o.get("revision")).and_then(Value::as_f64);
    let moved = origin.is_some_and(|o| o.get("id") != d.get("ivrId") || origin_revision.is_some_and(|r| r != revision));
    let option = input.get("option").and_then(Value::as_str);
    let action = nn(d.get("instruction")).and_then(Value::as_object).map(|i| action_of(i).to_owned()).unwrap_or_default();
    if option.is_some() && (moved || origin_revision.is_none() || !["menu", "retry"].contains(&action.as_str())) {
        return Err(invalid("option", "The caller is no longer choosing at the phone menu that started this run.").into());
    }
    let put_through = option.is_none() && !["menu", "retry"].contains(&action.as_str());
    if moved || put_through {
        return Ok(kept(&ctx, out_of(db, &call, &ctx).await?));
    }
    let ivr = match s(&d, "ivrId") {
        None => None,
        Some(ivr) => load(db, &where_, "ivr", ivr, LoadOptions::default()).await?,
    };
    let menu = ivr.as_ref().and_then(|i| i.data.get("live")).filter(|v| truthy(v)).and_then(Value::as_object).cloned();
    let number = match s(&d, "channelAccountId") {
        None => None,
        Some(n) => load(db, &where_, NUMBER, n, LoadOptions::default()).await?,
    };
    let (Some(menu), Some(number)) = (menu, number) else { return Err(invalid("id", "This call is not in a live phone menu, so it has no fallback to go to.").into()) };
    let target = match option {
        None => menu.get("noInput").cloned(),
        Some(option) => menu.get("options").and_then(Value::as_array).and_then(|l| l.iter().find(|o| o.get("key").and_then(Value::as_str) == Some(option))).and_then(|o| o.get("target")).cloned(),
    };
    let Some(target) = target.filter(|t| truthy(t)) else { return Err(invalid("option", format!("That phone menu has no live option {}.", option.unwrap_or(""))).into()) };
    if option.is_some() && off_softphone(&d) {
        return Err(invalid("option", "Sending a call on to a menu option from a workflow is not supported on this carrier yet.").into());
    }
    let from = s(&d, "from").unwrap_or("").to_owned();
    let routed = route(&deps, &ctx, &number, target, &from, Vec::new()).await?;
    let (mut routed, more) = or_unanswered(&deps, &ctx, &number, &call.id, &d, routed, false).await?;
    routed.instruction = for_call(&d, routed.instruction);
    let status = match action_of(&routed.instruction) {
        "voicemail" => json!("voicemail"),
        "reject" => json!("rejected"),
        "forward" => json!("forwarded"),
        _ => d.get("status").cloned().unwrap_or(Value::Null),
    };
    let routed_ivr = routed.ivr_id.clone().filter(|i| !i.is_empty());
    let same_instruction = d.get("instruction").is_some_and(|i| same(i, &Value::Object(routed.instruction.clone())));
    if d.get("status") == Some(&status) && routed_ivr.as_deref().is_none_or(|i| s(&d, "ivrId") == Some(i)) && same_instruction {
        if !routed.legs.iter().any(|leg| leg.get("reservationId").is_some_and(truthy)) {
            return Ok(kept(&ctx, out_of(db, &call, &ctx).await?));
        }
        forwards_back(&ctx, &call.id, &routed.legs)?;
        return out_of(db, &call, &ctx).await;
    }
    let mut legs: Vec<Value> = legs_of(&d).iter().map(|leg| if leg_str(leg, "state") == Some("ringing") { with_state(leg, "cancelled") } else { leg.clone() }).collect();
    legs.extend(routed.legs.iter().cloned());
    let mut next = d.clone();
    next.insert("status".into(), status);
    next.extend(more);
    next.insert("legs".into(), Value::Array(legs));
    if let Some(ivr) = &routed_ivr {
        next.insert("ivrId".into(), json!(ivr));
        next.insert("menuTries".into(), json!(0));
    }
    next.insert("instruction".into(), Value::Object(routed.instruction.clone()));
    if let Some(instructions) = twiml(Some(&routed.instruction)) {
        next.insert("redirect".into(), json!(instructions));
        next.insert("menuRevision".into(), num(revision + 1.0));
        next.insert("redirectFromMenu".into(), json!(action == "menu" || action == "retry"));
    }
    if next.get("status") != d.get("status") {
        let conversation = call_in_conversation(&ctx, &call.id, &next).await?;
        next.insert("conversationId".into(), json!(conversation));
    }
    let saved = save(&ctx, db, &call, &next, SaveOptions::default()).await?;
    event(&ctx, CALL_FALLBACK_EVENT, json!({ "callId": call.id, "ivrId": d.get("ivrId").cloned().unwrap_or(Value::Null), "contactId": d.get("contactId").cloned().unwrap_or(Value::Null) }), Some(&call.id));
    out_of(db, &saved, &ctx).await
}

async fn redirect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let place = here(&ctx)?;
    let (db, where_) = (place.db, place.where_.clone());
    let call = match input.get("recordId").and_then(Value::as_str) {
        None => None,
        Some(id) => load(db, &where_, CALL, id, LoadOptions::default()).await?,
    };
    let instructions = call.as_ref().and_then(|c| nn(c.data.get("redirect"))).and_then(Value::as_str).map(str::to_owned);
    let reference = call.as_ref().and_then(|c| s(&c.data, "carrierRef")).map(str::to_owned);
    let (Some(call), Some(instructions), Some(reference)) = (call, instructions, reference) else {
        return Ok(kept(&ctx, json!({ "redirected": false, "reason": "The call has no fallback left to send it to." })));
    };
    if !is_null(call.data.get("endedAt")) {
        return Ok(kept(&ctx, json!({ "redirected": false, "reason": "The call has no fallback left to send it to." })));
    }
    let event_id = input.get("eventId").and_then(Value::as_str).map(str::to_owned);
    let carrier = deps.carrier.clone();
    let change = CallControl::Redirect { instructions: instructions.clone(), event_id, call_id: Some(call.id.clone()) };
    let done: Value = outside_carrier(&ctx, move || async move { serde_json::to_value(carrier.control(&reference, &change).await?).map_err(|e| Error::other(e.to_string())) }).await?;
    let ok = done.get("ok") == Some(&Value::Bool(true));
    let reason = done.get("reason").and_then(Value::as_str).unwrap_or("").to_owned();
    if !ok && done.get("retryable") == Some(&Value::Bool(true)) {
        return Err(Error::other(reason));
    }
    if let Some(now) = load(db, &where_, CALL, &call.id, LoadOptions { lock: true, trash: false }).await?
        && s(&now.data, "redirect") == Some(instructions.as_str())
        && js_eq(now.data.get("menuRevision"), call.data.get("menuRevision"))
    {
        let mut data = now.data.clone();
        data.insert("redirect".into(), Value::Null);
        data.insert("redirectFromMenu".into(), json!(false));
        save(&ctx, db, &now, &data, SaveOptions::default()).await?;
    }
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    Ok(json!({ "redirected": ok, "reason": if ok { Value::Null } else { json!(reason) } }))
}

fn receive_ingress() -> madops_base::tool::SignedIngress {
    let part = |key: &'static str| Arc::new(move |input: &Value, _: &madops_base::tool::IngressRequest| input.get(key).and_then(Value::as_str).map(str::to_owned)) as madops_base::kit::ingress::Part;
    hmac_ingress(HmacIngressOptions {
        find: Arc::new(|provider: String, reference: String| {
            Box::pin(async move {
                let carrier = carrier_for(None).await?;
                if provider != carrier.provider() && !OWN_CARRIER_PROVIDERS.contains(&provider.as_str()) {
                    return Ok(None);
                }
                let db = Database::borrow(&platform()?.database.app).await?;
                find_provider_connection(&db, &provider, &reference).await
            })
        }),
        connection: Arc::new(|input: &Value, _: &madops_base::tool::IngressRequest| {
            Some((input.get("provider").and_then(Value::as_str)?.to_owned(), input.get("connection").and_then(Value::as_str)?.to_owned()))
        }),
        accepts: Arc::new(|_: &str| true),
        signed: part("payload"),
        signature: part("signature"),
        event_id: Arc::new(|signed: &str, _: &Value| parse(signed).map(|e| e.id)),
        algorithm: Default::default(),
        encoding: Default::default(),
        timestamp: None,
        now: None,
        replayed: Some(Arc::new(|saved: Value| {
            let mut out = o(saved);
            out.insert("applied".into(), json!(false));
            Value::Object(out)
        })),
        quota: None,
        after_region_loss: Some(Arc::new(|_: &Value| "refetch")),
    })
}

pub fn tools() -> Vec<Tool> {
    let review_status = z::enumeration(&["draft", "pending", "approved", "rejected", "suspended", "expired"]);
    vec![
        phone_tool(Tool {
            name: "phone.events.receive",
            title: "Take the carrier's signed events",
            description: "The carrier's signed events: its voice webhooks (a call ringing in, call progress, key presses and speech, voicemails, recordings, a voicemail drop's outcome), applied through calls.status.report, its review results, applied through registrations.review.report, and its questions whether the Sub-account holds a number its account was sold, or its own copy of a recording (`held`: that reads back the same, or was deleted here), changing nothing. The answer carries the carrier's next instructions for a call.",
            input: z::object([("provider", z::string().min(1)), ("connection", z::string().min(1)), ("payload", z::string().min(2)), ("signature", z::string().min(1))]),
            output: z::object([
                ("eventId", z::string()),
                ("type", z::enumeration(&["call", "review", "number", "recording", "registration", "credentials-refused"])),
                ("held", z::boolean().optional()),
                ("applied", z::boolean()),
                ("callId", schemas::id().nullable()),
                ("review", z::object([("kind", z::string()), ("id", schemas::id())]).nullable()),
                ("instructions", z::string().nullable()),
                ("routing", routing_schema().optional()),
                ("menuRevision", z::number().int().nonnegative().optional()),
                ("controls", z::array(carrier_control()).optional()),
            ]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects", "owned_files"],
            action_class: ActionClass::Compensatable,
            permission: PHONE_EDIT,
            principals: vec![PrincipalKind::Provider],
            ingress: Some(receive_ingress()),
            examples: vec![json!({ "provider": "simulated", "connection": "AC_example", "payload": "{\"id\":\"evt_1\",\"type\":\"call\",\"data\":{\"carrierCallId\":\"CA_1\",\"event\":\"completed\"}}", "signature": "00" })],
            handler: handler(receive),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.status.report",
            title: "Apply the carrier's report on a call",
            description: "The carrier's report on one call, from phone.events.receive: a call ringing in (which makes the Call, applying blocks, spam handling, routing and the phone menu), answered, ended, nobody answering, busy, failed, keys pressed, words spoken, a voicemail or recording, or a voicemail drop's outcome. States never go backwards.",
            input: report_input(),
            output: schemas::call().extend([("controls", z::array(carrier_control()).optional())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects", "owned_files"],
            action_class: ActionClass::Compensatable,
            permission: PHONE_EDIT,
            principals: vec![PrincipalKind::Provider],
            includes: vec!["contacts.get"],
            examples: vec![json!({ "carrierCallId": "CA_example", "event": "ringing", "from": "+12025550143", "to": "+12025550100" })],
            handler: handler(status_report),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "registrations.review.report",
            title: "Apply the carrier's review result",
            description: "The carrier's decision on something we submitted, from phone.events.receive: approved, or rejected with its reason and the field at fault. An approved campaign lets its numbers text, with the carriers' limits on its texts; a failed one keeps each problem the carrier found; a suspended one stops its numbers' texts and asks for attention, and an expired one ends. An approved emergency address is what 911 calls from the number send, and a completed port brings its numbers in.",
            input: review_input(),
            output: z::object([("kind", review_kind()), ("id", schemas::id()), ("status", review_status), ("rejectionReason", z::string().nullable()), ("rejectedField", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects", "operator_duties"],
            action_class: ActionClass::Compensatable,
            permission: PHONE_EDIT,
            principals: vec![PrincipalKind::Provider],
            examples: vec![json!({ "kind": "a2p-brand", "carrierId": "AB_example", "outcome": "approved" })],
            handler: handler(review_report),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: CALL_FALLBACK,
            title: "Send a call to its phone menu's fallback",
            description: "Sends a live call a phone menu took on to that menu's fallback (where it goes when the caller picks nothing) at once, as the carrier redirects it, or with `option` to that option's destination. A workflow the menu started calls it when one of its steps fails while the caller still waits at the menu, and with an option for its phone-menu step. A call that has ended, is there already, or was put through by the option stays as it is.",
            input: z::object([
                ("id", schemas::id()),
                ("fromMenu", z::object([("id", schemas::id()), ("revision", z::number().int().nonnegative().optional())]).optional()),
                ("option", z::string().optional()),
            ]),
            output: schemas::call(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects", "owned_files"],
            action_class: ActionClass::Irreversible,
            permission: PHONE_EDIT,
            nested_in: Some(vec!["workflows.steps.run"]),
            examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
            handler: handler(fallback),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.fallback.redirect",
            title: "Send a live call on to its menu's fallback at the carrier",
            description: "The platform's own job: once a workflow sent a live call to its phone menu's fallback (calls.fallback), the carrier sends the call on with the fallback's instructions at once. A call that ended meanwhile is left as it is.",
            input: event_job_input(),
            output: z::object([("redirected", z::boolean()), ("reason", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: PHONE_EDIT,
            principals: vec![PrincipalKind::System],
            on_events: vec![CALL_FALLBACK_EVENT],
            when_paused: Some(WhenPaused::Drop),
            examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": CALL_FALLBACK_EVENT, "recordKind": "call", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
            handler: handler(redirect),
            ..Tool::default()
        }),
    ]
}

