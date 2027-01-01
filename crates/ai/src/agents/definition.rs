// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::js::js_keys;
use madops_base::json::{js_cmp, stringify};
use madops_base::shared::open_hours::WeeklyHours;
use madops_base::z::{self, PathItem, Schema};
use serde_json::{Map, Value, json};

use crate::models::TEXT_LEVELS;
use crate::shapes::js_trim;

pub const KNOWLEDGE: &str = "knowledge";
pub const CODE_SEND: &str = "live-ai-agents.verify.send-code";
pub const CODE_CHECK: &str = "live-ai-agents.verify.check-code";
pub const STOP_WRITING: &str = "conversations.stop-writing";

pub fn stops_writing(call: &Value) -> bool {
    call["tool"] == STOP_WRITING && call["outcome"] != "refused" && stops_here(&call["input"])
}

pub fn stops_here(input: &Value) -> bool {
    input["stop"].as_array().is_none_or(|stop| stop.is_empty() || stop.contains(&json!("conversation")))
}

pub const FORM_ANSWERS: &str = "sites.submissions.of-contact";
pub const OPPORTUNITY_UPDATE: &str = "opportunities.customer.update";

pub const HAND_OFF: &str = "live-ai-agents.handoff";

pub fn hands_off(def: &Value) -> bool {
    def["handoff"]["on"].as_bool().unwrap_or_else(|| set_up(def))
}

fn set_up(def: &Value) -> bool {
    let set = &def["handoff"];
    let flow = &def["instructions"]["flow"];
    let steps = flow["steps"].as_array().filter(|_| flow["off"] != true);
    set["userId"].is_string() || !strings(&set["agentIds"]).is_empty() || set["ticket"].is_object() || steps.is_some_and(|steps| steps.iter().any(|step| step["kind"] == "handoff"))
}

pub const COMES_WITH: [(&str, Option<&str>); 13] = [
    (HAND_OFF, None),
    (STOP_WRITING, None),
    (FORM_ANSWERS, None),
    ("knowledge-bases.search", Some(KNOWLEDGE)),
    ("calendars.slots.list", Some("calendars.bookings.create")),
    ("calendars.slots.list", Some("calendars.bookings.reschedule")),
    ("calendars.bookings.list", Some("calendars.bookings.create")),
    ("calendars.bookings.list", Some("calendars.bookings.reschedule")),
    ("calendars.bookings.list", Some("calendars.bookings.cancel")),
    ("calendars.bookings.details-link", Some("calendars.bookings.create")),
    ("calendars.bookings.reschedule", Some("calendars.bookings.create")),
    ("calendars.waitlist.join", Some("calendars.bookings.create")),
    ("calendars.waitlist.leave", Some("calendars.bookings.create")),
];

pub fn agent_reach(tools: &[String], has_knowledge: bool) -> Vec<String> {
    let brought = |with: Option<&str>| with.is_none_or(|w| if w == KNOWLEDGE { has_knowledge } else { tools.iter().any(|t| t == w) });
    let mut reach: Vec<String> = Vec::new();
    for tool in tools.iter().map(String::as_str).chain(COMES_WITH.iter().filter(|(_, with)| brought(*with)).map(|(tool, _)| *tool)) {
        if !reach.iter().any(|r| r == tool) {
            reach.push(tool.to_owned());
        }
    }
    if ["calendars.bookings.create", "calendars.bookings.reschedule", "calendars.bookings.cancel", "contacts.update"].iter().any(|t| reach.iter().any(|r| r == t)) {
        reach.extend([CODE_SEND, CODE_CHECK].into_iter().filter(|t| !tools.iter().any(|r| r == t)).map(str::to_owned));
    }
    reach
}

pub fn reach_of(def: &Value, has_knowledge: bool) -> Vec<String> {
    let mut reach = agent_reach(&strings(&def["tools"]), has_knowledge);
    reach.retain(|tool| tool != HAND_OFF || hands_off(def));
    reach
}

pub const LIVE_AGENT_TOOLS: [&str; 16] = [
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
    OPPORTUNITY_UPDATE,
];

pub const CHANGES_ON_FILE: [&str; 3] = ["contacts.update", "records.tags.remove", OPPORTUNITY_UPDATE];

const PICKED_FOR: [(&str, &str); 7] = [
    ("contacts.update", "settableFields"),
    (OPPORTUNITY_UPDATE, "settableFields"),
    ("records.tags.add", "settableTags"),
    ("records.tags.remove", "settableTags"),
    ("workflows.enrol", "workflowIds"),
    ("calendars.slots.list", "calendarIds"),
    ("calendars.bookings.create", "calendarIds"),
];

pub fn nothing_picked(def: &Value, tool: &str) -> Option<&'static str> {
    let none = |list: &str| if list == "settableFields" { settable_by(def, tool).is_empty() } else { def[list].as_array().is_none_or(Vec::is_empty) };
    PICKED_FOR.iter().find(|(t, list)| *t == tool && none(list)).map(|(_, list)| *list)
}

pub fn settable_by(def: &Value, tool: &str) -> Vec<String> {
    let mut all = strings(&def["settableFields"]);
    all.retain(|key| key.starts_with(ON_OPPORTUNITY) == (tool == OPPORTUNITY_UPDATE));
    all.into_iter().map(|key| key.strip_prefix(ON_OPPORTUNITY).map(str::to_owned).unwrap_or(key)).collect()
}

pub const PRIVATE_READS: [&str; 2] = ["calendars.bookings.list", FORM_ANSWERS];

pub const ON_OPPORTUNITY: &str = "opportunity.";
pub const SETTABLE_OPPORTUNITY_FIELDS: [&str; 2] = ["value", "expectedCloseDate"];

pub const STANDARD_FIELDS: [&str; 11] = ["firstName", "lastName", "email", "phone", "city", "companyName", "dateOfBirth", "address", "timeZone", "type", "source"];

pub const VOICE_ENGINES: [&str; 14] = [
    "gemini-live-1",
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
pub const PIPELINES: [&str; 6] = ["pipeline-elevenlabs-v4-turbo", "pipeline-elevenlabs-v4", "pipeline-fish", "pipeline-gemini-flash-tts", "pipeline-gemini-tts", "pipeline"];
pub const PIPELINE_HEARING: [&str; 5] = ["fish-transcribe", "gemini-transcribe", "elevenlabs-scribe", "chirp-3", "deepgram-flux"];
const KNOWN_HEARING: [&str; 3] = ["gemini-transcribe", "chirp-3", "deepgram-flux"];
pub const PIPELINE_BRAINS: [&str; 3] = ["gemini-3.8-flash", "gemini-4-hydrogen", "gemini-3.5-flash-lite"];
pub const RETIRED_BRAIN: &str = "gemini-3.6-flash";
pub const DEFAULT_VOICE_ENGINE: &str = "pipeline";
pub const DEFAULT_PIPELINE_HEARING: &str = "chirp-3";
pub const DEFAULT_PIPELINE_BRAIN: &str = "gemini-3.8-flash";
pub const NEW_AGENTS_START_ON_RECOMMENDED_PARTS: bool = true;
pub const RECOMMENDED_ENGINE: &str = "pipeline-elevenlabs-v4-turbo";
pub const RECOMMENDED_HEARING: &str = "deepgram-flux";
pub const RECOMMENDED_BRAIN: &str = "gemini-3.5-flash-lite";

pub fn definition_schema() -> Schema {
    z::object([
        ("greeting", z::string().nullable()),
        ("instructions", crate::schemas::instructions_2()),
        ("model", z::string()),
        ("thinking", z::enumeration(&TEXT_LEVELS).nullable().optional()),
        ("ownKeyId", z::uuid().nullable()),
        ("knowledgeBaseIds", z::array(z::uuid())),
        ("tools", z::array(z::string())),
        ("calendarIds", z::array(z::uuid())),
        ("workflowIds", z::array(z::uuid())),
        ("textActions", crate::schemas::text_actions_2()),
        ("settableFields", z::array(z::string())),
        ("settableTags", z::array(z::string())),
        ("visibleFields", z::array(z::string())),
        ("choices", z::array(z::object([("name", z::string().min(1).max(200)), ("options", z::array(z::string().min(1).max(200)).max(20))]))),
        ("handoff", crate::schemas::handoff_2()),
        ("workingHours", crate::schemas::working_hours(madops_base::shared::wall_clock::known_time_zone()).nullable()),
        ("outsideHours", z::enumeration(&["reply", "silent"])),
        ("mode", z::enumeration(&["auto", "suggest"])),
        ("followUps", crate::schemas::follow_ups_2().nullable()),
        ("voice", crate::schemas::voice().nullable()),
        ("knowledgeOnly", z::boolean().optional()),
        ("backAfterMinutes", crate::schemas::back_after().optional()),
        ("afterCall", crate::schemas::after_call().nullable().optional()),
        ("transfer", crate::schemas::transfer().nullable().optional()),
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

pub const OPPORTUNITY: &str = "opportunity";
pub const OPPORTUNITY_FIELDS: [&str; 4] = ["name", "stageId", "value", "expectedCloseDate"];

pub fn is_record_field(key: &str) -> bool {
    record_field(key).is_some()
}

pub fn empty_definition(model: &str) -> Value {
    json!({
        "greeting": null,
        "instructions": { "prompt": null, "flow": null, "goals": [] },
        "model": model,
        "thinking": null,
        "ownKeyId": null,
        "knowledgeBaseIds": [],
        "tools": [],
        "calendarIds": [],
        "workflowIds": [],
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
        "afterCall": null,
    })
}

pub const AFTER_CALL_FIELDS: [&str; 7] = ["name", "phone", "email", "address", "city", "companyName", "dateOfBirth"];

pub fn usual_after_call() -> Value {
    json!({ "fields": (AFTER_CALL_FIELDS[..3]).iter().map(|key| json!({ "key": key, "hint": null })).collect::<Vec<_>>(), "workflowId": null })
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
    for key in ["model", "thinking", "ownKeyId"] {
        if let Some(v) = given(key) {
            next.insert(key.into(), v.clone());
        }
    }
    for key in ["knowledgeBaseIds", "tools", "calendarIds", "workflowIds"] {
        if let Some(v) = given(key) {
            next.insert(key.into(), unique(v));
        }
    }
    if strings(&next["tools"]).iter().any(|t| t == HAND_OFF) && !strings(&base["tools"]).iter().any(|t| t == HAND_OFF) {
        next["handoff"]["on"] = json!(true);
    }
    if let Some(v) = given("textActions") {
        next.insert("textActions".into(), v.clone());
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
    if let Some(v) = given("afterCall") {
        next.insert("afterCall".into(), v.clone());
    }
    if let Some(v) = given("transfer") {
        next.insert("transfer".into(), v.clone());
    }
    if let Some(v) = given("choices") {
        next.insert("choices".into(), v.clone());
    }
    if let Some(h) = given("handoff") {
        let mut handoff = object(&next["handoff"]);
        if let Some(on) = h.get("on") {
            handoff.insert("on".into(), on.clone());
        }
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
    for key in ["workingHours", "outsideHours", "mode", "knowledgeOnly", "backAfterMinutes"] {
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
    let mut next = Value::Object(next);
    if given("handoff").is_none_or(|h| h.get("on").is_none()) {
        match (set_up(base), set_up(&next), next["handoff"]["on"].as_bool()) {
            (true, false, None) => next["handoff"]["on"] = json!(false),
            (false, true, Some(false)) => {
                if let Some(handoff) = next["handoff"].as_object_mut() {
                    handoff.shift_remove("on");
                }
            }
            _ => {}
        }
    }
    next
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

pub fn missing_instructions(def: &Value) -> Vec<Problem> {
    let i = &def["instructions"];
    let written = i["prompt"].as_str().is_some_and(|p| !p.trim().is_empty()) || i["flow"]["steps"].as_array().is_some_and(|s| !s.is_empty());
    if written { Vec::new() } else { vec![Problem::new("instructions.prompt", "Fill in the Instructions: what this agent does and how it answers.")] }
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

pub fn is_open(hours: Option<&Value>, at: i64) -> bool {
    hours.is_none_or(|h| h.is_null() || WeeklyHours::from_value(h).is_open(at))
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

const PICKED: &str = "picked";
const STAND_INS: [(&str, &[&str], &str); 3] = [("engine", &VOICE_ENGINES, "gemini-3.8-live"), ("hearing", &KNOWN_HEARING, DEFAULT_PIPELINE_HEARING), ("brain", &PIPELINE_BRAINS, RECOMMENDED_BRAIN)];

pub fn stored_definition(def: &Value) -> Value {
    let mut out = def.clone();
    let Some(voice) = out.get_mut("voice").and_then(Value::as_object_mut) else { return out };
    let mut picked = Map::new();
    for (key, known, stand_in) in STAND_INS {
        if let Some(id) = voice.get(key).filter(|id| id.as_str().is_some_and(|id| !known.contains(&id))).cloned() {
            voice.insert(key.to_owned(), json!(stand_in));
            picked.insert(key.to_owned(), id);
        }
    }
    if !picked.is_empty() {
        voice.insert(PICKED.to_owned(), Value::Object(picked));
    }
    out
}

fn drop_at(value: &mut Value, path: &[PathItem], empty: &Value) {
    let Some((last, parents)) = path.split_last() else { return };
    let parent = parents.iter().try_fold(&mut *value, |at, step| match step {
        PathItem::Key(key) => at.get_mut(key.as_str()),
        PathItem::Index(n) => at.get_mut(*n),
    });
    let gone = match (parent, last) {
        (Some(Value::Object(map)), PathItem::Key(key)) => match empty.get(key.as_str()).filter(|_| parents.is_empty()) {
            Some(usual) => map.insert(key.clone(), usual.clone()).is_some(),
            None => map.shift_remove(key.as_str()).is_some(),
        },
        (Some(Value::Array(list)), PathItem::Index(n)) if *n < list.len() => {
            list.remove(*n);
            true
        }
        _ => false,
    };
    if !gone {
        drop_at(value, parents, empty);
    }
}

pub fn read_definition(stored: &Value, model: &str) -> Value {
    let empty = empty_definition(model);
    let mut merged = object(&empty);
    if let Some(stored) = stored.as_object() {
        for (k, v) in stored {
            merged.insert(k.clone(), v.clone());
        }
    }
    let replaced = match merged.get("model").and_then(Value::as_str).filter(|_| stored.get("thinking").is_none()) {
        Some("gemini-3.8-flash") => Some(model),
        Some("gpt-5-mini") => Some("gpt-6.1-terra"),
        Some("claude-haiku-4-5") => Some("claude-haiku-5-5"),
        _ => None,
    };
    if let Some(replaced) = replaced {
        merged.insert("model".into(), json!(replaced));
    }
    if let Some(Value::Object(voice)) = merged.get_mut("voice") {
        if let Some(Value::Object(picked)) = voice.shift_remove(PICKED) {
            voice.extend(picked.into_iter().filter(|(key, _)| STAND_INS.iter().any(|(k, ..)| k == key)));
        }
        if voice.get("brain").is_some_and(|b| *b == RETIRED_BRAIN) {
            voice.insert("brain".into(), json!(RECOMMENDED_BRAIN));
        }
    }
    let schema = definition_schema();
    let mut value = Value::Object(merged);
    loop {
        let issues = match schema.parse(&value) {
            Ok(read) => return read,
            Err(issues) => issues,
        };
        let before = value.clone();
        if let Some(issue) = issues.first() {
            drop_at(&mut value, &issue.path, &empty);
        }
        if value == before {
            return empty;
        }
    }
}
