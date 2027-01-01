// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use madops_base::runtime::operations::operation_token;
use madops_base::context::{BusinessEventInput, CallResult, Caller, ChangeLine, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Row};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::event_jobs::event_job_input;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::ingress::{Algorithm, Encoding};
use madops_base::kit::{ConnectionGate, NewProviderConnection, add_provider_connection, find_provider_connection, signature_matches};
use madops_base::params;
use madops_base::record::asked::seen_live_ids;
use madops_base::record::{Fitting, LeftOut, Place, call_fitting, confirmed_addresses, db_of, log_arrival, not_found, one, phone_country, place_of, rows};
use madops_base::runtime::{CallOptions, Registry};
use madops_base::seams::declared::records::{FilePlace, FileReads};
use madops_base::seams::engine::{self, ScheduledEventInput, cancel_events, schedule_event, take_due};
use madops_base::shared::calling_hours::outside_calling_hours;
use madops_base::shared::form_fields::{Condition, FormField, answer_problems};
use madops_base::shared::js::{name_words, slice, to_lower, trim as js_trim};
use madops_base::shared::person_name::split_name;
use madops_base::shared::phone::normalise_phone;
use madops_base::shared::wallet_refusal::wallet_stop;
use madops_base::shared::wall_clock::{date_of, is_time_zone, short_zone_name, try_instant_at, weekday_of};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{
    ActionClass, CopyRule, CostEstimate, GuidePrice, IngressRequest, Permission, RoleAction, SensitiveKind, Sensitivity, SignedIngress, Spends, Surface, Tool, ToolScope, UndoRule, VerifiedEvent, estimate_at, handler, WhenPaused};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::adapters::for_models;
use crate::agents::actions::{UNANSWERED, agent_sms_line};
use crate::agents::definition::{AFTER_CALL_FIELDS, DEFAULT_VOICE_ENGINE, HAND_OFF, PIPELINE_BRAINS, PIPELINE_HEARING, PIPELINES, PRIVATE_READS, Problem, STOP_WRITING, VOICE_ENGINES, hands_off, settable_by};
use crate::agents::log::{Append, append_entry, call_did, call_summary};
use crate::agents::prompt::{AgentCalendar, AgentWorkflows, CALENDAR_UNREAD, CallBrief, People, PromptContact, VISITS_UNREAD, OWN_TOOL, WORKFLOW_UNREAD, agent_calendars, agent_workflows, bookable, business_profile, business_zone, call_brief, everyone_on, filled_prompt, filled_text, month_name, names_of, offered_tools, visits_known, visits_words, startable, voice_brief, wall_parts, weekday_name, with_own_tools, without_calendars};
use crate::agents::runtime::{AgentCalls, BookingText as QueuedText, ContactFor, consent_stops, contact_for, data_of, queue_booking_text, queue_call_summary, queue_outbound, registry_call, stays_quiet};
use crate::agents::sender::ON_CALL;
use crate::agents::store::{Agent, agent_out, ids_of, load_agent, no_calls_why, save_agent, version_of};
use crate::agents::turn::{Failure, TurnContext, TurnPorts, TurnResult, booked_by_another, call_tool, held_to, is_for, result_for_model, shared_with, is_free, said_at, why_not, starting_at, paid_words, to_pay_words, upcoming, NONE_ON_FILE};
use crate::knowledge::reading::{Known, WHOLE_ON_A_CALL, known};
use crate::items::AiPlace;
use crate::gateway::{AgentRef, GatewayRequest, VOICE_BLOCK_MINUTES, VOICE_ITEM, VoiceCall, VoiceHold};
use crate::models::{LEVELS, model_name};
use crate::ports::{ModelFile, ModelMessage, ModelReply, ModelToolSpec, RoomsError, RoomsPort};
use crate::refusals::js_slice;
use crate::schemas::voice_model;
use crate::tools::connectors::{OUTSIDE, connected_specs};
use crate::state::{Ai, ai_in, ai_of};
use crate::voice::catalogue::{ElevenVoices, catalogue, hearing_of, mode_name, moved, with_prices};
use crate::voice::parts::{ENGINES, PLANNER, EVERY_SERVER, Models, Runs, as_opened, is_live, is_partner, makers_longest, minute_prices, money, opened_with, worker_says};
use crate::voice::ports::{room_name, rooms_connection_ref, sub_account_of_room};
use crate::voice::voices::{DEFAULT_LANGUAGE, VOICE_LANGUAGES, VOICES, base_of, change_voice, gemini_voice, language_name, speaks, speaks_line, spoken_languages};

const DETAIL_FIELDS: [&str; 7] = ["firstName", "lastName", "email", "phone", "emails", "phones", "address"];
const CODE_ONLY: [&str; 2] = ["calendars.bookings.details-link", STOP_WRITING];
const NO_CONTACT_NEEDED: [&str; 2] = ["knowledge-bases.search", "calendars.slots.list"];

const VOICE_TURN: &str = "live-ai-agents.voice.turn";
const ANSWERED_EVENT: &str = "live-ai-agents.call.answered";
const UNANSWERED_EVENT: &str = "live-ai-agents.call.unanswered";
const ANSWER_SIGNAL_TRIES: usize = 3;
const ANSWER_SIGNAL_WAIT_MS: u64 = 150;
const RING_SECONDS: i64 = 60;
const OWN_VOICE: [&str; 4] = ["phonic", "pipeline-fish", "fish-live", "fish-realtime"];
const VOICE_CALL_KIND: &str = "ai-voice-call";
const CALL_END_TOOL: &str = "live-ai-agents.calls.end";
const HEARD_TOOL: &str = "live-ai-agents.calls.transcribe";
const HEARD_AGAIN_MS: i64 = 10 * 60_000;
const HEARD_EVENT: &str = "live-ai-agents.call.recorded";
const PHONE_RECORDING_STOPPED: &str = "phone.call.recording-stopped";
const STOP_ROOM_RECORDING: &str = "live-ai-agents.room.stop-recording";
const CALL_END_EVENT: &str = "live-ai-agents.call.overdue";
const RING_MS: i64 = 2 * 60_000;
const AGENT_JOIN_MS: i64 = 20_000;
const NO_AGENT: &str = "No agent was free to take the call.";
const END_GRACE_MS: i64 = 60_000;
const UNANSWERED_MINUTES: f64 = 15.0;
const ALIVE_BOUND_MS: i64 = 15_000;
const GONE_MS: i64 = 5 * 60_000;
const LAST_MINUTE_MS: i64 = 30_000;
const GOODBYE_MS: i64 = 20_000;
const NO_MONEY: &str = "The Wallet or a spending limit did not allow more minutes";
const EMPTY_LOOK_MS: i64 = 6_000;
const NO_WORKER: &str = "It ended because the voice agent stopped responding.";
const CALL_GOODBYE: &str = "I'll let you go for now. Thanks, goodbye.";
const DEFAULT_GREETING: &str = "How can I help you today?";
const DEFAULT_SILENCE_PROMPT: &str = "Are you still there?";
const RESUME_LINE: &str = "Sorry about that, I lost you for a moment. Where were we?";
const DEFAULT_CALL_OPENING: &str = "Hi, is now a good time to talk?";
const TURN_WAIT_MS: u128 = 20_000;
const TURN_WAIT_STEP_MS: u64 = 50;
const TOOL_SECONDS: i64 = 8;
const ROOMS_NOT_SET_UP: &str = "Voice rooms are not set up on this server, so no AI agent can take calls.";
const NO_TURN_NOW: &str = "The agent cannot take its turn on this call now.";
const ENGINE_EVENTS: [&str; 7] = ["setup", "brain", "live", "said", "tool", "voicemail", "timeline"];
const DAY_MS: i64 = 86_400_000;

const NO_LINE: &str = "no-number";
static NO_NUMBER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)no number that can place calls").expect("pattern"));
static ENGLISH: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^en(-|$)").expect("pattern"));

fn gate() -> ConnectionGate {
    ConnectionGate { add: "public.ai_connection_add".into(), change: "public.ai_connection_change".into() }
}

fn turn_again() -> Option<OutsideOptions> {
    Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) })
}

fn reads_again() -> Option<OutsideOptions> {
    Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) })
}

fn never_again(why: &str) -> Option<OutsideOptions> {
    Some(OutsideOptions { limit_seconds: None, again: Err(why.to_owned()) })
}

fn internal(message: &str) -> Error {
    ToolError::new(ErrorCode::Internal, message).into()
}

fn str_of(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

fn int_of(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn truthy(v: &Value) -> bool {
    madops_base::js::truthy(v)
}

fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

fn rooms_error(error: RoomsError) -> Error {
    match error {
        RoomsError::Unavailable { message, .. } => Error::other(message),
        RoomsError::Other(error) => error,
    }
}

fn error_text(error: &RoomsError) -> String {
    match error {
        RoomsError::Unavailable { message, .. } => message.clone(),
        RoomsError::Other(error) => error.to_string(),
    }
}

async fn room(rooms: &dyn RoomsPort, method: &str, args: Vec<Value>) -> Result<Value, Error> {
    rooms.call(method, args).await.map_err(rooms_error)
}

async fn sip_address(rooms: &dyn RoomsPort, name: &str) -> Result<String, Error> {
    Ok(room(rooms, "sipAddress", vec![json!(name)]).await?.as_str().unwrap_or_default().to_owned())
}

fn bytes_of(value: &Value) -> Vec<u8> {
    match value {
        Value::String(text) => text.as_bytes().to_vec(),
        Value::Object(o) => o.get("data").and_then(Value::as_array).map(|d| d.iter().map(|b| b.as_u64().unwrap_or(0) as u8).collect()).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn result_value(result: &CallResult) -> Value {
    match result {
        CallResult::Ok { data, .. } => json!({ "ok": true, "data": data }),
        CallResult::Err(error) => json!({ "ok": false, "error": serde_json::to_value(error).unwrap_or(Value::Null) }),
    }
}

fn error_of(value: &Value) -> ToolError {
    serde_json::from_value(value["error"].clone()).unwrap_or_else(|_| ToolError::new(ErrorCode::Internal, value["error"]["message"].as_str().unwrap_or_default()))
}

fn ok_data(value: &Value) -> Option<&Value> {
    (value["ok"] == true).then(|| &value["data"])
}

fn zone_checked(zone: &str) -> Result<(), Error> {
    if is_time_zone(zone) { Ok(()) } else { Err(Error::other(format!("Invalid time zone specified: {zone}"))) }
}

fn iso_day(at: i64, zone: &str) -> Result<String, Error> {
    zone_checked(zone)?;
    Ok(date_of(at, zone).as_str().to_owned())
}

fn clock_of(at: i64, zone: &str) -> Result<String, Error> {
    zone_checked(zone)?;
    let p = wall_parts(at, zone);
    Ok(format!("{}:{:02} {}", if p.hour % 12 == 0 { 12 } else { p.hour % 12 }, p.minute, if p.hour < 12 { "AM" } else { "PM" }))
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|c| format!("{}{}", c.to_uppercase(), chars.as_str())).unwrap_or_default()
}

fn day_words_at(at: i64, zone: &str) -> Result<String, Error> {
    zone_checked(zone)?;
    let p = wall_parts(at, zone);
    Ok(format!("{}, {} {}", capital(weekday_name(p.weekday)), capital(month_name(p.month)), p.day))
}

fn day_words(day: &str) -> Result<String, Error> {
    let at = date_parse(&format!("{day}T00:00:00Z")).ok_or_else(|| Error::other("Invalid time value"))?;
    day_words_at(at, "UTC")
}

fn zone_short(at: i64, zone: &str) -> Result<String, Error> {
    short_zone_name(at, zone, "en-US").ok_or_else(|| Error::other(format!("Invalid time zone specified: {zone}")))
}

fn date_given(input: &Value, key: &str, today: &str) -> Result<String, String> {
    let given = input[key].as_str().unwrap_or_default();
    if given.len() == 10 && weekday_of(given).is_some() && given >= today {
        return Ok(given.to_owned());
    }
    Err(format!("`{key}` must be a date as YYYY-MM-DD, from today on. Today is {today}."))
}

fn time_given(input: &Value, key: &str) -> Result<String, String> {
    let given = input[key].as_str().unwrap_or_default();
    match given.split_once(':').map(|(h, m)| (h.parse::<u8>(), m.parse::<u8>())) {
        Some((Ok(h), Ok(m))) if given.len() == 5 && h < 24 && m < 60 => Ok(given.to_owned()),
        _ => Err(format!("`{key}` must be a 24-hour time as HH:MM.")),
    }
}

fn when_of(booking: &Value) -> Result<Option<String>, Error> {
    let Some(start) = booking.get("start").and_then(Value::as_str).filter(|s| !s.is_empty()) else { return Ok(None) };
    let zone = booking.get("timeZone").and_then(Value::as_str).unwrap_or("UTC");
    let at = date_parse(start).ok_or_else(|| Error::other("Invalid time value"))?;
    Ok(Some(format!("{} at {} {}", day_words_at(at, zone)?, clock_of(at, zone)?, zone_short(at, zone)?)))
}

fn opening_of(direction: &str, voice: &Value, greeting: &Value) -> String {
    let asked = if direction == "outbound" {
        match voice.get("callOpening") {
            Some(v) if !v.is_null() => v.clone(),
            _ => greeting.clone(),
        }
    } else {
        greeting.clone()
    };
    let line = asked.as_str().map(js_trim).filter(|l| !l.is_empty()).map(str::to_owned).unwrap_or_else(|| (if direction == "outbound" { DEFAULT_CALL_OPENING } else { DEFAULT_GREETING }).to_owned());
    let says = |notice: Option<&Value>| -> Vec<String> {
        let text = notice.and_then(Value::as_str).map(js_trim).unwrap_or_default().to_owned();
        let bare = to_lower(&text).trim_end_matches(['.', '!', '?']).to_owned();
        if !text.is_empty() && !to_lower(&line).contains(&bare) { vec![text] } else { Vec::new() }
    };
    let records = truthy(&voice["recording"]) || truthy(&voice["transcripts"]);
    let mut parts = says(voice.get("aiNotice"));
    parts.extend(says(if records { voice.get("recordingNotice") } else { None }));
    parts.push(line);
    parts.join(" ")
}

fn date_field(description: &str) -> Value {
    json!({ "type": "string", "description": format!("{description} (YYYY-MM-DD)") })
}

fn time_field(description: &str) -> Value {
    json!({ "type": "string", "description": format!("{description} (24-hour HH:MM)") })
}

struct Unread {
    go_on: bool,
    told: Vec<&'static str>,
}

impl Unread {
    fn or_without<T: Default>(&mut self, read: Result<T, Error>, told: &'static str) -> Result<T, Error> {
        read.or_else(|error| {
            let refused = error.as_tool().is_some_and(|e| !matches!(e.code, ErrorCode::Internal | ErrorCode::OperationInProgress));
            if !self.go_on && !refused {
                return Err(error);
            }
            self.told.push(told);
            Ok(T::default())
        })
    }
}

fn zone_on_call(call: &CallRow, calendars: &[AgentCalendar]) -> Option<String> {
    str_of(&call.flow["zone"]).or_else(|| calendars.first().and_then(|c| c.zone.clone()))
}

fn def_on_call(def: &Value, call: &CallRow) -> Value {
    let without = ids_of(&call.flow["withoutCalendars"]);
    if without.is_empty() {
        return def.clone();
    }
    let kept: Vec<String> = ids_of(&def["calendarIds"]).into_iter().filter(|id| !without.contains(id)).collect();
    let mut def = bookable(def, !kept.is_empty(), &[]);
    def["calendarIds"] = json!(kept);
    def
}

async fn call_calendars(ctx: &Ctx, def: &Value) -> Result<(Vec<AgentCalendar>, Vec<(String, Error)>), Error> {
    let mut out: Vec<AgentCalendar> = Vec::new();
    let (calendars, unread) = agent_calendars(ctx, def).await?;
    for mut calendar in calendars {
        let given = calendar.name.clone();
        let mut n = 1;
        while out.iter().any(|c| to_lower(&c.name) == to_lower(&calendar.name)) {
            n += 1;
            calendar.name = format!("{given} ({n})");
        }
        out.push(calendar);
    }
    Ok((out, unread))
}

fn calendar_names(calendars: &[AgentCalendar]) -> Vec<&str> {
    calendars.iter().map(|c| c.name.as_str()).collect()
}

fn for_calendar(mut tool: Value, calendars: &[AgentCalendar], description: &str) -> Value {
    if calendars.len() > 1 {
        tool["parameters"]["properties"]["calendar"] = json!({ "type": "string", "enum": calendar_names(calendars), "description": description });
        if let Some(required) = tool["parameters"]["required"].as_array_mut() {
            required.push(json!("calendar"));
        }
    }
    tool
}

fn for_person(mut tool: Value, calendars: &[AgentCalendar], description: &str) -> Value {
    let mut names: Vec<String> = Vec::new();
    for (_, name) in everyone_on(calendars) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.len() > 1 {
        tool["parameters"]["properties"]["person"] = json!({ "type": "string", "enum": names, "description": description });
    }
    tool
}

fn for_places(mut tool: Value, calendars: &[AgentCalendar]) -> Value {
    if calendars.iter().any(|c| c.seats > 1) {
        tool["parameters"]["properties"]["people"] = json!({ "type": "integer", "description": "How many people it is for, when it is more than one" });
    }
    tool
}

fn question_schema(field: &FormField, questions: &[FormField]) -> Value {
    let options = field.options.clone().unwrap_or_default();
    let mut schema = match field.kind.as_str() {
        "number" => json!({ "type": "number" }),
        "choice" if !options.is_empty() => json!({ "type": "string", "enum": options }),
        "checkbox" if !options.is_empty() => json!({ "type": "array", "items": { "type": "string", "enum": options } }),
        "checkbox" | "consent" => json!({ "type": "boolean" }),
        "address" => json!({ "type": "object", "properties": { "lines": { "type": "array", "items": { "type": "string" } }, "city": { "type": "string" }, "region": { "type": "string" }, "postalCode": { "type": "string" }, "country": { "type": "string" } } }),
        _ => json!({ "type": "string" }),
    };
    let when = |start: &str, condition: &Option<Condition>| {
        condition.as_ref().map(|c| {
            let asked = questions.iter().find(|q| q.key == c.field).map_or(c.field.as_str(), |q| q.label.as_str());
            format!("{start} \"{asked}\" is {}", c.equals.as_str().map_or_else(|| stringify(&c.equals), str::to_owned))
        })
    };
    let said = [
        Some(field.label.clone()),
        field.description.clone().filter(|d| !js_trim(d).is_empty()),
        field.consent.as_ref().map(|c| c.wording.clone()),
        (field.kind == "date").then(|| "As YYYY-MM-DD".to_owned()),
        when("Only when", &field.show_when),
        when("Needed when", &field.required_when),
    ];
    schema["description"] = json!(said.into_iter().flatten().collect::<Vec<_>>().join(". "));
    schema
}

fn for_form(mut tool: Value, calendars: &[AgentCalendar]) -> Value {
    let (mut answers, mut needed) = (Map::new(), Vec::new());
    for calendar in calendars {
        for field in calendar.questions.iter().filter(|f| !["content", "hidden"].contains(&f.kind.as_str())) {
            let mut schema = question_schema(field, &calendar.questions);
            if calendars.len() > 1 {
                schema["description"] = json!(format!("For {}: {}", calendar.name, schema["description"].as_str().unwrap_or_default()));
            } else if field.required == Some(true) && field.show_when.is_none() {
                needed.push(field.key.clone());
            }
            match answers.get_mut(&field.key) {
                None => {
                    answers.insert(field.key.clone(), schema);
                }
                Some(there) => {
                    let both = format!("{}. {}", there["description"].as_str().unwrap_or_default(), schema["description"].as_str().unwrap_or_default());
                    if ["type", "enum", "items"].iter().any(|key| there[*key] != schema[*key]) {
                        *there = json!({ "type": "string" });
                    }
                    there["description"] = json!(both);
                }
            }
        }
    }
    let properties = &mut tool["parameters"]["properties"];
    properties["name"] = json!({ "type": "string", "description": "The caller's name, as they gave it on this call" });
    properties["readBack"] = json!({ "type": "boolean", "description": "Set to true only after you have read the date, time and their details back to the caller and they have confirmed." });
    let mut required = vec!["readBack"];
    if !answers.is_empty() {
        if !needed.is_empty() {
            required.push("answers");
        }
        properties["answers"] = json!({ "type": "object", "description": "What the business asks for a booking, as they answered it", "properties": answers, "required": needed });
    }
    if let Some(all) = tool["parameters"]["required"].as_array_mut() {
        all.extend(required.into_iter().map(|key| json!(key)));
    }
    tool
}

fn form_lacks(questions: &[FormField], nameless: bool, input: &Value) -> Option<String> {
    if nameless {
        return Some(format!("Nothing is booked yet. Ask for their name, save it with `{SAVE_DETAILS}`, then call `book` again."));
    }
    let lacks: Vec<String> = answer_problems(questions, input["answers"].as_object().unwrap_or(&Map::new()), true).into_iter().map(|p| p.message).collect();
    if lacks.is_empty() {
        return (input["readBack"] != true).then(|| "Nothing is booked yet. Read the date, time and their details back to the caller first, then call `book` again.".to_owned());
    }
    Some(format!("Nothing is booked yet. {} Ask the caller, then call `book` again.", lacks.join(" ")))
}

struct AskedCalendar {
    id: String,
    named: Option<String>,
    zone: String,
    person: Option<(String, String)>,
    places: Vec<(String, Value)>,
    way: String,
}

fn calendar_asked(calendars: &[AgentCalendar], input: &Value, zone: String) -> Result<AskedCalendar, String> {
    let same = |name: &str, asked: &str| to_lower(js_trim(name)) == to_lower(js_trim(asked));
    let (calendar, named) = match calendars {
        [] => return Err("There is no Calendar to book in. Tell them you can't book on this call.".to_owned()),
        [only] if !input["calendar"].is_string() => (only, None),
        several => match several.iter().find(|c| same(&c.name, input["calendar"].as_str().unwrap_or_default())) {
            Some(found) => (found, Some(found.name.clone())),
            None => return Err(format!("`calendar` must be one of these: {}.", calendar_names(several).join("; "))),
        },
    };
    let person = match input["person"].as_str().filter(|p| !js_trim(p).is_empty()) {
        None => None,
        Some(asked) => match calendar.people.iter().find(|(_, name)| same(name, asked)) {
            Some(found) => Some(found.clone()),
            None => {
                let names: Vec<&str> = calendar.people.iter().map(|(_, name)| name.as_str()).collect();
                return Err(format!("{asked} takes no bookings in {}. Who does: {}.", calendar.name, if names.is_empty() { "nobody by name".to_owned() } else { names.join("; ") }));
            }
        },
    };
    Ok(AskedCalendar { id: calendar.id.clone(), named, zone, person, places: calendar.places.clone(), way: calendar.way.clone() })
}

fn find_times_tool() -> Value {
    json!({
        "name": "find_times",
        "description": "Finds every free time on a day, or on the next free days after it when that day has none. With a time, says whether that one is free, and the nearest that are. For a period, such as after a holiday or next month, give its first day.",
        "parameters": {
            "type": "object",
            "properties": {
                "date": date_field("The day, or the first day of a period"),
                "time": time_field("The time they asked for, worked out when they say it as from now, such as in two hours; leave it out when they named none"),
            },
            "required": ["date"],
        },
    })
}

fn caller_words() -> Value {
    json!({ "type": "object", "properties": { "words": { "type": "string", "description": "What the caller said, in their own words and language." } }, "required": ["words"] })
}

const STOP_RECORDING_NAME: &str = "stop_recording";
const DO_NOT_CALL_NAME: &str = "do_not_call";

const TRANSFER_NAME: &str = "transfer_call";

fn transfer_tool() -> Value {
    json!({ "name": TRANSFER_NAME, "description": "Transfers this call to a person: it rings them while the caller stays with you. Say first that you are putting them through. If nobody answers, you carry on.", "parameters": { "type": "object", "properties": {} } })
}

fn stop_recording_tool() -> Value {
    json!({ "name": STOP_RECORDING_NAME, "description": "Stops recording and transcribing for the rest of this call; the call goes on. **Invocation Condition:** Invoke this tool when they ask for that, in any language.", "parameters": caller_words() })
}

fn do_not_call_tool() -> Value {
    json!({ "name": DO_NOT_CALL_NAME, "description": "Records that they asked us not to call them again. **Invocation Condition:** Invoke this tool when they ask for that, in any language.", "parameters": caller_words() })
}

fn book_tool(calendars: &[AgentCalendar]) -> Value {
    let mut tool = json!({
        "name": "book",
        "description": "Books a day and time for them. When it isn't free it books nothing, and returns the nearest free times.",
        "parameters": {
            "type": "object",
            "properties": {
                "date": date_field("The day"),
                "time": time_field("Start time"),
                "minutes": { "type": "integer", "description": "How long it lasts, in minutes, when your instructions give a length for what they're booking; leave it out otherwise" },
                "who": { "type": "string", "description": "Who comes, only when that isn't the caller: their name, or without one who they are to the caller, numbered when there are several. When several people each need a booking of their own, invoke this for each person" },
            },
            "required": ["date", "time"],
        },
    });
    let mut places: Vec<&str> = Vec::new();
    for (words, _) in calendars.iter().flat_map(|c| &c.places) {
        if !places.contains(&words.as_str()) {
            places.push(words);
        }
    }
    if !places.is_empty() {
        let which = calendars.iter().filter(|c| !c.places.is_empty()).map(|c| format!("{}: {}", c.name, c.places.iter().map(|(words, _)| words.as_str()).collect::<Vec<_>>().join(" or "))).collect::<Vec<_>>().join("; ");
        tool["parameters"]["properties"]["place"] = json!({ "type": "string", "enum": places, "description": format!("Where they want to meet; ask them first. {which}") });
    }
    if calendars.iter().any(|c| c.way == "customer" || c.places.iter().any(|(_, location)| location["kind"] == "customer")) {
        tool["parameters"]["properties"]["address"] = json!({ "type": "string", "description": "The address to come to, as they said it on this call, when you go to them" });
    }
    tool
}

fn wait_tool() -> Value {
    json!({
        "name": "wait_for_place",
        "description": "Puts the caller on the waiting list of a class that is full, and returns their number in the list. They're told once when a place opens, and the first to book it gets it. **Invocation Condition:** Invoke this tool *only after* a class they asked for came back as full and they agreed to wait for a place.",
        "parameters": { "type": "object", "properties": { "date": date_field("The day of the class"), "time": time_field("The class's start time") }, "required": ["date", "time"] },
    })
}

fn find_bookings_tool(placed: bool) -> Value {
    let once = if placed { " *only after* they have told you on this call that they are the person you're calling, and" } else { "" };
    json!({
        "name": FIND_BOOKINGS,
        "description": format!("Returns what they have booked. **Invocation Condition:** Invoke this tool{once} before you talk about a booking they already have, or move or cancel one."),
        "parameters": { "type": "object", "properties": { "name": { "type": "string", "description": "Their full name, as they gave or confirmed it on this call" } } },
    })
}

fn whose_field() -> Value {
    json!({ "type": "string", "description": "Which booking, when several are at that time: whose it is, who it is with or what it is" })
}

fn cancel_tool() -> Value {
    json!({
        "name": "cancel",
        "description": "Cancels a booking they already have. **Invocation Condition:** Invoke this tool *only after* they have confirmed which booking to cancel.",
        "parameters": {
            "type": "object",
            "properties": {
                "bookedDate": date_field("The day the booking is on"),
                "bookedTime": time_field("The time the booking starts"),
                "who": whose_field(),
                "keep": { "type": "integer", "description": "Only when some of the people on a booking for several places can't come: how many places it keeps" },
            },
            "required": ["bookedDate", "bookedTime"],
        },
    })
}

fn move_tool() -> Value {
    json!({
        "name": "move",
        "description": "Moves a booking they already have to another day and time. When that isn't free it moves nothing, and returns the nearest free times. It stays with the same person: for someone else, book with them and cancel this one. **Invocation Condition:** Invoke this tool *only after* everything your instructions ask for before a move is done, AND they have agreed to an exact new day and time, or named one themselves.",
        "parameters": {
            "type": "object",
            "properties": {
                "bookedDate": date_field("The day the booking is on now"),
                "bookedTime": time_field("The time the booking starts now"),
                "who": whose_field(),
                "date": date_field("The new day"),
                "time": time_field("The new start time"),
            },
            "required": ["bookedDate", "bookedTime", "date", "time"],
        },
    })
}

const FIND_BOOKINGS: &str = "find_bookings";
const SEARCH_KNOWLEDGE: &str = "search_knowledge";
const TAKE_MESSAGE: &str = "take_message";
const SAVE_DETAILS: &str = "save_details";

const CALL_NAMES: [(&str, &str); 9] = [
    ("find_times", "calendars.slots.list"),
    ("book", "calendars.bookings.create"),
    ("wait_for_place", "calendars.waitlist.join"),
    (FIND_BOOKINGS, "calendars.bookings.list"),
    ("move", "calendars.bookings.reschedule"),
    ("cancel", "calendars.bookings.cancel"),
    (SEARCH_KNOWLEDGE, "knowledge-bases.search"),
    (TAKE_MESSAGE, "live-ai-agents.handoff"),
    (SAVE_DETAILS, "contacts.update"),
];

fn tool_behind(name: &str) -> &str {
    CALL_NAMES.iter().find(|(said, _)| *said == name).map_or(name, |(_, tool)| tool)
}

#[derive(Clone, Debug)]
struct CallRow {
    sub_account_id: String,
    account_id: String,
    id: String,
    agent_id: String,
    agent_version: Option<i64>,
    room: String,
    direction: String,
    channel: String,
    phone_call_id: Option<String>,
    contact_id: Option<String>,
    caller: String,
    reservation_id: Option<String>,
    state: String,
    recording: bool,
    recording_stopped: bool,
    transcribing: bool,
    said: Vec<Value>,
    joined_at: Option<i64>,
    ended_at: Option<i64>,
    active_at: Option<i64>,
    agent_at: Option<i64>,
    test: bool,
    flow: Value,
    room_first: Option<bool>,
    alive_at: Option<i64>,
    item: String,
    opened: Value,
    version: String,
}

fn call_row(row: &Row) -> CallRow {
    let version = match row.value("version") {
        Value::String(s) => s,
        other => other.as_f64().map(madops_base::json::js_number).unwrap_or_default(),
    };
    CallRow {
        sub_account_id: row.string("sub_account_id"),
        account_id: row.string("account_id"),
        id: row.string("id"),
        agent_id: row.string("agent_id"),
        agent_version: int_of(&row.value("agent_version")),
        room: row.string("room"),
        direction: row.string("direction"),
        channel: row.string("channel"),
        phone_call_id: row.str("phone_call_id"),
        contact_id: row.str("contact_id"),
        caller: row.string("caller"),
        reservation_id: row.str("reservation_id"),
        state: row.string("state"),
        recording: row.bool("recording").unwrap_or(false),
        recording_stopped: row.bool("recording_stopped").unwrap_or(false),
        transcribing: row.bool("transcribing").unwrap_or(false),
        said: row.value("said").as_array().cloned().unwrap_or_default(),
        joined_at: row.ms("joined_at"),
        ended_at: row.ms("ended_at"),
        active_at: row.ms("active_at"),
        agent_at: row.ms("agent_at"),
        test: row.bool("test").unwrap_or(false),
        flow: row.value("flow"),
        room_first: row.bool("room_first"),
        alive_at: row.ms("alive_at"),
        item: row.str("item").unwrap_or_else(|| VOICE_ITEM.to_owned()),
        opened: row.value("voice"),
        version,
    }
}

enum Where<'a> {
    Id(&'a str),
    Room(&'a str),
    Phone(&'a str),
}

async fn voice_call(db: &Db, place: &Place, at: Where<'_>, lock: bool) -> Result<Option<CallRow>, Error> {
    let (column, value) = match at {
        Where::Id(v) => ("id", v),
        Where::Room(v) => ("room", v),
        Where::Phone(v) => ("phone_call_id", v),
    };
    let sql = format!(
        "SELECT *, agent_version::int AS agent_version, version::text FROM ai_voice_calls WHERE sub_account_id = $1 AND account_id = $2 AND {column} = $3 ORDER BY created_at DESC LIMIT 1{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, params![&place.sub_account_id, &place.account_id, value]).await?.as_ref().map(call_row))
}

fn snap(r: &CallRow) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("agentId".into(), json!(r.agent_id));
    m.insert("version".into(), json!(r.agent_version));
    m.insert("test".into(), json!(r.test));
    m.insert("room".into(), json!(r.room));
    m.insert("direction".into(), json!(r.direction));
    m.insert("channel".into(), json!(r.channel));
    m.insert("phoneCallId".into(), json!(r.phone_call_id));
    m.insert("contactId".into(), json!(r.contact_id));
    m.insert("state".into(), json!(r.state));
    m.insert("recording".into(), json!(r.recording));
    m.insert("transcribing".into(), json!(r.transcribing));
    m.insert("recordingStopped".into(), json!(r.recording_stopped));
    m
}

fn log_call(ctx: &Ctx, before: Option<&CallRow>, after: &CallRow) {
    let version = |r: &CallRow| r.version.parse::<i64>().unwrap_or(0);
    ctx.activity.change(ChangeLine::new(VOICE_CALL_KIND, after.id.clone(), before.map(snap), Some(snap(after)), before.map(version), version(after)));
}

async fn save_call(ctx: &Ctx, db: &Db, before: &CallRow, patch: impl FnOnce(&mut CallRow)) -> Result<CallRow, Error> {
    let mut next = before.clone();
    patch(&mut next);
    let row = one(
        db,
        "UPDATE ai_voice_calls SET state = $4, recording = $5 AND NOT (recording_stopped OR $13), transcribing = $6 AND NOT (recording_stopped OR $13), recording_stopped = recording_stopped OR $13, said = $7::jsonb, phone_call_id = $8, joined_at = $9, ended_at = $10, flow = $11::jsonb, room_first = $12, version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, agent_version::int AS agent_version, version::text",
        params![
            &before.sub_account_id,
            &before.account_id,
            &before.id,
            &next.state,
            next.recording.to_string(),
            next.transcribing.to_string(),
            stringify(&Value::Array(next.said.clone())),
            next.phone_call_id.clone(),
            next.joined_at.map(iso_ms),
            next.ended_at.map(iso_ms),
            (!next.flow.is_null()).then(|| stringify(&next.flow)),
            next.room_first.map(|b| b.to_string()),
            next.recording_stopped.to_string()
        ],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    let row = call_row(&row);
    log_call(ctx, Some(before), &row);
    Ok(row)
}

async fn conversation_of_call(ctx: &Ctx, contact_id: &str, phone_call_id: &str) -> Result<Option<String>, Error> {
    let CallResult::Ok { data, .. } = ctx.tools().call("calls.list", json!({ "contactId": contact_id, "limit": 20 })).await? else { return Ok(None) };
    Ok(data["calls"].as_array().and_then(|calls| calls.iter().find(|c| c["id"] == phone_call_id)).and_then(|c| str_of(&c["conversationId"])))
}

async fn text_line(ctx: &Ctx, call: &CallRow) -> Result<Option<String>, Error> {
    let own = agent_sms_line(ctx, &call.agent_id).await?;
    let Some(phone) = call.phone_call_id.as_ref().filter(|_| own.is_none()) else { return Ok(own) };
    let listed = ctx.tools().call("calls.list", json!({ "id": phone, "limit": 1 })).await?.into_result()?;
    let Some(number) = str_of(&listed["calls"][0]["channelAccountId"]) else { return Ok(None) };
    let texting = ctx.tools().call("channel-accounts.list", json!({ "channel": "sms" })).await?.into_result()?;
    Ok(texting["channelAccounts"].as_array().is_some_and(|all| all.iter().any(|a| a["id"] == number.as_str())).then_some(number))
}

struct LiveVoice {
    version: i64,
    def: Value,
}

async fn live_voice(db: &Db, place: &Place, agent_id: &str, model: &str) -> Result<Option<LiveVoice>, Error> {
    Ok(live_voice_or_why(db, place, agent_id, model).await?.ok())
}

async fn live_voice_or_why(db: &Db, place: &Place, agent_id: &str, model: &str) -> Result<Result<LiveVoice, String>, Error> {
    let row = one(
        db,
        "SELECT name, live_version, status, permission_version::text FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        params![&place.sub_account_id, &place.account_id, agent_id],
    )
    .await?;
    let Some(row) = row else { return Ok(Err("The Live AI agent is not found.".to_owned())) };
    let live = match int_of(&row.value("live_version")) {
        Some(version) => version_of(db, place, agent_id, version, model).await?.map(|def| LiveVoice { version, def }),
        None => None,
    };
    let (name, status) = (row.string("name"), row.string("status"));
    let why = no_calls_why(&name, &status, live.as_ref().map(|l| &l.def));
    Ok(match (live, why) {
        (Some(live), None) => Ok(live),
        (_, why) => Err(why.unwrap_or_default()),
    })
}

async fn agent_name(db: &Db, place: &Place, agent_id: &str) -> Result<Option<String>, Error> {
    Ok(one(db, "SELECT name FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, agent_id]).await?.and_then(|r| r.str("name")))
}

fn agent_tenant(call: &CallRow, permission_version: i64) -> TenantContext {
    let mut tenant = TenantContext::new(&call.account_id, Some(call.sub_account_id.clone()), Principal::new(PrincipalKind::LiveAiAgent, &call.agent_id), permission_version);
    tenant.talking_to = call.contact_id.clone();
    tenant
}

async fn ensure_rooms_connection(db: &Db, rooms: &dyn RoomsPort, sub_account_id: &str) -> Result<(), Error> {
    let project = room(rooms, "project", Vec::new()).await?;
    let provider = rooms.provider().await?;
    let reference = rooms_connection_ref(project["project"].as_str().unwrap_or_default(), sub_account_id);
    let found = || async { Ok::<bool, Error>(!rows(db, "SELECT 1 FROM tenancy.provider_connection($1, $2)", params![&provider, &reference]).await?.is_empty()) };
    if found().await? {
        return Ok(());
    }
    db.execute("SAVEPOINT ai_rooms_connection", &[]).await?;
    let added = add_provider_connection(db, &NewProviderConnection { id: None, provider: provider.clone(), reference: reference.clone(), secrets: vec![project["secret"].as_str().unwrap_or_default().to_owned()] }, Some(&gate())).await;
    match added {
        Ok(_) => {
            db.execute("RELEASE SAVEPOINT ai_rooms_connection", &[]).await?;
        }
        Err(error) => {
            db.execute("ROLLBACK TO SAVEPOINT ai_rooms_connection", &[]).await?;
            if !found().await? {
                return Err(error);
            }
        }
    }
    Ok(())
}

fn refuse(problems: &[Problem]) -> Error {
    let message = problems.first().map_or_else(|| "The voice settings are not valid.".to_owned(), |p| p.message.clone());
    ToolError::new(ErrorCode::InvalidInput, message).with_fields(problems.iter().map(|p| FieldProblem::new(p.path.clone(), p.message.clone())).collect()).into()
}

fn rooms_of(ai: &Ai) -> Result<Arc<dyn RoomsPort>, Error> {
    ai.rooms.clone().ok_or_else(|| internal(ROOMS_NOT_SET_UP))
}

fn model_of(ai: &Ai) -> String {
    ai.gateway.model("text")
}

fn warned(at: i64, warning: &str) -> Append {
    Append { timeline: vec![json!({ "at": iso_ms(at), "kind": "warning", "warning": warning })], ..Append::default() }
}

struct OpenCall<'a> {
    agent_id: &'a str,
    version: Option<i64>,
    test: bool,
    voice: &'a Value,
    runs: &'a Runs,
    direction: &'a str,
    channel: &'a str,
    phone_call_id: Option<&'a str>,
    contact_id: Option<&'a str>,
    caller: &'a str,
    reservation_id: Option<String>,
    purpose: Option<&'a str>,
    pretend_inbound: bool,
    room: Option<&'a str>,
    login: bool,
}

async fn open_call(ctx: &Ctx, ai: &Ai, rooms: &dyn RoomsPort, c: OpenCall<'_>) -> Result<CallRow, RoomsError> {
    let db = db_of(ctx).map_err(Error::from)?;
    let place = place_of(&ctx.tenant).map_err(Error::from)?;
    let id = new_id();
    let name = c.room.map_or_else(|| room_name(&place.sub_account_id, &id), str::to_owned);
    let login = if c.login { ai.room_login.as_ref().and_then(|l| l(&name)) } else { None };
    let mut metadata = Map::new();
    metadata.insert("agentId".into(), json!(c.agent_id));
    metadata.insert("subAccountId".into(), json!(place.sub_account_id));
    if c.voice["devWorker"] == true {
        metadata.insert("worker".into(), json!("dev"));
    }
    let mut args = vec![json!(name), Value::Object(metadata)];
    if let Some(login) = login {
        args.push(json!({ "username": login.username, "password": login.password }));
    }
    rooms.call("createRoom", args).await?;
    let at = ctx.now();
    let language = c.voice["languages"].get(0).and_then(Value::as_str).unwrap_or(DEFAULT_LANGUAGE).to_owned();
    db.execute(
        "INSERT INTO ai_agent_log (sub_account_id, account_id, id, agent_id, kind, test, contact_id, call_id, version, language, started_at, recording)
     VALUES ($1, $2, $3, $4, 'call', $5, $6, $7, $8, $9, to_timestamp($10 / 1000.0), $11::jsonb)",
        &params![
            &place.sub_account_id,
            &place.account_id,
            &id,
            c.agent_id,
            c.test.to_string(),
            c.contact_id,
            c.phone_call_id,
            c.version.map(|v| v.to_string()),
            language,
            at.to_string(),
            truthy(&c.voice["recording"]).then(|| stringify(&json!({ "fileId": null, "seconds": 0 })))
        ],
    )
    .await
    .map_err(Error::from)?;
    let row = one(
        db,
        "INSERT INTO ai_voice_calls (sub_account_id, account_id, id, agent_id, agent_version, room, direction, channel, phone_call_id, contact_id, caller, reservation_id, test, created_at, purpose, flow, item, voice)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, to_timestamp($14 / 1000.0), $15, $16::jsonb, $17, $18::jsonb) RETURNING *, agent_version::int AS agent_version, version::text",
        params![
            &place.sub_account_id,
            &place.account_id,
            &id,
            c.agent_id,
            c.version.map(|v| v.to_string()),
            &name,
            c.direction,
            c.channel,
            c.phone_call_id,
            c.contact_id,
            c.caller,
            c.reservation_id.clone(),
            c.test.to_string(),
            at.to_string(),
            c.purpose,
            c.pretend_inbound.then(|| stringify(&json!({ "inbound": true }))),
            &c.runs.item,
            stringify(&opened_with(c.runs, c.voice, c.test))
        ],
    )
    .await?;
    let Some(row) = row else { return Err(Error::other("a voice call came back empty").into()) };
    let row = call_row(&row);
    log_call(ctx, None, &row);
    let max_minutes = longest(c.voice).unwrap_or(UNANSWERED_MINUTES);
    plan_call_end(ctx, &row, Some(max_minutes), RING_MS).await?;
    if let Some((_, words)) = &c.runs.instead {
        append_entry(db, &place, &row.id, warned(at, words)).await?;
    }
    let mut data = Map::new();
    data.insert("callId".into(), json!(row.id));
    data.insert("maxMinutes".into(), madops_base::json::normalize_numbers(json!(max_minutes)));
    data.insert("joinCheck".into(), json!(true));
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some(VOICE_CALL_KIND.into()),
            record_id: Some(row.id.clone()),
            data: Some(data),
            now: Some(at),
            tool: Some(CALL_END_TOOL.into()),
            ..ScheduledEventInput::new(format!("ai.voice-join:{}", row.id), CALL_END_EVENT, at + AGENT_JOIN_MS)
        },
    )
    .await?;
    Ok(row)
}

async fn places_room_first(voice: &Value, rooms: &dyn RoomsPort) -> Result<bool, Error> {
    Ok(voice["roomFirst"] != false && rooms.has("signal").await? && voice["engine"] != "fish-live" && voice["engine"] != "fish-realtime")
}

struct Dial<'a> {
    name: &'a str,
    recording: bool,
    transcribe: bool,
    channel_account_id: Option<&'a str>,
    purpose: Option<&'a str>,
    keep_open_if: Option<Box<dyn Fn(&str) -> bool + Send + Sync + 'a>>,
    room: Option<(String, i64)>,
}

enum Dialled {
    Placed(String),
    NotPlaced { reason: String, code: String, open: bool },
}

fn skip(contact_id: &str, code: &str, reason: &str) -> Value {
    json!({ "contactId": contact_id, "reason": reason, "code": code })
}

async fn dial_room(ctx: &Ctx, ai: &Ai, opened: &CallRow, o: Dial<'_>) -> Result<Dialled, Error> {
    let place = place_of(&ctx.tenant)?;
    let mut ask = Map::new();
    if let Some(contact) = &opened.contact_id {
        ask.insert("contactId".into(), json!(contact));
    }
    ask.insert("callType".into(), json!("ai"));
    ask.insert("aiAgent".into(), json!({ "id": opened.agent_id, "name": o.name }));
    ask.insert("record".into(), json!(o.recording));
    ask.insert("transcribe".into(), json!(o.transcribe));
    if let Some(id) = o.channel_account_id {
        ask.insert("channelAccountId".into(), json!(id));
    }
    if let Some(purpose) = o.purpose {
        ask.insert("purpose".into(), json!(purpose));
    }
    if let Some((address, ring)) = &o.room {
        ask.insert("room".into(), json!({ "address": address, "ringSeconds": ring }));
    }
    let placed = ctx.tools().call("calls.start", Value::Object(ask)).await?;
    let call = match &placed {
        CallResult::Ok { data, .. } => Some(data.clone()),
        CallResult::Err(_) => None,
    };
    let dialled = call.as_ref().is_some_and(|c| c["status"] != "blocked" && c["status"] != "failed");
    let reason_of = || match &placed {
        CallResult::Ok { .. } => {
            let c = call.clone().unwrap_or(Value::Null);
            [&c["statusDetail"], &c["blockedReason"], &c["status"]].iter().find_map(|s| s.as_str().filter(|s| !s.is_empty())).unwrap_or("failed").to_owned()
        }
        CallResult::Err(error) => error.message.clone(),
    };
    let code = match &placed {
        CallResult::Ok { data, .. } => data["blockedReason"].as_str().or(data["status"].as_str()).unwrap_or("failed").to_owned(),
        CallResult::Err(error) if error.setup == Some(true) => NO_LINE.to_owned(),
        CallResult::Err(error) => error.code.as_str().to_owned(),
    };
    let code = if NO_NUMBER.is_match(&reason_of()) { NO_LINE.to_owned() } else { code };
    if !dialled && o.keep_open_if.as_ref().is_some_and(|keep| keep(&reason_of())) {
        return Ok(Dialled::NotPlaced { reason: reason_of(), code, open: true });
    }
    let call_id = call.as_ref().and_then(|c| str_of(&c["id"]));
    let now = ctx.now();
    let room_first = o.room.is_some();
    let db = db_of(ctx)?;
    save_call(ctx, db, opened, |next| {
        next.phone_call_id = call_id.clone();
        if dialled {
            if room_first {
                next.room_first = Some(true);
            }
        } else {
            next.state = "ended".into();
            next.ended_at = Some(now);
        }
    })
    .await?;
    db.execute(
        &format!("UPDATE ai_agent_log SET call_id = $4{} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", if dialled { "" } else { ", ended_at = started_at" }),
        &params![&place.sub_account_id, &place.account_id, &opened.id, call_id.clone()],
    )
    .await?;
    if dialled {
        return Ok(Dialled::Placed(call_id.unwrap_or_default()));
    }
    ai.gateway
        .settle_voice(ctx, &VoiceCall { id: opened.id.clone(), item: opened.item.clone(), minutes: 0, reservation_id: opened.reservation_id.clone(), provider_ref: opened.room.clone(), agent_id: opened.agent_id.clone(), agent_name: o.name.to_owned() })
        .await?;
    cancel_events(db, &call_end_key(&opened.id)).await?;
    let reason = reason_of();
    append_entry(db, &place, &opened.id, Append { summary: Some(js_slice(&format!("Not placed: {reason}"), 500)), ..Append::default() }).await?;
    Ok(Dialled::NotPlaced { reason, code, open: false })
}

fn call_end_key(call_id: &str) -> String {
    format!("ai.voice-call:{call_id}")
}

fn alive_key(call_id: &str) -> String {
    format!("ai.voice-alive:{call_id}")
}

fn longest(voice: &Value) -> Option<f64> {
    voice["maxMinutes"].as_f64()
}

async fn plan_call_end(ctx: &Ctx, call: &CallRow, max_minutes: Option<f64>, extra_ms: i64) -> Result<(), Error> {
    let Some(max_minutes) = max_minutes else { return cancel_events(db_of(ctx)?, &call_end_key(&call.id)).await.map(drop) };
    let now = ctx.now();
    let mut data = Map::new();
    data.insert("callId".into(), json!(call.id));
    data.insert("maxMinutes".into(), madops_base::json::normalize_numbers(json!(max_minutes)));
    let at = (now as f64 + max_minutes * 60_000.0 + extra_ms as f64 + END_GRACE_MS as f64) as i64;
    schedule_event(
        db_of(ctx)?,
        &ScheduledEventInput { record_kind: Some(VOICE_CALL_KIND.into()), record_id: Some(call.id.clone()), data: Some(data), now: Some(now), tool: Some(CALL_END_TOOL.into()), ..ScheduledEventInput::new(call_end_key(&call.id), CALL_END_EVENT, at) },
    )
    .await
}

async fn tool_calls_of(db: &Db, place: &Place, id: &str) -> Result<Vec<Value>, Error> {
    let found = one(db, "SELECT tool_calls FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, id]).await?;
    Ok(found.and_then(|r| r.value("tool_calls").as_array().cloned()).unwrap_or_default())
}

fn paid_of(call: &CallRow) -> (i64, bool) {
    let last = call.opened["legs"].as_array().into_iter().flatten().rfind(|leg| leg["paid"] == true);
    let until = last.and_then(|leg| leg["until"].as_str()).and_then(date_parse);
    (until.zip(call.joined_at).map_or(0, |(until, joined)| js_round((until - joined) as f64 / 60_000.0)), last.is_some_and(|leg| leg["unheld"] == true))
}

fn minutes_due(call: &CallRow, now: i64) -> bool {
    let (paid, unheld) = paid_of(call);
    call.state == "live" && call.joined_at.is_some_and(|joined| unheld || now - joined >= (paid + VOICE_BLOCK_MINUTES) * 60_000 - LAST_MINUTE_MS)
}

fn legs_of(call: &CallRow, minutes: i64) -> Vec<(String, String, i64)> {
    let all = call.opened["legs"].as_array().map_or(&[][..], Vec::as_slice);
    let next = all.iter().rposition(|leg| leg["paid"] == true).map_or(0, |last| last + 1);
    let mut id = if next == 0 { call.id.clone() } else { all[next - 1]["next"].as_str().unwrap_or_default().to_owned() };
    let mut charged = paid_of(call).0;
    let (mut legs, minutes) = (Vec::new(), minutes.max(charged));
    for leg in &all[next..] {
        let until = leg["until"].as_str().and_then(date_parse).unwrap_or(0);
        let ran = call.joined_at.map_or(0, |joined| js_round((until - joined) as f64 / 60_000.0) as i64).clamp(charged, minutes) - charged;
        legs.push((id, leg["item"].as_str().unwrap_or(VOICE_ITEM).to_owned(), ran));
        id = leg["next"].as_str().unwrap_or_default().to_owned();
        charged += ran;
    }
    legs.push((id, call.item.clone(), minutes - charged));
    legs
}

async fn moved_on(ctx: &Ctx, ai: &Ai, call: &CallRow, event: &Value) -> Result<Option<(CallRow, Append)>, Error> {
    let (db, place) = (db_of(ctx)?, place_of(&ctx.tenant)?);
    let mut legs = call.opened["legs"].as_array().cloned().unwrap_or_default();
    let failed = event["failed"] == true;
    if !(event["kind"] == "brain" || failed && !legs.iter().any(|leg| leg["failed"] == true)) {
        return Ok(None);
    }
    let Some(voice) = voice_of_call(db, &place, call, &model_of(ai)).await? else { return Ok(None) };
    let was = voice["engine"].as_str().unwrap_or(DEFAULT_VOICE_ENGINE);
    let engine = if was == EVERY_SERVER { DEFAULT_VOICE_ENGINE } else { EVERY_SERVER };
    let other = if failed { json!({ "engine": engine }) } else { json!({ "engine": was, "hearing": voice["hearing"], "languages": voice["languages"], "talker": voice["talker"], "brain": event["brain"], "thinking": event["thinking"] }) };
    let runs = Models::for_call(ctx, ai.rooms.as_deref().filter(|_| !failed), &other).await?;
    let mut opened = opened_with(&runs, &voice, call.test);
    legs.push(json!({ "item": call.item, "until": iso_ms(ctx.now()), "next": new_id(), "failed": failed }));
    opened["legs"] = Value::Array(legs);
    let name = |engine: &str| if is_live(engine) || is_partner(engine) { model_name(engine) } else { mode_name(engine).to_owned() };
    let note = if failed { warned(ctx.now(), &format!("{} stopped working, so {} took over the call.", name(was), name(engine))) } else { Append::default() };
    Ok(Some((CallRow { item: runs.item, opened, ..call.clone() }, note)))
}

async fn keep_move(ctx: &Ctx, moved: &CallRow, note: Append) -> Result<(), Error> {
    let (db, place) = (db_of(ctx)?, place_of(&ctx.tenant)?);
    let Some(before) = voice_call(db, &place, Where::Id(&moved.id), true).await? else { return Err(not_found().into()) };
    let row = one(
        db,
        "UPDATE ai_voice_calls SET item = $4, voice = $5::jsonb, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, agent_version::int AS agent_version, version::text",
        params![&place.sub_account_id, &place.account_id, &moved.id, &moved.item, stringify(&moved.opened)],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    log_call(ctx, Some(&before), &call_row(&row));
    append_entry(db, &place, &moved.id, note).await?;
    Ok(())
}

async fn charge_legs(ctx: &Ctx, ai: &Ai, call: &CallRow, minutes: i64, name: &str) -> Result<i64, Error> {
    let mut micros = 0;
    for (at, (id, item, minutes)) in legs_of(call, minutes).into_iter().enumerate() {
        let reservation_id = call.reservation_id.clone().filter(|_| at == 0);
        let provider_ref = if id == call.id { call.room.clone() } else { id.clone() };
        let cost = ai.gateway.settle_voice(ctx, &VoiceCall { id, item, minutes, reservation_id, provider_ref, agent_id: call.agent_id.clone(), agent_name: name.to_owned() }).await?;
        micros += cost.as_ref().and_then(|c| c["amountMicros"].as_i64()).unwrap_or(0);
    }
    Ok(micros)
}

async fn pay_minutes(ctx: &Ctx, call: &CallRow) -> Result<Value, Error> {
    let ai = ai_of(ctx)?;
    let (db, place, now) = (db_of(ctx)?, place_of(&ctx.tenant)?, ctx.now());
    let (mut paid, unheld) = paid_of(call);
    let Some(joined) = call.joined_at.filter(|_| minutes_due(call, now)) else { return Ok(kept(ctx, turn_out(false, false))) };
    let mut legs = call.opened["legs"].as_array().cloned().unwrap_or_default();
    let mut micros = 0;
    let max = voice_of_call(db, &place, call, &model_of(&ai)).await?.as_ref().and_then(longest);
    if !unheld {
        paid = (now - joined + LAST_MINUTE_MS) / (VOICE_BLOCK_MINUTES * 60_000) * VOICE_BLOCK_MINUTES;
        if max.is_some_and(|max| paid as f64 >= max) {
            return Ok(kept(ctx, turn_out(false, false)));
        }
        let name = agent_name(db, &place, &call.agent_id).await?.unwrap_or_default();
        micros = charge_legs(ctx, &ai, call, paid, &name).await?;
        legs.iter_mut().for_each(|leg| leg["paid"] = json!(true));
        legs.push(json!({ "item": call.item, "until": iso_ms(joined + paid * 60_000), "next": new_id(), "paid": true }));
    }
    let held = ai.gateway.hold_voice(ctx, &call.agent_id, VOICE_BLOCK_MINUTES, &call.item).await?;
    let (reservation_id, refused) = match held {
        VoiceHold::Held { reservation_id } => (reservation_id, false),
        _ => (None, true),
    };
    if let Some(leg) = legs.iter_mut().rfind(|leg| leg["paid"] == true) {
        leg["unheld"] = json!(refused);
    }
    let mut opened = call.opened.clone();
    opened["legs"] = Value::Array(legs);
    let row = one(
        db,
        "UPDATE ai_voice_calls SET reservation_id = $4, voice = $5::jsonb, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, agent_version::int AS agent_version, version::text",
        params![&place.sub_account_id, &place.account_id, &call.id, reservation_id, stringify(&opened)],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    log_call(ctx, Some(call), &call_row(&row));
    db.execute("UPDATE ai_agent_log SET cost_micros = cost_micros + $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params![&place.sub_account_id, &place.account_id, &call.id, micros.to_string()]).await?;
    if refused != unheld {
        plan_call_end(ctx, call, if refused { Some(paid as f64) } else { max }, joined - now).await?;
    }
    let mut out = turn_out(false, false);
    if refused && now >= joined + paid * 60_000 - GOODBYE_MS {
        out["stop"] = json!(NO_MONEY);
    }
    Ok(out)
}

async fn end_call(ctx: &Ctx, ai: &Ai, call: &CallRow, name: &str, max_minutes: Option<f64>, free: bool) -> Result<CallRow, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let last_active = call.joined_at.unwrap_or(0).max(call.active_at.unwrap_or(0));
    let ended_at = if last_active > 0 { ctx.now().min(last_active) } else { ctx.now() };
    let seconds = match call.joined_at {
        Some(joined) if !free => (((ended_at - joined) as f64) / 1000.0).max(0.0).min(max_minutes.map_or(f64::INFINITY, |max| max * 60.0)),
        _ => 0.0,
    };
    let minutes = if call.joined_at.is_none() || free { 0 } else { ((seconds / 60.0).ceil() as i64).max(1) };
    let micros = charge_legs(ctx, ai, call, minutes, name).await?;
    let calls = tool_calls_of(db, &place, &call.id).await?;
    let (booking_id, fields) = call_did(&calls);
    let tested = calls.iter().any(|c| c["tool"] == "calendars.bookings.create" && c["outcome"] == "would-run");
    let summary = call_summary(&call.said, booking_id.as_deref(), tested, &fields, &call.direction);
    db.execute(
        "UPDATE ai_agent_log SET ended_at = to_timestamp($4 / 1000.0), cost_micros = cost_micros + $5,
            recording = CASE WHEN recording IS NOT NULL AND recording ->> 'fileId' IS NULL
                             THEN jsonb_set(recording, '{seconds}', to_jsonb($6::int)) ELSE recording END,
            summary = CASE WHEN erased THEN summary ELSE coalesce(summary, $7) END
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &params![&place.sub_account_id, &place.account_id, &call.id, ended_at.to_string(), micros.to_string(), js_round(seconds).to_string(), summary],
    )
    .await?;
    let ended = save_call(ctx, db, call, |next| {
        next.state = "ended".into();
        next.ended_at = Some(ended_at);
        next.said = Vec::new();
        next.recording = false;
        next.transcribing = false;
    })
    .await?;
    cancel_events(db, &call_end_key(&call.id)).await?;
    cancel_events(db, &alive_key(&call.id)).await?;
    if let Some(contact_id) = call.contact_id.as_deref().filter(|_| call.test && call.said.iter().any(|line| line["from"] == "contact")) {
        queue_call_summary(db, &place, &call.id, &call.agent_id, Some(contact_id), None, ctx.now()).await?;
    }
    if !call.test && call.joined_at.is_some() && call.said.iter().any(|line| line["from"] == "contact") && !after_call_of(ctx, &call.id).await?.is_null() {
        queue_call_summary(db, &place, &call.id, &call.agent_id, call.contact_id.as_deref(), Some(&call.said), ctx.now()).await?;
    }
    Ok(ended)
}

async fn def_of_call(db: &Db, place: &Place, call: &CallRow, model: &str) -> Result<Option<Value>, Error> {
    let mut def = if call.test {
        load_agent(db, place, &call.agent_id, model, false, false).await.ok().map(|a| a.draft)
    } else {
        match call.agent_version {
            None => None,
            Some(v) => version_of(db, place, &call.agent_id, v, model).await?,
        }
    };
    if let Some(def) = &mut def {
        as_opened(&mut def["voice"], &call.opened);
    }
    Ok(def)
}

async fn voice_of_call(db: &Db, place: &Place, call: &CallRow, model: &str) -> Result<Option<Value>, Error> {
    Ok(def_of_call(db, place, call, model).await?.and_then(|d| d.get("voice").filter(|v| !v.is_null()).cloned()))
}

pub struct TestCall {
    pub room: Value,
    pub log_entry_id: String,
    pub price_per_minute: Value,
}

pub async fn voice_test_call(ctx: &Ctx, agent_id: &str, contact_id: &str, direction: &str, on_phone: bool, tried: &Value) -> Result<TestCall, Error> {
    let ai = ai_of(ctx)?;
    let Some(rooms) = ai.rooms.clone() else { return Err(internal("Voice rooms are not set up on this server, so no test call can start.")) };
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let agent = load_agent(db, &place, agent_id, &model_of(&ai), false, false).await?;
    let mut voice = agent.draft["voice"].clone();
    if !truthy(&voice["on"]) {
        return Err(ToolError::new(ErrorCode::InvalidInput, format!("Voice is off for {}; turn it on to test a call.", agent.name)).with_fields(vec![FieldProblem::new("mode", "Voice is off.")]).into());
    }
    let runs = if tried.as_object().is_some_and(|parts| !parts.is_empty()) {
        let says = worker_says(Some(&*rooms), ENGINES).await?;
        let models = Models::read(ctx, &says).await?;
        let mut problems = Vec::new();
        voice = change_voice(Some(&voice), tried, &models, &reasons_off(&says), &mut problems);
        if !problems.is_empty() {
            return Err(refuse(&problems.into_iter().map(|p| Problem::new(format!("voice.{}", p.path), p.message)).collect::<Vec<_>>()));
        }
        models.runs(&voice)
    } else {
        Models::for_call(ctx, Some(&*rooms), &voice).await?
    };
    ensure_rooms_connection(db, &*rooms, &place.sub_account_id).await?;
    let price_per_minute = money(minute_prices(ctx, std::slice::from_ref(&runs.item)).await?.get(&runs.item));
    let reservation_id = match ai.gateway.hold_voice(ctx, agent_id, VOICE_BLOCK_MINUTES, &runs.item).await? {
        VoiceHold::Held { reservation_id } => reservation_id,
        VoiceHold::Refused { code, reason } => return Err(ToolError::wallet_refused(code, format!("The test call cannot start: {reason}")).into()),
        VoiceHold::Capped { reason } => return Err(ToolError::new(ErrorCode::QuotaExceeded, format!("The test call cannot start: {reason}")).into()),
    };
    match test_call(ctx, &ai, &*rooms, &agent, &voice, &runs, contact_id, direction, on_phone, reservation_id).await {
        Ok((room, log_entry_id)) => Ok(TestCall { room, log_entry_id, price_per_minute }),
        Err(RoomsError::Unavailable { message, for_now }) => Err(ToolError::new(if for_now { ErrorCode::QuotaExceeded } else { ErrorCode::Internal }, format!("The test call cannot start: {message}")).into()),
        Err(RoomsError::Other(error)) => Err(error),
    }
}

#[allow(clippy::too_many_arguments)]
async fn test_call(ctx: &Ctx, ai: &Ai, rooms: &dyn RoomsPort, agent: &Agent, voice: &Value, runs: &Runs, contact_id: &str, direction: &str, on_phone: bool, reservation_id: Option<String>) -> Result<(Value, String), RoomsError> {
    let place = place_of(&ctx.tenant).map_err(Error::from)?;
    let principal = ctx.tenant.principal.clone();
    if on_phone {
        let call = open_call(
            ctx,
            ai,
            rooms,
            OpenCall {
                agent_id: &agent.id,
                version: None,
                test: true,
                voice,
                runs,
                direction: "outbound",
                channel: "call",
                phone_call_id: None,
                contact_id: Some(contact_id),
                caller: "",
                reservation_id,
                purpose: Some("informational:conversation"),
                pretend_inbound: direction == "inbound",
                room: None,
                login: true,
            },
        )
        .await?;
        let phone = contact_for(ctx, contact_id, &agent.draft, false).await?.phone;
        let via_line = phone.is_some() && rooms.has("canDial").await? && rooms.call("canDial", Vec::new()).await? == true;
        let room_at = if places_room_first(voice, rooms).await? { Some((sip_address(rooms, &call.room).await?, RING_SECONDS)) } else { None };
        let dialled = dial_room(
            ctx,
            ai,
            &call,
            Dial {
                name: &agent.name,
                recording: truthy(&voice["recording"]),
                transcribe: truthy(&voice["transcripts"]),
                channel_account_id: None,
                purpose: Some("informational:conversation"),
                keep_open_if: Some(Box::new(move |reason: &str| via_line && NO_NUMBER.is_match(reason))),
                room: room_at,
            },
        )
        .await?;
        let reason = match dialled {
            Dialled::Placed(_) => return Ok((Value::Null, call.id)),
            Dialled::NotPlaced { reason, open, .. } => {
                if open {
                    if let Some(phone) = &phone {
                        append_entry(db_of(ctx)?, &place, &call.id, warned(ctx.now(), "A test call from the platform's test line: this Sub-account has no number that places calls.")).await?;
                        rooms.call("invite", vec![json!(call.room), json!({ "phone": phone, "from": "" })]).await?;
                        return Ok((Value::Null, call.id));
                    }
                }
                reason
            }
        };
        rooms.call("close", vec![json!(call.room)]).await?;
        let why = if NO_NUMBER.is_match(&reason) {
            format!("{reason} The platform's test line was not used: {}.", if phone.is_none() { "the Contact has no phone number" } else { "it is not set up on this server" })
        } else {
            reason
        };
        return Err(Error::from(ToolError::new(ErrorCode::InvalidInput, format!("The test call could not be placed: {why}")).with_fields(vec![FieldProblem::new("contactId", why)])).into());
    }
    let call = open_call(
        ctx,
        ai,
        rooms,
        OpenCall {
            agent_id: &agent.id,
            version: None,
            test: true,
            voice,
            runs,
            direction,
            channel: "call",
            phone_call_id: None,
            contact_id: Some(contact_id),
            caller: "",
            reservation_id,
            purpose: None,
            pretend_inbound: false,
            room: None,
            login: false,
        },
    )
    .await?;
    let who = format!("web:{}", principal.on_behalf_of.clone().unwrap_or_else(|| principal.id.clone()));
    let token = rooms.call("token", vec![json!(call.room), json!(who)]).await?;
    let mut joined = Map::new();
    joined.insert("name".into(), json!(call.room));
    joined.insert("token".into(), token);
    if let Some(url) = rooms.url().await? {
        joined.insert("url".into(), json!(url));
    }
    Ok((Value::Object(joined), call.id))
}

fn reasons_off(says: &Value) -> Vec<(String, String)> {
    says["off"].as_array().into_iter().flatten().map(|o| (o["engine"].as_str().unwrap_or_default().to_owned(), o["reason"].as_str().unwrap_or_default().to_owned())).collect()
}

async fn live_ai_agents_voices_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    let voices: Vec<_> = match input["language"].as_str() {
        None => VOICES.iter().collect(),
        Some(language) => VOICES.iter().filter(|v| speaks(v, language)).collect(),
    };
    let rooms = ai.rooms.as_deref();
    let (says, eleven) = futures::join!(worker_says(rooms, ENGINES), worker_says(rooms, "elevenVoices"));
    let (says, eleven) = (says?, eleven?);
    let worker_off = reasons_off(&says);
    let off: Vec<Value> = worker_off
        .iter()
        .filter(|(e, _)| VOICE_ENGINES.contains(&e.as_str()) || PIPELINES.contains(&e.as_str()) || is_partner(e))
        .map(|(engine, reason)| json!({ "engine": engine, "reason": reason }))
        .collect();
    let saved = match input["id"].as_str() {
        Some(id) => load_agent(db_of(&ctx)?, &place_of(&ctx.tenant)?, id, &model_of(&ai), false, false).await?.draft["voice"].clone(),
        None => Value::Null,
    };
    let mut picked = if saved.is_object() { saved.clone() } else { json!({}) };
    as_opened(&mut picked, &input);
    let models = Models::read(&ctx, &says).await?;
    let (live, brains, partners) = (models.live(), models.brains(), models.partners());
    let mut names = Map::new();
    for id in PIPELINE_HEARING {
        names.insert(id.to_owned(), json!(hearing_of(id, models.on_key()).0));
    }
    for id in PIPELINE_BRAINS {
        names.insert(id.to_owned(), json!(model_name(id)));
    }
    names.extend(brains.iter().map(|m| (m.id.clone(), json!(m.name))).chain(live.iter().map(|m| (m.id.clone(), json!(m.name)))));
    for p in partners {
        names.insert(p.id.clone(), json!(p.name));
        names.extend(p.brains.iter().map(|b| (b.id.clone(), json!(b.name))));
    }
    let mut engines: Vec<&str> = VOICE_ENGINES.to_vec();
    for id in PIPELINES.into_iter().chain(live.iter().map(|m| m.id.as_str())).chain(partners.iter().map(|p| p.id.as_str())) {
        if !engines.contains(&id) {
            engines.push(id);
        }
    }
    let catalogue = catalogue(&worker_off, &models, &ElevenVoices::of(&eleven), &saved);
    Ok(json!({
        "voices": voices.iter().map(|v| json!({ "id": v.id, "name": v.name, "languages": v.languages })).collect::<Vec<_>>(),
        "engines": engines,
        "defaultEngine": DEFAULT_VOICE_ENGINE,
        "unavailable": off,
        "ownVoice": OWN_VOICE,
        "hearing": PIPELINE_HEARING,
        "brains": brains.iter().map(|m| &m.id).collect::<Vec<_>>(),
        "names": names,
        "catalogue": with_prices(&ctx, &models, catalogue, &picked).await?,
    }))
}

async fn live_ai_agents_voices_sample(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    let rooms = match &ai.rooms {
        Some(rooms) if rooms.has("voiceSample").await? => rooms.clone(),
        _ => return Err(internal("Voice samples need the voice worker, which is not set up on this server.")),
    };
    let voice_id = input["voiceId"].clone();
    let language = input["language"].as_str().unwrap_or("en-US").to_owned();
    let engine = input["engine"].clone();
    if !VOICES.iter().any(|v| v.id == voice_id) || !VOICE_LANGUAGES.iter().any(|l| l.eq_ignore_ascii_case(&language) || base_of(l) == language) || engine.as_str().is_some_and(|e| !["pipeline", "pipeline-gemini-tts", "pipeline-gemini-flash-tts"].contains(&e)) {
        return Err(ToolError::invalid("There is no sample of that. Give a voice and a language from live-ai-agents.voices.list, and leave the engine out for a realtime model.").into());
    }
    let wav = ctx
        .services
        .outside(Box::new(move |_tools| Box::pin(async move { room(&*rooms, "voiceSample", vec![voice_id, json!(language), engine]).await.map_err(|_| internal("Google couldn't make a sample of this voice. Try again in a minute.")) })), reads_again())
        .await?;
    use base64::Engine as _;
    Ok(json!({ "contentType": "audio/wav", "base64": base64::engine::general_purpose::STANDARD.encode(bytes_of(&wav)) }))
}

async fn live_ai_agents_voice_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    let rooms = ai.rooms.clone();
    let asks_eleven = input["elevenVoiceId"].is_string();
    let asks_language = input.get("engine").is_none() && ["languages", "otherLanguages"].iter().any(|key| input.get(*key).is_some());
    let asks_live = ["on", "engine", "hearing", "brain", "thinking", "talker", "talkerVoiceId", "languages", "otherLanguages"].iter().any(|key| input.get(*key).is_some());
    let said = match &rooms {
        Some(r) if asks_eleven || asks_live => {
            let r = r.clone();
            ctx.services
                .outside(
                    Box::new(move |_tools| {
                        Box::pin(async move {
                            let ask = |yes: bool, method: &'static str| worker_says(yes.then_some(&*r), method);
                            let (eleven, engines) = futures::join!(ask(asks_eleven || asks_language, "elevenVoices"), ask(asks_live, ENGINES));
                            Ok(json!({ "eleven": eleven?, "engines": engines? }))
                        })
                    }),
                    reads_again(),
                )
                .await?
        }
        _ => json!({}),
    };
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), &model_of(&ai), true, false).await?;
    let mut problems: Vec<Problem> = Vec::new();
    if asks_eleven {
        let voices = said["eleven"]["voices"].as_array().cloned().unwrap_or_default();
        if !voices.is_empty() && !voices.iter().any(|v| v["id"] == input["elevenVoiceId"]) {
            let some: Vec<String> = voices.iter().take(12).map(|v| format!("{} ({})", v["name"].as_str().unwrap_or_default(), v["id"].as_str().unwrap_or_default())).collect();
            problems.push(Problem::new(
                "elevenVoiceId",
                format!("There is no ElevenLabs voice {} on this platform's account. Some that are: {}.", input["elevenVoiceId"].as_str().unwrap_or_default(), some.join(", ")),
            ));
        }
    }
    let before_voice = before.draft.get("voice").filter(|v| !v.is_null());
    let models = Models::read(&ctx, &said["engines"]).await?;
    let off = reasons_off(&said["engines"]);
    let voice = change_voice(before_voice, &input, &models, &off, &mut problems);
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    if truthy(&voice["on"]) {
        if let Some(rooms) = &rooms {
            ensure_rooms_connection(db, &**rooms, &place.sub_account_id).await?;
        }
    }
    if before_voice.is_some_and(|b| stringify(b) == stringify(&voice)) {
        return Ok(kept(&ctx, agent_out(db, &place, &before).await?));
    }
    let also = match before_voice.filter(|_| asks_language) {
        Some(b) => moved(&catalogue(&off, &models, &ElevenVoices::of(&said["eleven"]), b), b, &voice),
        None => Vec::new(),
    };
    let mut next = before.clone();
    if let Value::Object(draft) = &mut next.draft {
        draft.insert("voice".into(), voice);
    }
    let agent = save_agent(&ctx, db, &place, Some(&before), &next).await?;
    let mut out = agent_out(db, &place, &agent).await?;
    if !also.is_empty() {
        out["alsoChanged"] = json!(also);
    }
    Ok(out)
}

async fn live_ai_agents_calls_machine(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let placed = voice_call(db, &place, Where::Phone(input["callId"].as_str().unwrap_or_default()), false).await?;
    let rooms = match (&placed, &ai.rooms) {
        (Some(p), Some(r)) if p.direction == "outbound" && p.state != "ended" && r.has("signal").await? => r.clone(),
        _ => return Ok(kept(&ctx, json!({ "told": false }))),
    };
    let name = placed.map(|p| p.room).unwrap_or_default();
    let told = ctx
        .services
        .outside(Box::new(move |_tools| Box::pin(async move { Ok(json!(rooms.call("signal", vec![json!(name), json!({ "machine": true })]).await.is_ok())) })), turn_again())
        .await?;
    Ok(kept(&ctx, json!({ "told": told == true })))
}

async fn end_unanswered(ctx: &Ctx, ai: &Ai, placed: &CallRow, reason: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    db.execute(
        "UPDATE ai_agent_log SET summary = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND summary IS NULL",
        &params![&place.sub_account_id, &place.account_id, &placed.id, js_slice(&format!("Not answered: {reason}"), 500)],
    )
    .await?;
    let name = agent_name(db, &place, &placed.agent_id).await?.unwrap_or_default();
    end_call(ctx, ai, placed, &name, None, true).await?;
    cancel_events(db, &format!("ai.voice-join:{}", placed.id)).await?;
    let mut data = Map::new();
    data.insert("callId".into(), json!(placed.id));
    ctx.activity.event(BusinessEventInput { record_kind: Some(VOICE_CALL_KIND.into()), record_id: Some(placed.id.clone()), ..BusinessEventInput::new(UNANSWERED_EVENT, data) });
    Ok(())
}

async fn live_ai_agents_calls_dial_ready(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let call = voice_call(db, &place, Where::Phone(input["callId"].as_str().unwrap_or_default()), false).await?;
    let ready = call.is_some_and(|c| c.state == "waiting" && c.direction == "outbound" && c.room_first != Some(true) && c.contact_id.as_deref() == input["contactId"].as_str());
    Ok(json!({ "ready": ready }))
}

async fn live_ai_agents_calls_native_dial_ended(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(record_id) = input["recordId"].as_str().filter(|r| !r.is_empty() && input["type"] == "phone.call.native-dial-ended" && input["recordKind"] == "call") else {
        return Ok(kept(&ctx, json!({ "ended": false })));
    };
    let ai = ai_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let placed = voice_call(db, &place, Where::Phone(record_id), true).await?;
    let Some(placed) = placed.filter(|p| p.state == "waiting" && p.direction == "outbound" && p.room_first != Some(true) && p.joined_at.is_none()) else {
        return Ok(kept(&ctx, json!({ "ended": false })));
    };
    end_unanswered(&ctx, &ai, &placed, "The phone call ended before the person answered.").await?;
    Ok(json!({ "ended": true }))
}

async fn live_ai_agents_calls_unanswered(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let placed = voice_call(db, &place, Where::Phone(input["callId"].as_str().unwrap_or_default()), true).await?;
    let Some(placed) = placed.filter(|p| p.direction == "outbound" && p.room_first == Some(true) && p.state == "waiting") else {
        return Ok(kept(&ctx, json!({ "ended": false })));
    };
    end_unanswered(&ctx, &ai, &placed, input["reason"].as_str().unwrap_or_default()).await?;
    Ok(json!({ "ended": true }))
}

async fn live_ai_agents_rooms_tell(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let rooms = ai.rooms.clone();
    let kind = input["type"].as_str().unwrap_or_default().to_owned();
    let record_id = input["recordId"].as_str().filter(|r| !r.is_empty()).map(str::to_owned);
    let no = |ctx: &Ctx| Ok(kept(ctx, json!({ "told": false })));
    if kind == PHONE_RECORDING_STOPPED {
        if let Some(record_id) = &record_id {
            let call = voice_call(db, &place, Where::Phone(record_id), true).await?;
            let Some(call) = call.filter(|c| rooms.is_some() && c.state != "ended" && !c.recording_stopped) else { return no(&ctx) };
            save_call(&ctx, db, &call, |next| next.recording_stopped = true).await?;
            if call.joined_at.is_some() {
                ctx.activity.event(BusinessEventInput { record_kind: Some(VOICE_CALL_KIND.into()), record_id: Some(call.id.clone()), ..BusinessEventInput::new(STOP_ROOM_RECORDING, Map::new()) });
            }
            return Ok(json!({ "told": true }));
        }
    }
    if kind == STOP_ROOM_RECORDING {
        if let Some(record_id) = &record_id {
            let call = voice_call(db, &place, Where::Id(record_id), false).await?;
            let (Some(call), Some(rooms)) = (call.filter(|c| c.recording_stopped), rooms.clone()) else { return no(&ctx) };
            ctx.services.outside(Box::new(move |_tools| Box::pin(async move { room(&*rooms, "recording", vec![json!(call.room), json!(false)]).await })), turn_again()).await?;
            return Ok(kept(&ctx, json!({ "told": true })));
        }
    }
    let call = match &input["recordId"] {
        Value::Null => None,
        id => voice_call(db_of(&ctx)?, &place, Where::Id(id.as_str().unwrap_or_default()), false).await?,
    };
    let (Some(call), Some(rooms)) = (call, rooms) else { return no(&ctx) };
    if call.room_first != Some(true) && kind != UNANSWERED_EVENT {
        return no(&ctx);
    }
    let answered_at = if kind == ANSWERED_EVENT && call.state != "ended" { call.joined_at } else { None };
    let unanswered = kind == UNANSWERED_EVENT && call.state == "ended" && call.joined_at.is_none();
    if answered_at.is_none() && !unanswered {
        return no(&ctx);
    }
    let records = call.recording || call.transcribing;
    let name = call.room.clone();
    let told_rooms = rooms.clone();
    let missed = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let rooms = told_rooms;
                    let signals = rooms.has("signal").await?;
                    if unanswered {
                        if signals {
                            let _ = rooms.call("signal", vec![json!(name), json!({ "ended": true })]).await;
                        }
                        let _ = rooms.call("close", vec![json!(name)]).await;
                        return Ok(json!(""));
                    }
                    let mut why = String::new();
                    for tries in 0..ANSWER_SIGNAL_TRIES {
                        let sent = if signals { rooms.call("signal", vec![json!(name), json!({ "answered": true, "at": answered_at })]).await.map(|_| ()) } else { Ok(()) };
                        match sent {
                            Ok(()) => {
                                why.clear();
                                break;
                            }
                            Err(error) => {
                                why = error_text(&error);
                                if tries + 1 < ANSWER_SIGNAL_TRIES {
                                    tokio::time::sleep(Duration::from_millis(ANSWER_SIGNAL_WAIT_MS)).await;
                                }
                            }
                        }
                    }
                    if records {
                        let _ = rooms.call("recording", vec![json!(name), json!(true)]).await;
                    }
                    Ok(json!(why))
                })
            }),
            turn_again(),
        )
        .await?;
    if records {
        let current = voice_call(db_of(&ctx)?, &place, Where::Id(&call.id), false).await?;
        if current.is_some_and(|c| c.recording_stopped) {
            let (rooms, name) = (rooms.clone(), call.room.clone());
            ctx.services.outside(Box::new(move |_tools| Box::pin(async move { room(&*rooms, "recording", vec![json!(name), json!(false)]).await })), turn_again()).await?;
        }
    }
    let missed = missed.as_str().unwrap_or_default();
    if !missed.is_empty() {
        let warning = js_slice(&format!("The room was not told the person answered ({missed}); the agent hears of it by asking."), 500);
        let entry = Append { timeline: vec![json!({ "at": iso_ms(ctx.now()), "kind": "warning", "warning": warning })], ..Append::default() };
        if append_entry(db_of(&ctx)?, &place, &call.id, entry).await? {
            ctx.activity.event(BusinessEventInput {
                record_kind: Some(VOICE_CALL_KIND.into()),
                record_id: Some(call.id.clone()),
                ..BusinessEventInput::new("live-ai-agents.call.warning", Map::from_iter([("callId".into(), json!(call.id))]))
            });
            return Ok(json!({ "told": true }));
        }
    }
    Ok(kept(&ctx, json!({ "told": true })))
}

fn has_notice(voice: &Value) -> bool {
    !notice_words(voice).is_null()
}

fn notice_words(voice: &Value) -> Value {
    let said = voice["recordingNotice"].as_str().map(js_trim).filter(|said| !said.is_empty() && (truthy(&voice["recording"]) || truthy(&voice["transcripts"])));
    said.map_or(Value::Null, |said| json!({ "text": said, "language": voice["languages"][0].as_str().and_then(|l| l.split('-').next()).unwrap_or("en") }))
}

fn no_answer(answer: &str) -> Value {
    json!({ "answer": answer, "sip": null, "agentId": null, "recording": false, "transcripts": false })
}

async fn answered_in_room(ctx: &Ctx, ai: &Ai, placed: &CallRow, stopped: bool) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let voice = voice_of_call(db, &place, placed, &model_of(ai)).await?;
    let (Some(voice), Some(rooms)) = (voice, ai.rooms.clone()) else { return Ok(kept(ctx, no_answer("none"))) };
    let now = ctx.now();
    let live = save_call(ctx, db, placed, |next| {
        next.state = "live".into();
        next.joined_at = Some(now);
        next.recording = truthy(&voice["recording"]);
        next.transcribing = truthy(&voice["transcripts"]);
        next.recording_stopped = stopped;
    })
    .await?;
    plan_call_end(ctx, &live, longest(&voice), 0).await?;
    let mut data = Map::new();
    data.insert("callId".into(), json!(placed.id));
    ctx.activity.event(BusinessEventInput { record_kind: Some(VOICE_CALL_KIND.into()), record_id: Some(placed.id.clone()), ..BusinessEventInput::new(ANSWERED_EVENT, data) });
    Ok(json!({ "answer": "ai", "sip": sip_address(&*rooms, &placed.room).await?, "agentId": placed.agent_id, "recording": live.recording, "transcripts": live.transcribing, "notice": has_notice(&voice), "noticeWords": notice_words(&voice) }))
}

async fn live_ai_agents_calls_answer(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let model = model_of(&ai);
    let Some(rooms) = ai.rooms.clone() else { return Ok(kept(&ctx, no_answer("none"))) };
    let call_id = input["callId"].as_str().unwrap_or_default();
    if input["direction"] == "outbound" {
        let placed = voice_call(db, &place, Where::Phone(call_id), true).await?;
        let Some(placed) = placed.filter(|p| p.state == "waiting") else { return Ok(kept(&ctx, no_answer("none"))) };
        let stopped = input["recordingStopped"] == true || placed.recording_stopped;
        if placed.room_first == Some(true) {
            return answered_in_room(&ctx, &ai, &placed, stopped).await;
        }
        let voice = if placed.test {
            load_agent(db, &place, &placed.agent_id, &model, false, false).await.ok().map(|a| a.draft["voice"].clone())
        } else {
            live_voice(db, &place, &placed.agent_id, &model).await?.map(|l| l.def["voice"].clone())
        };
        let Some(voice) = voice.filter(truthy) else { return Ok(kept(&ctx, no_answer("none"))) };
        save_call(&ctx, db, &placed, |next| next.recording_stopped = stopped).await?;
        return Ok(json!({
            "answer": "ai",
            "sip": sip_address(&*rooms, &placed.room).await?,
            "agentId": placed.agent_id,
            "recording": !stopped && truthy(&voice["recording"]),
            "transcripts": !stopped && truthy(&voice["transcripts"]),
            "notice": has_notice(&voice), "noticeWords": notice_words(&voice),
        }));
    }
    let Some(agent_id) = input["agentId"].as_str().map(str::to_owned) else { return Ok(kept(&ctx, no_answer("none"))) };
    let sip_room = input["room"].as_str();
    if let Some(r) = sip_room {
        if sub_account_of_room(r).as_deref() != Some(place.sub_account_id.as_str()) {
            return Err(not_found().into());
        }
    }
    let live = match live_voice(db, &place, &agent_id, &model).await? {
        Some(live) if !stays_quiet(&ctx, &live.def).await? => live,
        _ => return Ok(kept(&ctx, no_answer("none"))),
    };
    let (version, voice) = (live.version, live.def["voice"].clone());
    let contact_id = input["contactId"].as_str();
    if let Some(contact) = contact_id {
        let off = one(db, "SELECT off FROM ai_agent_contacts_off WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3", params![&place.sub_account_id, &place.account_id, contact]).await?;
        if off.and_then(|r| r.bool("off")).unwrap_or(false) {
            return Ok(kept(&ctx, no_answer("none")));
        }
    }
    let runs = Models::for_call(&ctx, Some(&*rooms), &voice).await?;
    let reservation_id = match ai.gateway.hold_voice(&ctx, &agent_id, VOICE_BLOCK_MINUTES, &runs.item).await? {
        VoiceHold::Capped { .. } => return Ok(kept(&ctx, no_answer("none"))),
        VoiceHold::Held { reservation_id } => reservation_id,
        VoiceHold::Refused { code, .. } => {
            let mut short = no_answer("wallet-empty");
            short["short"] = json!(code);
            return Ok(kept(&ctx, short));
        }
    };
    let mut used = voice.clone();
    if sip_room.is_some() {
        used["recording"] = json!(false);
    }
    let call = open_call(
        &ctx,
        &ai,
        &*rooms,
        OpenCall {
            agent_id: &agent_id,
            version: Some(version),
            test: false,
            voice: &used,
            runs: &runs,
            direction: "inbound",
            channel: input["channel"].as_str().unwrap_or("call"),
            phone_call_id: Some(call_id),
            contact_id,
            caller: input["from"].as_str().unwrap_or_default(),
            reservation_id,
            purpose: None,
            pretend_inbound: false,
            room: sip_room,
            login: true,
        },
    )
    .await
    .map_err(rooms_error)?;
    Ok(json!({
        "answer": "ai",
        "sip": sip_address(&*rooms, &call.room).await?,
        "agentId": agent_id,
        "agentName": agent_name(db, &place, &agent_id).await?,
        "recording": sip_room.is_none() && truthy(&voice["recording"]),
        "transcripts": truthy(&voice["transcripts"]),
        "notice": has_notice(&used), "noticeWords": notice_words(&used),
    }))
}

fn parse_event(payload: &str) -> Option<(String, Map<String, Value>)> {
    let value: Value = serde_json::from_str(payload).ok().map(madops_base::json::normalize_numbers)?;
    let Value::Object(o) = value else { return None };
    let id = o.get("id")?.as_str()?.to_owned();
    if o.get("type").and_then(Value::as_str) != Some("room") {
        return None;
    }
    match o.get("data") {
        Some(Value::Object(data)) => Some((id, data.clone())),
        _ => None,
    }
}

fn room_of(payload: &str) -> Option<String> {
    parse_event(payload).and_then(|(_, data)| data.get("room").and_then(Value::as_str).map(str::to_owned))
}

fn turn_event(data: &Map<String, Value>) -> Option<Value> {
    let get = |k: &str| data.get(k).cloned().unwrap_or(Value::Null);
    let kind = get("kind");
    let caller = kind == "phone" || kind == "web";
    let over = |kind: &str| match data.get("at").and_then(Value::as_str).and_then(date_parse) {
        Some(at) => json!({ "kind": kind, "at": at }),
        None => json!({ "kind": kind }),
    };
    match data.get("event").and_then(Value::as_str) {
        Some("participant-left") => {
            let identity = data.get("identity").and_then(Value::as_str)?;
            (identity.starts_with("phone:") || caller).then(|| over("left"))
        }
        Some("room-finished") => Some(over("finished")),
        Some("setup") => Some(json!({ "kind": "setup", "resume": get("resume") == true, "failed": get("failed") == true, "goOn": get("goOn") == true })),
        Some("brain") => Some(json!({ "kind": "brain", "brain": get("brain"), "thinking": get("thinking") })),
        Some("live") => Some(json!({ "kind": "live" })),
        Some("said") => {
            let from = get("from");
            let text = data.get("text").and_then(Value::as_str)?;
            if !(from == "contact" || from == "agent") || js_trim(text).is_empty() {
                return None;
            }
            let mut out = Map::new();
            out.insert("kind".into(), json!("said"));
            out.insert("from".into(), from);
            out.insert("text".into(), json!(js_slice(text, 10_000)));
            if let Some(at) = data.get("at").and_then(Value::as_str).and_then(date_parse) {
                out.insert("at".into(), json!(at));
            }
            Some(Value::Object(out))
        }
        Some("tool") => {
            let name = data.get("name").and_then(Value::as_str)?;
            let input = data.get("input").filter(|i| i.is_object())?;
            Some(json!({ "kind": "tool", "name": name, "input": input }))
        }
        Some("timeline") => crate::schemas::timeline_item().parse(&get("line")).ok().map(|line| json!({ "kind": "timeline", "line": line })),
        Some("voicemail") => {
            let category = data.get("category").and_then(Value::as_str)?;
            let seconds = data.get("seconds").and_then(Value::as_f64).filter(|s| *s >= 0.0).map_or(0.0, |s| s.min(7_200.0));
            Some(json!({ "kind": "voicemail", "category": js_slice(category, 40), "left": get("left") == true, "seconds": madops_base::json::normalize_numbers(json!(seconds)) }))
        }
        _ => None,
    }
}

fn received(event_id: &str, applied: bool, result: Option<Value>) -> Value {
    let mut out = json!({ "eventId": event_id, "applied": applied });
    if let Some(result) = result {
        out["result"] = result;
    }
    out
}

async fn stopped_since(ctx: &Ctx, ai: &Ai, place: &Place, call: &CallRow) -> Result<Option<&'static str>, Error> {
    if ai.gateway.switched_off(ctx, "live-agents").await?.is_some() {
        return Ok(Some("Live AI agents were switched off during the call"));
    }
    if call.test {
        return Ok(None);
    }
    let found = one(
        db_of(ctx)?,
        "SELECT a.live_version IS NOT NULL AND a.deleted_at IS NULL AS live,
                EXISTS (SELECT 1 FROM ai_agent_contacts_off o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.contact_id = $4::uuid AND o.off) AS off
           FROM ai_agents a WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3",
        params![&place.sub_account_id, &place.account_id, &call.agent_id, call.contact_id.as_deref()],
    )
    .await?;
    let is = |name: &str| found.as_ref().and_then(|row| row.bool(name));
    Ok(match (is("live"), is("off")) {
        (Some(false), _) => Some("The agent was unpublished during the call"),
        (_, Some(true)) => Some("AI was switched off for this Contact during the call"),
        _ => None,
    })
}

async fn agent_transfer(ctx: &Ctx, input: Value) -> Result<Option<ToolError>, Error> {
    let work = Box::new(move |tools: Caller| Box::pin(async move { Ok(result_value(&tools.call("calls.agent.transfer", input).await?)) }) as madops_base::tool::BoxFuture<Result<Value, Error>>);
    let done = ctx.services.outside(work, turn_again()).await?;
    Ok(ok_data(&done).is_none().then(|| error_of(&done)))
}

async fn phone_says(ctx: &Ctx, call: &CallRow) -> Value {
    let Some(phone) = &call.phone_call_id else { return Value::Null };
    match ctx.tools().call("calls.held", json!({ "id": phone })).await {
        Ok(CallResult::Ok { data, .. }) => data,
        Ok(CallResult::Err(error)) => {
            ctx.services.report(&format!("ai: whether call {phone} is on hold could not be read, so the agent goes on as if it is not: {} {}", error.code.as_str(), error.message));
            Value::Null
        }
        Err(_) => Value::Null,
    }
}

async fn run_turns(ctx: &Ctx, ai: &Ai, call: &CallRow, turns: Vec<(String, Value)>) -> Result<Vec<Value>, Error> {
    let place = place_of(&ctx.tenant)?;
    let agent = one(
        db_of(ctx)?,
        "SELECT permission_version::text FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![&place.sub_account_id, &place.account_id, &call.agent_id],
    )
    .await?;
    let Some(agent) = agent else { return Err(internal(NO_TURN_NOW)) };
    let runtime = ai.platform.runtime().clone();
    let tenant = agent_tenant(call, int_of(&agent.value("permission_version")).unwrap_or(0));
    let asks: Vec<_> = turns.into_iter().map(|(operation, turn)| (js_slice(&operation, 200), json!({ "id": call.id, "event": turn }))).collect();
    let rooms = ai.rooms.clone();
    let name = call.room.clone();
    let done = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let Some(rooms) = rooms else { return Err(internal(ROOMS_NOT_SET_UP)) };
                    let mut done = Vec::new();
                    for (operation_id, ask) in asks {
                        let take = || {
                            let mut options = CallOptions::new(tenant.clone(), Surface::Workflow);
                            options.operation_id = Some(json!(operation_id));
                            runtime.run(VOICE_TURN, ask.clone(), options)
                        };
                        let started = Instant::now();
                        let mut turn = take().await;
                        while matches!(&turn, CallResult::Err(e) if e.code == ErrorCode::OperationInProgress) && started.elapsed().as_millis() < TURN_WAIT_MS {
                            tokio::time::sleep(Duration::from_millis(TURN_WAIT_STEP_MS)).await;
                            turn = take().await;
                        }
                        if matches!(&turn, CallResult::Ok { data, .. } if data["close"] == true) {
                            room(&*rooms, "close", vec![json!(name)]).await?;
                        }
                        done.push(result_value(&turn));
                    }
                    Ok(Value::Array(done))
                })
            }),
            never_again("the turn is kept as it runs, so run again it would be taken twice"),
        )
        .await?;
    Ok(done.as_array().cloned().unwrap_or_default())
}

fn stop_after(ctx: &Ctx, call: &CallRow, paid: &Value) -> Option<String> {
    if let Some(data) = ok_data(paid) {
        return data["stop"].as_str().map(str::to_owned);
    }
    ctx.services.report(&format!("ai: the minutes of call {} could not be charged as it runs: {}", call.id, error_of(paid).message));
    None
}

async fn live_ai_agents_rooms_receive(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some((event_id, data)) = parse_event(input["payload"].as_str().unwrap_or_default()) else { return Err(not_found().into()) };
    let room_name_said = data.get("room").and_then(Value::as_str).unwrap_or_default().to_owned();
    let Some(call) = voice_call(db, &place, Where::Room(&room_name_said), false).await? else { return Err(not_found().into()) };
    let event = data.get("event").and_then(Value::as_str).unwrap_or_default();
    let mut turns = Vec::new();
    if !matches!(event, "participant-left" | "room-finished" | "voicemail") && minutes_due(&call, ctx.now()) {
        turns.push((format!("voice-minutes.{}.{event_id}", call.id), json!({ "kind": "minutes" })));
    }
    if event == "alive" {
        if call.state == "ended" {
            return Ok(kept(&ctx, received(&event_id, false, None)));
        }
        let stop = if turns.is_empty() { None } else { run_turns(&ctx, &ai, &call, turns).await?.first().and_then(|paid| stop_after(&ctx, &call, paid)) };
        let at = ctx.now();
        db.execute(
            "UPDATE ai_voice_calls SET active_at = greatest(active_at, to_timestamp($4 / 1000.0)), agent_at = coalesce(agent_at, to_timestamp($4 / 1000.0)), alive_at = coalesce(alive_at, to_timestamp($4 / 1000.0))
            WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &params![&place.sub_account_id, &place.account_id, &call.id, at.to_string()],
        )
        .await?;
        let agents_in = match &ai.rooms {
            Some(rooms) => rooms.has("agentsIn").await?,
            None => false,
        };
        if call.alive_at.is_none() && agents_in {
            let mut data = Map::new();
            data.insert("callId".into(), json!(call.id));
            data.insert("aliveCheck".into(), json!(true));
            schedule_event(
                db,
                &ScheduledEventInput {
                    record_kind: Some(VOICE_CALL_KIND.into()),
                    record_id: Some(call.id.clone()),
                    data: Some(data),
                    now: Some(at),
                    tool: Some(CALL_END_TOOL.into()),
                    ..ScheduledEventInput::new(alive_key(&call.id), CALL_END_EVENT, at + ALIVE_BOUND_MS)
                },
            )
            .await?;
        }
        let mut out = received(&event_id, true, None);
        let now = phone_says(&ctx, &call).await;
        for key in ["held", "ringing"] {
            if now[key] == true {
                out[key] = json!(true);
            }
        }
        if let Some(why) = stopped_since(&ctx, &ai, &place, &call).await?.map(str::to_owned).or(stop) {
            out["stop"] = json!(why);
        }
        return Ok(kept(&ctx, out));
    }
    if event == "answer-check" {
        let at = call.joined_at;
        return Ok(kept(&ctx, received(&event_id, false, Some(json!({ "answered": at.is_some(), "at": at, "ended": call.state == "ended" })))));
    }
    let turn = turn_event(&data);
    let Some(turn) = turn.filter(|t| call.state != "ended" || t["kind"] == "said") else { return Ok(kept(&ctx, received(&event_id, false, None))) };
    turns.push((format!("voice-turn.{}.{}", call.id, event_id), turn));
    let mut results = run_turns(&ctx, &ai, &call, turns).await?;
    let result = results.pop().unwrap_or_default();
    let stop = results.first().and_then(|paid| stop_after(&ctx, &call, paid));
    let Some(data) = ok_data(&result) else { return Err(error_of(&result).into()) };
    let mut out = Map::new();
    out.insert("eventId".into(), json!(event_id));
    out.insert("applied".into(), json!(true));
    if let Some(session) = data.get("session") {
        out.insert("session".into(), session.clone());
    }
    if let Some(result) = data.get("result") {
        out.insert("result".into(), result.clone());
    }
    if data["ended"] != true {
        if let Some(why) = stopped_since(&ctx, &ai, &place, &call).await?.map(str::to_owned).or(stop) {
            out.insert("stop".into(), json!(why));
        }
    }
    Ok(kept(&ctx, Value::Object(out)))
}

fn live_ai_agents_rooms_receive_ingress() -> SignedIngress {
    SignedIngress {
        verify_all: None,
        verify: Arc::new(|input: Value, _request: IngressRequest| {
            Box::pin(async move {
                let Some(platform) = crate::state::held_platform() else { return Ok(None) };
                let payload = input["payload"].as_str().map(str::to_owned);
                let named = payload.as_deref().and_then(room_of).and_then(|r| sub_account_of_room(&r)).map(|sub| (input["provider"].as_str().unwrap_or_default().to_owned(), rooms_connection_ref(input["connection"].as_str().unwrap_or_default(), &sub)));
                let signature = input["signature"].as_str().map(str::to_owned);
                let (Some((provider, reference)), Some(signed), Some(signature)) = (named, payload, signature) else { return Ok(None) };
                if signature.is_empty() {
                    return Ok(None);
                }
                let accepts = match ai_in(&platform).ok().and_then(|ai| ai.rooms.clone()) {
                    Some(rooms) => rooms.provider().await.ok().as_deref() == Some(provider.as_str()),
                    None => false,
                };
                if !accepts {
                    return Ok(None);
                }
                let found = platform.database.system(|db| async move { find_provider_connection(&db, &provider, &reference).await }).await?;
                let Some(found) = found else { return Ok(None) };
                if !signature_matches(&signed, &signature, &found.secrets, Algorithm::Sha256, Encoding::Hex) {
                    return Ok(None);
                }
                let Some(event_id) = parse_event(&signed).map(|(id, _)| id).filter(|id| !id.is_empty()) else { return Ok(None) };
                Ok(Some(VerifiedEvent { connection_id: found.id, account_id: found.account_id, sub_account_id: found.sub_account_id, event_id }))
            })
        }),
        replayed: Some(Arc::new(|saved: Value| {
            let mut out = saved;
            if let Value::Object(o) = &mut out {
                o.insert("applied".into(), json!(false));
            }
            out
        })),
        quota: None,
        after_region_loss: Some(Arc::new(|_input: &Value| "live")),
        address: None,
    }
}

fn turn_out(ended: bool, close: bool) -> Value {
    json!({ "ended": ended, "close": close })
}

async fn live_ai_agents_voice_turn(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let call = voice_call(db, &place, Where::Id(input["id"].as_str().unwrap_or_default()), true).await?;
    let Some(mut call) = call.filter(|c| c.agent_id == ctx.tenant.principal.id) else { return Err(not_found().into()) };
    let kind = input["event"]["kind"].as_str().unwrap_or_default().to_owned();
    if call.state == "ended" {
        return if kind == "said" { take_turn(&ctx, &call, &input, None).await } else { Ok(kept(&ctx, turn_out(true, false))) };
    }
    if kind == "minutes" {
        return pay_minutes(&ctx, &call).await;
    }
    let engine_kind = ENGINE_EVENTS.contains(&kind.as_str());
    if kind != "finished" {
        let now = ctx.now();
        db.execute(
            &format!(
                "UPDATE ai_voice_calls SET active_at = greatest(active_at, to_timestamp($4 / 1000.0)){} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                if engine_kind { ", agent_at = coalesce(agent_at, to_timestamp($4 / 1000.0))" } else { "" }
            ),
            &params![&place.sub_account_id, &place.account_id, &call.id, now.to_string()],
        )
        .await?;
        call.active_at = Some(call.active_at.unwrap_or(0).max(now));
        if engine_kind && call.agent_at.is_none() {
            call.agent_at = Some(now);
        }
    }
    let (call, moved) = match moved_on(&ctx, ai_of(&ctx)?.as_ref(), &call, &input["event"]).await? {
        Some((call, note)) => (call, Some(note)),
        None => (call, None),
    };
    take_turn(&ctx, &call, &input, moved).await
}

struct ToolPorts {
    calls: Arc<AgentCalls>,
    connectors: Vec<String>,
    dry_run: bool,
}

#[async_trait]
impl TurnPorts for ToolPorts {
    async fn model(&self, _messages: &[ModelMessage], _tools: &[ModelToolSpec], _files: &[ModelFile]) -> Result<(ModelReply, Option<Value>), Error> {
        Err(Error::other("no model on a tool call"))
    }

    async fn run(&self, tool: &str, input: Value) -> Result<Result<Value, Failure>, Error> {
        let (name, input) = registry_call(tool, input, &self.connectors);
        Ok(match self.calls.run(&name, input, None).await {
            CallResult::Ok { data, .. } => Ok(data),
            CallResult::Err(error) => Err((error.code.as_str().to_owned(), error.message)),
        })
    }

    fn dry_run(&self) -> bool {
        self.dry_run
    }
}

fn adjusted_voice(def: &Value, call: &CallRow) -> Option<Value> {
    let voice = def.get("voice").filter(|v| !v.is_null())?;
    let mut voice = voice.clone();
    if call.recording_stopped && truthy(&voice) {
        voice["recording"] = json!(false);
        voice["transcripts"] = json!(false);
    }
    Some(voice)
}

async fn take_turn(ctx: &Ctx, call: &CallRow, input: &Value, moved: Option<Append>) -> Result<Value, Error> {
    let ai = ai_of(ctx)?;
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let model = model_of(&ai);
    let Some(def) = def_of_call(db, &place, call, &model).await? else { return Err(not_found().into()) };
    let Some(voice) = adjusted_voice(&def, call) else { return Err(not_found().into()) };
    let name = agent_name(db, &place, &call.agent_id).await?.unwrap_or_default();
    rooms_of(&ai)?;
    let event = &input["event"];
    if !ENGINE_EVENTS.contains(&event["kind"].as_str().unwrap_or_default()) {
        let mut call = call.clone();
        if let Some(at) = event["at"].as_i64() {
            call.active_at = call.active_at.map(|active| active.min(at));
        }
        end_call(ctx, &ai, &call, &name, longest(&voice), false).await?;
        return Ok(turn_out(true, true));
    }
    let calls = Arc::new(AgentCalls::new(ai.platform.runtime().clone(), ctx.tenant.clone(), &ctx.operation_id.as_deref().map_or_else(|| call.id.clone(), |id| operation_token(&ctx.tenant, id))));
    if call.flow["known"] == true {
        calls.proven("caller-name");
    }
    engine_event(ctx, &ai, call, &def, &voice, &name, event, calls, moved).await
}

fn engine_out(ctx: &Ctx, extra: Map<String, Value>) -> Value {
    let mut answer = turn_out(false, false);
    if let Value::Object(o) = &mut answer {
        for (k, v) in extra {
            o.insert(k, v);
        }
    }
    if ctx.activity.recorded() { answer } else { kept(ctx, answer) }
}

fn extra(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
}

fn offered_for(registry: &Registry, def: &Value, knowledge: &Known) -> Vec<ModelToolSpec> {
    offered_tools(registry, def, false, knowledge).into_iter().filter(|t| !CODE_ONLY.contains(&t.name.as_str())).collect()
}

#[allow(clippy::too_many_arguments)]
async fn engine_event(ctx: &Ctx, ai: &Ai, call: &CallRow, def: &Value, agent_voice: &Value, agent_name: &str, event: &Value, calls: Arc<AgentCalls>, moved: Option<Append>) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let runtime = ai.platform.runtime().clone();
    let mut voice = agent_voice.clone();
    if call.recording_stopped {
        voice["recording"] = json!(false);
        voice["transcripts"] = json!(false);
    }
    let now = ctx.now();
    let kind = event["kind"].as_str().unwrap_or_default();
    let at_place = &place;
    let transcribe = |from: String, text: String, said_at: Option<i64>| async move {
        if call.test {
            let at = said_at.filter(|s| *s >= now - 5 * 60_000 && *s <= now).unwrap_or(now);
            append_entry(db_of(ctx)?, at_place, &call.id, Append { transcript: vec![json!({ "at": iso_ms(at), "from": from, "text": text })], ..Append::default() }).await?;
            return Ok::<(), Error>(());
        }
        let Some(phone) = call.phone_call_id.clone().filter(|_| call.recording || call.transcribing || call.state == "ended") else { return Ok(()) };
        ctx.tools().call("calls.transcript.add", json!({ "id": phone, "segments": [{ "speaker": if from == "contact" { "contact" } else { "other" }, "text": text }] })).await?;
        Ok(())
    };
    let stop_recording = || async {
        if call.state != "waiting" {
            let rooms = rooms_of(ai)?;
            let name = call.room.clone();
            ctx.services.outside(Box::new(move |_tools| Box::pin(async move { room(&*rooms, "recording", vec![json!(name), json!(false)]).await })), turn_again()).await?;
        }
        let stopped = match &call.phone_call_id {
            None => None,
            Some(phone) => Some(ctx.tools().call("calls.recording.stop", json!({ "id": phone })).await?),
        };
        if let Some(current) = voice_call(db_of(ctx)?, &place, Where::Id(&call.id), true).await? {
            save_call(ctx, db_of(ctx)?, &current, |next| next.recording_stopped = true).await?;
        }
        Ok::<Option<String>, Error>(match stopped {
            Some(CallResult::Err(error)) if call.recording || truthy(&voice["recording"]) => Some(error.message),
            _ => None,
        })
    };
    match kind {
        "setup" => {
            if call.state == "ended" {
                return Ok(engine_out(ctx, extra(&[("session", Value::Null)])));
            }
            let mut unread = Unread { go_on: event["goOn"] == true, told: Vec::new() };
            let contact = match &call.contact_id {
                None => None,
                Some(id) => unread.or_without(contact_for(ctx, id, def, false).await.map(Some), "The Contact couldn't be read, so the agent didn't know who it was talking to.")?,
            };
            let on_line = |c: &&ContactFor| call.test || c.addresses.contains(&line_number(call, c.phone.as_deref()));
            let prompt_contact: Option<&PromptContact> = contact.as_ref().filter(on_line).map(|c| &c.prompt);
            let resumed = event["resume"] == true && call.state == "live";
            let (calendars, missed) = call_calendars(ctx, def).await?;
            let mut without: Vec<String> = Vec::new();
            for (id, error) in missed {
                unread.or_without(Err::<(), Error>(error), CALENDAR_UNREAD)?;
                without.push(id);
            }
            let AgentWorkflows { lines: workflows, own_tools, unread: missed } = agent_workflows(ctx, def).await?;
            unread.or_without(missed.map_or(Ok(()), Err), WORKFLOW_UNREAD)?;
            let def = &bookable(def, !calendars.is_empty(), &own_tools);
            let zone = match zone_on_call(call, &calendars) {
                Some(zone) => zone,
                None => business_zone(ctx).await?,
            };
            let iso_today = iso_day(now, &zone)?;
            let kbs = ids_of(&def["knowledgeBaseIds"]);
            let knowledge = known(ctx, &kbs, WHOLE_ON_A_CALL).await?;
            if let Some(note) = moved {
                keep_move(ctx, call, note).await?;
            }
            unread.or_without(ctx.tools().call("custom-values.list", json!({})).await?.into_result().map(|_| ()).map_err(Error::from), "The custom values and opening hours couldn't be read, so the agent spoke without them.")?;
            let opened_as = if call.flow["inbound"] == true { "inbound" } else { call.direction.as_str() };
            let opening_line = if resumed { RESUME_LINE.to_owned() } else { opening_of(opened_as, &voice, &def["greeting"]) };
            let opening = filled_text(ctx, &opening_line, prompt_contact).await?;
            let clock = clock_of(now, &zone)?;
            let heard_first = format!("{}\"{opening}\"", if resumed { "**Opening:** The line dropped a moment ago and you're back on the same call. You open with: " } else { "**Opening:** You open the call with: " });
            let ours = if opened_as == "outbound" { DEFAULT_CALL_OPENING } else { DEFAULT_GREETING };
            let written = [Some(&def["greeting"]), voice.get("callOpening").filter(|_| opened_as == "outbound")].into_iter().flatten().any(|v| v.as_str().is_some_and(|s| !js_trim(s).is_empty()));
            let greets = (!resumed && !written).then(|| js_trim(opening.strip_suffix(ours).unwrap_or_default()).to_owned());
            let first_name = prompt_contact.and_then(|c| c.first_name.clone()).filter(|n| !n.is_empty());
            let opens = match greets.as_deref() {
                None => heard_first,
                Some("") => "**Opening:** You speak first.".to_owned(),
                Some(notice) => format!("**Opening:** You speak first, and start with: \"{notice}\""),
            };
            let prompt = filled_prompt(ctx, def, prompt_contact).await?;
            let spoken = spoken_languages(&voice);
            let visits = match &call.contact_id {
                Some(id) if call.direction == "outbound" && prompt_contact.is_some() => unread.or_without(visits_known(ctx, def, id).await, VISITS_UNREAD)?,
                _ => None,
            };
            let nameless = prompt_contact.is_none_or(|c| name_words(c.first_name.as_deref().unwrap_or_default()).is_empty());
            let offered = offered_for(runtime.registry(), &if nameless { meeting(def) } else { def.clone() }, &knowledge);
            let has = |tool: &str| offered.iter().any(|t| t.name == tool);
            let first = if calendars.len() > 1 { format!("first find out which Calendar they need ({}). Then ", calendar_names(&calendars).join("; ")) } else { String::new() };
            let texts = unread.or_without(text_line(ctx, call).await, "The number to text from couldn't be read, so the agent said it can't text.")?.is_some();
            let (books, moves, cancels) = (has("calendars.bookings.create"), has("calendars.bookings.reschedule"), has("calendars.bookings.cancel"));
            let who = match first_name {
                _ if call.contact_id.is_none() && books => format!("Nobody is on file for this caller. Before you book something, ask for their name and phone number and save them with `{SAVE_DETAILS}`."),
                _ if call.contact_id.is_none() => "Nobody is on file for this caller.".to_owned(),
                _ if call.direction != "outbound" => String::new(),
                Some(first) => format!("You're calling {first}.{}", visits.map(|v| format!(" They have {v}: say so only after they've told you they are {first}.")).unwrap_or_default()),
                None => "You're calling someone whose name you don't know.".to_owned(),
            };
            let offer = format!("{first}call `find_times`.");
            let booking = if books {
                format!("**Booking:** When they want an appointment, {offer}")
            } else if has("calendars.slots.list") {
                format!("**Free times:** When they ask when you're free, {offer}")
            } else {
                String::new()
            };
            let unbooked = without_calendars(without.len(), calendars.is_empty(), "on this call").map(|line| format!("**Appointments:** {line}")).unwrap_or_default();
            let theirs = [
                (has("calendars.bookings.list"), " Call `find_bookings` first."),
                (moves, " To move it, do what your instructions ask for before a move and agree on the new day and time, then call `move`."),
                (cancels, " To cancel it, agree on which one it is, then call `cancel`."),
            ];
            let theirs: String = theirs.into_iter().filter(|(can, _)| *can).map(|(_, how)| how).collect();
            let persona = if opened_as == "outbound" {
                format!("You are {}, and you make calls for the business.", js_trim(agent_name))
            } else {
                format!("You are {}, and you answer the phone for the business.", js_trim(agent_name))
            };
            let engine = voice["engine"].as_str().unwrap_or(DEFAULT_VOICE_ENGINE);
            let starts = startable(&workflows);
            if !unread.told.is_empty() {
                let at = iso_ms(now);
                append_entry(db_of(ctx)?, &place, &call.id, Append { timeline: unread.told.iter().map(|why| json!({ "at": at, "kind": "warning", "warning": why })).collect(), ..Append::default() }).await?;
            }
            if ids_of(&call.flow["withoutCalendars"]) != without || call.flow["zone"] != zone.as_str() {
                if let Some(current) = voice_call(db_of(ctx)?, &place, Where::Id(&call.id), true).await? {
                    save_call(ctx, db_of(ctx)?, &current, |next| {
                        let mut flow = crate::shapes::obj(next.flow.take());
                        flow.insert("withoutCalendars".into(), json!(without));
                        flow.insert("zone".into(), json!(zone));
                        next.flow = Value::Object(flow);
                    })
                    .await?;
                }
            }
            let transfers = def["transfer"].is_object() && (call.test && call.phone_call_id.is_none() || phone_says(ctx, call).await["transfers"] == true);
            let person = if transfers { "**A person:** When they ask for a person, say you are putting them through, then call `transfer_call`." } else { "" };
            let brief = CallBrief {
                persona: format!("{persona} {}", speaks_line(&spoken)),
                def,
                prompt: &prompt,
                profile: business_profile(ctx).await?,
                opening: opens,
                helps: vec![booking, if theirs.is_empty() { theirs } else { format!("**A booking they already have:**{theirs}") }, unbooked, person.to_owned()],
                hangs_up_at_once: engine.starts_with("fish-"),
                sends: texts || offered.iter().any(|t| t.name.contains("send")),
                notes_no_calls: call.contact_id.is_some(),
                facts: vec![who, format!("It's {} ({iso_today}), around {clock} at the business.", day_words_at(now, &zone)?), starts],
                knowledge: &knowledge,
            };
            let hands_over = voice["talker"].as_str().or(voice["engine"].as_str()).is_some_and(|talks| is_partner(talks) && !OWN_VOICE.contains(&talks));
            let voice_instructions = (hands_over || engine == PLANNER).then(|| voice_brief(&brief, !hands_over));
            let instructions = call_brief(&brief);
            let mut tools_out: Vec<Value> = Vec::new();
            for t in offered {
                match t.name.as_str() {
                    "calendars.slots.list" => tools_out.push(for_person(for_calendar(find_times_tool(), &calendars, "The Calendar to look in"), &calendars, "Who they want it with, to find when that person is free; leave it out when they named nobody")),
                    "calendars.bookings.create" => tools_out.push(for_form(for_places(for_person(for_calendar(book_tool(&calendars), &calendars, "The Calendar to book in"), &calendars, "Who they want it with; leave it out when they named nobody"), &calendars), &calendars)),
                    "calendars.waitlist.join" if calendars.iter().any(|c| c.seats > 1) => tools_out.push(for_calendar(wait_tool(), &calendars, "The Calendar the class is in")),
                    "calendars.waitlist.join" | "calendars.waitlist.leave" => {}
                    "calendars.bookings.list" => tools_out.push(find_bookings_tool(call.direction == "outbound")),
                    "calendars.bookings.reschedule" => tools_out.push(for_calendar(move_tool(), &calendars, "The Calendar the booking is in")),
                    "calendars.bookings.cancel" => tools_out.push(for_calendar(cancel_tool(), &calendars, "The Calendar the booking is in")),
                    "knowledge-bases.search" => tools_out.push(json!({
                        "name": SEARCH_KNOWLEDGE,
                        "description": "Finds the parts of what the business has written down that hold your words: its services, prices, hours and policies. **Invocation Condition:** Invoke this tool *before* you answer a question about the business that your instructions don't answer, also when you expect the answer to be no. If what it returns doesn't answer them, invoke it again with other words.",
                        "parameters": { "type": "object", "properties": { "query": { "type": "string", "description": "The words to find, with other names for the same thing, separated by spaces" } }, "required": ["query"] },
                    })),
                    "live-ai-agents.handoff" => tools_out.push(json!({
                        "name": TAKE_MESSAGE,
                        "description": format!("Passes a message to the team, who get back to them later. Nobody joins this call. **Invocation Condition:** Invoke this tool *only after* they've asked for a person or to leave a message, or when your instructions say to.{} to reach them on, put it in the message, and invoke this tool *only after* you've read it back and they've *explicitly confirmed* it. If they have to go before that, invoke it at once and say in the message that the number isn't confirmed.", if call.phone_call_id.is_some() && call.contact_id.is_some() { " The team already has the number this call is on. If they give you another one" } else { " If they give you a number" }),
                        "parameters": { "type": "object", "properties": { "reason": { "type": "string", "description": "What they need, in one sentence" }, "unanswered": { "type": "string", "description": UNANSWERED } }, "required": ["reason"] },
                    })),
                    name => {
                        let schema = t.input_schema.clone().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                        let parameters = match for_models(&schema) {
                            Value::Null => json!({}),
                            v => v,
                        };
                        if name == "contacts.update" {
                            tools_out.push(json!({ "name": SAVE_DETAILS, "description": "Saves what they tell you about themselves. **Invocation Condition:** Invoke this tool once they've told you one of these details, but an email or a number *only after* you've read it back and they've *explicitly confirmed* it.", "parameters": with_full_name(parameters) }));
                        } else {
                            tools_out.push(json!({ "name": name, "description": t.description.clone().unwrap_or_else(|| name.to_owned()), "parameters": parameters }));
                        }
                    }
                }
            }
            for t in connected_specs(db_of(ctx)?, &AiPlace::from(&place), &json!({ "kind": "live-ai-agent", "agentId": call.agent_id })).await? {
                tools_out.push(json!({ "name": t.name.replacen('.', "_", 1), "description": t.description, "parameters": t.input_schema }));
            }
            if call.recording || call.transcribing || truthy(&voice["recording"]) || truthy(&voice["transcripts"]) {
                tools_out.push(stop_recording_tool());
            }
            if call.contact_id.is_some() {
                tools_out.push(do_not_call_tool());
            }
            if transfers {
                tools_out.push(transfer_tool());
            }
            let mut session = Map::new();
            session.insert("direction".into(), json!(call.direction));
            session.insert("instructions".into(), json!(instructions));
            if let Some(said) = voice_instructions {
                session.insert("voiceInstructions".into(), json!(said));
            }
            session.insert("opening".into(), json!(opening));
            if let Some(notice) = greets {
                session.insert("greets".into(), json!({ "notice": notice }));
            }
            session.insert("engine".into(), match &voice["engine"] {
                Value::Null => json!(DEFAULT_VOICE_ENGINE),
                v => v.clone(),
            });
            for (key, name) in [("hearing", "hearing"), ("brain", "brain"), ("thinking", "thinking"), ("liveModel", "liveModel"), ("talker", "talker"), ("talkerVoiceId", "talkerVoice"), ("elevenVoiceId", "elevenVoice")] {
                if truthy(&voice[key]) {
                    session.insert(name.into(), voice[key].clone());
                }
            }
            if call.test {
                session.insert("test".into(), json!(true));
            }
            let silence = (voice["silenceOff"] != true).then(|| {
                let mut silence = match &voice["silence"] {
                    Value::Object(s) => s.clone(),
                    _ => extra(&[("seconds", json!(12)), ("prompt", json!(DEFAULT_SILENCE_PROMPT))]),
                };
                silence.insert("goodbye".into(), json!(CALL_GOODBYE));
                Value::Object(silence)
            });
            if !spoken.iter().all(|l| ENGLISH.is_match(l)) {
                let mut lines: Vec<String> = Vec::new();
                if resumed {
                    lines.push(RESUME_LINE.to_owned());
                }
                if let Some(silence) = &silence {
                    if silence["prompt"] == DEFAULT_SILENCE_PROMPT {
                        lines.push(DEFAULT_SILENCE_PROMPT.to_owned());
                    }
                    lines.push(CALL_GOODBYE.to_owned());
                }
                lines.retain(|l| resumed || !opening.contains(l.as_str()));
                session.insert("ownLines".into(), json!({ "language": language_name(spoken.first().map_or("en", String::as_str)), "lines": lines }));
            }
            if let Some(silence) = silence {
                session.insert("silence".into(), silence);
            }
            if let Some(interruptions) = voice.get("interruptions") {
                session.insert("interruptions".into(), interruptions.clone());
            }
            let rings = call.room_first == Some(true) && call.state == "waiting";
            let ours = longest(&voice).map(|max_minutes| match call.joined_at {
                Some(joined) if resumed => 30.max(js_round(max_minutes * 60.0 - ((now - joined) as f64) / 1000.0)) as f64,
                _ => max_minutes * 60.0,
            });
            let makers = makers_longest(engine).map(|minutes| (minutes * 60 - if rings { RING_SECONDS } else { 0 }) as f64);
            if let Some(max_seconds) = ours.into_iter().chain(makers).reduce(f64::min) {
                session.insert("maxSeconds".into(), madops_base::json::normalize_numbers(json!(max_seconds)));
            }
            session.insert("voice".into(), json!(gemini_voice(voice["voiceId"].as_str().unwrap_or_default())));
            session.insert("language".into(), json!(voice["languages"].get(0).and_then(Value::as_str).unwrap_or(DEFAULT_LANGUAGE)));
            session.insert("languages".into(), json!(if spoken.is_empty() { vec![DEFAULT_LANGUAGE.to_owned()] } else { spoken.clone() }));
            session.insert("tools".into(), Value::Array(tools_out));
            session.insert("voicemail".into(), if call.direction == "outbound" { voice.get("voicemail").cloned().unwrap_or(Value::Null) } else { Value::Null });
            session.insert("toolSeconds".into(), json!(TOOL_SECONDS));
            let history: Vec<Value> = if resumed {
                let start = call.said.len().saturating_sub(40);
                call.said[start..].iter().map(|line| json!({ "role": if line["from"] == "contact" { "user" } else { "assistant" }, "text": line["text"] })).collect()
            } else {
                Vec::new()
            };
            session.insert("history".into(), Value::Array(history));
            if rings {
                session.insert("roomFirst".into(), json!(true));
                session.insert("ringSeconds".into(), json!(RING_SECONDS));
            }
            Ok(engine_out(ctx, extra(&[("session", Value::Object(session))])))
        }
        "brain" => {
            if let Some(note) = moved {
                keep_move(ctx, call, note).await?;
            }
            Ok(engine_out(ctx, Map::new()))
        }
        "live" => {
            if call.state != "waiting" || call.room_first == Some(true) {
                return Ok(engine_out(ctx, Map::new()));
            }
            if truthy(&voice["recording"]) || truthy(&voice["transcripts"]) {
                let (rooms, name) = (rooms_of(ai)?, call.room.clone());
                ctx.services.outside(Box::new(move |_tools| Box::pin(async move { room(&*rooms, "recording", vec![json!(name), json!(true)]).await })), turn_again()).await?;
                let latest = voice_call(db_of(ctx)?, &place, Where::Id(&call.id), false).await?;
                if latest.is_some_and(|l| l.recording_stopped) {
                    let (rooms, name) = (rooms_of(ai)?, call.room.clone());
                    ctx.services.outside(Box::new(move |_tools| Box::pin(async move { room(&*rooms, "recording", vec![json!(name), json!(false)]).await })), turn_again()).await?;
                }
            }
            if let Some(phone) = call.phone_call_id.as_ref().filter(|_| !call.test && call.direction == "inbound") {
                let joined = ctx.tools().call("calls.agent.join", json!({ "id": phone, "agentId": call.agent_id })).await?.into_result()?;
                if joined["joined"] == false {
                    return Ok(engine_out(ctx, Map::new()));
                }
            }
            let live = save_call(ctx, db_of(ctx)?, call, |next| {
                next.state = "live".into();
                next.joined_at = Some(now);
                next.recording = truthy(&voice["recording"]);
                next.transcribing = truthy(&voice["transcripts"]);
            })
            .await?;
            plan_call_end(ctx, &live, longest(&voice), 0).await?;
            Ok(engine_out(ctx, Map::new()))
        }
        "said" => {
            let from = event["from"].as_str().unwrap_or_default().to_owned();
            let text = event["text"].as_str().unwrap_or_default().to_owned();
            transcribe(from.clone(), text.clone(), event["at"].as_f64().map(|a| a as i64)).await?;
            if call.state != "ended" {
                let mut said = call.said.clone();
                said.push(json!({ "from": from, "text": text }));
                let said = said[said.len().saturating_sub(600)..].to_vec();
                save_call(ctx, db_of(ctx)?, call, |next| next.said = said).await?;
            }
            Ok(engine_out(ctx, Map::new()))
        }
        "tool" => {
            let refused = |error: &str| json!({ "outcome": "refused", "error": error });
            if call.state == "ended" {
                return Ok(engine_out(ctx, extra(&[("result", refused("The call has ended."))])));
            }
            let name = event["name"].as_str().unwrap_or_default().to_owned();
            let ev_input = event["input"].clone();
            if name == STOP_RECORDING_NAME || name == DO_NOT_CALL_NAME {
                let words = ev_input["words"].as_str().map(|w| js_slice(w, 1_000)).unwrap_or_default();
                let outcome_of = |outcome: &str, error: Value| json!({ "tool": name, "input": { "words": words }, "outcome": outcome, "result": null, "error": error });
                let outcome = if name == STOP_RECORDING_NAME {
                    let refused = if call.recording || call.transcribing || truthy(&voice["recording"]) || truthy(&voice["transcripts"]) { stop_recording().await? } else { None };
                    match refused {
                        None => outcome_of("done", Value::Null),
                        Some(why) => outcome_of("refused", json!({ "code": "refused", "message": format!("The recording could not be stopped ({why}). Tell them so.") })),
                    }
                } else if call.contact_id.is_none() {
                    outcome_of("refused", json!({ "code": "not_found", "message": "Nobody is on file for their number, so there is nobody to record it for. Tell them so." }))
                } else if call.test {
                    outcome_of("would-run", Value::Null)
                } else {
                    match ctx.tools().call("consent.withdraw", json!({ "contactId": call.contact_id, "channel": "call", "purpose": "marketing", "method": "spoken", "words": words })).await? {
                        CallResult::Ok { .. } => outcome_of("done", Value::Null),
                        CallResult::Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
                        CallResult::Err(error) => outcome_of("refused", json!({ "code": error.code.as_str(), "message": error.message })),
                    }
                };
                append_entry(db_of(ctx)?, &place, &call.id, Append { tool_calls: vec![outcome.clone()], ..Append::default() }).await?;
                let result = if outcome["error"].is_null() { json!({ "outcome": outcome["outcome"], "result": { "done": true } }) } else { json!({ "outcome": outcome["outcome"], "error": outcome["error"]["message"] }) };
                return Ok(engine_out(ctx, extra(&[("result", result)])));
            }
            if name == TRANSFER_NAME {
                let to = def["transfer"].clone();
                let outcome = match &call.phone_call_id {
                    _ if !to.is_object() => return Ok(engine_out(ctx, extra(&[("result", refused("That can't be done on this call. Tell them so."))]))),
                    _ if call.test => json!({ "tool": name, "input": to, "outcome": "would-run", "result": null, "error": null }),
                    None => return Ok(engine_out(ctx, extra(&[("result", refused("Only a phone call can be transferred."))]))),
                    Some(phone) => match agent_transfer(ctx, json!({ "id": phone, "to": to })).await? {
                        None => json!({ "tool": name, "input": to, "outcome": "done", "result": null, "error": null }),
                        Some(error) if error.code == ErrorCode::Internal => return Err(error.into()),
                        Some(error) => json!({ "tool": name, "input": to, "outcome": "refused", "result": null, "error": { "code": error.code.as_str(), "message": error.message } }),
                    },
                };
                append_entry(db_of(ctx)?, &place, &call.id, Append { tool_calls: vec![outcome.clone()], ..Append::default() }).await?;
                let result = match outcome["outcome"].as_str() {
                    Some("done") => json!({ "outcome": "done", "result": "It is ringing now, while the caller stays with you. If they answer, the call goes to them and you are off it. If not, you carry on." }),
                    Some("would-run") => json!({ "outcome": "would-run", "result": "This is a test call, so nobody is rung. On a phone call a person would be rung now." }),
                    _ => json!({ "outcome": "refused", "error": outcome["error"]["message"] }),
                };
                return Ok(engine_out(ctx, extra(&[("result", result)])));
            }
            let mut def = def_on_call(def, call);
            let outside = name.starts_with(OUTSIDE);
            let tool = if outside { name.replacen('_', ".", 1) } else { tool_behind(&name).to_owned() };
            let own_tool = tool.starts_with(OWN_TOOL);
            if own_tool {
                def = with_own_tools(&def, &agent_workflows(ctx, &def).await?.own_tools);
            }
            let def = &def;
            if CODE_ONLY.contains(&tool.as_str()) || tool == HAND_OFF && !hands_off(def) {
                return Ok(engine_out(ctx, extra(&[("result", refused("That can't be done on this call. Tell them so."))])));
            }
            let mut number = None;
            if let (true, Some(id)) = (name == "book", &call.contact_id) {
                let (calendars, _) = call_calendars(ctx, def).await?;
                let contact = data_of(ctx.tools().call("contacts.get", json!({ "id": id })).await?)?;
                let nameless = call.flow["named"] != true && name_words(contact["firstName"].as_str().unwrap_or_default()).is_empty();
                let picked = calendar_asked(&calendars, &ev_input, String::new()).ok().and_then(|asked| calendars.iter().find(|c| c.id == asked.id));
                if let Some(why) = picked.and_then(|c| form_lacks(&c.questions, nameless, &ev_input)) {
                    let refusal = json!({ "tool": tool, "input": ev_input, "outcome": "refused", "result": null, "error": { "code": "invalid_input", "message": why } });
                    append_entry(db_of(ctx)?, &place, &call.id, Append { tool_calls: vec![refusal], ..Append::default() }).await?;
                    return Ok(engine_out(ctx, extra(&[("result", refused(&why))])));
                }
                let on_file = str_of(&contact["phone"]).filter(|_| call.flow["known"] == true);
                number = str_of(&call.flow["phone"]).or(on_file).or_else(|| normalise_phone(&line_number(call, contact["phone"].as_str()), None));
            }
            if call.contact_id.is_none() && !own_tool && !outside && !NO_CONTACT_NEEDED.contains(&tool.as_str()) && name != SAVE_DETAILS {
                return Ok(engine_out(ctx, extra(&[("result", refused(&format!("Nobody is on file for this caller yet. Ask for their name and phone number, save them with `{SAVE_DETAILS}`, then try again.")))])));
            }
            let about_bookings = tool.starts_with("calendars.bookings.");
            let mut known = call.flow["known"] == true;
            let mut introduced = !known && (name == "book" || PRIVATE_READS.contains(&tool.as_str()));
            if introduced {
                let contact = data_of(ctx.tools().call("contacts.get", json!({ "id": call.contact_id })).await?)?;
                let unknown = caller_unknown(ctx, call, &contact, ev_input["name"].as_str().unwrap_or_default()).await?;
                introduced = unknown.is_none();
                if let Some(why) = unknown.filter(|_| name != "book") {
                    let refusal = json!({ "tool": tool, "input": ev_input, "outcome": "refused", "result": null, "error": { "code": "forbidden", "message": why } });
                    append_entry(db_of(ctx)?, &place, &call.id, Append { tool_calls: vec![refusal], ..Append::default() }).await?;
                    return Ok(engine_out(ctx, extra(&[("result", refused(&why))])));
                }
                known = introduced;
            }
            let contact_id = call.contact_id.clone();
            let conversation_id = match (&contact_id, &call.phone_call_id) {
                (Some(contact), Some(phone)) if !call.test => match conversation_of_call(ctx, contact, phone).await? {
                    None if tool == "contacts.update" || tool == HAND_OFF => {
                        let data = ctx.tools().call("calls.contact.set", json!({ "id": phone, "contactId": contact })).await?.into_result()?;
                        let conversation = str_of(&data["conversationId"]);
                        if tool == HAND_OFF {
                            let (told, answer) = tell_team(ctx, call, conversation.as_deref(), ev_input["reason"].as_str().unwrap_or_default()).await?;
                            append_entry(db_of(ctx)?, &place, &call.id, Append { handoffs: to_person(std::slice::from_ref(&told), ctx.now()), tool_calls: vec![told], ..Append::default() }).await?;
                            return Ok(engine_out(ctx, extra(&[("result", answer)])));
                        }
                        conversation
                    }
                    found => found,
                },
                _ => None,
            };
            let (mut text_from, mut has_line, mut untold): (Option<String>, bool, Option<&str>) = (None, false, None);
            let mut host = String::new();
            if tool == "calendars.bookings.create" {
                match text_line(ctx, call).await {
                    Ok(line) => (has_line, text_from) = (line.is_some(), line),
                    Err(_) => (has_line, untold) = (true, Some("The number to text from couldn't be read, so no text about the booking was sent.")),
                }
            }
            if tool == "calendars.bookings.create" && !call.test {
                let theme = ctx.tools().call("brands.theme.get", json!({})).await?;
                host = match theme {
                    CallResult::Ok { data, .. } => data["appHost"].as_str().unwrap_or_default().to_owned(),
                    CallResult::Err(_) => String::new(),
                };
            }
            let turn = TurnContext {
                agent_id: call.agent_id.clone(),
                agent_name: agent_name.to_owned(),
                definition: def.clone(),
                contact_id: contact_id.clone().unwrap_or_default(),
                conversation_id,
                time_zone: None,
                live_chat: false,
                answers: None,
                visitor_id: None,
                call_id: Some(call.id.clone()),
                unverified: (!known && tool != "contacts.update").then(|| ON_CALL.to_owned()),
                on_file: Map::new(),
                phone: None,
                given_here: Map::new(),
                tool_of: Some(runtime.registry().clone()),
                messages: Vec::new(),
                files: Vec::new(),
                tools: Vec::new(),
                connectors: outside.then(|| tool.clone()).into_iter().collect(),
                max_calls: 1,
                now: Some(ctx.now()),
                people: People::new(),
                booked_here: Vec::new(),
                done: TurnResult { tool_calls: if matches!(name.as_str(), "move" | "cancel") { tool_calls_of(db_of(ctx)?, &place, &call.id).await? } else { Vec::new() }, ..TurnResult::default() },
            };
            if tool == "contacts.update" {
                let (tool_calls, answer, theirs) = save_details(ctx, call, turn, ev_input.clone()).await?;
                if answer["outcome"] == "done" {
                    let country = phone_country(db_of(ctx)?, &place).await?;
                    let mut said = Map::new();
                    said.extend(theirs.then(|| ("known".to_owned(), json!(true))));
                    said.extend(ev_input["name"].as_str().filter(|n| !name_words(n).is_empty()).map(|_| ("named".to_owned(), json!(true))));
                    said.extend(ev_input["phone"].as_str().and_then(|p| normalise_phone(p, Some(&country))).map(|p| ("phone".to_owned(), json!(p))));
                    keep_in_flow(ctx, call, said).await?;
                }
                append_entry(db_of(ctx)?, &place, &call.id, Append { tool_calls, ..Append::default() }).await?;
                return Ok(engine_out(ctx, extra(&[("result", answer)])));
            }
            let (calendars, missed) = if about_bookings || matches!(name.as_str(), "find_times" | "wait_for_place") { call_calendars(ctx, def).await? } else { Default::default() };
            if let Some((_, error)) = missed.into_iter().next() {
                return Err(error);
            }
            let rooms = calendars.iter().flat_map(|c| c.rooms.clone());
            let turn = TurnContext { people: everyone_on(&calendars).into_iter().chain(rooms).collect(), ..turn };
            let own_zone = zone_on_call(call, &calendars).unwrap_or_else(|| "UTC".to_owned());
            let calendar = match name.as_str() {
                "find_times" | "book" | "wait_for_place" | "move" | "cancel" => calendar_asked(&calendars, &ev_input, own_zone.clone()).map(Some),
                _ => Ok(None),
            };
            let asked = match calendar {
                Ok(Some(calendar)) if name == "find_times" => lookup_of(ctx, def, &ev_input, contact_id.as_deref(), &calendar).await?.map(|lookup| (Some(calendar), Some(lookup))),
                Ok(calendar) => Ok((calendar, None)),
                Err(why) => Err(why),
            };
            let (calendar, lookup) = match asked {
                Ok(asked) => asked,
                Err(why) => {
                    let refusal = json!({ "tool": tool, "input": ev_input, "outcome": "refused", "result": null, "error": { "code": "invalid_input", "message": why } });
                    append_entry(db_of(ctx)?, &place, &call.id, Append { tool_calls: vec![refusal], ..Append::default() }).await?;
                    return Ok(engine_out(ctx, extra(&[("result", refused(&why))])));
                }
            };
            let (named, zone) = calendar.as_ref().map_or((None, None), |c| (c.named.clone(), Some(c.zone.clone())));
            let found = {
                let (calls, call, turn, tool) = (calls.clone(), call.clone(), turn.clone(), tool.clone());
                let lookup_input = lookup.as_ref().map(|l| l.input.clone());
                let (name, ev_input) = (name.clone(), ev_input.clone());
                ctx.services
                    .outside(
                        Box::new(move |_tools| {
                            Box::pin(async move {
                                let mut turn = turn;
                                let ports = ToolPorts { calls: calls.clone(), connectors: turn.connectors.clone(), dry_run: call.test };
                                let asked = match (lookup_input, calendar) {
                                    (Some(lookup), _) => Ok((lookup, None)),
                                    (None, Some(calendar)) if name == "book" => spoken_booking(calendar, &ev_input, known, number, now)?,
                                    (None, Some(calendar)) if name == "wait_for_place" => spoken_wait(calendar, &ev_input, now)?,
                                    (None, Some(calendar)) if name == "cancel" => spoken_cancel(calendar, &turn, &ports, &ev_input, now).await?,
                                    (None, Some(calendar)) => spoken_move(calendar, &turn, &ports, &ev_input, now).await?,
                                    (None, None) if tool == "calendars.bookings.list" => Ok((json!({ "filter": "upcoming", "timeZone": own_zone, "limit": 5 }), None)),
                                    (None, None) => Ok((ev_input.clone(), None)),
                                };
                                let (asked, wanted) = match asked {
                                    Ok(asked) => asked,
                                    Err(why) => {
                                        let done = json!({ "tool": tool, "input": ev_input, "outcome": "refused", "result": null, "error": { "code": "invalid_input", "message": why } });
                                        return Ok(json!({ "done": done, "texted": null }));
                                    }
                                };
                                let (mut done, turned) = call_tool(&mut turn, &ports, &tool, asked).await?;
                                if let Some(wanted) = wanted.filter(|_| done["outcome"] == "would-run" || done["error"]["code"] == "invalid_input") {
                                    if let Some(why) = not_free(&calls, &wanted, now).await? {
                                        done["outcome"] = json!("refused");
                                        done["error"] = json!({ "code": "invalid_input", "message": why });
                                    }
                                }
                                let texted = if done["outcome"] == "done" && tool == "calendars.bookings.create" && !call.test && call.contact_id.is_some() {
                                    booking_text(&calls, text_from.as_deref(), &host, &done["result"]).await?
                                } else {
                                    Value::Null
                                };
                                Ok(json!({ "done": done, "texted": texted, "knowledge": turned.knowledge, "handedTo": turned.handoff.map(|(to, _)| to) }))
                            })
                        }),
                        turn_again(),
                    )
                    .await?
            };
            let mut outcome = found["done"].clone();
            if let (true, Some(text)) = (tool.starts_with("mcp-"), outcome["result"]["text"].as_str().filter(|text| text.len() > 20_000)) {
                outcome["result"]["text"] = json!(format!("{}… (cut short)", slice(text, 0, Some(20_000))));
            }
            if introduced {
                outcome["input"]["name"] = ev_input["name"].clone();
                keep_in_flow(ctx, call, Map::from_iter([("known".to_owned(), json!(true))])).await?;
            }
            let texted = found["texted"].clone();
            if let (false, Some(contact)) = (texted.is_null(), &contact_id) {
                let lines = keep_booking_text(db_of(ctx)?, &place, call, contact, &texted, &iso_ms(ctx.now())).await?;
                append_entry(db_of(ctx)?, &place, &call.id, Append { timeline: lines, ..Append::default() }).await?;
            }
            let handoffs = found["handedTo"].as_str().map(|to| vec![json!({ "to": to, "at": iso_ms(ctx.now()) })]).unwrap_or_default();
            append_entry(db_of(ctx)?, &place, &call.id, Append { timeline: untold.filter(|_| outcome["outcome"] == "done").map(|why| json!({ "at": iso_ms(ctx.now()), "kind": "warning", "warning": why })).into_iter().collect(), tool_calls: vec![outcome.clone()], knowledge: found["knowledge"].as_array().cloned().unwrap_or_default(), handoffs, ..Append::default() }).await?;
            let mut answer = match (&lookup, tool.as_str()) {
                _ if truthy(&outcome["error"]) => Value::Null,
                (Some(lookup), _) => lookup.answer(&outcome["result"], now)?,
                (None, "calendars.bookings.create" | "calendars.bookings.reschedule") if zone.is_some() => {
                    let when = when_of(&json!({ "start": outcome["input"]["start"], "timeZone": zone }))?;
                    let texts = if call.test { has_line } else { texted["queued"].is_object() };
                    let mut told = match (name.as_str(), texts) {
                        ("move", _) => json!({ "moved": when }),
                        (_, true) => json!({ "booked": when, "text": "You'll get a text with a link for your details." }),
                        (_, false) if has_line => json!({ "booked": when, "text": "The text with a link couldn't be sent." }),
                        (_, false) => json!({ "booked": when }),
                    };
                    let with = if outcome["result"].is_null() { json!([outcome["input"]["userId"]]) } else { outcome["result"]["userIds"].clone() };
                    let with = names_of(&turn.people, &with);
                    if !with.is_empty() {
                        told["with"] = json!(with.join(" and "));
                    }
                    if outcome["result"]["visits"].is_object() {
                        told["paid"] = json!("with a class visit");
                    }
                    let link = outcome["result"]["toPay"]["url"].is_string() && texts;
                    if let Some(asked) = to_pay_words(&outcome["result"], zone.as_deref().unwrap_or("UTC"), link.then_some("online, with the link in the text")) {
                        told["toPay"] = asked;
                    }
                    told
                }
                (None, "calendars.waitlist.join") => json!({ "waitingFor": when_of(&json!({ "start": outcome["input"]["start"], "timeZone": zone }))?, "number": outcome["result"]["number"] }),
                (None, "calendars.bookings.list") => match booked_lines(&outcome["result"], &calendars, &turn)? {
                    booked if booked.is_empty() && call.flow["withoutCalendars"][0].is_string() => json!({ "booked": "Nothing in the calendars that can be reached. One can't be reached on this call, and theirs may be in it." }),
                    booked if booked.is_empty() => json!({ "booked": format!("Nothing from today on. {NONE_ON_FILE}") }),
                    booked => json!({ "booked": booked }),
                },
                (None, "calendars.bookings.cancel") => {
                    let mut said = json!({ "cancelled": true });
                    if let Some(left) = visits_words(&outcome["result"]["visits"]) {
                        said["now"] = json!(left);
                    }
                    if let Some(paid) = paid_words(&outcome["result"]["wasPaid"]).filter(|_| turn.unverified.is_none()) {
                        said["money"] = json!(paid);
                    }
                    said
                }
                (None, "knowledge-bases.search") => {
                    let passages: Vec<String> = outcome["result"]["passages"].as_array().into_iter().flatten().map(|p| format!("{}\n{}", p["title"].as_str().unwrap_or_default(), p["text"].as_str().unwrap_or_default())).collect();
                    if passages.is_empty() { json!({ "passages": "Nothing is written about this." }) } else { json!({ "passages": passages }) }
                }
                (None, "live-ai-agents.handoff") => json!({ "passedOn": outcome["input"]["reason"] }),
                _ if outcome["result"].is_null() => json!({ "done": true }),
                _ => result_for_model(&turn, &tool, &outcome["result"]),
            };
            if let (Some(name), Value::Object(answer)) = (named, &mut answer) {
                answer.insert("calendar".into(), json!(name));
            }
            let result = if truthy(&outcome["error"]) { json!({ "outcome": outcome["outcome"], "error": outcome["error"]["message"] }) } else { json!({ "outcome": outcome["outcome"], "result": answer }) };
            Ok(engine_out(ctx, extra(&[("result", result)])))
        }
        "timeline" => {
            append_entry(db_of(ctx)?, &place, &call.id, Append { timeline: vec![event["line"].clone()], ..Append::default() }).await?;
            Ok(engine_out(ctx, Map::new()))
        }
        "voicemail" => {
            if call.state == "ended" {
                return Ok(engine_out(ctx, extra(&[("ended", json!(true))])));
            }
            let left = event["left"] == true;
            let category = event["category"].as_str().unwrap_or_default();
            let summary = if left { "Reached voicemail and left the message.".to_owned() } else { format!("Reached {}; no message left.", if category == "machine-vm" { "voicemail" } else { "a machine" }) };
            append_entry(db_of(ctx)?, &place, &call.id, Append { summary: Some(summary), ..Append::default() }).await?;
            let answered = if left && call.joined_at.is_none() {
                let seconds = event["seconds"].as_f64().unwrap_or(0.0).max(0.0);
                let joined = (now as f64 - seconds * 1000.0).trunc() as i64;
                save_call(ctx, db_of(ctx)?, call, |next| next.joined_at = Some(joined)).await?
            } else {
                call.clone()
            };
            end_call(ctx, ai, &answered, agent_name, longest(&voice), false).await?;
            Ok(engine_out(ctx, extra(&[("ended", json!(true)), ("close", json!(true))])))
        }
        _ => Ok(engine_out(ctx, Map::new())),
    }
}

fn instant_of(day: &str, time: &str, zone: &str) -> Result<i64, Error> {
    try_instant_at(day, time, zone).map_err(|e| Error::other(e.0))
}

struct Wanted {
    slots: Value,
    zone: String,
    day: String,
    time: String,
    with: Option<String>,
}

type Spoken = Result<(Value, Option<Wanted>), String>;

fn spoken_booking(calendar: AskedCalendar, input: &Value, known: bool, number: Option<String>, now: i64) -> Result<Spoken, Error> {
    let AskedCalendar { id, zone, person, places, way, .. } = calendar;
    let (day, time) = match (date_given(input, "date", &iso_day(now, &zone)?), time_given(input, "time")) {
        (Ok(day), Ok(time)) => (day, time),
        (Err(why), _) | (_, Err(why)) => return Ok(Err(why)),
    };
    let mut out = extra(&[("calendarId", json!(id)), ("start", json!(iso_ms(instant_of(&day, &time, &zone)?)))]);
    if !places.is_empty() {
        let said = to_lower(js_trim(input["place"].as_str().unwrap_or_default()));
        let Some((_, location)) = places.iter().find(|(words, _)| to_lower(words) == said) else {
            return Ok(Err(format!("Ask them where they want to meet, then give it as `place`: {}.", places.iter().map(|(words, _)| words.as_str()).collect::<Vec<_>>().join("; "))));
        };
        out.insert("location".into(), location.clone());
    }
    let kind = out.get("location").and_then(|l| str_of(&l["kind"])).unwrap_or(way);
    let address = input["address"].as_str().map(js_trim).filter(|a| !a.is_empty());
    match (kind.as_str(), address) {
        ("customer", Some(address)) => _ = out.insert("location".into(), json!({ "kind": kind, "address": address })),
        ("customer", None) if !known => return Ok(Err("Ask them for the address to come to, then give it as `address`.".to_owned())),
        ("phone", _) => match number {
            Some(number) => _ = out.insert("location".into(), json!({ "kind": kind, "phone": number })),
            None => return Ok(Err(format!("Nothing is booked yet. Ask for the number to call them on, save it with `{SAVE_DETAILS}`, then call `book` again."))),
        },
        _ => {}
    }
    let mut slots = json!({ "calendarId": id });
    if let Some(who) = who_said(input) {
        out.insert("bookedFor".into(), json!(who));
    }
    if let Some(m) = input.get("minutes").and_then(Value::as_f64).filter(|m| m.fract() == 0.0 && *m > 0.0 && *m <= 480.0) {
        out.insert("durationMinutes".into(), json!(m as i64));
        slots["durationMinutes"] = json!(m as i64);
    }
    if let Some(n) = input.get("people").and_then(Value::as_f64).filter(|n| n.fract() == 0.0 && *n > 1.0 && *n <= 10_000.0) {
        out.insert("seats".into(), json!(n as i64));
        slots["seats"] = json!(n as i64);
    }
    if input["answers"].as_object().is_some_and(|answers| !answers.is_empty()) {
        out.insert("answers".into(), input["answers"].clone());
    }
    if let Some((user, _)) = &person {
        out.insert("userId".into(), json!(user));
        slots["userId"] = json!(user);
    }
    Ok(Ok((Value::Object(out), Some(Wanted { slots, zone, day, time, with: person.map(|(_, name)| name) }))))
}

fn spoken_wait(calendar: AskedCalendar, input: &Value, now: i64) -> Result<Spoken, Error> {
    let AskedCalendar { id, zone, .. } = calendar;
    Ok(match (date_given(input, "date", &iso_day(now, &zone)?), time_given(input, "time")) {
        (Ok(day), Ok(time)) => Ok((json!({ "calendarId": id, "start": iso_ms(instant_of(&day, &time, &zone)?) }), None)),
        (Err(why), _) | (_, Err(why)) => Err(why),
    })
}

fn full_at(data: &Value, at: i64) -> bool {
    data["full"].as_array().is_some_and(|full| full.iter().any(|x| x["start"].as_str().and_then(date_parse) == Some(at)))
}

async fn booked_on(calendar: &AskedCalendar, turn: &TurnContext, ports: &ToolPorts) -> Result<Result<Vec<Value>, String>, Error> {
    Ok(match upcoming(turn, ports).await? {
        Ok(theirs) => Ok(theirs.into_iter().filter(|b| b["calendarId"] == calendar.id.as_str()).collect()),
        Err((_, message)) => Err(message),
    })
}

fn who_said(input: &Value) -> Option<&str> {
    input["who"].as_str().map(js_trim).filter(|who| !who.is_empty())
}

fn marks_of(booking: &Value, turn: &TurnContext) -> Vec<String> {
    let title = booking["title"].as_str().unwrap_or_default();
    if booked_by_another(turn, booking) {
        let whose = booking["contact"]["firstName"].as_str().filter(|name| !name.is_empty()).unwrap_or("somebody else");
        return [whose, "", "", "", "", title, "", "", "", "", ""].map(str::to_owned).to_vec();
    }
    let at = |key: &str| booking[key].as_str().and_then(date_parse);
    let minutes = at("end").zip(at("start")).map(|(end, start)| format!("{} minutes", (end - start) / 60_000));
    let named = |list: &str| booking[list].as_array().into_iter().flatten().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>().join(" and ");
    let place = booking["location"]["address"].as_str().or_else(|| booking["location"]["kind"].as_str().filter(|kind| *kind != "none"));
    let paid = match booking["payment"]["status"].as_str().unwrap_or_default() {
        _ if booking["payment"]["visit"] == true => "paid by a visit",
        "none" => "unpaid",
        status => status,
    };
    vec![
        booking["bookedFor"].as_str().unwrap_or("the caller").to_owned(),
        minutes.unwrap_or_default(),
        booking["seats"].as_i64().filter(|seats| *seats > 1).map_or_else(|| "1 place".to_owned(), |seats| format!("{seats} places")),
        names_of(&turn.people, &booking["userIds"]).join(" and "),
        names_of(&turn.people, &booking["resourceIds"]).join(" and "),
        title.to_owned(),
        named("lines"),
        paid.to_owned(),
        place.unwrap_or_default().to_owned(),
        if booking["occurrenceDate"].is_string() { "repeating booking" } else { "single booking" }.to_owned(),
        named("guests"),
    ]
}

fn fits_said(booking: &Value, marks: &[String], turn: &TurnContext, said: &str) -> u8 {
    let mut held: Vec<Vec<String>> = marks.iter().map(|mark| name_words(mark)).collect();
    if is_for(booking, None) && !booked_by_another(turn, booking) {
        held[0].extend(["firstName", "lastName"].iter().filter_map(|key| booking["contact"][*key].as_str()).flat_map(name_words));
    }
    let said = name_words(said);
    let with = said.iter().position(|word| word == "with").unwrap_or(said.len());
    let (before, after) = (said_of(&said[..with], turn), said_of(&said[with..], turn));
    let among = |words: &[String], held: &[Vec<String>]| words.iter().all(|word| held.iter().any(|mark| mark.contains(word)));
    let from = if after.is_empty() { 0 } else { 1 };
    let whole = [before.clone(), after.clone()].concat();
    if held[from..].iter().any(|mark| whole.iter().all(|word| mark.contains(word))) {
        return 2;
    }
    u8::from(among(&before, &[&held[..1], &held[3..]].concat()) && among(&after, &held[3..]))
}

fn said_of(words: &[String], turn: &TurnContext) -> Vec<String> {
    let one = turn.people.iter().any(|(_, name)| name_words(name).iter().any(|word| word == "one"));
    words.iter().filter(|word| !["with", "for", "the", "and", "in"].contains(&word.as_str()) && (one || *word != "one")).cloned().collect()
}

fn theirs_at<'a>(theirs: &'a [Value], at: i64, who: Option<&str>, turn: &TurnContext) -> Result<Option<&'a Value>, String> {
    let then: Vec<(&Value, Vec<String>)> = starting_at(theirs, at).map(|b| (b, marks_of(b, turn))).collect();
    let changed = turn.done.tool_calls.iter().any(|done| done["outcome"] == "done" && ["calendars.bookings.cancel", "calendars.bookings.reschedule"].iter().any(|tool| done["tool"] == *tool));
    if then.is_empty() || then.len() < 2 && !changed {
        return Ok(then.first().map(|(only, _)| *only));
    }
    let fit = |(b, marks): &(&Value, Vec<String>)| who.map_or(1, |who| fits_said(b, marks, turn, who));
    let best = then.iter().map(fit).max().unwrap_or_default();
    let mut named: Vec<_> = then.iter().filter(|b| best > 0 && fit(b) == best).collect();
    if let Some(who) = who {
        let (full, words) = (name_words(who), said_of(&name_words(who), turn));
        let whole = (0..then[0].1.len()).find(|i| {
            let held = |marks: &[String]| name_words(&marks[*i]);
            named.iter().any(|(_, marks)| held(marks) == full) && named.iter().all(|(_, marks)| words.iter().all(|word| held(marks).contains(word)))
        });
        named.retain(|(_, marks)| whole.is_none_or(|i| name_words(&marks[i]) == full));
    }
    let same = ["contactId", "bookedFor", "userIds", "resourceIds", "guests", "answers"];
    let alike = |a: &(&Value, Vec<String>), b: &(&Value, Vec<String>)| a.1 == b.1 && same.iter().all(|key| a.0[*key] == b.0[*key]);
    if let Some(first) = named.first()
        && named.iter().all(|other| alike(first, other))
    {
        return Ok(Some(first.0));
    }
    let told = |marks: &[String], which: &[usize]| which.iter().map(|i| marks[*i].as_str()).filter(|mark| !mark.is_empty()).collect::<Vec<_>>().join(", ");
    if let [(_, marks)] = &then[..] {
        return Err(format!("One booking is at that time: {}. Nothing was changed. Ask whether they mean it, then leave `who` out.", told(marks, &[0, 3, 4, 5])));
    }
    let among = if named.is_empty() { then.iter().collect() } else { named };
    let every: Vec<usize> = (0..among[0].1.len()).collect();
    let mut apart: Vec<usize> = every.iter().copied().filter(|i| among.iter().any(|(_, marks)| marks[*i] != among[0].1[*i])).collect();
    if apart.is_empty() {
        if !among.iter().all(|other| alike(among[0], other)) {
            return Err("Several bookings are at that time and they can't be told apart here, so nothing was changed.".to_owned());
        }
        apart = every;
    }
    let told: Vec<String> = among.iter().map(|(_, marks)| told(marks, &apart)).collect();
    Err(format!("Several bookings are at that time: {}. Ask which they mean, then give what tells it apart as `who`.", told.join("; ")))
}

fn no_booking_at(calendar: &AskedCalendar, turn: &TurnContext, day: &str, time: &str) -> Result<String, Error> {
    if turn.unverified.is_some() {
        return Ok(format!("Call `{FIND_BOOKINGS}` first."));
    }
    let within = calendar.named.as_ref().map(|name| format!(" in {name}")).unwrap_or_default();
    Ok(format!("They have no booking at {time} on {}{within}. Check with them when it's booked for.", day_words(day)?))
}

fn booking_named(booking: &Value) -> Map<String, Value> {
    let mut out = extra(&[("id", booking["id"].clone())]);
    if booking["occurrenceDate"].is_string() {
        out.insert("occurrenceDate".into(), booking["occurrenceDate"].clone());
    }
    out
}

async fn spoken_cancel(calendar: AskedCalendar, turn: &TurnContext, ports: &ToolPorts, input: &Value, now: i64) -> Result<Spoken, Error> {
    let today = iso_day(now, &calendar.zone)?;
    let (day, time) = match (date_given(input, "bookedDate", &today), time_given(input, "bookedTime")) {
        (Ok(day), Ok(time)) => (day, time),
        (Err(why), _) | (_, Err(why)) => return Ok(Err(why)),
    };
    let theirs = match booked_on(&calendar, turn, ports).await? {
        Ok(theirs) => theirs,
        Err(why) => return Ok(Err(why)),
    };
    Ok(match theirs_at(&theirs, instant_of(&day, &time, &calendar.zone)?, who_said(input), turn) {
        Ok(Some(booking)) => {
            let mut out = booking_named(booking);
            if let Some(keep) = input["keep"].as_i64().filter(|keep| *keep > 0) {
                out.insert("keepSeats".into(), json!(keep));
            }
            Ok((Value::Object(out), None))
        }
        Ok(None) => Err(no_booking_at(&calendar, turn, &day, &time)?),
        Err(why) => Err(why),
    })
}

async fn spoken_move(calendar: AskedCalendar, turn: &TurnContext, ports: &ToolPorts, input: &Value, now: i64) -> Result<Spoken, Error> {
    let today = iso_day(now, &calendar.zone)?;
    let given = |day: &str, time: &str| Ok::<_, String>((date_given(input, day, &today)?, time_given(input, time)?));
    let ((booked_day, booked_time), (day, time)) = match (given("bookedDate", "bookedTime"), given("date", "time")) {
        (Ok(booked), Ok(new)) => (booked, new),
        (Err(why), _) | (_, Err(why)) => return Ok(Err(why)),
    };
    let theirs = match booked_on(&calendar, turn, ports).await? {
        Ok(theirs) => theirs,
        Err(why) => return Ok(Err(why)),
    };
    let zone = calendar.zone.clone();
    let at = instant_of(&day, &time, &zone)?;
    let found = match theirs_at(&theirs, instant_of(&booked_day, &booked_time, &zone)?, who_said(input), turn) {
        Ok(None) => theirs_at(&theirs, at, who_said(input), turn),
        found => found,
    };
    let booking = match found {
        Ok(Some(booking)) => booking,
        Ok(None) => return Ok(Err(no_booking_at(&calendar, turn, &booked_day, &booked_time)?)),
        Err(why) => return Ok(Err(why)),
    };
    let mut out = booking_named(booking);
    out.insert("start".into(), json!(iso_ms(at)));
    let mut slots = json!({ "calendarId": booking["calendarId"], "bookingId": booking["id"] });
    if booking["occurrenceDate"].is_string() {
        slots["occurrenceDate"] = booking["occurrenceDate"].clone();
    }
    let with = Some(names_of(&turn.people, &booking["userIds"]).join(" and ")).filter(|with| !with.is_empty());
    Ok(Ok((Value::Object(out), Some(Wanted { slots, zone, day, time, with }))))
}

fn booked_lines(listed: &Value, calendars: &[AgentCalendar], turn: &TurnContext) -> Result<Vec<String>, Error> {
    let mut lines = Vec::new();
    for b in listed["bookings"].as_array().into_iter().flatten() {
        let (Some(date), Some(time)) = (b["display"]["start"]["date"].as_str(), b["display"]["start"]["time"].as_str()) else { continue };
        let calendar = calendars.iter().find(|c| b["calendarId"] == c.id.as_str()).filter(|c| !c.name.is_empty()).map(|c| format!(", {}", c.name)).unwrap_or_default();
        let names = names_of(&everyone_on(calendars), &b["userIds"]);
        let with = if names.is_empty() { String::new() } else { format!(", with {}", names.join(" and ")) };
        let room = names_of(&turn.people, &b["resourceIds"]).iter().map(|name| format!(", {name}")).collect::<String>();
        let who = b["bookedFor"].as_str().map(|who| format!(", for {who}")).unwrap_or_default();
        let places = b["seats"].as_i64().filter(|seats| *seats > 1).map(|seats| format!(", {seats} places")).unwrap_or_default();
        let rest = if booked_by_another(turn, b) { format!(". {}", shared_with(b)) } else { format!("{who}{with}{room}{places}") };
        lines.push(format!("{} ({date}) at {time}{calendar}{rest}", day_words(date)?));
    }
    Ok(lines)
}

fn said_their_name(said: &str, first: &str, last: &str) -> bool {
    let (said, first, last) = (name_words(said), name_words(first), name_words(last));
    !first.is_empty() && said.len() >= first.len() + last.len() && said.starts_with(&first) && said.ends_with(&last)
}

fn line_number(call: &CallRow, on_file: Option<&str>) -> String {
    let phone = if call.direction == "outbound" { on_file.unwrap_or_default() } else { &call.caller };
    normalise_phone(phone, None).unwrap_or_else(|| phone.to_owned())
}

async fn number_is_theirs(ctx: &Ctx, call: &CallRow, contact: &Value) -> Result<bool, Error> {
    let phone = line_number(call, contact["phone"].as_str());
    let own = confirmed_addresses(db_of(ctx)?, &place_of(&ctx.tenant)?, contact["id"].as_str().unwrap_or_default()).await?;
    Ok(call.test || own.contains(&phone) && matches!(ctx.tools().call("contacts.holders.find", json!({ "phone": phone })).await?, CallResult::Ok { data, .. } if data["contactId"] == contact["id"]))
}

async fn caller_unknown(ctx: &Ctx, call: &CallRow, contact: &Value, said: &str) -> Result<Option<String>, Error> {
    let first = contact["firstName"].as_str().unwrap_or_default();
    if name_words(first).is_empty() || !number_is_theirs(ctx, call, contact).await? {
        return Ok(Some("This number can't show whose booking it is, so what is booked stays private on this call. Tell them so.".to_owned()));
    }
    let placed = call.direction == "outbound";
    if name_words(said).is_empty() {
        let ask = if placed { "Make sure it's the person you're calling" } else { "Ask for their full name" };
        return Ok(Some(format!("{ask} first, then call `{FIND_BOOKINGS}` with their name.")));
    }
    if !said_their_name(said, first, if placed { "" } else { contact["lastName"].as_str().unwrap_or_default() }) {
        return Ok(Some("That isn't the full name on file for their number. Ask them to spell their first and last name, and try once more. If it still doesn't match, what is booked stays private on this call: tell them so.".to_owned()));
    }
    Ok(None)
}

fn meeting(def: &Value) -> Value {
    let mut def = def.clone();
    for (list, more) in [("tools", &["contacts.update"][..]), ("settableFields", &["firstName", "lastName", "email", "phone"])] {
        let mut all = ids_of(&def[list]);
        all.extend(more.iter().filter(|m| !ids_of(&def[list]).iter().any(|had| had == *m)).map(|m| (*m).to_owned()));
        def[list] = json!(all);
    }
    def
}

fn with_full_name(mut parameters: Value) -> Value {
    if let Some(properties) = parameters["properties"].as_object_mut() {
        properties.retain(|key, _| key != "firstName" && key != "lastName");
        properties.insert("name".into(), json!({ "type": "string", "description": "Their full name, as they gave or confirmed it on this call" }));
    }
    parameters
}

async fn keep_in_flow(ctx: &Ctx, call: &CallRow, facts: Map<String, Value>) -> Result<(), Error> {
    if let Some(current) = voice_call(db_of(ctx)?, &place_of(&ctx.tenant)?, Where::Id(&call.id), true).await? {
        save_call(ctx, db_of(ctx)?, &current, |next| {
            let mut flow = crate::shapes::obj(next.flow.take());
            flow.extend(facts);
            next.flow = Value::Object(flow);
        })
        .await?;
    }
    Ok(())
}

const STAYS: &str = "What's on file isn't changed on a call.";
const NOT_KNOWN: &str = "It was given on a call, and the caller isn't known to be this Contact.";
const NOTED: &str = "What couldn't be saved is written down for the team as a note.";

fn in_words(value: &Value) -> String {
    value.as_str().map_or_else(|| stringify(value), str::to_owned)
}

fn blank(value: &Value) -> bool {
    value.is_null() || value.as_str().is_some_and(|v| js_trim(v).is_empty())
}

fn same_words(a: &Value, b: &Value) -> bool {
    let plain = |value: &Value| to_lower(&in_words(value)).chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let email = |value: &Value| to_lower(js_trim(&in_words(value)));
    if in_words(b).contains('@') { email(a) == email(b) } else { plain(a) == plain(b) }
}

fn all_left(given: &Value, contact: &Value, why: &str) -> Vec<LeftOut> {
    let own = given.as_object().into_iter().flatten().filter(|(key, _)| !["id", "fields"].contains(&key.as_str())).map(|(key, value)| (&contact[key.as_str()], key, value));
    let custom = given["fields"].as_object().into_iter().flatten().map(|(key, value)| (&contact["fields"][key.as_str()], key, value));
    own.chain(custom).filter(|(there, _, value)| !same_words(there, value)).map(|(_, key, value)| LeftOut { field: key.clone(), written: value.clone(), why: why.into() }).collect()
}

async fn save_details(ctx: &Ctx, call: &CallRow, mut turn: TurnContext, input: Value) -> Result<(Vec<Value>, Value, bool), Error> {
    let done = |tool: &str, input: Value, outcome: &str, error: Value| json!({ "tool": tool, "input": input, "outcome": outcome, "result": null, "error": error });
    let refused = |input: Value, why: &str| (vec![done("contacts.update", input, "refused", json!({ "code": "invalid_input", "message": why }))], json!({ "outcome": "refused", "error": why }), false);
    let mut given = crate::shapes::obj(input.clone());
    if let Some(name) = given.remove("name").as_ref().and_then(Value::as_str) {
        let split = split_name(name);
        for (key, part) in [("firstName", split.first_name), ("lastName", split.last_name)] {
            if let Some(part) = part {
                given.insert(key.into(), json!(part));
            }
        }
    }
    let said = ["firstName", "lastName"].iter().filter_map(|key| given.get(*key).and_then(Value::as_str)).collect::<Vec<_>>().join(" ");
    let contact = match &call.contact_id {
        None => Value::Null,
        Some(id) => data_of(ctx.tools().call("contacts.get", json!({ "id": id })).await?)?,
    };
    let nameless = name_words(contact["firstName"].as_str().unwrap_or_default()).is_empty();
    turn.definition = meeting(&turn.definition);
    let settable = settable_by(&turn.definition, "contacts.update");
    let mut asked: Map<String, Value> = given.iter().filter(|(key, _)| settable.contains(key) || !["firstName", "lastName"].contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect();
    if let Some(why) = held_to(&turn, "contacts.update", &mut asked, &mut None) {
        return Ok(refused(input, &why));
    }
    let theirs = if contact.is_null() || call.flow["known"] == true {
        true
    } else if nameless {
        number_is_theirs(ctx, call, &contact).await?
    } else {
        caller_unknown(ctx, call, &contact, &said).await?.is_none()
    };
    let known = theirs && (!nameless || !name_words(&said).is_empty() && name_words(contact["lastName"].as_str().unwrap_or_default()).is_empty());
    let mut save = Map::new();
    let mut left: Vec<LeftOut> = Vec::new();
    for (key, value) in given.iter().filter(|(key, _)| *key != "id") {
        let there = &contact[key.as_str()];
        if !DETAIL_FIELDS.contains(&key.as_str()) || (theirs && blank(there)) {
            if asked.contains_key(key) {
                save.insert(key.clone(), value.clone());
            }
        } else if !theirs || !same_words(there, value) {
            left.push(LeftOut { field: key.clone(), written: value.clone(), why: if theirs { STAYS } else { NOT_KNOWN }.into() });
        }
    }
    if contact.is_null() {
        return meet(ctx, call, save).await;
    }
    let (calls, noted) = keep_on_file(ctx, call, &contact, save, left).await?;
    let answer = if noted { json!({ "saved": false, "note": NOTED }) } else { json!({ "saved": true }) };
    Ok((calls, json!({ "outcome": "done", "result": answer }), known))
}

async fn keep_on_file(ctx: &Ctx, call: &CallRow, contact: &Value, mut save: Map<String, Value>, mut left: Vec<LeftOut>) -> Result<(Vec<Value>, bool), Error> {
    let done = |input: Value, outcome: &str, error: Value| json!({ "tool": "contacts.update", "input": input, "outcome": outcome, "result": null, "error": error });
    let mut calls = Vec::new();
    if !save.is_empty() {
        save.insert("id".into(), contact["id"].clone());
        let saving = Value::Object(save);
        if call.test {
            calls.push(done(saving, "would-run", Value::Null));
        } else {
            let Fitting { result, left_out } = call_fitting(&ctx.tools(), "contacts.update", crate::shapes::obj(saving.clone()), None, NestedCallOptions::default()).await?;
            match result {
                CallResult::Ok { .. } => {
                    let mut saved = crate::shapes::obj(saving);
                    saved.retain(|key, _| !left_out.iter().any(|l| l.field == *key));
                    left.extend(left_out);
                    calls.push(done(Value::Object(saved), "done", Value::Null));
                }
                CallResult::Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
                CallResult::Err(error) => {
                    let whole = all_left(&saving, contact, "It couldn't be saved on the call.");
                    left.extend(whole.into_iter().map(|l| left_out.iter().find(|o| o.field == l.field).cloned().unwrap_or(l)));
                    calls.push(done(saving, "refused", json!({ "code": error.code.as_str(), "message": error.message })));
                }
            }
        }
    }
    if left.is_empty() {
        return Ok((calls, false));
    }
    for l in &mut left {
        if let Some((one, added)) = [("phones", "phone"), ("emails", "email")].into_iter().find(|(all, _)| *all == l.field).and_then(|(_, one)| Some((one, l.written.as_array()?.last()?["value"].clone()))) {
            (l.field, l.written) = (one.to_owned(), added);
        }
    }
    let mut whys: Vec<&str> = left.iter().map(|l| l.why.as_str()).collect();
    whys.dedup();
    let why = whys.join(" ");
    let input: Map<String, Value> = left.iter().map(|l| (l.field.clone(), l.written.clone())).collect();
    calls.push(done(Value::Object(input), "refused", json!({ "code": "forbidden", "message": why })));
    if !call.test {
        left.retain(|l| !same_words(&contact[l.field.as_str()], &l.written));
        log_arrival(ctx, contact["id"].as_str().unwrap_or_default(), None, &left);
    }
    Ok((calls, true))
}

pub(crate) async fn after_call_of(ctx: &Ctx, id: &str) -> Result<Value, Error> {
    let (db, place) = (db_of(ctx)?, place_of(&ctx.tenant)?);
    let Some(call) = voice_call(db, &place, Where::Id(id), false).await? else { return Ok(Value::Null) };
    let ai = ai_of(ctx)?;
    let after = def_of_call(db, &place, &call, &model_of(&ai)).await?.map(|mut def| def["afterCall"].take()).unwrap_or_default();
    let nothing = after["workflowId"].is_null() && after["fields"].as_array().is_none_or(Vec::is_empty);
    Ok(if nothing { Value::Null } else { after })
}

pub(crate) async fn details_schema(ctx: &Ctx, after: &Value) -> Result<Option<Value>, Error> {
    let fields = after["fields"].as_array().cloned().unwrap_or_default();
    if fields.is_empty() {
        return Ok(None);
    }
    let custom = data_of(ctx.tools().call("custom-fields.list", json!({ "kind": "contact" })).await?)?;
    let mut properties = Map::new();
    for field in &fields {
        let key = field["key"].as_str().unwrap_or_default();
        let (kind, mut what) = match key {
            "name" => ("string", "Their full name".to_owned()),
            "phone" => ("string", "A phone number of their own, other than the one they call from".to_owned()),
            "email" => ("string", "Their email, written as an address".to_owned()),
            "address" => ("object", "Their postal address".to_owned()),
            "city" => ("string", "The city they live in".to_owned()),
            "companyName" => ("string", "The company they work for".to_owned()),
            "dateOfBirth" => ("string", "Their date of birth, as YYYY-MM-DD".to_owned()),
            _ => {
                let Some(def) = custom["fields"].as_array().into_iter().flatten().find(|f| f["key"] == key) else { continue };
                let name = def["name"].as_str().unwrap_or_default();
                let options = ids_of(&def["options"]);
                match def["type"].as_str().unwrap_or_default() {
                    "file" | "calculated" | "users" => continue,
                    "checkbox" => ("boolean", name.to_owned()),
                    "date" => ("string", format!("{name}, as YYYY-MM-DD")),
                    "datetime" => ("string", format!("{name}, as YYYY-MM-DDTHH:MM:SS")),
                    _ if !options.is_empty() => ("string", format!("{name}, one of: {}", options.join(", "))),
                    _ => ("string", name.to_owned()),
                }
            }
        };
        if let Some(hint) = field["hint"].as_str().filter(|h| !h.is_empty()) {
            what = format!("{what}. {hint}");
        }
        let mut property = json!({ "type": kind, "description": what });
        if key == "address" {
            property["properties"] = json!({ "lines": { "type": "array", "items": { "type": "string" } }, "city": { "type": "string" }, "region": { "type": "string" }, "postalCode": { "type": "string" }, "country": { "type": "string", "description": "Two-letter code" } });
        }
        properties.insert(key.to_owned(), property);
    }
    Ok(Some(json!({ "type": "object", "properties": properties })))
}

pub(crate) async fn keep_after_call(ctx: &Ctx, id: &str, details: Map<String, Value>) -> Result<(Vec<Value>, Option<String>), Error> {
    let (db, place) = (db_of(ctx)?, place_of(&ctx.tenant)?);
    let Some(call) = voice_call(db, &place, Where::Id(id), true).await? else { return Ok((Vec::new(), None)) };
    let mut given: Map<String, Value> = details.into_iter().filter(|(_, value)| !blank(value)).collect();
    if given.is_empty() {
        return Ok((Vec::new(), call.contact_id));
    }
    let said = given.remove("name").and_then(|name| name.as_str().map(str::to_owned)).unwrap_or_default();
    let split = split_name(&said);
    let names = [("firstName", split.first_name), ("lastName", split.last_name)];
    given.extend(names.into_iter().filter_map(|(key, part)| Some((key.to_owned(), json!(part.filter(|p| !p.is_empty())?)))));
    let contact = match &call.contact_id {
        None => Value::Null,
        Some(id) => data_of(ctx.tools().call("contacts.get", json!({ "id": id })).await?)?,
    };
    let line = line_number(&call, contact["phone"].as_str());
    if let Some(phone) = given.get_mut("phone") {
        let country = match madops_base::shared::phone::phone_country(&line) {
            Some(country) => country,
            None => phone_country(db, &place).await?,
        };
        if let Some(whole) = normalise_phone(&in_words(phone), Some(&country)) {
            *phone = json!(whole);
        }
    }
    let standard = |key: &str| AFTER_CALL_FIELDS.contains(&key) || DETAIL_FIELDS.contains(&key);
    if contact.is_null() {
        let (custom, mut ask): (Map<_, _>, Map<_, _>) = given.into_iter().partition(|(key, _)| !standard(key));
        if !custom.is_empty() {
            ask.insert("fields".into(), Value::Object(custom));
        }
        let (calls, ..) = meet(ctx, &call, ask).await?;
        return Ok((calls, voice_call(db, &place, Where::Id(id), false).await?.and_then(|call| call.contact_id)));
    }
    let first = contact["firstName"].as_str().unwrap_or_default();
    let named_right = name_words(first).is_empty() || name_words(&said).is_empty() || said_their_name(&said, first, "");
    let theirs = call.flow["known"] == true || named_right && number_is_theirs(ctx, &call, &contact).await?;
    let noted = tool_calls_of(db, &place, id).await?;
    let (mut save, mut custom, mut left) = (Map::new(), Map::new(), Vec::new());
    for (key, value) in given {
        let there = if standard(&key) { &contact[key.as_str()] } else { &contact["fields"][key.as_str()] };
        let lists = [("phone", "phones"), ("email", "emails")].into_iter().find(|(one, _)| *one == key).map(|(_, all)| all);
        let had = lists.map_or(Vec::new(), |all| contact[all].as_array().cloned().unwrap_or_default());
        if same_words(there, &value) || had.iter().any(|had| same_words(&had["value"], &value)) {
            continue;
        }
        let why = match lists {
            _ if !theirs => Some(NOT_KNOWN.to_owned()),
            _ if blank(there) => None,
            Some(_) => match ctx.tools().call("contacts.holders.find", json!({ key.as_str(): value })).await? {
                CallResult::Ok { data, .. } if data["holders"].as_array().is_none_or(Vec::is_empty) => None,
                CallResult::Ok { .. } => Some("Another Contact has it.".to_owned()),
                CallResult::Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
                CallResult::Err(error) => Some(error.message),
            },
            None => DETAIL_FIELDS.contains(&key.as_str()).then(|| STAYS.to_owned()),
        };
        match (why, lists) {
            (Some(why), _) => {
                let before = noted.iter().any(|c| (c["tool"] == "contacts.holders.find" || c["tool"] == "contacts.update" && c["outcome"] == "refused") && same_words(&c["input"][key.as_str()], &value));
                if !before {
                    left.push(LeftOut { field: key, written: value, why });
                }
            }
            (None, Some(all)) if !blank(there) => {
                let mut list: Vec<Value> = had.iter().map(|had| json!({ "value": had["value"], "primary": had["primary"] })).collect();
                list.push(json!({ "value": value }));
                save.insert(all.to_owned(), json!(list));
            }
            _ if standard(&key) => drop(save.insert(key, value)),
            _ => drop(custom.insert(key, value)),
        }
    }
    if !custom.is_empty() {
        save.insert("fields".into(), Value::Object(custom));
    }
    let (calls, _) = keep_on_file(ctx, &call, &contact, save, left).await?;
    Ok((calls, call.contact_id))
}

async fn tell_team(ctx: &Ctx, call: &CallRow, conversation: Option<&str>, reason: &str) -> Result<(Value, Value), Error> {
    let mut message = json!({ "reason": reason });
    if let Some(conversation) = conversation {
        message["conversationId"] = json!(conversation);
    }
    let (outcome, error) = if call.test {
        ("would-run", Value::Null)
    } else {
        match ctx.tools().call(HAND_OFF, message.clone()).await? {
            CallResult::Ok { .. } => ("done", Value::Null),
            CallResult::Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
            CallResult::Err(error) => ("refused", json!({ "code": error.code.as_str(), "message": error.message })),
        }
    };
    let answer = if error.is_null() { json!({ "outcome": "done", "result": { "passedOn": reason } }) } else { json!({ "outcome": outcome, "error": error["message"] }) };
    Ok((json!({ "tool": HAND_OFF, "input": message, "outcome": outcome, "result": null, "error": error }), answer))
}

fn to_person(calls: &[Value], now: i64) -> Vec<Value> {
    calls.iter().filter(|c| c["tool"] == HAND_OFF && c["outcome"] != "refused").map(|_| json!({ "to": "person", "at": iso_ms(now) })).collect()
}

async fn meet(ctx: &Ctx, call: &CallRow, given: Map<String, Value>) -> Result<(Vec<Value>, Value, bool), Error> {
    let logged = |tool: &str, outcome: &str, error: Value| vec![json!({ "tool": tool, "input": given, "outcome": outcome, "result": null, "error": error })];
    let mut holder = None;
    for key in ["phone", "email"] {
        if let (None, Some(value)) = (&holder, given.get(key)) {
            if let CallResult::Ok { data, .. } = ctx.tools().call("contacts.holders.find", json!({ key: value })).await? {
                holder = data["holders"].as_array().filter(|all| all.len() == 1).and_then(|all| str_of(&all[0]["id"])).map(|id| (key, id));
            }
        }
    }
    let found = holder.is_some();
    let mut created = false;
    let unsaved: Vec<LeftOut>;
    let contact_id = match holder {
        Some((by, id)) => {
            unsaved = all_left(&Value::Object(given.clone()), &Value::Null, NOT_KNOWN).into_iter().filter(|l| l.field != by).collect();
            id
        }
        None => {
            let mut ask = given.clone();
            ask.insert("source".into(), json!("Phone call"));
            let Fitting { result, left_out } = call_fitting(&ctx.tools(), "contacts.upsert", ask, None, NestedCallOptions::default()).await?;
            match result {
                CallResult::Ok { data, .. } => {
                    unsaved = left_out;
                    created = data["result"] == "created";
                    data["contact"]["id"].as_str().unwrap_or_default().to_owned()
                }
                CallResult::Err(error) if error.code == ErrorCode::Internal => return Err(error.into()),
                CallResult::Err(error) => {
                    let why = if given.contains_key("phone") || given.contains_key("email") { "That can't be saved on this call: check the number and the email with them, or carry on without." } else { "Ask for their phone number too, then save it with their name." };
                    return Ok((logged("contacts.upsert", "refused", json!({ "code": error.code.as_str(), "message": error.message })), json!({ "outcome": "refused", "error": why }), false));
                }
            }
        }
    };
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let ids = params![&place.sub_account_id, &place.account_id, &call.id, &contact_id];
    db.query("UPDATE ai_voice_calls SET contact_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", ids).await?;
    db.query("UPDATE ai_agent_log SET contact_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", ids).await?;
    if let Some(phone) = &call.phone_call_id {
        ctx.tools().call("calls.contact.set", json!({ "id": phone, "contactId": contact_id })).await?.into_result()?;
    }
    log_arrival(ctx, &contact_id, None, &unsaved);
    let answer = if created && !unsaved.is_empty() {
        let fields = unsaved.iter().map(|l| l.field.as_str()).collect::<Vec<_>>().join(", ");
        json!({ "saved": true, "note": format!("Not saved: {fields}. Ask them for it again and save it again, or carry on without. It is written down for the team as a note.") })
    } else if found || !unsaved.is_empty() {
        json!({ "saved": !found, "note": NOTED })
    } else {
        json!({ "saved": true })
    };
    Ok((logged(if found { "contacts.holders.find" } else { "contacts.upsert" }, "done", Value::Null), json!({ "outcome": "done", "result": answer }), created))
}

const LOOK_AHEAD_DAYS: i64 = 30;
const NEXT_DAYS: usize = 2;

fn day_after(day: &str, days: i64) -> Result<String, Error> {
    let midnight = date_parse(&format!("{day}T00:00:00Z")).ok_or_else(|| Error::other("Invalid time value"))?;
    Ok(iso_ms(midnight + days * DAY_MS)[..10].to_owned())
}

fn slots_of(data: &Value) -> &[Value] {
    data["slots"].as_array().map_or(&[], Vec::as_slice)
}

async fn not_free(calls: &AgentCalls, wanted: &Wanted, now: i64) -> Result<Option<String>, Error> {
    let until = day_after(&wanted.day, LOOK_AHEAD_DAYS)?;
    let mut ask = wanted.slots.clone();
    ask["from"] = json!(day_after(&wanted.day, -1)?);
    ask["to"] = json!(until);
    ask["timeZone"] = json!(wanted.zone);
    let at = instant_of(&wanted.day, &wanted.time, &wanted.zone)?;
    ask["start"] = json!(iso_ms(at));
    let data = match calls.run("calendars.slots.list", ask, None).await {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Ok(Some(format!("The calendar could not be checked just now ({}). Nothing is booked.", error.message))),
    };
    unbookable(&data, wanted, at, now, None)
}

fn unbookable(data: &Value, wanted: &Wanted, at: i64, now: i64, caller: Option<&str>) -> Result<Option<String>, Error> {
    let why = why_not(data, at, &wanted.zone, wanted.with.as_deref(), now, caller);
    if why.is_some() && wanted.slots["bookingId"].is_null() && full_at(data, at) {
        return Ok(Some(format!("The class at {} is full. `wait_for_place` puts them on its waiting list.", said_at(at, &wanted.zone, now))));
    }
    if why.is_some() && slots_of(data).is_empty() {
        let with = wanted.with.as_ref().map(|name| format!(" with {name}")).unwrap_or_default();
        return Ok(Some(format!("Nothing is free{with} from {} to {}.", day_words(&wanted.day)?, day_words(&day_after(&wanted.day, LOOK_AHEAD_DAYS)?)?)));
    }
    Ok(why)
}

struct Lookup {
    input: Value,
    zone: String,
    caller: Option<String>,
    day: String,
    until: String,
    with: Option<String>,
    wanted: Option<(Wanted, i64)>,
}

impl Lookup {
    fn answer(&self, found: &Value, now: i64) -> Result<Value, Error> {
        if let Some((wanted, at)) = &self.wanted {
            let asked = unbookable(found, wanted, *at, now, self.caller.as_deref())?.unwrap_or_else(|| is_free(*at, &self.zone, now));
            let mut out = json!({ "now": said_at(now, &self.zone, now), "asked": asked });
            add_booked(&mut out, found);
            return Ok(out);
        }
        let mut days: Vec<(String, Vec<String>)> = Vec::new();
        for slot in slots_of(found) {
            let Some(start) = slot["start"].as_str().and_then(date_parse) else { continue };
            let date = iso_day(start, &self.zone)?;
            if date < self.day {
                continue;
            }
            if days.last().is_none_or(|(day, _)| *day != date) {
                if days.len() == NEXT_DAYS || days.first().is_some_and(|(day, _)| *day == self.day) {
                    break;
                }
                days.push((date, Vec::new()));
            }
            let theirs = match self.caller.as_deref().filter(|caller| *caller != self.zone) {
                Some(caller) => format!(" ({} for them)", clock_of(start, caller)?),
                None => String::new(),
            };
            if let Some((_, times)) = days.last_mut() {
                times.push(format!("{}{theirs}", clock_of(start, &self.zone)?));
            }
        }
        let asked = day_words(&self.day)?;
        let note = match days.first() {
            Some((day, _)) if *day == self.day => "These times are free. Nothing is booked or moved yet.".to_owned(),
            Some(_) => format!("Nothing is free on {asked}. These are the next days that have free times."),
            None => format!("Nothing is free from {asked} to {}.", day_words(&self.until)?),
        };
        let (today, tomorrow) = (iso_day(now, &self.zone)?, iso_day(now + DAY_MS, &self.zone)?);
        let free = days
            .into_iter()
            .map(|(date, times)| {
                let near = if date == today { " (today)" } else if date == tomorrow { " (tomorrow)" } else { "" };
                Ok(json!({ "day": format!("{}{near}", day_words(&date)?), "date": date, "times": times }))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let mut out = json!({ "now": said_at(now, &self.zone, now), "note": note, "free": free });
        if let Some(with) = &self.with {
            out["with"] = json!(with);
        }
        let mut full = Vec::new();
        for start in found["full"].as_array().into_iter().flatten().filter_map(|slot| slot["start"].as_str().and_then(date_parse)) {
            if iso_day(start, &self.zone)? == self.day {
                full.push(clock_of(start, &self.zone)?);
            }
        }
        if !full.is_empty() {
            out["full"] = json!({ "date": self.day, "times": full });
        }
        add_booked(&mut out, found);
        Ok(out)
    }
}

fn add_booked(out: &mut Value, found: &Value) {
    if found["alreadyBooked"].is_object() {
        out["alreadyBooked"] = json!({ "when": found["alreadyBooked"]["when"], "note": found["alreadyBooked"]["note"] });
    }
}

async fn lookup_of(ctx: &Ctx, def: &Value, input: &Value, contact_id: Option<&str>, calendar: &AskedCalendar) -> Result<Result<Lookup, String>, Error> {
    let zone = calendar.zone.clone();
    let day = match date_given(input, "date", &iso_day(ctx.now(), &zone)?) {
        Ok(day) => day,
        Err(why) => return Ok(Err(why)),
    };
    let time = match input.get("time").filter(|time| !time.is_null()).map(|_| time_given(input, "time")).transpose() {
        Ok(time) => time,
        Err(why) => return Ok(Err(why)),
    };
    let caller = match contact_id {
        None => None,
        Some(id) => contact_for(ctx, id, def, false).await?.prompt.time_zone,
    };
    let until = day_after(&day, LOOK_AHEAD_DAYS)?;
    let mut input = json!({ "calendarId": calendar.id, "from": day_after(&day, -1)?, "to": until, "timeZone": zone });
    if let Some((user, _)) = &calendar.person {
        input["userId"] = json!(user);
    }
    let with = calendar.person.as_ref().map(|(_, name)| name.clone());
    let wanted = match time.map(|time| instant_of(&day, &time, &zone).map(|at| (time, at))).transpose()? {
        Some((time, at)) => {
            input["start"] = json!(iso_ms(at));
            Some((Wanted { slots: Value::Null, zone: zone.clone(), day: day.clone(), time, with: with.clone() }, at))
        }
        None => None,
    };
    Ok(Ok(Lookup { input, zone, caller, day, until, with, wanted }))
}

async fn booking_text(calls: &AgentCalls, channel_account_id: Option<&str>, host: &str, booking: &Value) -> Result<Value, Error> {
    let when = when_of(booking)?;
    let (Some(id), Some(start), Some(when)) = (booking["id"].as_str().filter(|i| !i.is_empty()), booking["start"].as_str().filter(|s| !s.is_empty()), when) else {
        return Ok(json!({ "error": "No booking text: the booking has no start." }));
    };
    let made = calls.run("calendars.bookings.details-link", json!({ "id": id }), Some(calls.op(&[json!("booking-details"), json!(id)]))).await;
    let link = match made {
        CallResult::Ok { data, .. } => data["link"].as_str().unwrap_or_default().to_owned(),
        CallResult::Err(error) => return Ok(json!({ "error": format!("No details link: {}", error.message) })),
    };
    let Some(channel_account_id) = channel_account_id else { return Ok(json!({ "error": "No booking text: the agent is on no SMS Channel account.", "link": link })) };
    let visits = Some(&booking["visits"]).filter(|v| v.is_object()).and_then(visits_words).map(|v| format!("You have {v}.")).unwrap_or_default();
    let pay = to_pay_words(booking, booking["timeZone"].as_str().unwrap_or("UTC"), None).zip(booking["toPay"]["url"].as_str()).map(|(asked, url)| {
        let what = asked["deposit"].as_str().map_or_else(|| format!("{} here", asked["price"].as_str().unwrap_or_default()), |deposit| format!("{deposit} deposit"));
        let by = match asked["until"].as_str() {
            Some(until) if booking["toPay"]["until"] != booking["start"] => format!(" by {until}"),
            _ if asked["deposit"].is_string() => " before then".to_owned(),
            _ => String::new(),
        };
        format!("Pay the {what}{by}: {url}")
    });
    let body = [format!("You're booked for {when}."), visits, pay.unwrap_or_default(), if host.is_empty() { String::new() } else { format!("Please add your full name and email here: {link}") }].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    Ok(json!({ "link": link, "queued": { "channelAccountId": channel_account_id, "bookingId": id, "start": start, "body": body } }))
}

async fn keep_booking_text(db: &Db, place: &Place, call: &CallRow, contact_id: &str, t: &Value, at: &str) -> Result<Vec<Value>, Error> {
    if let Some(queued) = t.get("queued").filter(|q| q.is_object()) {
        let s = |k: &str| queued[k].as_str().unwrap_or_default().to_owned();
        let (channel, booking, start, body) = (s("channelAccountId"), s("bookingId"), s("start"), s("body"));
        queue_booking_text(
            db,
            place,
            QueuedText { agent_id: &call.agent_id, contact_id, channel_account_id: &channel, call_id: &call.id, booking_id: &booking, start: &start, body: &body, at: date_parse(at).unwrap_or(0) },
        )
        .await?;
    }
    let mut lines = Vec::new();
    if let Some(link) = t["link"].as_str().filter(|l| !l.is_empty()) {
        lines.push(json!({ "at": at, "kind": "tool", "tool": "calendars.bookings.details-link", "outcome": "done", "link": link }));
    }
    if let Some(error) = t["error"].as_str() {
        lines.push(json!({ "at": at, "kind": "error", "tool": "conversations.send", "error": js_slice(error, 500) }));
    }
    Ok(lines)
}

async fn start_messages(ctx: &Ctx, agent: &Agent, contact_ids: &[String], channel: &str, channel_account_id: Option<&str>, purpose: Option<&str>) -> Result<(Vec<Value>, Vec<Value>), Error> {
    let place = place_of(&ctx.tenant)?;
    if agent.status != "live" || agent.live_version.is_none() {
        return Err(ToolError::new(ErrorCode::InvalidInput, format!("{} is not live, so it cannot write to anyone. Publish it first.", agent.name)).with_fields(vec![FieldProblem::new("id", "The agent is not live.")]).into());
    }
    let listed = ctx.tools().call("channel-accounts.list", json!({ "channel": channel })).await?;
    let accounts: Vec<Value> = match listed {
        CallResult::Ok { data, .. } => data["channelAccounts"].as_array().cloned().unwrap_or_default().into_iter().filter(|a| a["id"].as_str().is_some_and(|id| agent.channel_account_ids.iter().any(|c| c == id))).collect(),
        CallResult::Err(_) => Vec::new(),
    };
    let from = match channel_account_id {
        None => accounts.first(),
        Some(id) => accounts.iter().find(|a| a["id"] == id),
    };
    let Some(from) = from.and_then(|a| str_of(&a["id"])) else {
        let path = if channel_account_id.is_none() { "channel" } else { "channelAccountId" };
        return Err(ToolError::new(ErrorCode::InvalidInput, format!("{} answers no {channel} Channel account{}. Put it on one first.", agent.name, if channel_account_id.is_none() { "" } else { " of that id" }))
            .with_fields(vec![FieldProblem::new(path, "The agent is not on such a Channel account.")])
            .into());
    };
    let mut started = Vec::new();
    let mut skipped = Vec::new();
    let mut unique: Vec<&String> = Vec::new();
    for id in contact_ids {
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    for contact_id in unique {
        if let Some(stopped) = consent_stops(ctx, Some(contact_id), channel, purpose, None).await? {
            skipped.push(skip(contact_id, &stopped.code, &stopped.why));
            continue;
        }
        queue_outbound(db_of(ctx)?, &place, &new_id(), &agent.id, contact_id, &from, purpose, ctx.now()).await?;
        started.push(json!({ "contactId": contact_id, "conversationId": null, "callId": null }));
    }
    if started.is_empty() {
        return Ok((started, skipped));
    }
    let mut data = Map::new();
    data.insert("agentId".into(), json!(agent.id));
    data.insert("channel".into(), json!(channel));
    data.insert("channelAccountId".into(), json!(from));
    data.insert("purpose".into(), json!(purpose));
    data.insert("started".into(), json!(started));
    data.insert("skipped".into(), json!(skipped));
    ctx.activity.event(BusinessEventInput::new("live-ai-agents.outbound.started", data));
    Ok((started, skipped))
}

async fn live_ai_agents_outbound_start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let model = model_of(&ai);
    if let Some(why) = ai.gateway.switched_off(&ctx, "live-agents").await? {
        return Err(ToolError::forbidden(why).into());
    }
    let agent = load_agent(db, &place, input["id"].as_str().unwrap_or_default(), &model, false, false).await?;
    let asked: Vec<String> = input["contactIds"].as_array().cloned().unwrap_or_default().iter().filter_map(str_of).collect();
    let seen = seen_live_ids(&ctx, &place, &asked).await?;
    let mut missing: Vec<Value> = Vec::new();
    let mut unique: Vec<String> = Vec::new();
    for id in &asked {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    for id in &unique {
        if !seen.contains(id) {
            missing.push(skip(id, "not-found", "No Contact with this id."));
        }
    }
    let contact_ids: Vec<String> = asked.iter().filter(|id| seen.contains(id)).cloned().collect();
    let channel = input["channel"].as_str().unwrap_or_default();
    let purpose = input["purpose"].as_str();
    if channel != "call" {
        if contact_ids.is_empty() {
            return Ok(kept(&ctx, json!({ "started": [], "skipped": missing })));
        }
        let (started, skipped) = start_messages(&ctx, &agent, &contact_ids, channel, input["channelAccountId"].as_str(), purpose).await?;
        missing.extend(skipped);
        let answer = json!({ "started": started, "skipped": missing });
        return Ok(if ctx.activity.recorded() { answer } else { kept(&ctx, answer) });
    }
    let live = match live_voice_or_why(db, &place, &agent.id, &model).await? {
        Ok(live) => live,
        Err(why) => return Err(ToolError { setup: Some(true), ..ToolError::new(ErrorCode::InvalidInput, why.clone()).with_fields(vec![FieldProblem::new("id", why)]) }.into()),
    };
    let voice = live.def["voice"].clone();
    let mut started: Vec<Value> = Vec::new();
    let mut skipped: Vec<Value> = missing;
    let mut closing: Vec<String> = Vec::new();
    let mut warnings: Vec<Value> = Vec::new();
    let mut unique: Vec<String> = Vec::new();
    for id in &contact_ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    let call_purpose = purpose.unwrap_or("informational:conversation");
    let runs = Models::for_call(&ctx, ai.rooms.as_deref(), &voice).await?;
    for contact_id in &unique {
        let contact = match ctx.tools().call("contacts.get", json!({ "id": contact_id })).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) if error.code == ErrorCode::NotFound => {
                skipped.push(skip(contact_id, "not-found", "No Contact with this id."));
                continue;
            }
            CallResult::Err(error) => {
                skipped.push(skip(contact_id, "unchecked", &format!("The Contact could not be read ({}).", error.message)));
                continue;
            }
        };
        if let Some(stopped) = consent_stops(&ctx, Some(contact_id), "call", Some(call_purpose), None).await? {
            skipped.push(skip(contact_id, &stopped.code, &stopped.why));
            continue;
        }
        let mut hours_warning: Option<String> = None;
        let outside = if voice["callsAnyTime"] == true { None } else { outside_calling_hours(&contact, ctx.now()).map_err(|e| Error::other(e.to_string()))? };
        if let Some(outside) = outside {
            let one_off = ctx.tenant.principal.kind == PrincipalKind::User && asked.len() == 1 && !ctx.via.iter().any(|tool| tool.starts_with("workflows.test."));
            if !one_off {
                skipped.push(skip(contact_id, "outside-hours", &outside.words("This agent calls")));
                continue;
            }
            let warning = format!("Outside calling hours where they are ({}); placed because you called this one number yourself.", outside.zones.join(", "));
            warnings.push(json!({ "contactId": contact_id, "warning": warning }));
            hours_warning = Some(warning);
        }
        let reservation_id = match ai.gateway.hold_voice(&ctx, &agent.id, VOICE_BLOCK_MINUTES, &runs.item).await? {
            VoiceHold::Capped { reason } => {
                skipped.push(skip(contact_id, "daily-cap", &reason));
                continue;
            }
            VoiceHold::Held { reservation_id } => reservation_id,
            VoiceHold::Refused { code, reason } => {
                skipped.push(skip(contact_id, wallet_stop(&code), &reason));
                continue;
            }
        };
        let rooms = rooms_of(&ai)?;
        let opened = open_call(
            &ctx,
            &ai,
            &*rooms,
            OpenCall {
                agent_id: &agent.id,
                version: Some(live.version),
                test: false,
                voice: &voice,
                runs: &runs,
                direction: "outbound",
                channel: "call",
                phone_call_id: None,
                contact_id: Some(contact_id),
                caller: "",
                reservation_id,
                purpose: Some(call_purpose),
                pretend_inbound: input["pretendInbound"] == true,
                room: None,
                login: true,
            },
        )
        .await
        .map_err(rooms_error)?;
        if let Some(warning) = &hours_warning {
            append_entry(db_of(&ctx)?, &place, &opened.id, Append { timeline: vec![json!({ "at": iso_ms(ctx.now()), "kind": "warning", "warning": warning })], ..Append::default() }).await?;
        }
        let room_at = if places_room_first(&voice, &*rooms).await? { Some((sip_address(&*rooms, &opened.room).await?, RING_SECONDS)) } else { None };
        let dialled = dial_room(
            &ctx,
            &ai,
            &opened,
            Dial {
                name: &agent.name,
                recording: truthy(&voice["recording"]),
                transcribe: truthy(&voice["transcripts"]),
                channel_account_id: input["channelAccountId"].as_str(),
                purpose,
                keep_open_if: None,
                room: room_at,
            },
        )
        .await?;
        match dialled {
            Dialled::Placed(call_id) => started.push(json!({ "contactId": contact_id, "conversationId": null, "callId": call_id })),
            Dialled::NotPlaced { reason, code, .. } => {
                closing.push(opened.room.clone());
                skipped.push(skip(contact_id, &code, &reason));
            }
        }
    }
    for name in &closing {
        room(&*rooms_of(&ai)?, "close", vec![json!(name)]).await?;
    }
    let mut answer = json!({ "started": started, "skipped": skipped });
    if !warnings.is_empty() {
        answer["warnings"] = json!(warnings);
    }
    Ok(if ctx.activity.recorded() { answer } else { kept(&ctx, answer) })
}

fn live_ai_agents_outbound_start_estimate(input: &Value, _price: Option<&GuidePrice>) -> CostEstimate {
    let call = input["channel"] == "call";
    let count = input["contactIds"].as_array().map_or(0, Vec::len) as i64;
    CostEstimate {
        amount_micros: (if call { 300_000 } else { 30_000 }) * count,
        currency: "USD".into(),
        description: (if call { "The first minutes of each AI call" } else { "Each first message and the AI reply that writes it" }).into(),
    }
}

fn live_ai_agents_outbound_start_applies_to(input: &Value) -> bool {
    let mut unique: Vec<&Value> = Vec::new();
    for id in input["contactIds"].as_array().into_iter().flatten() {
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    unique.len() > 1
}

async fn quiet_worker(ctx: &Ctx, ai: &Ai, call_id: &str, empty_at: &Value) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let no = |ctx: &Ctx| Ok(kept(ctx, json!({ "ended": false })));
    let rooms = match &ai.rooms {
        Some(rooms) if rooms.has("agentsIn").await? => rooms.clone(),
        _ => return no(ctx),
    };
    let db = db_of(ctx)?;
    let Some(call) = voice_call(db, &place, Where::Id(call_id), true).await?.filter(|c| c.state != "ended") else { return no(ctx) };
    let last_sign = |row: &CallRow| row.active_at.unwrap_or(0).max(row.agent_at.unwrap_or(0)).max(row.alive_at.unwrap_or(0));
    let plan_look = |tx: &Db, at: i64, more: Option<(&str, Value)>| {
        let mut data = Map::new();
        data.insert("callId".into(), json!(call.id));
        data.insert("aliveCheck".into(), json!(true));
        if let Some((k, v)) = more {
            data.insert(k.into(), v);
        }
        let input = ScheduledEventInput {
            record_kind: Some(VOICE_CALL_KIND.into()),
            record_id: Some(call.id.clone()),
            data: Some(data),
            now: Some(ctx.now()),
            tool: Some(CALL_END_TOOL.into()),
            ..ScheduledEventInput::new(alive_key(&call.id), CALL_END_EVENT, at.max(ctx.now() + 1_000))
        };
        let tx = tx.clone();
        async move { schedule_event(&tx, &input).await }
    };
    if ctx.now() - last_sign(&call) < ALIVE_BOUND_MS {
        plan_look(db, last_sign(&call) + ALIVE_BOUND_MS, None).await?;
        return no(ctx);
    }
    let second = empty_at.as_f64().is_some_and(|e| e.is_finite() && (last_sign(&call) as f64) <= e);
    let voice = voice_of_call(db, &place, &call, &model_of(ai)).await?;
    plan_look(db, ctx.now() + ALIVE_BOUND_MS, None).await?;
    let name = call.room.clone();
    let looker = rooms.clone();
    let agents = ctx
        .services
        .outside(
            Box::new(move |_tools| Box::pin(async move { Ok(looker.call("agentsIn", vec![json!(name)]).await.unwrap_or(Value::Null)) })),
            reads_again(),
        )
        .await?;
    let tx = db_of(ctx)?;
    let Some(current) = voice_call(tx, &place, Where::Id(&call.id), true).await?.filter(|c| c.state != "ended") else { return no(ctx) };
    let in_room = agents.is_null() || agents.as_f64().unwrap_or(0.0) > 0.0;
    let here = in_room && ctx.now() - last_sign(&current) < GONE_MS;
    if here || last_sign(&current) > last_sign(&call) {
        plan_look(tx, ctx.now() + ALIVE_BOUND_MS, None).await?;
        return no(ctx);
    }
    if !second {
        let again = if in_room { ALIVE_BOUND_MS } else { EMPTY_LOOK_MS };
        plan_look(tx, ctx.now() + again, Some(("emptyAt", json!(ctx.now())))).await?;
        return no(ctx);
    }
    let at = iso_ms(ctx.now());
    let quiet_for = js_round((ctx.now() - last_sign(&current)) as f64 / 1000.0);
    append_entry(
        tx,
        &place,
        &call.id,
        Append { timeline: vec![json!({ "at": at, "kind": "error", "error": format!("No word from the voice agent for {quiet_for} s, so the call was ended.") })], ..Append::default() },
    )
    .await?;
    let name = agent_name(tx, &place, &call.agent_id).await?.unwrap_or_default();
    end_call(ctx, ai, &current, &name, voice.as_ref().and_then(longest), false).await?;
    tx.execute(
        "UPDATE ai_agent_log SET summary = left(summary || ' ' || $4, 2000) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND NOT erased AND summary IS NOT NULL AND position($4 in summary) = 0",
        &params![&place.sub_account_id, &place.account_id, &call.id, NO_WORKER],
    )
    .await?;
    room(&*rooms, "close", vec![json!(current.room)]).await?;
    Ok(json!({ "ended": true }))
}

fn is_uuid(value: &Value) -> bool {
    z::uuid().parse(value).is_ok()
}

async fn live_ai_agents_calls_end(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let no = |ctx: &Ctx| Ok(kept(ctx, json!({ "ended": false })));
    if !take_due(db, input["eventId"].as_str().unwrap_or_default()).await? {
        return no(&ctx);
    }
    let data = &input["data"];
    if !is_uuid(&data["callId"]) {
        return no(&ctx);
    }
    let call_id = data["callId"].as_str().unwrap_or_default();
    if data["aliveCheck"] == true {
        return quiet_worker(&ctx, &ai, call_id, &data["emptyAt"]).await;
    }
    let Some(max_minutes) = data["maxMinutes"].as_f64().filter(|m| m.is_finite() && m.fract() == 0.0 && *m > 0.0) else { return no(&ctx) };
    let Some(call) = voice_call(db, &place, Where::Id(call_id), true).await?.filter(|c| c.state != "ended") else { return no(&ctx) };
    let join_check = data["joinCheck"] == true;
    if join_check {
        if call.agent_at.is_some() {
            return no(&ctx);
        }
        db.execute("UPDATE ai_agent_log SET summary = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND summary IS NULL", &params![&place.sub_account_id, &place.account_id, &call.id, NO_AGENT]).await?;
    }
    let name = agent_name(db, &place, &call.agent_id).await?.unwrap_or_default();
    end_call(&ctx, &ai, &call, &name, Some(max_minutes), join_check).await?;
    if let Some(rooms) = &ai.rooms {
        room(&**rooms, "close", vec![json!(call.room)]).await?;
    }
    Ok(json!({ "ended": true }))
}

fn heard_key(log_id: &str) -> String {
    format!("ai.call-heard:{log_id}")
}

async fn live_ai_agents_calls_recorded(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let call_id = input["callId"].as_str().unwrap_or_default();
    let entry = one(
        db,
        "UPDATE ai_agent_log SET recording = jsonb_build_object('fileId', $4::text, 'seconds', $5::int)
          WHERE sub_account_id = $1 AND account_id = $2 AND call_id = $3 AND kind = 'call' RETURNING id",
        params![&place.sub_account_id, &place.account_id, call_id, input["fileId"].as_str().unwrap_or_default(), madops_base::json::js_number(input["seconds"].as_f64().unwrap_or(0.0))],
    )
    .await?;
    let Some(entry) = entry else { return Ok(kept(&ctx, json!({ "kept": false }))) };
    let entry_id = entry.string("id");
    if let Some(row) = voice_call(db, &place, Where::Id(&entry_id), true).await? {
        save_call(&ctx, db, &row, |_| {}).await?;
    }
    let now = ctx.now();
    let mut data = Map::new();
    data.insert("logId".into(), json!(entry_id));
    data.insert("callId".into(), json!(call_id));
    schedule_event(
        db,
        &ScheduledEventInput { record_kind: Some(VOICE_CALL_KIND.into()), record_id: Some(entry_id.clone()), data: Some(data), now: Some(now), tool: Some(HEARD_TOOL.into()), ..ScheduledEventInput::new(heard_key(&entry_id), HEARD_EVENT, now) },
    )
    .await?;
    Ok(json!({ "kept": true }))
}

fn file_reads(platform: &madops_base::Platform) -> Option<Arc<dyn FileReads>> {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        return None;
    }
    platform.seams.find::<dyn FileReads>()
}

fn heard_lines(text: &str) -> Option<Vec<(String, String)>> {
    let value: Value = serde_json::from_str(text).ok()?;
    let lines = value.as_object()?.get("lines")?.as_array()?;
    lines
        .iter()
        .map(|l| {
            let who = l.get("who")?.as_str().filter(|w| *w == "agent" || *w == "person")?;
            Some((who.to_owned(), l.get("text")?.as_str()?.to_owned()))
        })
        .collect()
}

async fn live_ai_agents_calls_transcribe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = ai_of(&ctx)?;
    let db = db_of(&ctx)?;
    if !take_due(db, input["eventId"].as_str().unwrap_or_default()).await? {
        return Ok(kept(&ctx, json!({ "written": false })));
    }
    if !is_uuid(&input["data"]["logId"]) {
        return Ok(kept(&ctx, json!({ "written": false })));
    }
    let log_id = input["data"]["logId"].as_str().unwrap_or_default().to_owned();
    let place = place_of(&ctx.tenant)?;
    let stored = one(
        db,
        "SELECT f.storage_key, f.content_type FROM ai_agent_log l JOIN owned_files f ON f.sub_account_id = l.sub_account_id AND f.account_id = l.account_id AND f.id = (l.recording ->> 'fileId')::uuid
          WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.id = $3",
        params![&place.sub_account_id, &place.account_id, &log_id],
    )
    .await?;
    let files = file_reads(&ai.platform);
    let bytes = match (&stored, &files) {
        (Some(s), Some(files)) => files.get(&FilePlace { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() }, &s.string("storage_key")).await?,
        _ => None,
    };
    let had_stored = stored.is_some();
    let (Some(stored), Some(bytes)) = (stored, bytes) else {
        let error = if had_stored { "The recording was not written down: its file could not be read." } else { "The recording was not written down: no kept recording is named on the call." };
        append_entry(db, &place, &log_id, Append { timeline: vec![json!({ "at": iso_ms(ctx.now()), "kind": "error", "error": error })], ..Append::default() }).await?;
        if let Some(row) = voice_call(db, &place, Where::Id(&log_id), true).await? {
            save_call(&ctx, db, &row, |_| {}).await?;
        }
        return Ok(json!({ "written": false }));
    };
    use base64::Engine as _;
    let content_type = stored.string("content_type");
    let content = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let agent_row = one(
        db,
        "SELECT a.name, c.agent_id FROM ai_voice_calls c JOIN ai_agents a ON a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id AND a.id = c.agent_id WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $3",
        params![&place.sub_account_id, &place.account_id, &log_id],
    )
    .await?;
    let schema = json!({"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"lines":{"type":"array","items":{"type":"object","properties":{"who":{"type":"string","enum":["agent","person"]},"text":{"type":"string"}},"required":["who","text"],"additionalProperties":false}}},"required":["lines"],"additionalProperties":false});
    let request = GatewayRequest {
        feature: "live-agents".into(),
        messages: vec![ModelMessage::new(
            "user",
            "This is a recorded phone call between a business's AI assistant and a person, each side on its own channel. Write down every turn, in order, exactly as said (no fixing, no summing up): who spoke (agent or person) and their words. Keep false starts and words said over the other side. Leave out silence, hold sounds and the agent's own voice heard back faintly on the person's side (an echo).",
        )],
        files: Some(vec![ModelFile { name: Some("call.mp3".into()), content_type, content_base64: content }]),
        response_schema: Some(schema),
        agent: agent_row.map(|r| AgentRef { kind: "live-ai-agent".into(), id: r.string("agent_id"), name: r.string("name") }),
        ..GatewayRequest::default()
    };
    if input["data"]["again"] != true {
        let mut data = Map::new();
        data.insert("logId".into(), json!(log_id));
        data.insert("again".into(), json!(true));
        let now = ctx.now();
        schedule_event(
            db,
            &ScheduledEventInput { record_kind: Some(VOICE_CALL_KIND.into()), record_id: Some(log_id.clone()), data: Some(data), now: Some(now), tool: Some(HEARD_TOOL.into()), ..ScheduledEventInput::new(heard_key(&log_id), HEARD_EVENT, now + HEARD_AGAIN_MS) },
        )
        .await?;
    }
    let (reply, failure) = match ai.gateway.call(&ctx, &request, false).await {
        Ok(answer) => (Some(answer.reply), String::new()),
        Err(Error::Tool(error)) => (None, format!("{}: {}", error.code.as_str(), error.message)),
        Err(error) => (None, error.to_string()),
    };
    cancel_events(db_of(&ctx)?, &heard_key(&log_id)).await?;
    let parsed = reply.as_ref().filter(|r| r.kind() == "text").and_then(|r| r.text().filter(|t| !t.is_empty())).and_then(heard_lines);
    let Some(lines) = parsed else {
        let failed = db_of(&ctx)?;
        let said = reply.as_ref().map_or_else(|| "nothing".to_owned(), |r| r.text().map(str::to_owned).unwrap_or_else(|| r.kind().to_owned()));
        let why = if failure.is_empty() { format!("the model gave no lines ({})", js_slice(&said, 200)) } else { failure };
        append_entry(failed, &place, &log_id, Append { timeline: vec![json!({ "at": iso_ms(ctx.now()), "kind": "error", "error": js_slice(&format!("The recording was not written down: {why}"), 500) })], ..Append::default() }).await?;
        if let Some(row) = voice_call(failed, &place, Where::Id(&log_id), true).await? {
            save_call(&ctx, failed, &row, |_| {}).await?;
        }
        return Ok(if ctx.activity.recorded() { json!({ "written": false }) } else { kept(&ctx, json!({ "written": false })) });
    };
    let after = db_of(&ctx)?;
    let heard: Vec<Value> = lines.iter().take(1_000).map(|(who, text)| json!({ "from": if who == "agent" { "agent" } else { "contact" }, "text": js_slice(text, 2_000) })).collect();
    after.execute("UPDATE ai_agent_log SET heard = $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params![&place.sub_account_id, &place.account_id, &log_id, stringify(&Value::Array(heard))]).await?;
    if let Some(row) = voice_call(after, &place, Where::Id(&log_id), true).await? {
        save_call(&ctx, after, &row, |_| {}).await?;
    }
    Ok(if ctx.activity.recorded() { json!({ "written": true }) } else { kept(&ctx, json!({ "written": true })) })
}

fn live_ai_agents_calls_transcribe_estimate(_input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let guide = estimate_at(price, &[("ai", 1.0)], CostEstimate { amount_micros: 20_000, currency: "USD".into(), description: "Writing down a call's recording".into() });
    estimate_at(price, &[(crate::gateway::FLASH_ITEM, 1.0)], guide)
}

fn session() -> Schema {
    z::object([
        ("direction", z::enumeration(&["inbound", "outbound"])),
        ("instructions", z::string()),
        ("voiceInstructions", z::string().optional()),
        ("opening", z::string()),
        ("voice", z::string()),
        ("language", z::string()),
        ("languages", z::array(z::string()).optional()),
        ("tools", z::array(z::object([("name", z::string()), ("description", z::string()), ("parameters", z::record(z::string(), z::unknown()))]))),
        ("voicemail", z::string().nullable()),
        ("toolSeconds", z::number()),
        ("history", z::array(z::object([("role", z::enumeration(&["user", "assistant"])), ("text", z::string())])).default(json!([]))),
        ("engine", voice_model()),
        ("hearing", z::enumeration(&PIPELINE_HEARING).optional()),
        ("brain", voice_model().optional()),
        ("liveModel", z::object([("id", z::string()), ("vertex", z::boolean())]).optional()),
        ("thinking", z::enumeration(&LEVELS).optional()),
        ("talker", voice_model().optional()),
        ("talkerVoice", talker_voice().optional()),
        ("test", z::boolean().optional()),
        ("elevenVoice", z::string().optional()),
        ("silence", z::object([("seconds", z::number()), ("prompt", z::string()), ("goodbye", z::string())]).optional()),
        ("ownLines", z::object([("language", z::string()), ("lines", z::array(z::string()))]).optional()),
        ("interruptions", z::enumeration(&["allow", "finish-sentence"]).optional()),
        ("maxSeconds", z::number().optional()),
        ("roomFirst", z::boolean().optional()),
        ("ringSeconds", z::number().optional()),
        ("greets", z::object([("notice", z::string())]).optional()),
    ])
}

fn live_ai_agents_voices_list_input() -> Schema {
    voice_tried().extend([("id", z::uuid().optional()), ("language", z::string().regex(r#"^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$"#, None).optional())])
}

fn voice_option(set: Schema, more: Vec<(&'static str, Schema)>) -> Schema {
    let mut fields = vec![
        ("id", z::string()),
        ("name", z::string()),
        ("description", z::string().nullable()),
        ("available", z::boolean()),
        ("reason", z::string().nullable()),
        ("set", set),
        ("recommended", z::boolean().optional()),
        ("fallsBack", z::boolean().optional()),
        ("oneLanguage", z::boolean().optional()),
        ("longestMinutes", z::number().optional()),
        ("languages", z::array(z::string()).optional()),
        ("sample", z::boolean().optional()),
        ("price", z::object([("amountMicros", z::number()), ("currency", z::string())]).nullable().optional()),
    ];
    fields.extend(more);
    z::object(fields)
}

fn voice_pickers(option: Schema) -> Schema {
    z::array(z::object([("id", z::string()), ("name", z::string()), ("options", z::array(option)), ("note", z::string().nullable())]))
}

fn live_ai_agents_voices_list_output() -> Schema {
    let set = z::object([
        ("engine", voice_model().optional()),
        ("hearing", z::enumeration(&PIPELINE_HEARING).optional()),
        ("brain", voice_model().optional()),
        ("thinking", z::enumeration(&LEVELS).optional()),
        ("voiceId", z::string().optional()),
        ("elevenVoiceId", z::string().optional()),
        ("talker", voice_model().optional()),
        ("talkerVoiceId", z::string().optional()),
    ]);
    let deepest = voice_pickers(voice_option(set.clone(), Vec::new()));
    let inner = voice_pickers(voice_option(set.clone(), vec![("pickers", deepest.optional())]));
    let pickers = voice_pickers(voice_option(set.clone(), vec![("pickers", inner.optional())]));
    let mode = voice_option(set, vec![("pickers", pickers), ("tag", z::string().nullable()), ("engines", z::array(voice_model()))]);
    z::object([
        ("voices", z::array(z::object([("id", z::string()), ("name", z::string()), ("languages", z::array(z::string()))]))),
        ("engines", z::array(voice_model())),
        ("defaultEngine", voice_model()),
        ("unavailable", z::array(z::object([("engine", voice_model()), ("reason", z::string())]))),
        ("ownVoice", z::array(voice_model())),
        ("hearing", z::array(z::enumeration(&PIPELINE_HEARING))),
        ("brains", z::array(voice_model())),
        ("names", z::record(z::string(), z::string())),
        (
            "catalogue",
            z::object([
                ("modes", z::array(mode)),
                ("defaults", z::object([("engine", voice_model()), ("hearing", z::enumeration(&PIPELINE_HEARING)), ("brain", voice_model()), ("elevenVoiceId", z::string().nullable())])),
            ]),
        ),
    ])
}

fn live_ai_agents_voices_list_tool() -> Tool {
    Tool {
        name: "live-ai-agents.voices.list",
        title: "List the voices for AI calls",
        description: "The voices an AI agent can speak with on calls, each with the languages it speaks; with `language`, only those that speak it. Also what its calls can run on: the models the providers list now, how long each can think, and what a minute costs with each choice while the rest stays as it is; with `id`, an AI agent's, the rest is what it has saved, which is among them even when it is no longer offered, with engine, hearing, brain, thinking and talker as you give them instead; one marked oneLanguage speaks a single language on a call, and not Georgian; one with longestMinutes ends a call after that many minutes, whatever the AI agent's own limit.",
        input: live_ai_agents_voices_list_input(),
        output: live_ai_agents_voices_list_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({}), json!({ "language": "es" })],
        handler: handler(live_ai_agents_voices_list),
        ..Tool::default()
    }
}

fn live_ai_agents_voices_sample_input() -> Schema {
    z::object([("voiceId", z::string().regex(r#"^[A-Za-z]{2,30}$"#, None)), ("language", z::string().regex(r#"^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$"#, None).optional()), ("engine", voice_model().optional())])
}

fn live_ai_agents_voices_sample_output() -> Schema {
    z::object([("contentType", z::literal(json!("audio/wav"))), ("base64", z::string())])
}

fn live_ai_agents_voices_sample_tool() -> Tool {
    Tool {
        name: "live-ai-agents.voices.sample",
        title: "Hear a voice for AI calls",
        description: "A few seconds of one of the voices an AI agent can speak with on calls, in the language given and as the engine given speaks (a live model when left out), as a WAV in base64, to play before picking it.",
        input: live_ai_agents_voices_sample_input(),
        output: live_ai_agents_voices_sample_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "voiceId": "Kore" })],
        handler: handler(live_ai_agents_voices_sample),
        ..Tool::default()
    }
}

pub fn voice_tried() -> Schema {
    z::object([
        ("engine", voice_model().optional()),
        ("hearing", z::enumeration(&PIPELINE_HEARING).optional()),
        ("brain", voice_model().optional()),
        ("thinking", z::enumeration(&LEVELS).optional()),
        ("voiceId", z::string().max(200).optional()),
        ("elevenVoiceId", eleven_voice().optional()),
        ("talker", voice_model().optional()),
        ("talkerVoiceId", talker_voice().optional()),
    ])
}

fn talker_voice() -> Schema {
    z::string().regex(r#"^[A-Za-z0-9_-]{1,64}$"#, None)
}

fn eleven_voice() -> Schema {
    z::string().regex(r#"^[A-Za-z0-9]{8,64}$"#, None)
}

fn live_ai_agents_voice_set_input() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("on", z::boolean().optional()),
        ("voiceId", z::string().max(200).optional()),
        ("languages", z::array(z::string().regex(r#"^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$"#, None)).max(10).optional()),
        ("otherLanguages", z::array(z::string().regex(r#"^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$"#, None)).max(4).optional()),
        ("interruptions", z::enumeration(&["allow", "finish-sentence"]).optional()),
        ("silence", z::object([("seconds", z::int().gte(1).lte(600)), ("prompt", z::string().trim().min(1).max(500))]).nullable().optional()),
        ("silenceOff", z::boolean().optional()),
        ("recording", z::boolean().optional()),
        ("transcripts", z::boolean().optional()),
        ("aiNotice", z::string().trim().min(1).max(500).nullable().optional()),
        ("recordingNotice", z::string().trim().min(1).max(300).nullable().optional()),
        ("maxMinutes", z::int().gte(1).lte(120).nullable().optional()),
        ("voicemail", z::string().max(1000).nullable().optional()),
        ("callsAnyTime", z::boolean().optional()),
        ("engine", voice_model().nullable().optional()),
        ("hearing", z::enumeration(&PIPELINE_HEARING).nullable().optional()),
        ("brain", voice_model().nullable().optional()),
        ("thinking", z::enumeration(&LEVELS).nullable().optional()),
        ("elevenVoiceId", eleven_voice().nullable().optional()),
        ("talker", voice_model().nullable().optional()),
        ("talkerVoiceId", talker_voice().nullable().optional()),
        ("testDirection", z::enumeration(&["inbound", "outbound"]).optional()),
        ("callOpening", z::string().max(500).nullable().optional()),
        ("devWorker", z::boolean().optional()),
        ("roomFirst", z::boolean().optional()),
    ])
}

fn live_ai_agents_voice_set_output() -> Schema {
    crate::schemas::live_ai_agents_create_output_shape()
        .extend([("alsoChanged", z::array(z::object([("part", z::enumeration(&["mode", "model", "voice"])), ("from", z::string().nullable()), ("to", z::string())])).optional())])
}

fn live_ai_agents_voice_set_tool() -> Tool {
    Tool {
        name: "live-ai-agents.voice.set",
        title: "Set an AI agent's voice",
        description: "Changes how an AI agent sounds and behaves on calls, in its draft: voice on or off, the voice, the language it answers in (the first of languages) and the others it also speaks (otherLanguages, switching to the caller's; its calls then run on a realtime model, as in Georgian: when a language moved them to another mode, model or voice, alsoChanged says from what to what, so tell the user), interruptions, what it says after a silence (silence: asked once, then it ends the call; null: \"Are you still there?\" after 12 seconds; silenceOff true: it says nothing and the call goes on), recording and transcripts, the AI notice every call starts with, why it calls on calls it places (callOpening; calls that ring in open with its greeting), the longest a call may last in minutes (maxMinutes; null: no limit, as a new agent has it; a voice with longestMinutes in live-ai-agents.voices.list ends the call by then), the message it leaves when a call it places reaches voicemail (none: it hangs up), whether it may call people at any hour (callsAnyTime; off, it calls them only between 8 am and 9 pm where they are), what its calls run on (engine: a realtime model, gemini-planner, or the Standard pipeline's voice model, with elevenVoiceId for an ElevenLabs one), what hears and thinks on Standard (hearing, brain; brain also decides on gemini-planner) and how long it thinks (thinking; null for the usual), each as live-ai-agents.voices.list offers them with their price, and whether a call it places connects the agent before the person's phone rings (roomFirst, on by default: the agent hears the person from their first word, and they hear no ringing after they pick up; false dials the person first). The AI notice (aiNotice) and the recording notice (recordingNotice, said right after it) are the business's to set, and both are off until set. Whether callers must be told that an AI is speaking, or that the call is recorded or transcribed, depends on where the business and its callers are, and is the business's responsibility. A voice must speak every language picked; the error lists those that do. Publish the agent for calls to use it.",
        input: live_ai_agents_voice_set_input(),
        output: live_ai_agents_voice_set_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agents"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![
            json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "on": true }),
            json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "voiceId": "en-US-Chirp3-HD-Kore", "silence": { "seconds": 8, "prompt": "Are you still there?" } }),
        ],
        handler: handler(live_ai_agents_voice_set),
        ..Tool::default()
    }
}

fn live_ai_agents_calls_answer_input() -> Schema {
    z::object([
        ("callId", z::uuid()),
        ("direction", z::enumeration(&["inbound", "outbound"])),
        ("recordingStopped", z::literal(json!(true)).optional()),
        ("channel", z::enumeration(&["call", "whatsapp"]).default(json!("call"))),
        ("channelAccountId", z::uuid().nullable()),
        ("agentId", z::uuid().optional()),
        ("from", z::string().max(100)),
        ("to", z::string().max(100)),
        ("contactId", z::uuid().nullable()),
        ("room", z::string().max(200).optional()),
    ])
}

fn live_ai_agents_calls_answer_output() -> Schema {
    z::object([
        ("answer", z::enumeration(&["ai", "none", "wallet-empty"])),
        ("short", z::string().optional().describe("Whose Wallet could not pay, when none could.")),
        ("sip", z::string().nullable()),
        ("agentId", z::uuid().nullable()),
        ("agentName", z::string().nullable().optional()),
        ("recording", z::boolean()),
        ("transcripts", z::boolean()),
        ("notice", z::boolean().optional()),
        ("noticeWords", z::object([("text", z::string()), ("language", z::string())]).nullable().optional()),
    ])
}

fn live_ai_agents_calls_answer_tool() -> Tool {
    Tool {
        name: "live-ai-agents.calls.answer",
        title: "Answer a call with a Live AI agent",
        description: "For the carrier's report on a call (calls.status.report) only: whether the Live AI agent (`agentId`) its number sends the call to takes it, or a call an agent placed that was just answered. It holds the call's first minutes in the Wallet, opens a voice room and answers where the carrier bridges the call; with an empty Wallet no AI answers, and the call goes on as one nobody answered. An agent that is off, or set to stay quiet outside its hours, takes no call, and the number tries whoever comes next. A SIP carrier's call (`room`) is taken in the room its caller already waits in, unrecorded.",
        input: live_ai_agents_calls_answer_input(),
        output: live_ai_agents_calls_answer_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_voice_calls", "ai_agent_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A call that was answered cannot be taken back."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::Provider],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![
            json!({ "callId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "direction": "inbound", "channelAccountId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "agentId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "from": "+12025550143", "to": "+12025550100", "contactId": null }),
        ],
        handler: handler(live_ai_agents_calls_answer),
        ..Tool::default()
    }
}

fn live_ai_agents_calls_machine_input() -> Schema {
    z::object([("callId", z::uuid())])
}

fn live_ai_agents_calls_machine_output() -> Schema {
    z::object([("told", z::boolean())])
}

fn live_ai_agents_calls_machine_tool() -> Tool {
    Tool {
        name: "live-ai-agents.calls.machine",
        title: "Tell a Live AI agent's call it reached a machine",
        description: "For the carrier's report on a call (calls.status.report) only: a call a Live AI agent placed reached an answering machine whose greeting has ended. The agent stops, says its voicemail message if it has one, and the call ends.",
        input: live_ai_agents_calls_machine_input(),
        output: live_ai_agents_calls_machine_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_voice_calls"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What the agent was told cannot be taken back."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::Provider],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "callId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(live_ai_agents_calls_machine),
        ..Tool::default()
    }
}

fn live_ai_agents_calls_unanswered_input() -> Schema {
    z::object([("callId", z::uuid()), ("reason", z::string().max(500))])
}

fn live_ai_agents_calls_unanswered_output() -> Schema {
    z::object([("ended", z::boolean())])
}

fn live_ai_agents_calls_unanswered_tool() -> Tool {
    Tool {
        name: "live-ai-agents.calls.unanswered",
        title: "End a Live AI agent's call nobody answered",
        description: "For the carrier's report on a call (calls.status.report) only: a call a Live AI agent placed with its voice room connected first ended before the person answered (no answer, busy, declined, failed, or the room never took the call). The call ends at once with that reason in its log, its room closes and its hold for AI minutes goes back, nothing charged.",
        input: live_ai_agents_calls_unanswered_input(),
        output: live_ai_agents_calls_unanswered_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_voice_calls", "ai_agent_log", "ai_calls"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A call that ended cannot be taken back."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::Provider],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "callId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "reason": "Nobody answered." })],
        handler: handler(live_ai_agents_calls_unanswered),
        ..Tool::default()
    }
}

fn live_ai_agents_calls_dial_ready_input() -> Schema {
    z::object([("callId", z::uuid()), ("contactId", z::uuid())])
}

fn live_ai_agents_calls_dial_ready_output() -> Schema {
    z::object([("ready", z::boolean())])
}

fn live_ai_agents_calls_dial_ready_tool() -> Tool {
    Tool {
        name: "live-ai-agents.calls.dial-ready",
        title: "Check the waiting agent before the phone rings",
        description: "Use this to confirm the original outbound agent session is still waiting for its linked Contact before the native phone worker dials.",
        input: live_ai_agents_calls_dial_ready_input(),
        output: live_ai_agents_calls_dial_ready_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "callId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "contactId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        nested_in: Some(vec!["calls.native-dial.place"]),
        handler: handler(live_ai_agents_calls_dial_ready),
        ..Tool::default()
    }
}

fn live_ai_agents_calls_native_dial_ended_input() -> Schema {
    event_job_input()
}

fn live_ai_agents_calls_native_dial_ended_output() -> Schema {
    z::object([("ended", z::boolean())])
}

fn live_ai_agents_calls_native_dial_ended_tool() -> Tool {
    Tool {
        name: "live-ai-agents.calls.native-dial-ended",
        title: "Close an unanswered phone-first agent session",
        description: "Use this to close the linked waiting agent room and release its unused minutes when an unanswered phone-first call ends.",
        input: live_ai_agents_calls_native_dial_ended_input(),
        output: live_ai_agents_calls_native_dial_ended_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_voice_calls", "ai_agent_log", "ai_calls"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "phone.call.native-dial-ended", "recordKind": "call", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        on_events: vec!["phone.call.native-dial-ended"],
        when_paused: Some(WhenPaused::Hold),
        handler: handler(live_ai_agents_calls_native_dial_ended),
        ..Tool::default()
    }
}

fn live_ai_agents_rooms_tell_input() -> Schema {
    event_job_input()
}

fn live_ai_agents_rooms_tell_output() -> Schema {
    z::object([("told", z::boolean())])
}

fn live_ai_agents_rooms_tell_tool() -> Tool {
    Tool {
        name: "live-ai-agents.rooms.tell",
        title: "Tell an AI call's room what became of the call",
        description: "For the platform's event relay only: once the carrier's report that the person answered a Live AI agent's call placed room first has committed, its room hears that they answered and its recording starts; once such a call ended unanswered, its room hears so and closes.",
        input: live_ai_agents_rooms_tell_input(),
        output: live_ai_agents_rooms_tell_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_voice_calls", "ai_agent_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "live-ai-agents.call.answered", "recordKind": "ai-voice-call", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }),
        ],
        on_events: vec!["live-ai-agents.call.answered", "live-ai-agents.call.unanswered", "phone.call.recording-stopped", "live-ai-agents.room.stop-recording"],
        when_paused: Some(WhenPaused::Hold),
        handler: handler(live_ai_agents_rooms_tell),
        ..Tool::default()
    }
}

fn live_ai_agents_rooms_receive_input() -> Schema {
    z::object([("provider", z::string().min(1)), ("connection", z::string().min(1)), ("payload", z::string().min(2)), ("signature", z::string().min(1))])
}

fn live_ai_agents_rooms_receive_output() -> Schema {
    z::object([
        ("eventId", z::string()),
        ("applied", z::boolean()),
        ("session", session().nullable().optional()),
        ("result", z::unknown().optional()),
        ("stop", z::string().optional()),
        ("held", z::boolean().optional()),
        ("ringing", z::boolean().optional()),
    ])
}

fn live_ai_agents_rooms_receive_tool() -> Tool {
    Tool {
        name: "live-ai-agents.rooms.receive",
        title: "Take the voice rooms' signed events",
        description: "The voice rooms' signed events for AI calls: the voice worker setting the call up, what was said, the tools the agent used, someone leaving and the room ending. Each is verified with the Sub-account's connection for the rooms, then run as the agent's turn on that call. A worker waiting for the person to answer a call placed room first asks whether they have (`answer-check`), answered from the call as it stands.",
        input: live_ai_agents_rooms_receive_input(),
        output: live_ai_agents_rooms_receive_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_voice_calls"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What was said on a call cannot be taken back."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::Provider],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![
            json!({ "provider": "livekit", "connection": "p_example", "payload": "{\"id\":\"EV1\",\"type\":\"room\",\"data\":{\"event\":\"room-finished\",\"room\":\"r\"}}", "signature": "00" }),
        ],
        includes: vec!["calls.held"],
        ingress: Some(live_ai_agents_rooms_receive_ingress()),
        handler: handler(live_ai_agents_rooms_receive),
        ..Tool::default()
    }
}

fn live_ai_agents_voice_turn_input() -> Schema {
    z::object([
        ("id", z::uuid()),
        (
            "event",
            z::discriminated_union(
                "kind",
                vec![
                    z::object([("kind", z::literal(json!("left"))), ("at", z::number().optional())]),
                    z::object([("kind", z::literal(json!("finished"))), ("at", z::number().optional())]),
                    z::object([("kind", z::literal(json!("setup"))), ("resume", z::boolean().default(json!(false))), ("failed", z::boolean().default(json!(false))), ("goOn", z::boolean().default(json!(false)))]),
                    z::object([("kind", z::literal(json!("brain"))), ("brain", voice_model()), ("thinking", z::enumeration(&LEVELS))]),
                    z::object([("kind", z::literal(json!("live")))]),
                    z::object([("kind", z::literal(json!("minutes")))]),
                    z::object([("kind", z::literal(json!("said"))), ("from", z::enumeration(&["contact", "agent"])), ("text", z::string().max(10000)), ("at", z::number().optional())]),
                    z::object([("kind", z::literal(json!("tool"))), ("name", z::string().max(200)), ("input", z::record(z::string(), z::unknown()))]),
                    z::object([("kind", z::literal(json!("voicemail"))), ("category", z::string().max(40)), ("left", z::boolean()), ("seconds", z::number().gte(0).lte(7200))]),
                    z::object([("kind", z::literal(json!("timeline"))), ("line", crate::schemas::timeline_item())]),
                ],
            ),
        ),
    ])
}

fn live_ai_agents_voice_turn_output() -> Schema {
    z::object([
        ("ended", z::boolean()),
        ("close", z::boolean()),
        ("session", session().nullable().optional()),
        ("result", z::unknown().optional()),
        ("stop", z::string().optional()),
    ])
}

fn live_ai_agents_voice_turn_tool() -> Tool {
    Tool {
        name: "live-ai-agents.voice.turn",
        title: "Take a Live AI agent's turn on a call",
        description: "Run by the voice rooms' events only, as the Live AI agent on the call: it gives the voice worker the call's instructions, opening and tools, keeps what was said, runs the tools the agent uses, stops recording and transcription when asked, moves the call to another voice when its own fails, charges the call's started minutes as what ran them in blocks while it goes on, holding the next, and ends the call.",
        input: live_ai_agents_voice_turn_input(),
        output: live_ai_agents_voice_turn_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_voice_calls", "ai_agent_log", "ai_agent_work"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What was said on a call cannot be taken back."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "event": { "kind": "said", "from": "contact", "text": "Do you clean carpets?" } })],
        includes: vec![
            "calls.agent.join",
            "calls.agent.transfer",
            "calls.held",
            "calls.transcript.add",
            "calls.recording.stop",
            "consent.withdraw",
            "calls.list",
            "contacts.get",
            "custom-objects.get",
            "records.links.list",
            "custom-objects.records.get",
            "opportunities.list",
            "pipelines.list",
            "custom-values.list",
            "calendars.get",
            "memberships.visits.list",
            "payments.settings.get",
            "workflows.get",
            "channel-accounts.list",
            "contacts.holders.find",
            "contacts.update",
            "contacts.upsert",
            "calls.contact.set",
            "live-ai-agents.handoff", "phone-numbers.list"],
        handler: handler(live_ai_agents_voice_turn),
        ..Tool::default()
    }
}

fn live_ai_agents_outbound_start_input() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("contactIds", z::array(z::uuid()).min(1).max(1000)),
        ("channel", z::enumeration(&["sms", "email", "whatsapp", "call"])),
        ("channelAccountId", z::uuid().optional()),
        ("purpose", z::string().max(100).optional()),
        ("pretendInbound", z::boolean().optional()),
    ])
}

fn live_ai_agents_outbound_start_output() -> Schema {
    z::object([
        ("started", z::array(z::object([("contactId", z::uuid()), ("conversationId", z::uuid().nullable()), ("callId", z::uuid().nullable())]))),
        ("skipped", z::array(z::object([("contactId", z::uuid()), ("reason", z::string()), ("code", z::string())]))),
        ("warnings", z::array(z::object([("contactId", z::uuid()), ("warning", z::string())])).optional()),
    ])
}

fn live_ai_agents_outbound_start_tool() -> Tool {
    Tool {
        name: "live-ai-agents.outbound.start",
        title: "Start conversations or calls with Contacts",
        description: "Enrols Contacts with an AI agent, which reaches out first: by message it writes to each from the Channel account picked (or its first of that Channel), and their replies continue with it; by phone it calls each one and, once they answer, opens with the agent's AI notice and recording notice if the business has set them (live-ai-agents.voice.set). Telling the people called that an AI is calling, and that the call is recorded, is the business's responsibility under the laws where it and they are. The agent never picks whom to contact. Every first message and call passes the consent check for its Channel and Purpose; Contacts it could not reach are listed with why, and nothing is started for them. For an internal agent, enrolling more than one Contact is a bulk send a person approves.",
        input: live_ai_agents_outbound_start_input(),
        output: live_ai_agents_outbound_start_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_voice_calls", "ai_agent_log", "ai_agent_work"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A call or message that went out cannot be taken back."),
        spends: Some(Spends { estimate: Arc::new(live_ai_agents_outbound_start_estimate), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "conversations", action: RoleAction::Send },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App],
        sensitive: Some(Sensitivity { kind: SensitiveKind::BulkSend, applies_to: Some(Arc::new(live_ai_agents_outbound_start_applies_to)), agents_only: true, agents_at_run_time: false }),
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "contactIds": ["0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"], "channel": "call", "purpose": "marketing" })],
        includes: vec!["calls.start", "channel-accounts.list", "contacts.get", "consent.check"],
        handler: handler(live_ai_agents_outbound_start),
        ..Tool::default()
    }
}

fn live_ai_agents_calls_end_input() -> Schema {
    engine::due_event()
}

fn live_ai_agents_calls_end_output() -> Schema {
    z::object([("ended", z::boolean())])
}

fn live_ai_agents_calls_end_tool() -> Tool {
    Tool {
        name: "live-ai-agents.calls.end",
        title: "End an AI call past its longest length",
        description: "For the platform's timers only: a call in a voice room still going past its longest length (the room never reported its end) ends, its started minutes charged up to that length and its room closed, as a call that ends by itself is; a call no agent joined within 20 seconds ends at once, nothing charged and its hold released, its log saying no agent was free to take it; and a call whose voice agent stopped reporting, with no agent left in its room, ends charged up to the last moment the agent was known alive, its log saying it stopped responding.",
        input: live_ai_agents_calls_end_input(),
        output: live_ai_agents_calls_end_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_voice_calls", "ai_agent_log", "ai_calls"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A call that ended cannot be taken back."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "live-ai-agents.call.overdue", "recordKind": "ai-voice-call", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "data": { "callId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "maxMinutes": 30 }, "activityId": null, "occurredAt": "2026-11-09T09:00:00.000Z" }),
        ],
        handler: handler(live_ai_agents_calls_end),
        ..Tool::default()
    }
}

fn live_ai_agents_calls_recorded_input() -> Schema {
    z::object([("callId", z::uuid()), ("fileId", z::uuid()), ("seconds", z::int().gte(0))])
}

fn live_ai_agents_calls_recorded_output() -> Schema {
    z::object([("kept", z::boolean())])
}

fn live_ai_agents_calls_recorded_tool() -> Tool {
    Tool {
        name: "live-ai-agents.calls.recorded",
        title: "Keep an AI call's recording",
        description: "For the phone module only, as the carrier's recording of an AI agent's call arrives: the call's log entry gets the recording (the phone call's own file, both sides apart), and what it says is written down after the call, beside what the live model heard.",
        input: live_ai_agents_calls_recorded_input(),
        output: live_ai_agents_calls_recorded_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_log", "ai_voice_calls"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A recording kept on the call stays with it."),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::Provider],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "callId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "fileId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "seconds": 90 })],
        handler: handler(live_ai_agents_calls_recorded),
        ..Tool::default()
    }
}

fn live_ai_agents_calls_transcribe_input() -> Schema {
    engine::due_event()
}

fn live_ai_agents_calls_transcribe_output() -> Schema {
    z::object([("written", z::boolean())])
}

fn live_ai_agents_calls_transcribe_tool() -> Tool {
    Tool {
        name: "live-ai-agents.calls.transcribe",
        title: "Write down what an AI call's recording says",
        description: "For the platform's timers only: once an AI call's recording is kept, a model stronger than the live one listens to it and writes down who said what, on the call's log entry (heard) beside what the live model heard, so the two can be compared. Charged as any AI use.",
        input: live_ai_agents_calls_transcribe_input(),
        output: live_ai_agents_calls_transcribe_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_log", "ai_voice_calls"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What a recording says stays with the call."),
        spends: Some(Spends { estimate: Arc::new(live_ai_agents_calls_transcribe_estimate), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "live-ai-agents.call.recorded", "recordKind": "ai-voice-call", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "data": { "logId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "callId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }, "activityId": null, "occurredAt": "2026-11-12T21:00:00.000Z" }),
        ],
        handler: handler(live_ai_agents_calls_transcribe),
        ..Tool::default()
    }
}

pub fn voice_tools() -> Vec<Tool> {
    vec![
        live_ai_agents_voices_list_tool(),
        live_ai_agents_voices_sample_tool(),
        live_ai_agents_voice_set_tool(),
        live_ai_agents_calls_answer_tool(),
        live_ai_agents_calls_machine_tool(),
        live_ai_agents_calls_unanswered_tool(),
        live_ai_agents_calls_dial_ready_tool(),
        live_ai_agents_calls_native_dial_ended_tool(),
        live_ai_agents_rooms_tell_tool(),
        live_ai_agents_rooms_receive_tool(),
        live_ai_agents_voice_turn_tool(),
        live_ai_agents_outbound_start_tool(),
        live_ai_agents_calls_end_tool(),
        live_ai_agents_calls_recorded_tool(),
        live_ai_agents_calls_transcribe_tool(),
    ]
}
