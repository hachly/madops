// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::js::js_keys;
use madops_base::json::{js_cmp, stringify};
use madops_base::shared::network::{is_ip_address, is_public_address};
use madops_base::shared::wall_clock::{add_days, date_of, instant_at, weekday_of};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::shapes::js_trim;

pub fn agent_reach(tools: &[String], has_knowledge: bool) -> Vec<String> {
    let mut reach: Vec<String> = Vec::new();
    let add = |reach: &mut Vec<String>, name: &str| {
        if !reach.iter().any(|r| r == name) {
            reach.push(name.to_owned());
        }
    };
    for tool in tools {
        add(&mut reach, tool);
    }
    let has = |reach: &Vec<String>, name: &str| reach.iter().any(|r| r == name);
    add(&mut reach, "live-ai-agents.handoff");
    if has_knowledge {
        add(&mut reach, "knowledge-bases.search");
    }
    if has(&reach, "calendars.bookings.create") || has(&reach, "calendars.bookings.reschedule") {
        add(&mut reach, "calendars.slots.list");
    }
    if tools.iter().any(|t| t == "calendars.bookings.reschedule" || t == "calendars.bookings.cancel") {
        add(&mut reach, "calendars.bookings.list");
    }
    if has(&reach, "calendars.bookings.create") {
        add(&mut reach, "calendars.bookings.details-link");
    }
    if has(&reach, "calendars.bookings.create") {
        add(&mut reach, "calendars.bookings.reschedule");
    }
    reach
}

pub const LIVE_AGENT_TOOLS: [&str; 15] = [
    "conversations.send",
    "knowledge-bases.search",
    "calendars.slots.list",
    "calendars.bookings.create",
    "calendars.bookings.list",
    "calendars.bookings.cancel",
    "calendars.bookings.reschedule",
    "live-ai-agents.handoff",
    "live-ai-agents.verify.send-code",
    "live-ai-agents.verify.check-code",
    "payments.payment-link.send",
    "contacts.update",
    "records.tags.add",
    "records.tags.remove",
    "workflows.enrol",
];

pub const PRIVATE_READS: [&str; 1] = ["calendars.bookings.list"];

pub const STANDARD_FIELDS: [&str; 11] = ["firstName", "lastName", "email", "phone", "city", "companyName", "dateOfBirth", "address", "timeZone", "type", "source"];

pub const VOICE_ENGINES: [&str; 13] = [
    "gemini-3.8-live",
    "gemini-3.8-live-extended-thinking",
    "gemini-3.1-flash-live",
    "gemini-2.5-flash-native-audio",
    "gemini-planner",
    "phonic",
    "pipeline",
    "pipeline-fish",
    "pipeline-gemini-tts",
    "gpt-live",
    "fish-live",
    "pipeline-elevenlabs-v4-turbo",
    "pipeline-elevenlabs-v4",
];
pub const PIPELINE_HEARING: [&str; 3] = ["gemini-transcribe", "chirp-3", "deepgram-flux"];
pub const PIPELINE_BRAINS: [&str; 4] = ["gemini-3.8-flash", "gemini-4-hydrogen", "gemini-3.5-flash-lite", "gemini-3.6-flash"];
pub const DEFAULT_VOICE_ENGINE: &str = "pipeline";
pub const DEFAULT_PIPELINE_HEARING: &str = "chirp-3";
pub const DEFAULT_PIPELINE_BRAIN: &str = "gemini-3.8-flash";
pub const NEW_AGENTS_START_ON_RECOMMENDED_PARTS: bool = true;
pub const RECOMMENDED_ENGINE: &str = "pipeline-elevenlabs-v4-turbo";
pub const RECOMMENDED_HEARING: &str = "deepgram-flux";
pub const RECOMMENDED_BRAIN: &str = "gemini-3.6-flash";

pub fn definition_schema() -> Schema {
    z::object([
        ("greeting", z::string().nullable()),
        ("instructions", crate::schemas::instructions_2()),
        ("model", z::string()),
        ("ownKeyId", z::uuid().nullable()),
        ("knowledgeBaseIds", z::array(z::uuid())),
        ("tools", z::array(z::string())),
        ("calendarIds", z::array(z::uuid())),
        ("workflowIds", z::array(z::uuid())),
        ("httpActions", crate::schemas::http_actions_2()),
        ("textActions", crate::schemas::text_actions_2()),
        ("settableFields", z::array(z::string())),
        ("settableTags", z::array(z::string())),
        ("visibleFields", z::array(z::string())),
        ("choices", z::array(z::object([("name", z::string().min(1).max(200)), ("options", z::array(z::string().min(1).max(200)).max(20))]))),
        ("handoff", crate::schemas::handoff_2()),
        ("workingHours", crate::schemas::working_hours().nullable()),
        ("outsideHours", z::enumeration(&["reply", "silent"])),
        ("mode", z::enumeration(&["auto", "suggest"])),
        ("followUps", crate::schemas::follow_ups_2().nullable()),
        ("voice", crate::schemas::voice().nullable()),
        ("knowledgeOnly", z::boolean().optional()),
    ])
}

pub fn answers_only_from_knowledge(def: &Value) -> bool {
    match def.get("knowledgeOnly").and_then(Value::as_bool) {
        Some(only) => only,
        None => def["knowledgeBaseIds"].as_array().is_some_and(|ids| !ids.is_empty()),
    }
}

pub fn record_field(key: &str) -> Option<(String, String)> {
    let units: Vec<u16> = key.encode_utf16().collect();
    let at = units.iter().position(|u| *u == u16::from(b'.'))?;
    if at == 0 || at == units.len() - 1 || units[at + 1..].contains(&u16::from(b'.')) {
        return None;
    }
    Some((String::from_utf16_lossy(&units[..at]), String::from_utf16_lossy(&units[at + 1..])))
}

pub fn is_record_field(key: &str) -> bool {
    record_field(key).is_some()
}

pub fn empty_definition(model: &str) -> Value {
    json!({
        "greeting": null,
        "instructions": { "prompt": null, "flow": null, "goals": [] },
        "model": model,
        "ownKeyId": null,
        "knowledgeBaseIds": [],
        "tools": [],
        "calendarIds": [],
        "workflowIds": [],
        "httpActions": [],
        "textActions": [],
        "settableFields": [],
        "settableTags": [],
        "visibleFields": [],
        "choices": [],
        "handoff": { "userId": null, "agentIds": [] },
        "workingHours": null,
        "outsideHours": "reply",
        "mode": "auto",
        "followUps": null,
        "voice": null,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub path: String,
    pub message: String,
}

impl Problem {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self { path: path.into(), message: message.into() }
    }
}

pub fn refuse(problems: &[Problem]) -> Error {
    let message = problems.first().map_or_else(|| "The definition is not valid.".to_owned(), |p| p.message.clone());
    ToolError::new(ErrorCode::InvalidInput, message).with_fields(problems.iter().map(|p| FieldProblem::new(p.path.clone(), p.message.clone())).collect()).into()
}

fn unique(list: &Value) -> Value {
    let mut out: Vec<Value> = Vec::new();
    for v in list.as_array().into_iter().flatten() {
        if !out.contains(v) {
            out.push(v.clone());
        }
    }
    Value::Array(out)
}

fn object(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

pub fn apply_change(base: &Value, change: &Value, problems: &mut Vec<Problem>) -> Value {
    let mut next = object(base);
    let given = |k: &str| change.get(k);
    if let Some(v) = given("greeting") {
        next.insert("greeting".into(), v.clone());
    }
    if let Some(i) = given("instructions") {
        let mut instructions = object(&next["instructions"]);
        if let Some(prompt) = i.get("prompt") {
            instructions.insert("prompt".into(), prompt.clone());
        }
        if let Some(flow) = i.get("flow") {
            let empty = !flow.is_null() && flow["steps"].as_array().is_some_and(Vec::is_empty);
            instructions.insert("flow".into(), if empty { Value::Null } else { flow.clone() });
        }
        if let Some(goals) = i.get("goals") {
            instructions.insert("goals".into(), goals.clone());
        }
        next.insert("instructions".into(), Value::Object(instructions));
    }
    for key in ["model", "ownKeyId"] {
        if let Some(v) = given(key) {
            next.insert(key.into(), v.clone());
        }
    }
    for key in ["knowledgeBaseIds", "tools", "calendarIds", "workflowIds"] {
        if let Some(v) = given(key) {
            next.insert(key.into(), unique(v));
        }
    }
    for key in ["httpActions", "textActions"] {
        if let Some(v) = given(key) {
            next.insert(key.into(), v.clone());
        }
    }
    if let Some(v) = given("settableFields") {
        next.insert("settableFields".into(), unique(v));
    }
    if let Some(v) = given("settableTags") {
        let trimmed: Vec<Value> = v.as_array().into_iter().flatten().filter_map(Value::as_str).map(js_trim).filter(|t| !t.is_empty()).map(|t| json!(t)).collect();
        next.insert("settableTags".into(), unique(&Value::Array(trimmed)));
    }
    if let Some(v) = given("visibleFields") {
        next.insert("visibleFields".into(), unique(v));
    }
    if let Some(v) = given("choices") {
        next.insert("choices".into(), v.clone());
    }
    if let Some(h) = given("handoff") {
        let mut handoff = object(&next["handoff"]);
        if let Some(user) = h.get("userId") {
            handoff.insert("userId".into(), user.clone());
        }
        if let Some(agents) = h.get("agentIds") {
            handoff.insert("agentIds".into(), unique(agents));
        }
        if let Some(ticket) = h.get("ticket") {
            handoff.insert("ticket".into(), ticket.clone());
        }
        next.insert("handoff".into(), Value::Object(handoff));
    }
    for key in ["workingHours", "outsideHours", "mode", "knowledgeOnly"] {
        if let Some(v) = given(key) {
            next.insert(key.into(), v.clone());
        }
    }
    if let Some(f) = given("followUps") {
        if f.is_null() {
            next.insert("followUps".into(), Value::Null);
        } else if f.get("max").is_none() {
            problems.push(Problem::new("followUps.max", "Follow-ups need a maximum count, so a silent customer is not written to forever."));
        } else {
            let purpose = f
                .get("purpose")
                .cloned()
                .or_else(|| next.get("followUps").and_then(|n| n.get("purpose")).cloned())
                .unwrap_or_else(|| json!("informational:follow-up"));
            next.insert("followUps".into(), json!({ "after": f["after"], "max": f["max"], "purpose": purpose }));
        }
    }
    Value::Object(next)
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().map(|s| s.as_str().unwrap_or_default().to_owned()).collect()
}

pub fn own_problems(def: &Value, approved_models: &[String]) -> Vec<Problem> {
    let mut problems = Vec::new();
    for (n, tool) in strings(&def["tools"]).iter().enumerate() {
        if !LIVE_AGENT_TOOLS.contains(&tool.as_str()) {
            problems.push(Problem::new(
                format!("tools.{n}"),
                format!("Live AI agents can never have {tool}"),
            ));
        }
    }
    let model = def["model"].as_str().unwrap_or_default();
    if !approved_models.iter().any(|m| m == model) {
        problems.push(Problem::new("model", format!("{model} is not on the approved list. Choose one of: {}.", approved_models.join(", "))));
    }
    let http: Vec<Value> = def["httpActions"].as_array().cloned().unwrap_or_default();
    for (n, action) in http.iter().enumerate() {
        if let Some(why) = http_address_problem(action["url"].as_str().unwrap_or_default()) {
            problems.push(Problem::new(format!("httpActions.{n}.url"), why));
        }
        let first = http.iter().position(|a| a["key"] == action["key"]);
        if http.iter().filter(|a| a["key"] == action["key"]).count() > 1 && first != Some(n) {
            problems.push(Problem::new(format!("httpActions.{n}.key"), format!("Two HTTP actions share the key {}.", action["key"].as_str().unwrap_or_default())));
        }
    }
    let texts: Vec<Value> = def["textActions"].as_array().cloned().unwrap_or_default();
    for (n, action) in texts.iter().enumerate() {
        let first = texts.iter().position(|a| a["key"] == action["key"]);
        if texts.iter().filter(|a| a["key"] == action["key"]).count() > 1 && first != Some(n) {
            problems.push(Problem::new(format!("textActions.{n}.key"), format!("Two text actions share the key {}.", action["key"].as_str().unwrap_or_default())));
        }
    }
    for (n, field) in strings(&def["settableFields"]).iter().enumerate() {
        if field == "email" || field == "phone" {
            continue;
        }
        if js_trim(field).is_empty() {
            problems.push(Problem::new(format!("settableFields.{n}"), "A field needs a key."));
        }
    }
    problems
}

pub fn http_address_problem(url: &str) -> Option<String> {
    let Some(parsed) = madops_base::front::start::whatwg_url(url) else {
        return Some(format!("{url} is not a web address; that address is not allowed."));
    };
    if parsed.protocol != "https:" {
        return Some(format!("{url} is not https; that address is not allowed. HTTP actions reach public https addresses only."));
    }
    let authority = parsed.href.strip_prefix("https://").unwrap_or_default();
    let authority = authority.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Some("An address with a user name or password in it is not allowed.".to_owned());
    }
    let bare = parsed.hostname.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(&parsed.hostname);
    let host = madops_base::shared::js::to_lower(bare);
    if is_ip_address(&host) && !is_public_address(&host, &[]) {
        return Some(format!("{host} is on a private network; that address is not allowed."));
    }
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".internal") || host.ends_with(".local") || !host.contains('.') {
        return Some(format!("{host} is not a public host; that address is not allowed."));
    }
    None
}

pub fn flow_problems(def: &Value) -> Vec<Problem> {
    let flow = &def["instructions"]["flow"];
    let steps = flow["steps"].as_array().cloned().unwrap_or_default();
    if flow.is_null() || steps.is_empty() {
        return Vec::new();
    }
    let ids: Vec<&str> = steps.iter().filter_map(|s| s["id"].as_str()).collect();
    let mut problems = Vec::new();
    let start = flow["start"].as_str().unwrap_or_default();
    if !ids.contains(&start) {
        problems.push(Problem::new("instructions.flow.start", format!("The flow starts at '{start}', a step that does not exist.")));
    }
    for (n, step) in steps.iter().enumerate() {
        let mut targets: Vec<String> = Vec::new();
        if let Some(next) = step.get("next").and_then(Value::as_str) {
            targets.push(next.to_owned());
        }
        for b in step["branches"].as_array().into_iter().flatten() {
            targets.push(b["next"].as_str().unwrap_or_default().to_owned());
        }
        for target in targets {
            if !ids.contains(&target.as_str()) {
                problems.push(Problem::new(
                    format!("instructions.flow.steps.{n}"),
                    format!("The step '{}' leads to '{target}', a step that does not exist.", step["id"].as_str().unwrap_or_default()),
                ));
            }
        }
    }
    problems
}

pub fn compare(before: &Map<String, Value>, after: &Map<String, Value>, prefix: &str) -> Vec<Value> {
    let mut keys: Vec<String> = Vec::new();
    for key in js_keys(before).into_iter().chain(js_keys(after)) {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    let mut out = Vec::new();
    for key in keys {
        let a = before.get(&key);
        let b = after.get(&key);
        let path = if prefix.is_empty() { key.clone() } else { format!("{prefix}.{key}") };
        match (a.and_then(Value::as_object), b.and_then(Value::as_object)) {
            (Some(a), Some(b)) => out.extend(compare(a, b, &path)),
            _ => {
                let (a, b) = (a.cloned().unwrap_or(Value::Null), b.cloned().unwrap_or(Value::Null));
                if stable(&a) != stable(&b) {
                    out.push(json!({ "path": path, "before": a, "after": b }));
                }
            }
        }
    }
    out
}

pub fn stable(value: &Value) -> String {
    match value {
        Value::Array(list) => format!("[{}]", list.iter().map(stable).collect::<Vec<_>>().join(",")),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| js_cmp(a, b));
            format!("{{{}}}", keys.iter().map(|k| format!("{}:{}", stringify(&json!(k)), stable(&map[*k]))).collect::<Vec<_>>().join(","))
        }
        other => stringify(other),
    }
}

const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

pub fn is_open(hours: Option<&Value>, at: i64) -> bool {
    let Some(hours) = hours.filter(|h| !h.is_null()) else { return true };
    let zone = hours["timeZone"].as_str().unwrap_or_default();
    let date = date_of(at, zone).to_string();
    let exception = hours["exceptions"].as_array().into_iter().flatten().find(|e| e["date"].as_str() == Some(date.as_str()));
    let windows: Vec<Value> = match exception {
        Some(e) => e["windows"].as_array().cloned().unwrap_or_default(),
        None => {
            let day = weekday_of(&date).and_then(|d| DAYS.get(d as usize).copied());
            hours["weekly"].as_array().into_iter().flatten().find(|d| day.is_some_and(|day| d["day"] == day)).and_then(|d| d["windows"].as_array().cloned()).unwrap_or_default()
        }
    };
    windows.iter().any(|w| {
        let opens = instant_at(&date, w["opens"].as_str().unwrap_or_default(), zone);
        let closes_at = w["closes"].as_str().unwrap_or_default();
        let closes = if closes_at == "24:00" { instant_at(&add_days(&date, 1).to_string(), "00:00", zone) } else { instant_at(&date, closes_at, zone) };
        at >= opens && at < closes
    })
}

pub fn silence_ms(s: &Value) -> i64 {
    let amount = s["amount"].as_f64().unwrap_or(0.0) as i64;
    amount
        * match s["unit"].as_str() {
            Some("minutes") => 60_000,
            Some("hours") => 3_600_000,
            _ => 86_400_000,
        }
}

pub fn read_definition(stored: &Value, model: &str) -> Value {
    let mut merged = object(&empty_definition(model));
    if let Some(stored) = stored.as_object() {
        for (k, v) in stored {
            merged.insert(k.clone(), v.clone());
        }
    }
    if merged.get("model").and_then(Value::as_str) == Some("gemini-3.8-flash") {
        merged.insert("model".into(), json!(model));
    }
    definition_schema().parse(&Value::Object(merged)).unwrap_or_else(|_| empty_definition(model))
}
