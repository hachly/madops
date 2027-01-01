// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::front::erasing::{CALL_RECORDINGS, is_on};
use madops_base::js::{date_parse, truthy};
use madops_base::json::{JsonObject, stringify};
use madops_base::kit::{USAGE_RECORDED, USAGE_SCHEMA_VERSION, usage_record};
use madops_base::record::Place;
use madops_base::record::access::staff_here;
use madops_base::record::util::maker_of;
use madops_base::reservations::{ReservationRoutes, Reservations};
use madops_base::seams::declared::records::FilePlace;
use madops_base::seams::engine::{EventAt, ScheduledEventInput, cancel_events, schedule_event};
use madops_base::shared::html::escape_html;
use madops_base::shared::js::{is_space, number_string, trim, trim_end};
use madops_base::shared::phone::phone_country;
use madops_base::shared::{HIDDEN_ADDRESS, hidden_addresses, wallet_stopped, without_addresses};
use madops_base::tool::{GuidePrice, HeldReservation, ReserveRequest};
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value, json};

use crate::common::{Deps, GreetingLinks, PRICE_CALL_BLOCK_MINUTES, PRICE_CALL_MINUTE, charge, event, here, js_number_value, not_found};
use crate::numbers::NUMBER;
use crate::store::{LoadOptions, Obj, Where, by_key, line_kind, load};
use madops_base::json::object_of as object;

pub const CALL: &str = "call";
pub const SOURCE: &str = "source";

fn is_null(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Null))
}

fn nn(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| !v.is_null())
}

fn on(d: &JsonObject, k: &str) -> bool {
    d.get(k).is_some_and(truthy)
}

fn text<'a>(d: &'a JsonObject, k: &str) -> &'a str {
    d.get(k).and_then(Value::as_str).unwrap_or("")
}

fn put(out: &mut JsonObject, k: &str, v: Option<&Value>) {
    if let Some(v) = v {
        out.insert(k.into(), v.clone());
    }
}

fn js_string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => number_string(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::Array(_)) | Some(Value::Object(_)) => stringify(v.unwrap_or(&Value::Null)),
    }
}

fn legs_of(d: &JsonObject) -> &[Value] {
    d.get("legs").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

pub fn segments_of(d: &JsonObject) -> Vec<Value> {
    d.get("segments").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn state_of<'a>(d: &'a JsonObject, k: &str) -> &'a str {
    d.get(k).and_then(|v| v.get("state")).and_then(Value::as_str).unwrap_or("")
}

fn parse_ms(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_str).and_then(date_parse).map(|ms| ms as f64).unwrap_or(f64::NAN)
}

fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) }
}

fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) }
}

fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

fn minutes_f(seconds: f64) -> f64 {
    (js_max(seconds, 0.0) / 60.0).ceil()
}

fn number_of(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(f64::NAN)
}

pub async fn voicemail_greeting(db: &Db, where_: &Where, number_id: Option<&str>, user_id: Option<&str>, links: Option<GreetingLinks>) -> Result<JsonObject, Error> {
    let mut keys = Vec::new();
    if let Some(user_id) = user_id {
        keys.push(format!("user:{user_id}"));
    }
    if let Some(number_id) = number_id {
        keys.push(format!("number:{number_id}"));
    }
    for key in keys {
        let Some(found) = by_key(db, where_, "greeting", &key, false).await? else { continue };
        if found.str("kind") == Some("text") {
            let mut out = JsonObject::new();
            out.insert("greeting".into(), found.data.get("text").cloned().unwrap_or(Value::Null));
            out.insert("greetingRecording".into(), Value::Null);
            return Ok(out);
        }
        let file_id = nn(found.data.get("fileId")).cloned();
        let recording = match (file_id, &links, &where_.sub_account_id) {
            (Some(file_id), Some(links), Some(sub)) => {
                Value::String(links.public_url(&FilePlace { account_id: where_.account_id.clone(), sub_account_id: sub.clone() }, &js_string(Some(&file_id))).await?)
            }
            _ => Value::String(format!("greetings/{key}")),
        };
        let mut out = JsonObject::new();
        out.insert("greeting".into(), Value::Null);
        out.insert("greetingRecording".into(), recording);
        return Ok(out);
    }
    let mut out = JsonObject::new();
    out.insert("greeting".into(), json!("Please leave a message after the tone."));
    out.insert("greetingRecording".into(), Value::Null);
    Ok(out)
}

pub async fn call_of(db: &Db, where_: &Where, id: &str, lock: bool) -> Result<Obj, Error> {
    match load(db, where_, CALL, id, LoadOptions { lock, trash: false }).await? {
        Some(found) => Ok(found),
        None => Err(not_found().into()),
    }
}

async fn outcome_name(db: &Db, where_: &Where, call: &JsonObject) -> Result<Option<Value>, Error> {
    if is_null(call.get("outcomeId")) {
        return Ok(call.get("outcome").cloned());
    }
    let id = js_string(call.get("outcomeId"));
    let found = load(db, where_, "outcome", &id, LoadOptions { lock: false, trash: true }).await?;
    Ok(match found.as_ref().and_then(|f| nn(f.data.get("name"))) {
        Some(name) => Some(name.clone()),
        None => call.get("outcome").cloned(),
    })
}

pub async fn call_logged_as(_ctx: Ctx, _place: Place, snapshot: Value, hidden: BTreeSet<String>) -> Result<Value, Error> {
    if !hidden.contains("phone") {
        return Ok(snapshot);
    }
    let Value::Object(mut state) = snapshot else { return Ok(snapshot) };
    let Some(Value::Object(call)) = state.get("data").cloned() else { return Ok(Value::Object(state)) };
    if call.get("emergency") == Some(&Value::Bool(true)) {
        return Ok(Value::Object(state));
    }
    let theirs = if call.get("direction").and_then(Value::as_str) == Some("inbound") { call.get("from") } else { call.get("to") };
    let Some(theirs) = theirs.and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_owned) else { return Ok(Value::Object(state)) };
    let mask = |value: &Value| if value.as_str() == Some(theirs.as_str()) { Value::String(HIDDEN_ADDRESS.into()) } else { value.clone() };
    let mut out = call.clone();
    for k in ["from", "to"] {
        if let Some(v) = call.get(k) {
            out.insert(k.into(), mask(v));
        }
    }
    if let Some(Value::Array(legs)) = call.get("legs") {
        let legs: Vec<Value> = legs
            .iter()
            .map(|leg| match leg {
                Value::Object(l) => {
                    let mut l = l.clone();
                    if let Some(to) = l.get("to").cloned() {
                        l.insert("to".into(), mask(&to));
                    }
                    Value::Object(l)
                }
                other => other.clone(),
            })
            .collect();
        out.insert("legs".into(), Value::Array(legs));
    }
    if let Some(Value::String(detail)) = call.get("statusDetail") {
        out.insert("statusDetail".into(), Value::String(without_addresses(detail, &[Some(theirs.as_str())])));
    }
    state.insert("data".into(), Value::Object(out));
    Ok(Value::Object(state))
}

pub async fn call_out(db: &Db, obj: &Obj, visibility: &RecordVisibility) -> Result<Value, Error> {
    let out = call_read(db, obj).await?;
    if !hidden_addresses(&visibility.hidden_fields).phone || on(&out, "emergency") {
        return Ok(Value::Object(out));
    }
    let theirs = if out.get("direction").and_then(Value::as_str) == Some("inbound") { out.get("from").cloned() } else { out.get("to").cloned() };
    let mask = |value: &Value| if Some(value) == theirs.as_ref() { Value::String(HIDDEN_ADDRESS.into()) } else { value.clone() };
    let mut masked = out.clone();
    for k in ["from", "to"] {
        if let Some(v) = out.get(k) {
            masked.insert(k.into(), mask(v));
        }
    }
    let legs: Vec<Value> = legs_of(&out)
        .iter()
        .cloned()
        .map(|leg| {
            let mut l = object(leg);
            if let Some(to) = l.get("to").cloned() {
                l.insert("to".into(), mask(&to));
            }
            Value::Object(l)
        })
        .collect();
    masked.insert("legs".into(), Value::Array(legs));
    let detail = match out.get("statusDetail") {
        Some(Value::Null) => Value::Null,
        other => Value::String(without_addresses(&js_string(other), &[theirs.as_ref().map(|t| js_string(Some(t))).as_deref()])),
    };
    masked.insert("statusDetail".into(), detail);
    Ok(Value::Object(masked))
}

pub fn no_voicemail(call: &JsonObject) -> bool {
    call.get("direction").and_then(Value::as_str) == Some("inbound")
        && call.get("status").and_then(Value::as_str) == Some("voicemail")
        && is_null(call.get("voicemail"))
        && !is_null(call.get("endedAt"))
        && !(call.get("recordingFailed") == Some(&Value::Bool(true)) && state_of(call, "recording") == "off")
}

pub fn was_answered(call: &JsonObject) -> bool {
    let talked = |leg: &Value| leg.get("kind").and_then(Value::as_str) == Some("forward") && leg.get("seconds").and_then(Value::as_f64).is_some_and(|s| s > 0.0);
    !is_null(call.get("answeredAt")) || legs_of(call).iter().any(talked)
}

pub fn result_of(call: &JsonObject) -> &str {
    let ended = !is_null(call.get("endedAt"));
    match text(call, "status") {
        "voicemail" if no_voicemail(call) => "missed",
        "in-progress" => "answered",
        "completed" => if was_answered(call) { "answered" } else { "missed" },
        "forwarded" if ended => if was_answered(call) { "answered" } else { "missed" },
        status => status,
    }
}

pub async fn with_audio(db: &Db, where_: &Where, call: &JsonObject) -> Result<JsonObject, Error> {
    let mut call = call.clone();
    if !is_on(CALL_RECORDINGS) {
        return Ok(call);
    }
    let (Some(sub), Some(file)) = (where_.sub_account_id.as_deref(), nn(call.get("recordingFileId")).and_then(Value::as_str)) else { return Ok(call) };
    let sql = "SELECT deleted_at IS NULL AS there FROM owned_files WHERE sub_account_id = $1 AND account_id = $2 AND id = $3";
    let found = db.query(sql, &[Param::from(sub), Param::from(where_.account_id.as_str()), Param::from(file)]).await?;
    let state = state_of(&call, "recording");
    let shown = match found.first().and_then(|row| row.bool("there")) {
        Some(true) if state == "expired" => match text(&call, "status") {
            "voicemail" => "off",
            _ if is_null(call.get("recordingStoppedAt")) => "recording",
            _ => "stopped",
        },
        Some(false) if state != "not-consented" => "expired",
        _ => return Ok(call),
    };
    if let Some(Value::Object(recording)) = call.get_mut("recording") {
        recording.insert("state".into(), json!(shown));
    }
    Ok(call)
}

async fn call_read(db: &Db, obj: &Obj) -> Result<JsonObject, Error> {
    let where_ = obj.where_();
    let d = &with_audio(db, &where_, &obj.data).await?;
    let none = no_voicemail(d);
    let mut out = JsonObject::new();
    out.insert("id".into(), Value::String(obj.id.clone()));
    for k in ["conversationId", "contactId", "channel", "channelAccountId", "direction", "from", "to", "callerId"] {
        put(&mut out, k, d.get(k));
    }
    if none {
        out.insert("status".into(), json!("missed"));
    } else {
        put(&mut out, "status", d.get("status"));
    }
    out.insert("result".into(), json!(result_of(d)));
    for k in [
        "statusDetail",
        "blockedReason",
        "userId",
        "answeredBy",
        "startedAt",
        "answeredAt",
        "endedAt",
        "durationSeconds",
        "muted",
        "onHold",
        "emergency",
        "spam",
        "logged",
        "outcomeId",
    ] {
        put(&mut out, k, d.get(k));
    }
    put(&mut out, "outcome", outcome_name(db, &where_, d).await?.as_ref());
    for k in ["notes", "menuOption", "legs"] {
        put(&mut out, k, d.get(k));
    }
    out.insert("recording".into(), recording_out(d));
    out.insert("transcription".into(), transcription_out(d));
    put(&mut out, "source", d.get("source"));
    out.insert("byAiAgent".into(), Value::Bool(by_ai_agent(d)));
    out.insert("aiAgentName".into(), d.get("aiAgentName").cloned().unwrap_or(Value::Null));
    if none {
        out.insert("noVoicemail".into(), Value::Bool(true));
    }
    Ok(out)
}

pub fn default_settings() -> JsonObject {
    let Value::Object(map) = json!({
        "localPresence": false,
        "likelySpam": "ring",
        "outcomeRequired": false,
        "automaticLookups": true,
        "optOutFooter": true,
        "highRiskCountries": [],
        "callCountries": [],
    }) else {
        return JsonObject::new();
    };
    map
}

pub async fn settings_of(db: &Db, where_: &Where) -> Result<JsonObject, Error> {
    let mut out = default_settings();
    if let Some(found) = by_key(db, where_, "settings", "settings", false).await? {
        for (k, v) in found.data {
            out.insert(k, v);
        }
    }
    Ok(out)
}

const HIGH_RISK: [(&str, &str); 11] = [
    ("252", "SO"),
    ("53", "CU"),
    ("850", "KP"),
    ("232", "SL"),
    ("245", "GW"),
    ("231", "LR"),
    ("675", "PG"),
    ("960", "MV"),
    ("882", "XN"),
    ("883", "XN"),
    ("881", "XS"),
];

pub fn high_risk_off(number: &str, settings: &JsonObject) -> Option<String> {
    let digits = number.strip_prefix('+').unwrap_or(number);
    let (_, country) = HIGH_RISK.iter().find(|(code, _)| digits.starts_with(code))?;
    let listed = |k: &str| settings.get(k).and_then(Value::as_array).is_some_and(|list| list.iter().any(|c| c.as_str() == Some(country)));
    if listed("highRiskCountries") || listed("callCountries") { None } else { Some((*country).to_owned()) }
}

pub fn by_ai_agent(call: &JsonObject) -> bool {
    let users = text(call, "direction") == "inbound" && nn(call.get("answeredBy")).is_some();
    call.get("callType").and_then(Value::as_str) == Some("ai") || (nn(call.get("aiAgentId")).is_some() && !users)
}

pub fn agent_leg(leg: &Value) -> bool {
    nn(leg.get("userId")).is_none() && leg.get("kind").and_then(Value::as_str) == Some("original")
}

pub fn agent_writes(call: &JsonObject) -> bool {
    by_ai_agent(call) && !on(call, "voicemailWords")
}

fn segment_text(segment: &Value) -> &str {
    segment.get("text").and_then(Value::as_str).unwrap_or("")
}

fn legacy_without_words(call: &JsonObject) -> bool {
    !on(call, "nativeTranscript")
        && call.get("ownCarrier") == Some(&Value::Bool(true))
        && call.get("carrierRef").and_then(Value::as_str).is_some_and(|r| r.starts_with("telnyx:"))
        && !by_ai_agent(call)
        && !segments_of(call).iter().any(|s| !trim(segment_text(s)).is_empty())
}

fn no_delivered_transcript() -> Value {
    json!({ "state": "skipped", "reason": "The carrier did not provide a transcript for this recording." })
}

pub fn heard_words(call: &JsonObject) -> bool {
    segments_of(call).iter().any(|s| !trim(segment_text(s)).is_empty())
        || !trim(nn(call.get("voicemail")).and_then(|v| nn(v.get("words"))).and_then(Value::as_str).unwrap_or("")).is_empty()
}

pub fn left_words(call: &JsonObject) -> String {
    let segments = segments_of(call);
    if segments.is_empty() {
        return trim(nn(call.get("voicemail")).and_then(|v| nn(v.get("words"))).and_then(Value::as_str).unwrap_or("")).to_owned();
    }
    segments.iter().map(|s| trim(segment_text(s))).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ")
}

pub fn summary_of(words: &str) -> String {
    let trimmed = trim(words);
    let characters: Vec<char> = trimmed.chars().collect();
    if characters.len() <= 240 {
        return trimmed.to_owned();
    }
    let head = &characters[..239];
    let mut end = head.len();
    while end > 0 && !is_space(head[end - 1]) {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && is_space(head[start - 1]) {
        start -= 1;
    }
    let kept: String = if start < end { head[..start].iter().collect() } else { head.iter().collect() };
    format!("{}…", trim_end(&kept))
}

pub fn transcription_out(call: &JsonObject) -> Value {
    let transcription = call.get("transcription").cloned().unwrap_or(Value::Null);
    let state = state_of(call, "transcription");
    if !on(call, "endedAt") || !["pending", "ready", "stopped"].contains(&state) {
        return transcription;
    }
    if legacy_without_words(call) {
        return no_delivered_transcript();
    }
    let recorded = on(call, "recordingFileId") || (!on(call, "recordingFailed") && (was_answered(call) || on(call, "voicemail")));
    let keeps = if state == "ready" { heard_words(call) } else { call.contains_key("nativeTranscript") && !by_ai_agent(call) && recorded };
    if keeps {
        return transcription;
    }
    json!({ "state": "off", "reason": null })
}

pub fn new_call(deps: &Deps, fields: JsonObject) -> JsonObject {
    let mut out = object(json!({
        "conversationId": null,
        "contactId": null,
        "channel": "call",
        "channelAccountId": null,
        "statusDetail": null,
        "blockedReason": null,
        "userId": null,
        "answeredBy": null,
        "startedAt": madops_base::json::iso_ms(deps.now()),
        "answeredAt": null,
        "endedAt": null,
        "durationSeconds": null,
        "muted": false,
        "onHold": false,
        "emergency": false,
        "spam": false,
        "logged": false,
        "outcomeId": null,
        "outcome": null,
        "notes": null,
        "menuOption": null,
        "legs": [],
        "recording": { "state": "off", "noticePlayed": false },
        "transcription": { "state": "off", "reason": null },
        "source": null,
        "carrierRef": null,
        "purpose": null,
        "callType": "live",
        "talkedSeconds": 0,
        "recordingStoppedAt": null,
        "segments": [],
        "summary": null,
        "ivrId": null,
        "menuTries": 0,
        "voicemail": null,
        "instruction": null,
        "reservationId": null,
    }));
    for (k, v) in fields {
        out.insert(k, v);
    }
    out
}

fn leg(to: String, user_id: Value, state: &str) -> Value {
    json!({ "to": to, "userId": user_id, "state": state, "kind": "original" })
}

pub fn placed_legs(call: &JsonObject) -> Vec<Value> {
    if let Some(ring_first) = call.get("ringFirst") {
        let user = ring_first.get("userId");
        return vec![leg(format!("user:{}", js_string(user)), user.cloned().unwrap_or(Value::Null), "ringing")];
    }
    let mut out = Vec::new();
    if !(is_null(call.get("userId")) || call.get("callType").and_then(Value::as_str) == Some("ai")) {
        let user = call.get("userId");
        out.push(leg(format!("user:{}", js_string(user)), user.cloned().unwrap_or(Value::Null), "connected"));
    }
    out.push(json!({ "to": call.get("to").cloned(), "userId": null, "state": "ringing", "kind": "original" }));
    out
}

pub const UNCONFIRMED_MS: i64 = 4 * 3_600_000;

pub fn waits_until(call: &JsonObject) -> Option<String> {
    if is_null(call.get("endedAt")) { nn(call.get("awaitsUntil")).map(|v| js_string(Some(v))) } else { None }
}

pub fn awaited(call: &JsonObject, now: i64) -> Option<&'static str> {
    let until = waits_until(call)?;
    if let Some(at) = date_parse(&until)
        && now >= at
    {
        return None;
    }
    if is_null(call.get("carrierRef")) {
        return if call.get("status").and_then(Value::as_str) == Some("queued") { Some("call") } else { None };
    }
    if call.contains_key("ringFirst") && nn(call.get("contactRef")).is_none() { Some("contact") } else { None }
}

pub fn placed_after_all(call: &JsonObject, waited: &str, carrier_ref: &str) -> JsonObject {
    let mut out = call.clone();
    if waited == "contact" {
        out.insert("statusDetail".into(), Value::Null);
        out.insert("awaitsUntil".into(), Value::Null);
        out.insert("contactRef".into(), json!(carrier_ref));
        let mut legs = legs_of(call).to_vec();
        legs.push(json!({ "to": call.get("to").cloned(), "userId": null, "state": "ringing", "kind": "original" }));
        out.insert("legs".into(), Value::Array(legs));
        return out;
    }
    if on(call, "pendingNativeDial") {
        out.insert("pendingNativeDial".into(), Value::Null);
    }
    out.insert("status".into(), json!("ringing"));
    out.insert("statusDetail".into(), Value::Null);
    out.insert("awaitsUntil".into(), Value::Null);
    out.insert("carrierRef".into(), json!(carrier_ref));
    out.insert("legs".into(), Value::Array(placed_legs(call)));
    out
}

pub const BLOCK_TOOL: &str = "calls.blocks.next";
pub const BLOCK_EVENT: &str = "phone.call-block";

fn block_key(call_id: &str, leg: Option<usize>) -> String {
    match leg {
        None => format!("phone.call-block:{call_id}"),
        Some(n) => format!("phone.call-block:{call_id}:leg:{n}"),
    }
}

fn wait_key(call_id: &str) -> String {
    format!("phone.call-unconfirmed:{call_id}")
}

pub async fn call_waits(ctx: &Ctx, db: &Db, before: Option<&Obj>, after: &Obj) -> Result<(), Error> {
    let until = waits_until(&after.data);
    let was = before.and_then(|b| waits_until(&b.data));
    if on(&after.data, "emergency") || until == was {
        return Ok(());
    }
    match until {
        None => {
            cancel_events(db, &wait_key(&after.id)).await?;
        }
        Some(until) => {
            let mut input = ScheduledEventInput::new(wait_key(&after.id), BLOCK_EVENT, EventAt::Text(until));
            input.record_kind = Some(CALL.into());
            input.record_id = Some(after.id.clone());
            input.data = Some(object(json!({ "callId": after.id, "phase": "give-up" })));
            input.now = Some(ctx.now());
            input.tool = Some(BLOCK_TOOL.into());
            schedule_event(db, &input).await?;
        }
    }
    Ok(())
}

pub const BLOCK_LEAD_MS: i64 = 30_000;

fn metered_from(call: &JsonObject) -> Option<&Value> {
    let from = if call.get("callType").and_then(Value::as_str) == Some("ai") { "answererLeftAt" } else { "answeredAt" };
    nn(call.get(from))
}

pub fn metered(call: &JsonObject, leg: Option<usize>) -> bool {
    if on(call, "emergency") || on(call, "logged") || call.get("ownCarrier") == Some(&Value::Bool(true)) {
        return false;
    }
    let Some(n) = leg else {
        return call.get("direction").and_then(Value::as_str) == Some("outbound")
            && (call.get("callType").and_then(Value::as_str) != Some("ai") || (metered_from(call).is_some() && others_on(call, None)))
            && nn(call.get("reservationId")).is_some();
    };
    let legs = legs_of(call);
    let Some(l) = legs.get(n).and_then(Value::as_object) else { return false };
    l.contains_key("item")
        && nn(l.get("reservationId")).is_some()
        && l.contains_key("at")
        && !l.contains_key("seconds")
        && matches!(l.get("state").and_then(Value::as_str), Some("ringing") | Some("connected"))
}

pub fn covered_seconds(call: &JsonObject, leg: Option<usize>) -> i64 {
    let later = match leg {
        None => call.get("blockHolds").and_then(Value::as_array).map(Vec::len),
        Some(n) => legs_of(call).get(n).and_then(|l| l.get("blockHolds")).and_then(Value::as_array).map(Vec::len),
    };
    PRICE_CALL_BLOCK_MINUTES * 60 * (1 + later.unwrap_or(0) as i64)
}

pub fn covered_until(call: &JsonObject, leg: Option<usize>) -> Option<f64> {
    let from = match leg {
        None => metered_from(call).cloned(),
        Some(n) => Some(legs_of(call).get(n).and_then(|l| nn(l.get("at"))).cloned().unwrap_or(Value::Null)),
    };
    if is_null(from.as_ref()) {
        return None;
    }
    Some(parse_ms(from.as_ref()) + (covered_seconds(call, leg) * 1000) as f64)
}

fn event_at(ms: f64) -> EventAt {
    if ms.is_finite() { EventAt::Ms(ms as i64) } else { EventAt::Text("Invalid Date".into()) }
}

pub async fn plan_block(ctx: &Ctx, db: &Db, id: &str, call: &JsonObject, phase: &str, leg: Option<usize>) -> Result<(), Error> {
    let Some(covered) = covered_until(call, leg) else { return Ok(()) };
    let item = match leg {
        None => nn(call.get("item")).cloned(),
        Some(n) => legs_of(call).get(n).and_then(|l| nn(l.get("item"))).cloned(),
    }
    .unwrap_or_else(|| json!("voice.out"));
    let mut data = JsonObject::new();
    data.insert("callId".into(), json!(id));
    data.insert("phase".into(), json!(phase));
    data.insert("item".into(), item);
    if let Some(n) = leg {
        data.insert("leg".into(), json!(n));
    }
    let at = if phase == "end" { covered } else { covered - BLOCK_LEAD_MS as f64 };
    let mut input = ScheduledEventInput::new(block_key(id, leg), BLOCK_EVENT, event_at(at));
    input.record_kind = Some(CALL.into());
    input.record_id = Some(id.to_owned());
    input.data = Some(data);
    input.now = Some(ctx.now());
    input.tool = Some(BLOCK_TOOL.into());
    schedule_event(db, &input).await
}

pub async fn call_blocks(ctx: &Ctx, db: &Db, before: Option<&Obj>, after: &Obj) -> Result<(), Error> {
    let next = &after.data;
    let was = before.map(|b| &b.data);
    let runs = |call: &JsonObject| metered(call, None) && !over(call) && metered_from(call).is_some();
    match (was.is_some_and(runs), runs(next)) {
        (false, true) => plan_block(ctx, db, &after.id, next, "reserve", None).await?,
        (true, false) => {
            cancel_events(db, &block_key(&after.id, None)).await?;
        }
        _ => {}
    }
    for n in 0..legs_of(next).len() {
        let paying = metered(next, Some(n)) && !over(next);
        let paid = was.is_some_and(|w| metered(w, Some(n)) && !over(w));
        if paying && !paid {
            plan_block(ctx, db, &after.id, next, "reserve", Some(n)).await?;
        } else if !paying && paid {
            cancel_events(db, &block_key(&after.id, Some(n))).await?;
        }
    }
    Ok(())
}

pub fn minutes_of(seconds: f64) -> i64 {
    (seconds.max(0.0) / 60.0).ceil() as i64
}

pub fn quote_with(guide: Option<&GuidePrice>, item: &str, units: f64, fallback: f64) -> f64 {
    match guide {
        None => fallback,
        Some(price) => price(item, units).map(|v| v as f64).unwrap_or(0.0),
    }
}

pub fn quote(deps: &Deps, item: &str, units: f64, fallback: f64) -> f64 {
    quote_with(deps.guide_price().as_ref(), item, units, fallback)
}

pub fn block_item(value: &Value) -> String {
    let ok = value.as_str().and_then(|s| s.strip_prefix("voice.out")).is_some_and(|rest| {
        rest.is_empty()
            || rest.strip_prefix('.').is_some_and(|rest| rest.split('.').all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')))
    });
    if ok { value.as_str().unwrap_or("voice.out").to_owned() } else { "voice.out".to_owned() }
}

pub fn block_guide_with(guide: Option<&GuidePrice>, item: &str) -> f64 {
    quote_with(guide, item, PRICE_CALL_BLOCK_MINUTES as f64, (PRICE_CALL_MINUTE * PRICE_CALL_BLOCK_MINUTES) as f64)
}

pub const UNPRICED_CALL: &str = "voice.out.unpriced";

fn plus_one_home(to: &str) -> bool {
    let b = to.as_bytes();
    b.len() > 2 && to.starts_with("+1") && b[2].is_ascii_digit() && matches!(phone_country(to).as_deref().unwrap_or("US"), "US" | "CA")
}

const ABOVE_THE_BOOK: [&str; 2] = ["+1907", "+1867"];

fn imported_there(prices: &dyn ReservationRoutes, country: Option<&str>, prefix: &str) -> bool {
    let scope = match country {
        None => "voice:*".to_owned(),
        Some(country) => format!("voice:{country}"),
    };
    match prices.imported(&scope) {
        Some(imported) => imported,
        None => prices.imports(prefix),
    }
}

pub fn with_routes<T>(read: impl FnOnce(Option<&dyn ReservationRoutes>) -> T) -> T {
    match crate::common::platform().ok().and_then(|p| p.seams.find::<dyn Reservations>()) {
        Some(reservations) => read(reservations.routes()),
        None => read(None),
    }
}

pub fn call_out_item_with(prices: Option<&dyn ReservationRoutes>, to: &str, from: Option<&str>) -> String {
    let Some(prices) = prices else { return "voice.out".to_owned() };
    if let Some(route) = prices.route("voice.out", to, from) {
        return route;
    }
    let country = phone_country(to).unwrap_or_else(|| "US".to_owned());
    if plus_one_home(to) && !ABOVE_THE_BOOK.iter().any(|area| to.starts_with(area)) && !imported_there(prices, Some(&country), "voice.out") {
        "voice.out".to_owned()
    } else {
        UNPRICED_CALL.to_owned()
    }
}

pub fn call_out_item(deps: &Deps, to: &str, from: Option<&str>) -> String {
    deps.with_prices(|prices| call_out_item_with(prices, to, from))
}

pub const DETECTION: &str = "voice.amd";

pub const APP_LEG: &str = "voice.app";
pub const SIP_MINUTE: &str = "voice.sip";

pub fn sip_call(reference: Option<&str>) -> bool {
    reference.is_some_and(|r| r.starts_with("sip:"))
}

pub const CONFERENCE: &str = "voice.conference";

fn conference_item(region: Option<&str>) -> String {
    match region {
        None => CONFERENCE.to_owned(),
        Some(region) => format!("{CONFERENCE}.{region}"),
    }
}

pub const SIP_LEG: &str = "sip";

pub fn call_in_item(deps: &Deps, to: &str, country: Option<&str>, type_: Option<&str>) -> String {
    let toll_free = type_ == Some("toll-free") || (type_.is_none() && is_toll_free(to));
    let legacy = if toll_free { "voice.tollfree.in" } else { "voice.in" };
    deps.with_prices(|prices| {
        let (Some(prices), Some(country)) = (prices, country) else { return legacy.to_owned() };
        if country.to_uppercase() == "US" {
            return legacy.to_owned();
        }
        if country.to_uppercase() == "CA" && !imported_there(prices, Some("CA"), "voice.in") {
            return legacy.to_owned();
        }
        format!("voice.in.{}.{}", country.to_lowercase(), if toll_free { "tollfree" } else { type_.unwrap_or("local") })
    })
}

pub fn is_recorded(call: &JsonObject) -> bool {
    state_of(call, "recording") == "recording" || (on(call, "nativeTranscript") && state_of(call, "transcription") == "pending")
}

const NOTICE_VOICES: [(&str, &str, &str); 9] = [
    ("en", "en-US", "Telnyx.KokoroTTS.af"),
    ("ar", "arb", "AWS.Polly.Zeina"),
    ("de", "de-DE", "AWS.Polly.Marlene"),
    ("es", "es-ES", "AWS.Polly.Conchita"),
    ("fr", "fr-FR", "AWS.Polly.Celine"),
    ("it", "it-IT", "AWS.Polly.Carla"),
    ("nl", "nl-NL", "AWS.Polly.Lotte"),
    ("pt", "pt-BR", "AWS.Polly.Vitoria"),
    ("ru", "ru-RU", "AWS.Polly.Tatyana"),
];

pub fn notice_languages() -> Vec<&'static str> {
    NOTICE_VOICES.iter().map(|(language, ..)| *language).collect()
}

pub fn notice_kept(recording: &Value) -> Value {
    let is = |key: &str| recording.get(key).is_some_and(truthy);
    match recording.get("noticeWords") {
        Some(words) => words.clone(),
        None if is("record") => json!({ "text": "This call is recorded.", "language": "en" }),
        None if is("transcribe") => json!({ "text": "This call is transcribed.", "language": "en" }),
        None => Value::Null,
    }
}

pub fn notice_words(number: &JsonObject) -> Value {
    let Some(recording) = number.get("recording") else { return Value::Null };
    if ["record", "transcribe"].iter().any(|key| recording.get(key).is_some_and(truthy)) { notice_kept(recording) } else { Value::Null }
}

pub struct Notice<'a> {
    pub text: &'a str,
    pub language: &'static str,
    pub voice: &'static str,
}

pub fn notice_said(notice: Option<&Value>) -> Option<Notice<'_>> {
    let text = match notice? {
        Value::Bool(true) => "This call is recorded.",
        words => words.get("text")?.as_str().filter(|text| !text.is_empty())?,
    };
    let asked = notice?.get("language").and_then(Value::as_str);
    let (_, language, voice) = NOTICE_VOICES.iter().find(|(name, ..)| Some(*name) == asked).unwrap_or(&NOTICE_VOICES[0]);
    Some(Notice { text, language, voice })
}

pub fn notice_twiml(notice: Option<&Value>) -> Option<String> {
    let said = notice_said(notice)?;
    let language = match said.language {
        "en-US" => String::new(),
        "arb" => " language=\"arb\" voice=\"Polly.Zeina\"".to_owned(),
        language => format!(" language=\"{language}\""),
    };
    Some(format!("<Say{language}>{}</Say>", escape_html(said.text)))
}

pub fn recording_out(call: &JsonObject) -> Value {
    let recording = call.get("recording").cloned().unwrap_or(Value::Null);
    let state = state_of(call, "recording");
    if state == "stopped" && on(call, "endedAt") && !on(call, "recordingFileId") && nn(call.get("recordingStoppedAt")).is_some_and(|at| number_of(Some(at)) == 0.0) {
        let mut out = object(recording);
        out.insert("state".into(), json!("off"));
        return Value::Object(out);
    }
    if !on(call, "recordingFailed") || on(call, "recordingFileId") || state == "expired" || state == "not-consented" {
        return recording;
    }
    let mut out = object(recording);
    out.insert("state".into(), json!(if state == "stopped" { "stopped" } else { "failed" }));
    out.insert("unavailable".into(), Value::Bool(true));
    Value::Object(out)
}

pub const CALLS_ADD: &str = "conversations.calls.add";

pub async fn call_in_conversation(ctx: &Ctx, id: &str, d: &JsonObject) -> Result<Option<String>, Error> {
    let here = here(ctx)?;
    let d = &with_audio(here.db, &here.where_, d).await?;
    let conversation = || d.get("conversationId").and_then(Value::as_str).map(str::to_owned);
    let status = text(d, "status");
    if is_null(d.get("contactId")) || status == "blocked" || status == "queued" {
        return Ok(conversation());
    }
    let none = no_voicemail(d);
    let result = result_of(d);
    let recording = recording_out(d);
    let recording_state = recording.get("state").and_then(Value::as_str).unwrap_or("");
    let unavailable = recording.get("unavailable").is_some_and(truthy);
    let kept = (recording_state == "recording" || recording_state == "stopped") && (result != "missed" || nn(d.get("recordingFileId")).is_some());
    let transcript = match state_of(d, "transcription") {
        "ready" | "stopped" => {
            let joined = segments_of(d).iter().map(|s| js_text(s.get("text"))).collect::<Vec<_>>().join(" ");
            if joined.is_empty() { Value::Null } else { Value::String(joined) }
        }
        _ => Value::Null,
    };
    let talked = number_of(d.get("talkedSeconds"));
    let voicemail_seconds = nn(d.get("voicemail")).and_then(|v| nn(v.get("seconds"))).and_then(Value::as_f64).unwrap_or(0.0);
    let has_recording = !unavailable && ((kept && talked > 0.0) || (status == "voicemail" && voicemail_seconds > 0.0 && state_of(d, "recording") != "expired"));
    let mut call = JsonObject::new();
    call.insert("callId".into(), json!(id));
    put(&mut call, "direction", d.get("direction"));
    call.insert("result".into(), json!(result));
    put(&mut call, "durationSeconds", d.get("durationSeconds"));
    put(&mut call, "answeredBy", d.get("answeredBy"));
    put(&mut call, "answeredAt", nn(d.get("answeredAt")));
    if d.get("direction").and_then(Value::as_str) == Some("outbound") {
        put(&mut call, "placedBy", d.get("userId"));
    } else {
        call.insert("placedBy".into(), Value::Null);
    }
    call.insert("recording".into(), Value::Bool(has_recording));
    call.insert("transcript".into(), transcript);
    put(&mut call, "outcome", d.get("outcome"));
    if let Some(notes) = nn(d.get("notes")).filter(|n| truthy(n)) {
        call.insert("notes".into(), notes.clone());
    }
    put(&mut call, "spam", d.get("spam"));
    put(&mut call, "logged", d.get("logged"));
    if unavailable {
        call.insert("recordingUnavailable".into(), Value::Bool(true));
    }
    if none {
        call.insert("noVoicemail".into(), Value::Bool(true));
    }
    let shown_state = match recording_state {
        "recording" => "kept",
        "off" => "none",
        other => other,
    };
    call.insert("recordingState".into(), match recording.get("state") {
        Some(Value::String(_)) => json!(shown_state),
        other => other.cloned().unwrap_or(Value::Null),
    });
    put(&mut call, "transcriptNote", d.get("transcription").and_then(|t| t.get("reason")));
    call.insert("byAiAgent".into(), Value::Bool(by_ai_agent(d)));
    if let Some(name) = nn(d.get("aiAgentName")) {
        call.insert("aiAgentName".into(), name.clone());
    }
    let mut input = Map::new();
    put(&mut input, "contactId", d.get("contactId"));
    if !is_null(d.get("channelAccountId")) {
        put(&mut input, "channelAccountId", d.get("channelAccountId"));
    }
    put(&mut input, "fromChatId", d.get("fromChatId"));
    input.insert("kind".into(), json!(if status == "voicemail" && !none { "voicemail" } else { "call" }));
    let from = [d.get("from"), d.get("callerId")].into_iter().flatten().find(|v| truthy(v)).cloned().unwrap_or_else(|| json!("unknown"));
    input.insert("from".into(), from);
    input.insert("to".into(), d.get("to").filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!("unknown")));
    put(&mut input, "at", d.get("startedAt"));
    input.insert("call".into(), Value::Object(call));
    match ctx.tools().call(CALLS_ADD, Value::Object(input)).await? {
        CallResult::Ok { data, .. } => Ok(match data.get("conversationId").and_then(Value::as_str) {
            Some(id) => Some(id.to_owned()),
            None => conversation(),
        }),
        CallResult::Err(_) => Ok(conversation()),
    }
}

fn js_text(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        other => js_string(other),
    }
}

pub struct DropEntry<'a> {
    pub id: &'a str,
    pub contact_id: &'a str,
    pub channel_account_id: Option<&'a str>,
    pub from: &'a str,
    pub to: &'a str,
    pub at: &'a str,
    pub status: &'a str,
    pub status_detail: Option<&'a str>,
    pub placed_by: Option<&'a str>,
}

pub async fn drop_in_conversation(ctx: &Ctx, drop: &DropEntry<'_>) -> Result<Option<String>, Error> {
    let mut input = Map::new();
    input.insert("contactId".into(), json!(drop.contact_id));
    if let Some(channel_account_id) = drop.channel_account_id {
        input.insert("channelAccountId".into(), json!(channel_account_id));
    }
    input.insert("kind".into(), json!("voicemail"));
    input.insert("from".into(), json!(if drop.from.is_empty() { "unknown" } else { drop.from }));
    input.insert("to".into(), json!(if drop.to.is_empty() { "unknown" } else { drop.to }));
    input.insert("at".into(), json!(drop.at));
    input.insert("statusDetail".into(), json!(drop.status_detail));
    input.insert("call".into(), json!({ "callId": drop.id, "direction": "outbound", "result": drop.status, "placedBy": drop.placed_by }));
    match ctx.tools().call(CALLS_ADD, Value::Object(input)).await? {
        CallResult::Ok { data, .. } => Ok(data.get("id").and_then(Value::as_str).map(str::to_owned)),
        CallResult::Err(_) => Ok(None),
    }
}

pub fn is_toll_free(to: &str) -> bool {
    to.strip_prefix("+18").is_some_and(|rest| ["00", "33", "44", "55", "66", "77", "88"].iter().any(|p| rest.starts_with(p)))
}

pub fn transcript_at_end(call: &JsonObject) -> JsonObject {
    let unconsented = state_of(call, "recording") == "not-consented";
    let state = state_of(call, "transcription");
    let transcribed = !unconsented && (state == "pending" || state == "stopped");
    let legacy_missing = transcribed && legacy_without_words(call);
    let ready = transcribed && !legacy_missing && !(on(call, "nativeTranscript") && !by_ai_agent(call)) && heard_words(call);
    let transcription = if unconsented && state == "pending" {
        json!({ "state": "skipped", "reason": "Nobody on the call agreed to the recording, so nothing was kept." })
    } else if legacy_missing {
        no_delivered_transcript()
    } else if ready {
        let mut out = JsonObject::new();
        out.insert("state".into(), json!("ready"));
        put(&mut out, "reason", call.get("transcription").and_then(|t| t.get("reason")));
        Value::Object(out)
    } else {
        call.get("transcription").cloned().unwrap_or(Value::Null)
    };
    let words = left_words(call);
    let mut out = JsonObject::new();
    out.insert("transcription".into(), transcription);
    if ready {
        out.insert("summary".into(), Value::String(summary_of(&words)));
    } else {
        put(&mut out, "summary", call.get("summary"));
    }
    out
}

pub fn is_agent_leg(leg: &Value) -> bool {
    leg.get("to").and_then(Value::as_str).is_some_and(|to| to.starts_with("sip:"))
}

pub fn joined_later(leg: &Value) -> bool {
    matches!(leg.get("kind").and_then(Value::as_str), Some("transfer" | "participant"))
}

pub fn agent_left_second(call: &JsonObject) -> Option<f64> {
    let [answered, left, ended] = ["answeredAt", "answererLeftAt", "endedAt"].map(|key| nn(call.get(key)).map(|at| parse_ms(Some(at))));
    let stayed = legs_of(call).iter().any(|leg| joined_later(leg) && matches!(leg.get("state").and_then(Value::as_str), Some("connected" | "ended")));
    (agent_writes(call) && stayed && ended? - left? > 2000.0).then_some(js_max(0.0, js_round((left? - answered?) / 1000.0)))
}

pub fn agents_ring(call: &JsonObject, now: i64) -> Option<&Value> {
    let rung = |leg: &&Value| parse_ms(leg.get("ringsUntil")) > now as f64 && leg.get("seconds").is_none() && matches!(leg.get("state").and_then(Value::as_str), Some("ringing" | "connected"));
    legs_of(call).iter().find(rung).filter(|_| nn(call.get("conferenceAt")).is_none() && is_null(call.get("endedAt")))
}

pub fn others_on(call: &JsonObject, leaving: Option<&str>) -> bool {
    let contact = call.get("to").and_then(Value::as_str);
    legs_of(call).iter().any(|leg| {
        let to = leg.get("to").and_then(Value::as_str);
        let state = leg.get("state").and_then(Value::as_str);
        let later = joined_later(leg);
        (leaving.is_none() || to != leaving) && (later || to != contact) && (leg.get("ringsUntil").is_none() || leg.get("at").is_some()) && (state == Some("connected") || (later && state == Some("ringing")))
    })
}

pub fn only_agent_on(call: &JsonObject) -> bool {
    let agent = legs_of(call).into_iter().find(|leg| is_agent_leg(leg) && leg.get("state").and_then(Value::as_str) == Some("connected"));
    agent.is_some_and(|leg| !others_on(call, leg.get("to").and_then(Value::as_str)))
}

pub fn left_by(call: &JsonObject, to: &str, now: &str) -> JsonObject {
    let mut next = call.clone();
    for leg in next.get_mut("legs").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
        if leg.get("to").and_then(Value::as_str) == Some(to) && leg.get("state").and_then(Value::as_str) == Some("connected") {
            leg.insert("state".into(), json!("ended"));
        }
    }
    let answerer = |leg: &Value| !joined_later(leg) && leg.get("to").and_then(Value::as_str) == Some(to) && leg.get("state").and_then(Value::as_str) == Some("connected");
    if nn(call.get("answererLeftAt")).is_none() && legs_of(call).iter().any(answerer) {
        next.insert("answererLeftAt".into(), json!(now));
    }
    next
}

pub fn end_patch(call: &JsonObject, now: &str, talked: f64) -> JsonObject {
    let status = match call.get("status").and_then(Value::as_str) {
        Some("in-progress") => json!("completed"),
        Some("ringing") => json!("missed"),
        Some("queued") => json!("failed"),
        _ => call.get("status").cloned().unwrap_or(Value::Null),
    };
    let at_end = transcript_at_end(call);
    let legs: Vec<Value> = legs_of(call)
        .iter()
        .cloned()
        .map(|leg| match leg.get("state").and_then(Value::as_str) {
            Some("connected") | Some("ringing") => {
                let mut l = object(leg);
                l.insert("state".into(), json!("ended"));
                Value::Object(l)
            }
            _ => leg,
        })
        .collect();
    let duration = if was_answered(call) {
        js_number_value(talked)
    } else {
        nn(call.get("voicemail")).and_then(|v| nn(v.get("seconds"))).cloned().unwrap_or(json!(0))
    };
    let mut out = JsonObject::new();
    out.insert("status".into(), status);
    out.insert("endedAt".into(), json!(now));
    out.insert("talkedSeconds".into(), js_number_value(talked));
    out.insert("durationSeconds".into(), duration);
    put(&mut out, "transcription", at_end.get("transcription"));
    put(&mut out, "summary", at_end.get("summary"));
    out.insert("legs".into(), Value::Array(legs));
    out
}

fn metric_status(call: &JsonObject) -> Value {
    json!(match result_of(call) {
        "voicemail" if is_null(call.get("voicemail")) => "missed",
        "rejected" => "blocked",
        result @ ("answered" | "voicemail" | "busy" | "failed" | "blocked") => result,
        _ => "missed",
    })
}

fn over(call: &JsonObject) -> bool {
    !is_null(call.get("endedAt")) || matches!(call.get("status").and_then(Value::as_str), Some("blocked") | Some("rejected") | Some("failed"))
}

async fn call_fact(db: &Db, obj: &Obj) -> Result<JsonObject, Error> {
    let call = &obj.data;
    let where_ = obj.where_();
    let tracked = if on(call, "trackingSourceId") {
        load(db, &where_, SOURCE, &js_string(call.get("trackingSourceId")), LoadOptions { lock: false, trash: true }).await?
    } else {
        None
    };
    let first_ask = !is_null(call.get("contactId")) && obj.sub_account_id.is_some();
    let mut none_earlier = false;
    if first_ask {
        let rows = db
            .query(
                "SELECT 1 AS one FROM phone.objects WHERE account_id = $1 AND sub_account_id = $2 AND kind = 'call' AND id <> $3 AND data ->> 'contactId' = $4\n               AND (data ->> 'startedAt' < $5 OR (data ->> 'startedAt' = $5 AND id < $3)) LIMIT 1",
                &[
                    Param::from(obj.account_id.as_str()),
                    Param::from(obj.sub_account_id.as_deref().unwrap_or("")),
                    Param::from(obj.id.as_str()),
                    text_param(call.get("contactId")),
                    text_param(call.get("startedAt")),
                ],
            )
            .await?;
        none_earlier = rows.is_empty();
    }
    let source = nn(call.get("source"))
        .and_then(|s| nn(s.get("source")))
        .cloned()
        .or_else(|| tracked.as_ref().and_then(|t| nn(t.data.get("name")).cloned()))
        .unwrap_or(Value::Null);
    let mut out = JsonObject::new();
    out.insert("callId".into(), json!(obj.id));
    put(&mut out, "startedAt", call.get("startedAt"));
    put(&mut out, "contactId", call.get("contactId"));
    put(&mut out, "direction", call.get("direction"));
    out.insert("status".into(), metric_status(call));
    out.insert("source".into(), source);
    put(&mut out, "numberId", call.get("channelAccountId"));
    put(&mut out, "userId", nn(call.get("answeredBy")).or(call.get("userId")));
    if !was_answered(call) {
        out.insert("talkSeconds".into(), json!(0));
    } else {
        put(&mut out, "talkSeconds", call.get("talkedSeconds"));
    }
    out.insert("firstCall".into(), Value::Bool(call.get("direction").and_then(Value::as_str) == Some("inbound") && !is_null(call.get("contactId")) && first_ask && none_earlier));
    put(&mut out, "callStatus", call.get("status"));
    out.insert("callType".into(), json!(if by_ai_agent(call) { "ai" } else { "human" }));
    out.insert("agentId".into(), nn(call.get("aiAgentId")).cloned().unwrap_or(Value::Null));
    let ring_first = match call.get("ringFirst") {
        None => Value::Null,
        Some(ring) => {
            let mut r = JsonObject::new();
            put(&mut r, "userId", ring.get("userId"));
            r.insert("contactCalled".into(), Value::Bool(nn(call.get("contactRef")).is_some()));
            Value::Object(r)
        }
    };
    out.insert("ringFirst".into(), ring_first);
    Ok(out)
}

fn text_param(v: Option<&Value>) -> Param {
    match v {
        None | Some(Value::Null) => Param::Null,
        Some(Value::String(s)) => Param::from(s.as_str()),
        other => Param::Text(js_string(other)),
    }
}

pub async fn voicemail_users(db: &Db, where_: &Where, call: &JsonObject) -> Result<Vec<String>, Error> {
    let legs: Vec<String> = legs_of(call).iter().filter_map(|l| l.get("userId").and_then(Value::as_str).map(str::to_owned)).collect();
    let place = Place { account_id: where_.account_id.clone(), sub_account_id: where_.sub_account_id.clone().unwrap_or_default() };
    let rang: Vec<String> = staff_here(db, &place, &legs).await?.into_iter().map(|(id, _)| id).collect();
    let number = match call.get("channelAccountId").and_then(Value::as_str) {
        None => None,
        Some(id) => load(db, where_, NUMBER, id, LoadOptions::default()).await?,
    };
    let ring = number.as_ref().and_then(|n| n.data.get("routing")).and_then(|r| r.get("ring"));
    let routed: Vec<String> = match ring.and_then(|r| r.get("kind")).and_then(Value::as_str) {
        Some("user") => ring.and_then(|r| r.get("userId")).and_then(Value::as_str).map(|u| vec![u.to_owned()]).unwrap_or_default(),
        Some("users") => ring.and_then(|r| r.get("userIds")).and_then(Value::as_array).map(|l| l.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
        _ => ring.and_then(|r| r.get("told")).and_then(Value::as_array).map(|l| l.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
    };
    let routing = number.as_ref().and_then(|n| n.data.get("routing"));
    let steps = ["ring", "unanswered", "outsideHours"].iter().filter_map(|step| nn(routing?.get(step)));
    let rung = steps.filter(|step| step.get("number").is_some_and(|to| legs_of(call).iter().any(|leg| leg.get("to") == Some(to))));
    let told: Vec<String> = rung.filter_map(|step| step.get("told")?.as_array()).flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    let numbers: Vec<String> = number.as_ref().and_then(|n| n.data.get("userIds")).and_then(Value::as_array).map(|l| l.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for user in (if rang.is_empty() { routed } else { rang }).into_iter().chain(told).chain(numbers) {
        if !out.contains(&user) {
            out.push(user);
        }
    }
    Ok(out)
}

fn missed(call: &JsonObject) -> bool {
    let rang_out = |leg: &Value| leg.get("state").and_then(Value::as_str) == Some("no-answer");
    call.get("direction").and_then(Value::as_str) == Some("inbound")
        && !on(call, "logged")
        && match call.get("status").and_then(Value::as_str) {
            Some("voicemail") => !was_answered(call) && legs_of(call).iter().any(rang_out),
            _ => result_of(call) == "missed" && (!by_ai_agent(call) || sip_call(nn(call.get("carrierRef")).and_then(Value::as_str)) || legs_of(call).iter().any(|leg| nn(leg.get("userId")).is_some() || leg.get("kind").and_then(Value::as_str) == Some("forward"))),
        }
}

fn told_late(ctx: &Ctx, call: &JsonObject) -> bool {
    call.get("endedAt").and_then(Value::as_str).and_then(date_parse).is_some_and(|at| ctx.now() - at > 3_600_000)
}

async fn missed_call(ctx: &Ctx, db: &Db, before: Option<&Obj>, after: &Obj) -> Result<(), Error> {
    if !missed(&after.data) || told_late(ctx, &after.data) || before.is_some_and(|was| missed(&was.data)) {
        return Ok(());
    }
    let users = voicemail_users(db, &after.where_(), &after.data).await?;
    let notify = json!({ "userIds": users, "module": "phone", "kind": "message.new", "title": "Missed call", "recordId": after.id, "recordKind": CALL });
    event(ctx, "phone.call.missed", json!({ "callId": after.id, "userIds": users, "contactId": after.get("contactId"), "notify": notify }), Some(&after.id));
    Ok(())
}

fn call_event(ctx: &Ctx, type_: &str, id: &str, data: JsonObject) {
    let mut input = BusinessEventInput::new(type_, data);
    input.record_kind = Some(CALL.into());
    input.record_id = Some(id.to_owned());
    ctx.activity.event(input);
}

async fn called_by(db: &Db, call: &Obj) -> Result<Value, Error> {
    let Some(sub_account_id) = call.sub_account_id.clone() else { return Ok(Value::Null) };
    maker_of(db, &Place { sub_account_id, account_id: call.account_id.clone() }, &line_kind(CALL), &call.id).await
}

pub async fn call_facts(ctx: &Ctx, db: &Db, before: Option<&Obj>, after: &Obj) -> Result<(), Error> {
    if on(&after.data, "logged") || !over(&after.data) {
        return Ok(());
    }
    let fact = call_fact(db, after).await?;
    if let Some(was) = before
        && over(&was.data)
    {
        let earlier = call_fact(db, was).await?;
        if stringify(&Value::Object(earlier)) == stringify(&Value::Object(fact.clone())) {
            return Ok(());
        }
        call_event(ctx, "calls.updated", &after.id, fact);
        return Ok(());
    }
    let mut ended = fact;
    ended.insert("by".into(), called_by(db, after).await?);
    if told_late(ctx, &after.data) {
        ended.insert("late".into(), json!(true));
    }
    call_event(ctx, "calls.ended", &after.id, ended);
    Ok(())
}

pub async fn source_facts(ctx: &Ctx, db: &Db, before: Option<&Obj>, after: &Obj) -> Result<(), Error> {
    let Some(before) = before else { return Ok(()) };
    if before.data.get("name") == after.data.get("name") {
        return Ok(());
    }
    source_call_facts(ctx, db, after).await
}

pub async fn source_call_facts(ctx: &Ctx, db: &Db, after: &Obj) -> Result<(), Error> {
    let Some(sub) = after.sub_account_id.as_deref() else { return Ok(()) };
    let rows = db
        .query(
            "SELECT id FROM phone.objects WHERE account_id = $1 AND sub_account_id = $2 AND kind = 'call' AND data ->> 'trackingSourceId' = $3 ORDER BY created_at, id",
            &[Param::from(after.account_id.as_str()), Param::from(sub), Param::from(after.id.as_str())],
        )
        .await?;
    let where_ = after.where_();
    for row in rows {
        let id = row.string("id");
        let Some(call) = load(db, &where_, CALL, &id, LoadOptions { lock: false, trash: true }).await? else { continue };
        if on(&call.data, "logged") || !over(&call.data) {
            continue;
        }
        let fact = call_fact(db, &call).await?;
        call_event(ctx, "calls.updated", &call.id, fact);
    }
    Ok(())
}

fn spoken_lines(call: &JsonObject) -> String {
    let mut lines: Vec<(&str, Value, String)> = Vec::new();
    for segment in segments_of(call) {
        let who = match segment["speaker"].as_str() {
            Some("contact") => "Contact: ",
            Some("user") => "Team: ",
            _ if agent_writes(call) => "AI agent: ",
            _ => "",
        };
        let (user, text) = (segment["userId"].clone(), js_text(segment.get("text")));
        match lines.last_mut() {
            Some((last, by, said)) if *last == who && *by == user => *said = format!("{said} {text}"),
            _ => lines.push((who, user, text)),
        }
    }
    lines.iter().map(|(who, _, said)| format!("{who}{said}")).collect::<Vec<_>>().join("\n")
}

pub async fn transcript_ready(ctx: &Ctx, db: &Db, before: Option<&Obj>, after: &Obj) -> Result<(), Error> {
    let next = &after.data;
    if state_of(next, "transcription") != "ready" || before.is_some_and(|b| state_of(&b.data, "transcription") == "ready") {
        return Ok(());
    }
    let mut data = JsonObject::new();
    data.insert("callId".into(), json!(after.id));
    put(&mut data, "contactId", next.get("contactId"));
    data.insert("transcript".into(), Value::String(spoken_lines(next)));
    data.insert("by".into(), called_by(db, after).await?);
    call_event(ctx, "calls.transcript-ready", &after.id, data);
    Ok(())
}

pub fn native_dial_ended(ctx: &Ctx, before: Option<&Obj>, after: &Obj) {
    let call = &after.data;
    if on(call, "nativePhoneFirst") && on(call, "endedAt") && !on(call, "answeredAt") && !before.is_some_and(|b| on(&b.data, "endedAt")) {
        event(ctx, "phone.call.native-dial-ended", json!({}), Some(&after.id));
    }
}

pub async fn after_call_write(ctx: &Ctx, db: &Db, before: Option<&Obj>, after: &Obj) -> Result<(), Error> {
    call_facts(ctx, db, before, after).await?;
    missed_call(ctx, db, before, after).await?;
    transcript_ready(ctx, db, before, after).await?;
    native_dial_ended(ctx, before, after);
    call_blocks(ctx, db, before, after).await?;
    call_waits(ctx, db, before, after).await
}

pub fn ended_event(ctx: &Ctx, id: &str, call: &JsonObject, status: &str, talked: f64) {
    let mut data = JsonObject::new();
    data.insert("callId".into(), json!(id));
    data.insert("status".into(), json!(status));
    put(&mut data, "direction", call.get("direction"));
    data.insert("talkSeconds".into(), js_number_value(talked));
    data.insert("answered".into(), Value::Bool(was_answered(call)));
    put(&mut data, "contactId", call.get("contactId"));
    put(&mut data, "outcome", call.get("outcome"));
    event(ctx, "phone.call.ended", Value::Object(data), Some(id));
}

pub const TRANSCRIPT_ITEM: &str = "voice.transcript";
pub const LIVE_TRANSCRIPT_ITEM: &str = "voice.transcript.live";

fn usage(pairs: Vec<(&str, Value)>) -> JsonObject {
    let mut out = JsonObject::new();
    for (k, v) in pairs {
        out.insert(k.into(), v);
    }
    out
}

pub async fn pay_transcript(ctx: &Ctx, id: &str, before: &JsonObject, next: JsonObject) -> Result<JsonObject, Error> {
    if state_of(&next, "transcription") != "ready" || state_of(before, "transcription") == "ready" || on(&next, "logged") {
        return Ok(next);
    }
    let live = next.contains_key("liveTranscript") && !agent_writes(&next);
    let item = if live { LIVE_TRANSCRIPT_ITEM } else { TRANSCRIPT_ITEM };
    let talked = number_of(next.get("talkedSeconds"));
    let talked = if agent_writes(&next) && nn(next.get("answeredAt")).is_some() && nn(next.get("endedAt")).is_some() {
        seconds_between(next.get("answeredAt"), nn(next.get("answererLeftAt")).or(next.get("endedAt")), talked)
    } else {
        talked
    };
    let transcribing = if live && !is_null(next.get("endedAt")) {
        let ended = parse_ms(next.get("endedAt"));
        let began = parse_ms(nn(next.get("liveTranscript")).or(next.get("endedAt")));
        js_max(0.0, js_round((ended - began) / 1000.0))
    } else {
        talked
    };
    let seconds = if on(&next, "nativeTranscript") && !by_ai_agent(&next) {
        nn(next.get("recordingFileSeconds")).and_then(Value::as_f64).unwrap_or(0.0)
    } else {
        let stopped = nn(next.get("recordingStoppedAt")).map(|v| number_of(Some(v))).unwrap_or(talked);
        js_min(js_min(talked, transcribing), stopped)
    };
    let minutes = js_max(1.0, minutes_f(seconds));
    let key = format!("transcript:{id}");
    if next.get("ownCarrier") == Some(&Value::Bool(true)) {
        charge(ctx, &key, usage(vec![("item", json!(item)), ("quantity", js_number_value(minutes)), ("ownAccount", json!(true))]), None)?;
        return Ok(next);
    }
    let held = ctx.services.reserve(ReserveRequest { item: item.to_owned(), units: minutes, sub_account_id: None, hold_days: None }).await?;
    if let Some(HeldReservation::Refused { reason, .. }) = &held {
        let mut out = next.clone();
        out.insert("segments".into(), json!([]));
        out.insert("summary".into(), Value::Null);
        out.insert("transcription".into(), json!({ "state": "skipped", "reason": wallet_stopped("The recording is kept, but no transcript was made", reason, None) }));
        return Ok(out);
    }
    let mut paid = usage(vec![("item", json!(item)), ("quantity", js_number_value(minutes))]);
    if let Some(HeldReservation::Reserved { id: held_id, .. }) = &held {
        paid.insert("reservationId".into(), json!(held_id));
    }
    charge(ctx, &key, paid, None)?;
    Ok(next)
}

pub const RECORDING_ITEM: &str = "voice.recording";

pub fn pay_recording(ctx: &Ctx, id: &str, call: &JsonObject, file: &str, seconds: f64) -> Result<(), Error> {
    let mut minutes = minutes_f(seconds);
    let first = nn(call.get("recordingFileSeconds")).filter(|_| nn(call.get("recordingFileId")).and_then(Value::as_str).is_some_and(|kept| kept != file)).map_or(0.0, |s| number_of(Some(s)));
    let end = nn(call.get("endedAt")).map_or(ctx.now() as f64, |at| parse_ms(Some(at)));
    let lasted = (end - parse_ms(nn(call.get("startedAt")))) / 1000.0;
    if first > 0.0 && first + seconds > lasted + 5.0 {
        minutes = minutes.min((minutes_f(lasted.max(first)) - minutes_f(first)).max(0.0));
    }
    if minutes == 0.0 || on(call, "emergency") || on(call, "logged") {
        return Ok(());
    }
    let mut paid = usage(vec![("item", json!(RECORDING_ITEM)), ("quantity", js_number_value(minutes))]);
    own_and_direction(call, &mut paid);
    charge(ctx, &format!("call:{id}:recording:{file}"), paid, None)
}

pub fn awaiting_end(call: &JsonObject, kinds: &[&str], to: Option<&str>, line: Option<&str>) -> Option<usize> {
    legs_of(call).iter().rposition(|leg| {
        leg.get("kind").and_then(Value::as_str).is_some_and(|k| kinds.contains(&k))
            && (leg.get("item").is_some() || !is_null(leg.get("userId")))
            && leg.get("seconds").is_none()
            && to.is_none_or(|to| leg.get("to").and_then(Value::as_str) == Some(to))
            && (leg.get("ringsUntil").is_none() || (line.is_some() && leg.get("ref").and_then(Value::as_str) == line))
    })
}

pub struct LegEnd<'a> {
    pub seconds: f64,
    pub state: &'a str,
    pub reference: Option<&'a str>,
    pub conference_region: Option<&'a str>,
}

fn own_and_direction(call: &JsonObject, out: &mut JsonObject) {
    if call.get("direction").and_then(Value::as_str) == Some("inbound") {
        out.insert("direction".into(), json!("inbound"));
    }
    if call.get("ownCarrier") == Some(&Value::Bool(true)) {
        out.insert("ownAccount".into(), json!(true));
    }
}

fn own_only(call: &JsonObject, out: &mut JsonObject) {
    if call.get("ownCarrier") == Some(&Value::Bool(true)) {
        out.insert("ownAccount".into(), json!(true));
    }
}

fn release_blocks(ctx: &Ctx, key: &str, item: &Value, holds: &[Value]) -> Result<(), Error> {
    static SCHEMA: std::sync::LazyLock<madops_base::z::Schema> = std::sync::LazyLock::new(usage_record);
    for (index, hold) in holds.iter().enumerate() {
        let key = format!("{key}:block:{}", index + 1);
        let release = json!({ "key": format!("phone:{key}"), "item": item, "quantity": 0, "reservationId": hold });
        let Ok(Value::Object(data)) = SCHEMA.parse(&release) else {
            return charge(ctx, &key, object(release), None);
        };
        ctx.activity.event(BusinessEventInput { schema_version: USAGE_SCHEMA_VERSION, ..BusinessEventInput::new(USAGE_RECORDED, data) });
    }
    Ok(())
}

pub fn leg_ended(ctx: &Ctx, id: &str, call: &JsonObject, n: usize, end: &LegEnd<'_>) -> Result<Vec<Value>, Error> {
    let legs = legs_of(call);
    let Some(leg) = legs.get(n) else { return Ok(legs.to_vec()) };
    if leg.get("seconds").is_some() || (leg.get("item").is_none() && is_null(leg.get("userId"))) {
        return Ok(legs.to_vec());
    }
    let minutes = minutes_f(end.seconds);
    let reference = match end.reference {
        Some(r) => Some(json!(r)),
        None => leg.get("ref").cloned(),
    };
    if let Some(item) = leg.get("item") {
        if let Some(holds) = leg.get("blockHolds").and_then(Value::as_array) {
            release_blocks(ctx, &format!("call:{id}:leg:{n}"), item, holds)?;
        }
        let hold = nn(leg.get("reservationId"));
        if hold.is_some() || minutes > 0.0 {
            let mut paid = usage(vec![("item", item.clone()), ("quantity", js_number_value(minutes))]);
            put(&mut paid, "reservationId", hold);
            put(&mut paid, "providerRef", reference.as_ref());
            own_only(call, &mut paid);
            charge(ctx, &format!("call:{id}:leg:{n}"), paid, None)?;
        }
    } else if minutes > 0.0 && !on(call, "emergency") && !on(call, "logged") {
        let mut paid = usage(vec![("item", json!(APP_LEG)), ("quantity", js_number_value(minutes))]);
        put(&mut paid, "providerRef", nn(reference.as_ref()));
        own_and_direction(call, &mut paid);
        charge(ctx, &format!("call:{id}:leg:{n}:app"), paid, None)?;
    }
    let minutes = match leg.get("at") {
        _ if leg.get("ringsUntil").is_none() => minutes,
        None => 0.0,
        Some(at) => minutes_f(seconds_between(Some(at), Some(&json!(madops_base::json::iso_ms(ctx.now()))), end.seconds)),
    };
    if matches!(leg.get("kind").and_then(Value::as_str), Some("transfer") | Some("participant")) && minutes > 0.0 {
        let mut paid = usage(vec![("item", json!(conference_item(end.conference_region))), ("quantity", js_number_value(minutes))]);
        own_and_direction(call, &mut paid);
        charge(ctx, &format!("call:{id}:leg:{n}:conference"), paid, None)?;
    }
    Ok(legs
        .iter()
        .enumerate()
        .map(|(i, l)| {
            if i != n {
                return l.clone();
            }
            let mut l = object(l.clone());
            l.insert("state".into(), json!(end.state));
            l.insert("seconds".into(), js_number_value(end.seconds));
            put(&mut l, "ref", reference.as_ref());
            Value::Object(l)
        })
        .collect())
}

pub fn settle_out(ctx: &Ctx, id: &str, call: &JsonObject, seconds: f64, conference_region: Option<&str>) -> Result<(), Error> {
    if on(call, "emergency") || on(call, "logged") || call.get("minutesSettled") == Some(&Value::Bool(true)) {
        return Ok(());
    }
    let minutes = minutes_f(seconds);
    let billed_as = nn(call.get("personRef")).or(call.get("carrierRef"));
    let item = nn(call.get("item")).cloned().unwrap_or_else(|| json!("voice.out"));
    if let Some(holds) = call.get("blockHolds").and_then(Value::as_array) {
        release_blocks(ctx, &format!("call:{id}"), &item, holds)?;
    }
    let reservation_id = nn(call.get("reservationId"));
    if reservation_id.is_some() || minutes > 0.0 {
        let mut paid = usage(vec![("item", item.clone()), ("quantity", js_number_value(minutes))]);
        put(&mut paid, "reservationId", reservation_id);
        if !is_null(billed_as) {
            put(&mut paid, "providerRef", billed_as);
        }
        own_only(call, &mut paid);
        charge(ctx, &format!("call:{id}"), paid, None)?;
    }
    if call.get("detectionAsked") == Some(&Value::Bool(true)) && minutes > 0.0 {
        let mut paid = usage(vec![("item", json!(DETECTION)), ("quantity", json!(1))]);
        own_only(call, &mut paid);
        charge(ctx, &format!("call:{id}:amd"), paid, None)?;
    }
    if call.contains_key("ringFirst") && !is_null(call.get("answeredAt")) && minutes > 0.0 {
        let own = nn(call.get("answererLeftAt")).map(|left| js_max(1.0, minutes_f(seconds_between(call.get("answeredAt"), Some(left), seconds)))).unwrap_or(minutes);
        for (key, minutes) in [(format!("call:{id}:conference"), own), (format!("call:{id}:conference:contact"), minutes)] {
            let mut paid = usage(vec![("item", json!(conference_item(conference_region))), ("quantity", js_number_value(minutes))]);
            own_only(call, &mut paid);
            charge(ctx, &key, paid, None)?;
        }
    }
    Ok(())
}

pub fn settle_sip_leg(ctx: &Ctx, id: &str, call: &JsonObject, seconds: f64, leg_apart: bool) -> Result<(), Error> {
    let minutes = minutes_f(seconds);
    if on(call, "emergency") || on(call, "logged") || !leg_apart || minutes == 0.0 {
        return Ok(());
    }
    let mut paid = usage(vec![("item", json!(APP_LEG)), ("quantity", js_number_value(minutes))]);
    own_and_direction(call, &mut paid);
    charge(ctx, &format!("call:{id}:app"), paid, None)
}

fn seconds_between(from: Option<&Value>, to: Option<&Value>, most: f64) -> f64 {
    js_min(js_max(0.0, js_round((parse_ms(to) - parse_ms(from)) / 1000.0)), js_max(0.0, most))
}

pub struct OwnEnd<'a> {
    pub seconds: f64,
    pub completed: bool,
    pub at: &'a str,
    pub contact_leg: &'a str,
    pub leg_apart: bool,
    pub conference_region: Option<&'a str>,
}

pub fn settle_own_end(ctx: &Ctx, id: &str, call: &mut JsonObject, end: &OwnEnd<'_>) -> Result<(), Error> {
    if on(call, "emergency") || on(call, "logged") || call.get("ownEndSettled") == Some(&Value::Bool(true)) {
        return Ok(());
    }
    let inbound = call.get("direction").and_then(Value::as_str) == Some("inbound");
    let end_at = json!(end.at);
    let left = nn(call.get("ownLeft"));
    let user_end = nn(call.get("answererLeftAt")).cloned().unwrap_or_else(|| end_at.clone());
    let app = if !end.completed || !end.leg_apart {
        0.0
    } else if inbound {
        if !is_null(call.get("answeredBy")) && !is_null(call.get("answeredAt")) { seconds_between(call.get("answeredAt"), Some(&user_end), end.seconds) } else { 0.0 }
    } else if end.contact_leg == "child" || end.contact_leg == "participant" {
        left.and_then(|l| l.get("seconds")).and_then(Value::as_f64).unwrap_or(end.seconds)
    } else {
        0.0
    };
    let with_both = |paid: &mut JsonObject| {
        if inbound {
            paid.insert("direction".into(), json!("inbound"));
        }
        if call.get("ownCarrier") == Some(&Value::Bool(true)) {
            paid.insert("ownAccount".into(), json!(true));
        }
    };
    if minutes_f(app) > 0.0 {
        let mut paid = usage(vec![("item", json!(APP_LEG)), ("quantity", js_number_value(minutes_f(app)))]);
        with_both(&mut paid);
        charge(ctx, &format!("call:{id}:app"), paid, None)?;
    }
    let moved_at = nn(call.get("conferenceAt")).cloned();
    let conference = match (&moved_at, end.completed && !call.contains_key("ringFirst")) {
        (Some(moved_at), true) => minutes_f(seconds_between(Some(moved_at), Some(&end_at), end.seconds)) + minutes_f(seconds_between(Some(moved_at), Some(&user_end), end.seconds)),
        _ => 0.0,
    };
    if conference > 0.0 {
        let mut paid = usage(vec![("item", json!(conference_item(end.conference_region.or_else(|| left.and_then(|l| l.get("region")).and_then(Value::as_str))))), ("quantity", js_number_value(conference))]);
        with_both(&mut paid);
        charge(ctx, &format!("call:{id}:conference"), paid, None)?;
    }
    call.insert("ownEndSettled".into(), Value::Bool(true));
    Ok(())
}

pub fn settle_minutes(ctx: &Ctx, id: &str, next: &mut JsonObject) -> Result<(), Error> {
    if next.get("direction").and_then(Value::as_str) != Some("outbound") {
        return Ok(());
    }
    let seconds = if is_null(next.get("answeredAt")) { 0.0 } else { number_of(next.get("talkedSeconds")) };
    settle_out(ctx, id, next, seconds, None)?;
    next.insert("minutesSettled".into(), Value::Bool(true));
    Ok(())
}

pub fn settle_in(ctx: &Ctx, id: &str, call: &JsonObject, seconds: f64) -> Result<(), Error> {
    if on(call, "logged") || call.get("minutesSettled") == Some(&Value::Bool(true)) {
        return Ok(());
    }
    let minutes = minutes_f(seconds);
    let carrier_ref = call.get("carrierRef");
    if !is_null(carrier_ref) && sip_call(carrier_ref.and_then(Value::as_str)) && !is_null(call.get("answeredAt")) {
        let paid = usage(vec![
            ("item", json!(SIP_MINUTE)),
            ("quantity", js_number_value(js_max(1.0, minutes))),
            ("direction", json!("inbound")),
            ("providerRef", carrier_ref.cloned().unwrap_or(Value::Null)),
        ]);
        charge(ctx, &format!("call:{id}:sip"), paid, None)?;
    }
    let reservation_id = nn(call.get("reservationId"));
    if reservation_id.is_none() && minutes == 0.0 {
        return Ok(());
    }
    let item = nn(call.get("item")).cloned().unwrap_or_else(|| json!(if is_toll_free(text(call, "to")) { "voice.tollfree.in" } else { "voice.in" }));
    let mut paid = usage(vec![("item", item), ("quantity", js_number_value(minutes)), ("direction", json!("inbound"))]);
    put(&mut paid, "reservationId", reservation_id);
    if !is_null(carrier_ref) {
        put(&mut paid, "providerRef", carrier_ref);
    }
    own_only(call, &mut paid);
    charge(ctx, &format!("call:{id}"), paid, None)
}
