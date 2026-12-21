// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::js::{date_parse, js_keys};
use madops_base::json::{iso_ms, js_number, stringify};
use madops_base::kit::untrusted_write;
use madops_base::runtime::Registry;
use madops_base::shared::js::{NOT_SPACE_CLASS, SPACE_CLASS, to_lower};
use serde_json::{Map, Value, json};

use crate::agents::definition::{PRIVATE_READS, agent_reach, answers_only_from_knowledge};
use crate::agents::prompt::{month_name, wall_parts, weekday_name};
use crate::agents::store::ids_of;
use crate::ports::{ModelFile, ModelMessage, ModelReply, ModelToolSpec};
use crate::refusals::{js_len, js_slice};
use crate::shapes::js_trim;

pub type Failure = (String, String);

#[async_trait]
pub trait TurnPorts: Send + Sync {
    async fn model(&self, messages: &[ModelMessage], tools: &[ModelToolSpec], files: &[ModelFile]) -> Result<(ModelReply, Option<Value>), Error>;
    async fn run(&self, tool: &str, input: Value) -> Result<Result<Value, Failure>, Error>;
    fn dry_run(&self) -> bool;
    fn has_check(&self) -> bool {
        false
    }
    async fn check(&self, _messages: &[ModelMessage], _schema: &Value) -> Result<(Option<String>, Option<Value>), Error> {
        Ok((None, None))
    }
}

#[derive(Clone)]
pub struct TurnContext {
    pub agent_id: String,
    pub agent_name: String,
    pub definition: Value,
    pub contact_id: String,
    pub conversation_id: Option<String>,
    pub time_zone: Option<String>,
    pub live_chat: bool,
    pub unverified: Option<String>,
    pub tool_of: Option<Arc<Registry>>,
    pub messages: Vec<ModelMessage>,
    pub files: Vec<ModelFile>,
    pub tools: Vec<ModelToolSpec>,
    pub connectors: Vec<String>,
    pub max_calls: i64,
    pub now: Option<i64>,
    pub booked: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct TurnResult {
    pub text: Option<String>,
    pub tool_calls: Vec<Value>,
    pub knowledge: Vec<Value>,
    pub buttons: Vec<Value>,
    pub searches: Vec<f64>,
    pub booked: bool,
    pub fields_set: Vec<String>,
    pub handoff: Option<(String, String)>,
    pub cost: Option<Value>,
}

fn time_of(input: &Map<String, Value>, key: &str) -> Option<i64> {
    input.get(key).and_then(Value::as_str).and_then(date_parse)
}

fn booking_key(input: &Map<String, Value>) -> Option<String> {
    let start = time_of(input, "start")?;
    input.get("calendarId").and_then(Value::as_str).map(|c| format!("{c}@{start}"))
}

fn move_key(input: &Map<String, Value>) -> Option<String> {
    let id = input.get("id").and_then(Value::as_str)?;
    let local = input.get("local");
    let at = match time_of(input, "start") {
        Some(start) => Some(start.to_string()),
        None => match (local.and_then(|l| l.get("date")).and_then(Value::as_str), local.and_then(|l| l.get("time")).and_then(Value::as_str)) {
            (Some(d), Some(t)) => Some(format!("{d}T{t}")),
            _ => None,
        },
    };
    at.map(|at| format!("move:{id}@{at}"))
}

pub fn booked_in(calls: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    for c in calls {
        let Some(input) = c.get("input").and_then(Value::as_object) else { continue };
        if c["outcome"] == "refused" {
            continue;
        }
        let key = match c["tool"].as_str() {
            Some("calendars.bookings.create") => booking_key(input),
            Some("calendars.bookings.reschedule") => move_key(input),
            _ => None,
        };
        out.extend(key);
        if c["tool"] == "contacts.update" {
            out.extend(saved_keys(input));
        }
    }
    out
}

fn saved_keys(input: &Map<String, Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in js_keys(input) {
        if k != "id" && k != "fields" {
            out.push(format!("saved:{k}={}", stringify(&input[k])));
        }
    }
    if let Some(Value::Object(fields)) = input.get("fields") {
        for k in js_keys(fields) {
            out.push(format!("saved:fields.{k}={}", stringify(&fields[k])));
        }
    }
    out
}

fn saved_already(ctx: &TurnContext, input: &Map<String, Value>) -> bool {
    let keys = saved_keys(input);
    !keys.is_empty() && keys.iter().all(|k| ctx.booked.as_ref().is_some_and(|b| b.contains(k)))
}

const RESULT_LIMIT: usize = 20_000;

fn for_model(value: &Value) -> String {
    let text = stringify(value);
    if js_len(&text) > RESULT_LIMIT { format!("{}… (cut short)", js_slice(&text, RESULT_LIMIT)) } else { text }
}

const CODE_CHECKED: [&str; 2] = ["calendars.bookings.cancel", "calendars.bookings.reschedule"];

const READS: [&str; 3] = ["knowledge-bases.search", "calendars.slots.list", "calendars.bookings.list"];

async fn keep_typed(ctx: &mut TurnContext, ports: &dyn TurnPorts, input: &mut Map<String, Value>, typed: &Option<Map<String, Value>>) -> Result<Option<String>, Error> {
    let Some(person) = typed else { return Ok(None) };
    if !ctx.live_chat {
        return Ok(None);
    }
    let Some(conversation_id) = ctx.conversation_id.clone() else { return Ok(None) };
    let text = |key: &str| person.get(key).and_then(Value::as_str).map(js_trim).filter(|v| !v.is_empty()).map(str::to_owned);
    let name = [text("firstName"), text("lastName")].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let email = text("email");
    let phone = text("phone");
    if name.is_empty() && email.is_none() && phone.is_none() {
        return Ok(None);
    }
    let mut ask = Map::new();
    ask.insert("conversationId".into(), json!(conversation_id));
    if !name.is_empty() {
        ask.insert("name".into(), json!(name));
    }
    if let Some(e) = email {
        ask.insert("email".into(), json!(e));
    }
    if let Some(p) = phone {
        ask.insert("phone".into(), json!(p));
    }
    let saved = match ports.run("live-chat.details.save", Value::Object(ask)).await? {
        Ok(data) => data,
        Err((_, message)) => return Ok(Some(message)),
    };
    let contact_id = saved["contactId"].as_str().unwrap_or_default().to_owned();
    if contact_id != ctx.contact_id {
        ctx.contact_id = contact_id.clone();
        if ctx.unverified.is_none() {
            ctx.unverified = Some("This chat is linked to a Contact by details the visitor typed, which prove nothing.".to_owned());
        }
    }
    input.insert("contactId".into(), json!(contact_id));
    Ok(None)
}

fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(_) => js_number(v.as_f64().unwrap_or(f64::NAN)),
        Value::Object(_) => "[object Object]".into(),
        Value::Array(list) => list.iter().map(|x| if x.is_null() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
        other => stringify(other),
    }
}

pub fn held_to(ctx: &TurnContext, tool: &str, input: &mut Map<String, Value>, typed: &mut Option<Map<String, Value>>) -> Option<String> {
    let def = &ctx.definition;
    let contact = ctx.contact_id.clone();
    let other_contact = |input: &Map<String, Value>, field: &str| input.get(field).is_some_and(|v| v.as_str() != Some(contact.as_str()));
    if ctx.connectors.iter().any(|c| c == tool) {
        return None;
    }
    let keyed = |list: &str, prefix: &str| def[list].as_array().is_some_and(|a| a.iter().any(|x| format!("{prefix}{}", x["key"].as_str().unwrap_or_default()) == tool));
    if tool.starts_with("http.") {
        return if keyed("httpActions", "http.") { None } else { Some(format!("{tool} is not one of this agent's HTTP actions.")) };
    }
    if tool.starts_with("text.") {
        if !keyed("textActions", "text.") {
            return Some(format!("{tool} is not one of this agent's text actions."));
        }
        if contact.is_empty() {
            return Some("Nobody is on file for this person yet, so there is no number to text; offer a person.".to_owned());
        }
        input.clear();
        input.insert("contactId".into(), json!(contact));
        if let Some(c) = &ctx.conversation_id {
            input.insert("conversationId".into(), json!(c));
        }
        return None;
    }
    if tool == "choices.show" {
        return if def["choices"].as_array().is_some_and(|c| c.iter().any(|c| Some(&c["name"]) == input.get("name"))) { None } else { Some("Those choices are not among the ones the author listed.".to_owned()) };
    }
    let base_ids = ids_of(&def["knowledgeBaseIds"]);
    if !agent_reach(&ids_of(&def["tools"]), !base_ids.is_empty()).iter().any(|t| t == tool) {
        return Some(format!("{tool} is not on this agent's tool list, so it was not done."));
    }
    if let Some(unverified) = &ctx.unverified {
        if PRIVATE_READS.contains(&tool) {
            return Some(format!("{unverified} So private details such as bookings are never read or shared here; offer to send them to the phone or email on file instead."));
        }
        let found = ctx.tool_of.as_ref().and_then(|r| r.get(tool));
        if !CODE_CHECKED.contains(&tool) && untrusted_write(found.as_deref(), &Value::Object(input.clone())) {
            return Some(format!("{unverified} So a change to their details, a cancel, a delete or a refund is a person's to make; offer a person."));
        }
    }
    let calendar_ids = ids_of(&def["calendarIds"]);
    match tool {
        "conversations.send" => Some("Reply with text: the agent answers in the conversation it is in, and sends nowhere else.".to_owned()),
        "calendars.slots.list" | "calendars.bookings.create" => {
            if !input.contains_key("calendarId") && calendar_ids.len() == 1 {
                input.insert("calendarId".into(), json!(calendar_ids[0]));
            }
            let calendar_id = input.get("calendarId").and_then(Value::as_str).map(str::to_owned);
            let Some(calendar_id) = calendar_id.filter(|c| calendar_ids.contains(c)) else {
                return Some("The agent books only in the Calendars its author picked; offer a person instead.".to_owned());
            };
            if tool == "calendars.bookings.create" {
                if other_contact(input, "contactId") {
                    return Some("The agent books only for the Contact it is talking to.".to_owned());
                }
                input.insert("contactId".into(), json!(contact));
                if let Some(Value::Object(person)) = input.get("person") {
                    *typed = Some(person.clone());
                }
                input.remove("person");
                if let Some(Value::Array(services)) = input.get("services") {
                    let plain = services.iter().all(|v| v.is_object() && v["calendarId"].as_str() == Some(calendar_id.as_str()) && !v["addOnIds"].as_array().is_some_and(|a| !a.is_empty()));
                    if plain {
                        input.remove("services");
                    }
                }
            } else if !input.contains_key("timeZone") {
                if let Some(z) = &ctx.time_zone {
                    input.insert("timeZone".into(), json!(z));
                }
            }
            None
        }
        "calendars.bookings.list" => {
            if other_contact(input, "contactId") {
                return Some("The agent reads only the bookings of the Contact it is talking to.".to_owned());
            }
            input.insert("contactId".into(), json!(contact));
            let ids: Vec<Value> = match input.get("calendarIds") {
                Some(Value::Array(list)) => list.iter().filter(|c| c.as_str().is_some_and(|c| calendar_ids.iter().any(|d| d == c))).cloned().collect(),
                _ => calendar_ids.iter().map(|c| json!(c)).collect(),
            };
            input.insert("calendarIds".into(), Value::Array(ids));
            if !input.contains_key("timeZone") {
                if let Some(z) = &ctx.time_zone {
                    input.insert("timeZone".into(), json!(z));
                }
            }
            None
        }
        "calendars.bookings.cancel" | "calendars.bookings.reschedule" => None,
        "contacts.update" => {
            if other_contact(input, "id") {
                return Some("The agent changes only the Contact it is talking to.".to_owned());
            }
            input.insert("id".into(), json!(contact));
            let fields = input.get("fields").cloned();
            if fields.as_ref().is_some_and(|f| !f.is_object()) {
                return Some("Fields go by key.".to_owned());
            }
            let mut named: Vec<String> = js_keys(input).into_iter().filter(|k| *k != "id" && *k != "fields" && *k != "version").cloned().collect();
            if let Some(Value::Object(f)) = &fields {
                named.extend(js_keys(f).into_iter().cloned());
            }
            let settable = ids_of(&def["settableFields"]);
            let not_picked: Vec<String> = named.into_iter().filter(|k| !settable.contains(k)).collect();
            if !not_picked.is_empty() {
                return Some(format!("The agent may not set {}: its author did not pick {}.", not_picked.join(", "), if not_picked.len() == 1 { "that field" } else { "those fields" }));
            }
            None
        }
        "records.tags.add" | "records.tags.remove" => {
            if other_contact(input, "recordId") {
                return Some("The agent tags only the Contact it is talking to.".to_owned());
            }
            input.insert("recordId".into(), json!(contact));
            let tags: Vec<String> = input.get("tags").and_then(Value::as_array).map(|t| t.iter().map(js_string).collect()).unwrap_or_default();
            let wanted: Vec<String> = ids_of(&def["settableTags"]).iter().map(|t| to_lower(t)).collect();
            let not_picked: Vec<String> = tags.into_iter().filter(|t| !wanted.contains(&to_lower(t))).collect();
            if not_picked.is_empty() { None } else { Some(format!("The agent may not set the tag {}: its author did not pick it.", not_picked.join(", "))) }
        }
        "workflows.enrol" => {
            let workflow_ok = input.get("workflowId").and_then(Value::as_str).is_some_and(|w| ids_of(&def["workflowIds"]).iter().any(|x| x == w));
            if !workflow_ok {
                return Some("The agent enrols only in the workflows its author picked.".to_owned());
            }
            let ids: Vec<Value> = match input.get("recordIds") {
                Some(Value::Array(list)) => list.clone(),
                _ => vec![json!(contact)],
            };
            if ids.iter().any(|id| id.as_str() != Some(contact.as_str())) {
                return Some("The agent enrols only the Contact it is talking to.".to_owned());
            }
            input.insert("recordIds".into(), json!([contact]));
            None
        }
        "payments.payment-link.send" => {
            if other_contact(input, "contactId") {
                return Some("The agent sends a payment link only to the Contact it is talking to.".to_owned());
            }
            input.insert("contactId".into(), json!(contact));
            None
        }
        "knowledge-bases.search" => {
            let ids: Vec<Value> = input.get("ids").and_then(Value::as_array).map(|list| list.iter().filter(|id| id.as_str().is_some_and(|id| base_ids.iter().any(|b| b == id))).cloned().collect()).unwrap_or_default();
            input.insert("ids".into(), if ids.is_empty() { json!(base_ids) } else { Value::Array(ids) });
            if input.get("query").and_then(Value::as_str).is_none_or(|q| js_trim(q).is_empty()) {
                return Some("Say what to look for.".to_owned());
            }
            None
        }
        "live-ai-agents.handoff" | "live-ai-agents.verify.send-code" | "live-ai-agents.verify.check-code" => {
            if let Some(c) = &ctx.conversation_id {
                if !input.contains_key("conversationId") {
                    input.insert("conversationId".into(), json!(c));
                }
            }
            None
        }
        _ => None,
    }
}

pub fn result_for_model(ctx: &TurnContext, tool: &str, data: &Value) -> Value {
    if tool == "calendars.slots.list" {
        return spoken_slots(data, ctx.now, None);
    }
    if READS.contains(&tool) || ctx.connectors.iter().any(|c| c == tool) || tool.starts_with("http.") || tool.starts_with("text.") || tool.starts_with("live-ai-agents.") {
        return data.clone();
    }
    json!({ "done": true })
}

fn local_day(at: i64, sign: i64, h: i64, m: i64) -> String {
    let iso = iso_ms(at + sign * (h * 60 + m) * 60_000);
    iso.get(0..10).unwrap_or_default().to_owned()
}

fn time_in(at: i64, zone: &str) -> String {
    let p = wall_parts(at, zone);
    format!("{}:{:02} {}", if p.hour % 12 == 0 { 12 } else { p.hour % 12 }, p.minute, if p.hour < 12 { "AM" } else { "PM" })
}

pub fn spoken_slots(data: &Value, now: Option<i64>, zones: Option<(&str, Option<&str>)>) -> Value {
    let Some(slots) = data.get("slots").and_then(Value::as_array) else { return data.clone() };
    let said: Vec<Value> = slots
        .iter()
        .take(40)
        .map(|s| {
            let start = s.get("start").and_then(Value::as_str).filter(|v| !v.is_empty());
            let local = s.get("local");
            let part = |k: &str| local.and_then(|l| l.get(k)).and_then(Value::as_str).filter(|v| !v.is_empty());
            let (Some(start), Some(date), Some(time), Some(offset)) = (start, part("date"), part("time"), part("offset")) else {
                let mut out = Map::new();
                if let Some(v) = s.get("start") {
                    out.insert("start".into(), v.clone());
                }
                return Value::Object(out);
            };
            let sign = if offset.starts_with('-') { -1 } else { 1 };
            let mut hm = offset.get(1..).unwrap_or_default().split(':').map(|n| n.parse::<i64>().unwrap_or(0));
            let (h, m) = (hm.next().unwrap_or(0), hm.next().unwrap_or(0));
            let day = date_parse(&format!("{date}T00:00:00Z")).unwrap_or(0);
            let p = wall_parts(day, "UTC");
            let named = format!("{}, {} {}", weekday_name(p.weekday), month_name(p.month), p.day);
            let near = match now {
                None => "",
                Some(now) if date == local_day(now, sign, h, m) => " (today)",
                Some(now) if date == local_day(now + 86_400_000, sign, h, m) => " (tomorrow)",
                Some(_) => "",
            };
            let mut hm = time.split(':').map(|n| n.parse::<i64>().unwrap_or(0));
            let (hh, mm) = (hm.next().unwrap_or(0), hm.next().unwrap_or(0));
            let clock = format!("{:02}:{:02} {}", if hh % 12 == 0 { 12 } else { hh % 12 }, mm, if hh < 12 { "AM" } else { "PM" });
            let abbr = s.get("label").and_then(Value::as_str).and_then(|l| l.split(' ').nth(1)).map(str::to_owned).unwrap_or_else(|| format!("UTC{offset}"));
            let zone = match zones {
                None => format!(" {abbr}"),
                Some((business, caller)) => match caller.filter(|c| !c.is_empty() && *c != business) {
                    Some(caller) => format!(" {abbr}, that's {} for you", time_in(date_parse(start).unwrap_or(0), caller)),
                    None => String::new(),
                },
            };
            json!({ "start": start, "when": format!("{named}{near}, {clock}{zone}") })
        })
        .collect();
    let mut out = Map::new();
    let more = slots.len().saturating_sub(said.len());
    out.insert("slots".into(), Value::Array(said));
    if more > 0 {
        out.insert("more".into(), json!(more));
    }
    Value::Object(out)
}

static EMAIL: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)[a-z0-9._%+-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}").expect("email pattern"));
const ASCII_BOUNDARY: &str = r"(?:(?<=[A-Za-z0-9_])(?![A-Za-z0-9_])|(?<![A-Za-z0-9_])(?=[A-Za-z0-9_]))";
static WEB: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    fancy_regex::Regex::new(&r#"(?i)\bhttps?://[^\s<>()\[\]"']+|\bwww\.[a-z0-9-]+(?:\.[a-z0-9-]+)+(?:/[^\s<>()\[\]"']*)?|\b[a-z0-9-]+(?:\.[a-z0-9-]+)*\.(?:com|net|org|io|ai|co|app|dev|us|uk|ca|au|de|fr|info|biz|me|health|care|store|shop)(?:/[^\s<>()\[\]"']*)?(?![a-z0-9@-])"#.replace(r"\b", ASCII_BOUNDARY).replace(r"\s", SPACE_CLASS.trim_start_matches('[').trim_end_matches(']'))).expect("web pattern")
});
static PHONE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\+?\(?[0-9][0-9\s().-]{6,}[0-9]").expect("phone pattern"));
static ISO_DATE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$").expect("date pattern"));
static TRAIL: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[.,;:!?]+$").expect("trail pattern"));
static SCHEME: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^https?://").expect("scheme pattern"));
static SLASHES: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"/+$").expect("slash pattern"));

fn web_key(w: &str) -> String {
    let lower = to_lower(w);
    let a = SCHEME.replace(&lower, "");
    let b = a.strip_prefix("www.").unwrap_or(&a).to_owned();
    let c = TRAIL.replace(&b, "");
    SLASHES.replace(&c, "").into_owned()
}

fn digits_of(p: &str) -> String {
    p.chars().filter(char::is_ascii_digit).collect()
}

fn web_matches(text: &str) -> Vec<String> {
    WEB.find_iter(text).filter_map(Result::ok).map(|m| m.as_str().to_owned()).collect()
}

pub fn only_known_contacts(reply: &str, known: &str) -> (String, Vec<String>) {
    let lower = to_lower(known);
    let mut known_web: Vec<String> = Vec::new();
    for w in web_matches(&lower) {
        let k = web_key(&w);
        if !known_web.contains(&k) {
            known_web.push(k);
        }
    }
    for m in EMAIL.find_iter(&lower) {
        let domain = m.as_str().split('@').nth(1).unwrap_or_default().to_owned();
        if !known_web.contains(&domain) {
            known_web.push(domain);
        }
    }
    let known_phones: Vec<String> = PHONE.find_iter(known).map(|m| digits_of(m.as_str())).filter(|d| d.len() >= 7).collect();
    let mut removed: Vec<String> = Vec::new();
    let text = EMAIL
        .replace_all(reply, |c: &regex::Captures| {
            let email = &c[0];
            if lower.contains(&to_lower(email)) {
                return email.to_owned();
            }
            removed.push(email.to_owned());
            "the address on our website".to_owned()
        })
        .into_owned();
    let text = WEB
        .replace_all(&text, |c: &fancy_regex::Captures<'_, str>| {
            let found = c.get(0).map_or("", |m| m.as_str());
            if found.contains('@') {
                return found.to_owned();
            }
            let trail = TRAIL.find(found).map_or("", |m| m.as_str());
            let web = &found[..found.len() - trail.len()];
            let key = web_key(web);
            if known_web.contains(&key) || (!key.contains('/') && known_web.iter().any(|k| k.starts_with(&format!("{key}/")))) {
                return found.to_owned();
            }
            removed.push(web.to_owned());
            format!("our website{trail}")
        })
        .into_owned();
    let text = PHONE
        .replace_all(&text, |c: &regex::Captures| {
            let phone = &c[0];
            let digits = digits_of(phone);
            if digits.len() < 7 || ISO_DATE.is_match(js_trim(phone)) {
                return phone.to_owned();
            }
            let tail = |d: &str| d[d.len().saturating_sub(10)..].to_owned();
            if known_phones.iter().any(|k| k.ends_with(&tail(&digits)) || digits.ends_with(&tail(k))) {
                return phone.to_owned();
            }
            removed.push(js_trim(phone).to_owned());
            "the number on our website".to_owned()
        })
        .into_owned();
    (text, removed)
}

pub const NOT_KNOWN: &str = "I don't have that information, so I'll pass your question to the team and someone will get back to you.";

pub fn sentences(text: &str) -> Vec<String> {
    madops_base::shared::segment::sentences(text).map(str::to_owned).collect()
}

pub async fn only_supported(reply: &str, messages: &[ModelMessage], ports: &dyn TurnPorts) -> Result<(String, Option<Value>, Vec<String>), Error> {
    let parts: Vec<String> = sentences(reply).into_iter().filter(|s| !js_trim(s).is_empty()).collect();
    if parts.is_empty() {
        return Ok((reply.to_owned(), None, Vec::new()));
    }
    let sources = messages
        .iter()
        .map(|m| {
            let who = match m.role.as_str() {
                "system" => "THE BUSINESS'S OWN BRIEF (its facts are true)",
                "tool" => "TOOL ANSWER",
                "user" => "CUSTOMER",
                _ => "AGENT",
            };
            format!("{who}:\n{}", m.content)
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let numbered = parts.iter().enumerate().map(|(i, s)| format!("{}. {}", i + 1, js_trim(s))).collect::<Vec<_>>().join("\n");
    let ask = vec![
        ModelMessage::new("system", "You check a support agent's reply against its sources. For each numbered sentence of the reply, answer true when the sources state it or it follows directly from them, false when it adds anything they do not say (a fact, a figure, a step, a policy, a product detail). Everything the business's own brief says about itself (its name, services, prices, hours, people, words it asks the agent to use) is a source, as much as a tool's answer. Greetings, thanks, questions back to the customer, offers to help or to pass the question on, and saying something is not known are always true. Answer with one boolean per sentence, in order."),
        ModelMessage::new("user", format!("SOURCES\n{sources}\n\nREPLY SENTENCES\n{numbered}")),
    ];
    let schema = json!({ "type": "object", "properties": { "supported": { "type": "array", "items": { "type": "boolean" } } }, "required": ["supported"] });
    let Ok((text, cost)) = ports.check(&ask, &schema).await else { return Ok((reply.to_owned(), None, Vec::new())) };
    let supported = serde_json::from_str::<Value>(text.as_deref().unwrap_or("")).ok().and_then(|v| v.get("supported").cloned());
    let Some(Value::Array(supported)) = supported.filter(|s| s.as_array().is_some_and(|a| a.len() == parts.len())) else { return Ok((reply.to_owned(), cost, Vec::new())) };
    let kept: String = parts.iter().enumerate().filter(|(i, _)| supported[*i] != json!(false)).map(|(_, s)| s.as_str()).collect();
    let dropped: Vec<String> = parts.iter().enumerate().filter(|(i, _)| supported[*i] == json!(false)).map(|(_, s)| js_trim(s).to_owned()).collect();
    let text = js_trim(&kept).to_owned();
    Ok((if text.is_empty() { NOT_KNOWN.to_owned() } else { text }, cost, dropped))
}

static LINKS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(&format!(r"\[([^\]\n]+)\]\(({NOT_SPACE_CLASS}+?)\)")).expect("link pattern"));
static STRONG: LazyLock<fancy_regex::Regex> = LazyLock::new(|| fancy_regex::Regex::new(&format!(r"(\*\*|__)(?={NOT_SPACE_CLASS})([^\n]*?{NOT_SPACE_CLASS})\1")).expect("strong pattern"));
static EMPHASIS: LazyLock<fancy_regex::Regex> = LazyLock::new(|| fancy_regex::Regex::new(&format!(r"(^|[^*A-Za-z0-9_])\*(?={NOT_SPACE_CLASS})([^*\n]*?{NOT_SPACE_CLASS})\*(?![A-Za-z0-9_])")).expect("emphasis pattern"));
static CODE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"`{1,3}([^`]*)`{1,3}").expect("code pattern"));
const LINE_START: &str = r"(?:^|(?<=[\n\r\x{2028}\x{2029}]))";
static HEADING: LazyLock<fancy_regex::Regex> = LazyLock::new(|| fancy_regex::Regex::new(&format!(r"{LINE_START}[ \t]*#{{1,6}}[ \t]+")).expect("heading pattern"));
static QUOTE: LazyLock<fancy_regex::Regex> = LazyLock::new(|| fancy_regex::Regex::new(&format!(r"{LINE_START}[ \t]*>[ \t]?")).expect("quote pattern"));
static BULLET: LazyLock<fancy_regex::Regex> = LazyLock::new(|| fancy_regex::Regex::new(&format!(r"{LINE_START}([ \t]*)[*+•][ \t]+")).expect("bullet pattern"));

pub fn for_channel(text: &str, channel: &str) -> String {
    if channel == "live-chat" {
        return text.to_owned();
    }
    let a = LINKS.replace_all(text, |c: &regex::Captures| if c[1] == c[2] { c[2].to_owned() } else { format!("{} ({})", &c[1], &c[2]) });
    let b = STRONG.replace_all(&a, "$2");
    let c = EMPHASIS.replace_all(&b, "$1$2");
    let d = CODE.replace_all(&c, "$1");
    let e = HEADING.replace_all(&d, "");
    let f = QUOTE.replace_all(&e, "");
    BULLET.replace_all(&f, "$1- ").into_owned()
}

static FENCE_START: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^```[a-z]*\s*").expect("fence pattern"));
static FENCE_END: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\s*```$").expect("fence pattern"));
static CALL_MARKS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r#""thoughtSignature"|"toolCalls"\s*:"#).expect("call pattern"));

pub fn tool_call_text(text: &str) -> bool {
    let a = FENCE_START.replace(js_trim(text), "");
    let b = FENCE_END.replace(&a, "");
    let bare = js_trim(&b);
    if CALL_MARKS.is_match(bare) {
        return true;
    }
    if !bare.starts_with('{') && !bare.starts_with('[') {
        return false;
    }
    match serde_json::from_str::<Value>(bare) {
        Ok(Value::Array(list)) => !list.is_empty() && list.iter().all(|c| c.get("tool").is_some_and(Value::is_string)),
        _ => false,
    }
}

pub const LAST_CALL: &str = "You have used all your lookups for this message. Answer the customer now from what you already found. If it does not answer their question, say plainly that you will pass it to the team, who will get back to them.";

pub const PASS_IT_ON: &str = "I couldn't find the answer to that just now, so I'm passing your question to the team and someone will get back to you.";

static HAND_OFF_PROMISE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)(?-u:\b)(pass(ing)?|hand(ing)?|send(ing)?|forward(ing)?)(?-u:\b)[^.!?\n]{0,60}(?-u:\b)(on|over)?(?-u:\b)[^.!?\n]{0,20}(?-u:\b)to (the|our|a member of (the|our)) (team|staff|practice|office|clinic|someone)(?-u:\b)|(?-u:\b)(someone|a member of (the|our) team|(the|our) team|a colleague|one of (the|our) team)(?-u:\b)[^.!?\n]{0,40}(?-u:\b)(will|'ll|is going to)(?-u:\b)[^.!?\n]{0,30}(?-u:\b)(be in touch|get back|contact|call|reach out|follow up|reply)").expect("promise pattern")
});

pub fn promises_hand_off(text: &str) -> bool {
    HAND_OFF_PROMISE.is_match(text)
}

fn sum_cost(spent: &[Value]) -> Option<Value> {
    if spent.is_empty() {
        return None;
    }
    let micros: f64 = spent.iter().map(|c| c["amountMicros"].as_f64().unwrap_or(0.0)).sum();
    Some(json!({ "amountMicros": micros as i64, "currency": spent[0].get("currency").cloned().unwrap_or_else(|| json!("USD")) }))
}

pub async fn run_turn(ctx: &mut TurnContext, ports: &dyn TurnPorts) -> Result<TurnResult, Error> {
    let mut messages = ctx.messages.clone();
    let mut said: Vec<String> = Vec::new();
    let mut out = TurnResult::default();
    let mut spent: Vec<Value> = Vec::new();
    let mut looked_up = false;
    let asked = ctx.messages.iter().rev().find(|m| m.role == "user").map(|m| js_trim(&m.content).to_owned()).unwrap_or_default();
    if !ids_of(&ctx.definition["knowledgeBaseIds"]).is_empty() && !asked.is_empty() && agent_reach(&ids_of(&ctx.definition["tools"]), true).iter().any(|t| t == "knowledge-bases.search") {
        let found = step(ctx, ports, "knowledge-bases.search", json!({ "query": js_slice(&asked, 2_000), "limit": 5 }), &mut out).await?;
        out.tool_calls.push(found.clone());
        if found["outcome"] == "done" {
            let result = result_for_model(ctx, "knowledge-bases.search", &found["result"]);
            messages.push(ModelMessage::new("tool", for_model(&json!({ "tool": "knowledge-bases.search", "query": js_slice(&asked, 200), "outcome": found["outcome"], "result": result }))));
        }
    }
    let mut call = 1;
    while call <= ctx.max_calls {
        let last = call == ctx.max_calls && ctx.max_calls > 1;
        if last {
            messages.push(ModelMessage::new("system", LAST_CALL));
        }
        let tools: &[ModelToolSpec] = if last { &[] } else { &ctx.tools };
        let files: &[ModelFile] = if call == 1 { &ctx.files } else { &[] };
        let (reply, cost) = ports.model(&messages, tools, files).await?;
        if let Some(cost) = cost {
            spent.push(cost);
        }
        if reply.kind() == "text" {
            let text = reply.text().unwrap_or_default().to_owned();
            if tool_call_text(&text) {
                looked_up = true;
            } else {
                out.text = Some(text);
            }
            break;
        }
        if reply.kind() != "tool-calls" {
            break;
        }
        looked_up = true;
        if let Some(text) = reply.text() {
            if !js_trim(text).is_empty() && !tool_call_text(text) {
                said.push(js_trim(text).to_owned());
            }
        }
        let calls = reply.calls();
        messages.push(ModelMessage::new("assistant", for_model(&json!({ "toolCalls": calls }))));
        for c in &calls {
            let input = match c.get("input") {
                Some(Value::Object(m)) => Value::Object(m.clone()),
                _ => json!({}),
            };
            let tool = c["tool"].as_str().unwrap_or_default().to_owned();
            let outcome = step(ctx, ports, &tool, input, &mut out).await?;
            out.tool_calls.push(outcome.clone());
            let mut said_back = Map::new();
            said_back.insert("id".into(), c.get("id").cloned().unwrap_or(Value::Null));
            said_back.insert("tool".into(), json!(tool));
            said_back.insert("outcome".into(), outcome["outcome"].clone());
            if outcome["error"].is_null() {
                said_back.insert("result".into(), result_for_model(ctx, &tool, &outcome["result"]));
            } else {
                said_back.insert("error".into(), outcome["error"].clone());
            }
            messages.push(ModelMessage::new("tool", for_model(&Value::Object(said_back))));
        }
        call += 1;
    }
    let final_text = out.text.as_deref().map(js_trim).unwrap_or("").to_owned();
    let before: Vec<String> = said.into_iter().filter(|t| !final_text.contains(t.as_str())).collect();
    if !before.is_empty() {
        let mut all = before;
        if !final_text.is_empty() {
            all.push(final_text.clone());
        }
        out.text = Some(all.join("\n\n"));
    }
    if out.text.as_deref().is_none_or(|t| js_trim(t).is_empty()) && looked_up && out.handoff.is_none() {
        out.text = Some(PASS_IT_ON.to_owned());
    }
    if let Some(text) = &out.text {
        let known = messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
        out.text = Some(only_known_contacts(text, &known).0);
    }
    if let Some(text) = out.text.clone() {
        if text != PASS_IT_ON && ports.has_check() && answers_only_from_knowledge(&ctx.definition) {
            let (checked, cost, _) = only_supported(&text, &messages, ports).await?;
            out.text = Some(checked);
            if let Some(cost) = cost {
                spent.push(cost);
            }
        }
    }
    if out.text.as_deref().is_some_and(promises_hand_off) && out.handoff.is_none() {
        let handed = step(ctx, ports, "live-ai-agents.handoff", json!({ "reason": "The agent told the customer the team would follow up." }), &mut out).await?;
        out.tool_calls.push(handed);
    }
    out.cost = sum_cost(&spent);
    Ok(out)
}

pub async fn call_tool(ctx: &mut TurnContext, ports: &dyn TurnPorts, tool: &str, input: Value) -> Result<Value, Error> {
    let mut out = TurnResult::default();
    step(ctx, ports, tool, input, &mut out).await
}

async fn offered_slot(ports: &dyn TurnPorts, input: &mut Map<String, Value>) -> Result<Option<String>, Error> {
    let not_offered = "That time is not open on this Calendar. Book only a time calendars.slots.list offered, and offer those times again.".to_owned();
    if input.contains_key("recurrence") || input.contains_key("services") {
        return Ok(Some("A repeating booking or a visit of several Calendars is a person's to book; offer a person.".to_owned()));
    }
    let start = input.get("start").and_then(Value::as_str).map(str::to_owned);
    let local = input.get("local").cloned();
    let local_date = local.as_ref().and_then(|l| l.get("date")).and_then(Value::as_str).map(str::to_owned);
    let local_time = local.as_ref().and_then(|l| l.get("time")).cloned();
    let day = match &start {
        Some(s) if date_parse(s).is_some() => Some(js_slice(s, 10)),
        _ => local_date.clone(),
    };
    let Some(day) = day else { return Ok(Some(not_offered)) };
    let Some(midnight) = date_parse(&format!("{day}T00:00:00Z")) else { return Ok(Some(not_offered)) };
    let shift = |days: i64| iso_ms(midnight + days * 86_400_000).get(0..10).unwrap_or_default().to_owned();
    let mut ask = Map::new();
    ask.insert("calendarId".into(), input.get("calendarId").cloned().unwrap_or(Value::Null));
    ask.insert("from".into(), json!(shift(-1)));
    ask.insert("to".into(), json!(shift(1)));
    if let Some(d) = input.get("durationMinutes").filter(|d| d.is_number()) {
        ask.insert("durationMinutes".into(), d.clone());
    }
    if let Some(u) = input.get("userId").filter(|u| u.is_string()) {
        ask.insert("userId".into(), u.clone());
    }
    if let Some(z) = input.get("timeZone").filter(|z| z.is_string()) {
        ask.insert("timeZone".into(), z.clone());
    }
    let data = match ports.run("calendars.slots.list", Value::Object(ask)).await? {
        Ok(data) => data,
        Err(_) => return Ok(Some(not_offered)),
    };
    let slots: Vec<Value> = data.get("slots").and_then(Value::as_array).cloned().unwrap_or_default();
    let at: Option<f64> = start.as_ref().map(|s| date_parse(s).map_or(f64::NAN, |t| t as f64));
    let open = slots.iter().find(|slot| match at {
        Some(at) => slot["start"].as_str().and_then(date_parse).is_some_and(|t| t as f64 == at),
        None => slot["local"]["date"].as_str() == local_date.as_deref() && Some(&slot["local"]["time"]) == local_time.as_ref(),
    });
    if let Some(open) = open {
        if at.is_none() {
            input.insert("start".into(), open["start"].clone());
            input.remove("local");
        }
        return Ok(None);
    }
    let near: Vec<Value> = match at {
        None => Vec::new(),
        Some(at) => {
            let mut sorted = slots.clone();
            let distance = |s: &Value| (s["start"].as_str().and_then(date_parse).map_or(f64::NAN, |t| t as f64) - at).abs();
            sorted.sort_by(|a, b| distance(a).partial_cmp(&distance(b)).unwrap_or(std::cmp::Ordering::Equal));
            sorted.into_iter().take(2).collect()
        }
    };
    let spoken = spoken_slots(&json!({ "slots": near }), None, None);
    let said: Vec<String> = spoken["slots"].as_array().into_iter().flatten().filter_map(|x| x["when"].as_str().map(str::to_owned)).collect();
    Ok(Some(if said.is_empty() { not_offered } else { format!("That time's gone. The nearest free times are {}.", said.join(" and ")) }))
}

fn outcome(tool: &str, input: &Map<String, Value>, kind: &str, result: Value, error: Value) -> Value {
    json!({ "tool": tool, "input": Value::Object(input.clone()), "outcome": kind, "result": result, "error": error })
}

async fn step(ctx: &mut TurnContext, ports: &dyn TurnPorts, tool: &str, input: Value, out: &mut TurnResult) -> Result<Value, Error> {
    let mut input = match input {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    let refused = |input: &Map<String, Value>, code: &str, message: &str| outcome(tool, input, "refused", Value::Null, json!({ "code": code, "message": message }));
    let mut typed: Option<Map<String, Value>> = None;
    if let Some(why) = held_to(ctx, tool, &mut input, &mut typed) {
        return Ok(refused(&input, "forbidden", &why));
    }
    if tool == "choices.show" {
        let choice = ctx.definition["choices"].as_array().and_then(|c| c.iter().find(|c| Some(&c["name"]) == input.get("name")).cloned());
        let Some(choice) = choice else { return Ok(refused(&input, "invalid_input", "No such choices.")) };
        let options = choice["options"].clone();
        if !ctx.live_chat {
            return Ok(outcome(tool, &input, "done", json!({ "shown": false, "note": "Buttons show on live chat only; list the choices in words.", "options": options }), Value::Null));
        }
        for o in options.as_array().into_iter().flatten() {
            out.buttons.push(json!({ "text": o, "value": o }));
        }
        return Ok(outcome(tool, &input, "done", json!({ "shown": true, "options": options }), Value::Null));
    }
    if tool == "calendars.bookings.create" {
        if let Some(why) = offered_slot(ports, &mut input).await? {
            return Ok(refused(&input, "invalid_input", &why));
        }
    }
    let key = match tool {
        "calendars.bookings.create" => booking_key(&input),
        "calendars.bookings.reschedule" => move_key(&input),
        _ => None,
    };
    if let Some(k) = &key {
        if ctx.booked.as_ref().is_some_and(|b| b.contains(k)) {
            let message = if tool == "calendars.bookings.create" {
                "That time is already booked for them in this conversation, so it was not booked again. Tell them it is booked."
            } else {
                "That booking was already moved to that time in this conversation, so it was not moved again. Tell them it is moved."
            };
            return Ok(refused(&input, "invalid_input", message));
        }
    }
    if tool == "contacts.update" && saved_already(ctx, &input) {
        return Ok(outcome(tool, &input, "done", json!({ "unchanged": true }), Value::Null));
    }
    let keep = |ctx: &mut TurnContext, input: &Map<String, Value>| {
        if let Some(k) = &key {
            ctx.booked.get_or_insert_with(Vec::new).push(k.clone());
        }
        if tool == "contacts.update" {
            for saved in saved_keys(input) {
                ctx.booked.get_or_insert_with(Vec::new).push(saved);
            }
        }
    };
    if ports.dry_run() && !READS.contains(&tool) && !ctx.connectors.iter().any(|c| c == tool) {
        keep(ctx, &input);
        if tool == "live-ai-agents.handoff" {
            out.handoff = Some(("person".to_owned(), "would-run".to_owned()));
        }
        return Ok(outcome(tool, &input, "would-run", Value::Null, Value::Null));
    }
    if tool == "calendars.bookings.create" {
        if let Some(why) = keep_typed(ctx, ports, &mut input, &typed).await? {
            return Ok(refused(&input, "invalid_input", &why));
        }
    }
    let data = match ports.run(tool, Value::Object(input.clone())).await? {
        Ok(data) => data,
        Err((code, message)) => return Ok(refused(&input, &code, &message)),
    };
    if tool == "knowledge-bases.search" {
        let passages = data.get("passages").and_then(Value::as_array).cloned().unwrap_or_default();
        out.searches.push(passages.first().and_then(|p| p["score"].as_f64()).unwrap_or(0.0));
        for p in &passages {
            out.knowledge.push(json!({ "knowledgeBaseId": p["knowledgeBaseId"], "sourceId": p["sourceId"], "title": p["title"], "text": p["text"] }));
        }
    }
    if tool == "calendars.bookings.create" {
        out.booked = true;
    }
    keep(ctx, &input);
    if tool == "contacts.update" {
        for k in js_keys(&input) {
            if k != "id" && k != "fields" {
                out.fields_set.push(k.clone());
            }
        }
        if let Some(Value::Object(f)) = input.get("fields") {
            for k in js_keys(f) {
                out.fields_set.push(k.clone());
            }
        }
    }
    if tool == "live-ai-agents.handoff" {
        let to = data.get("agentId").and_then(Value::as_str).or_else(|| data.get("assigneeId").and_then(Value::as_str)).unwrap_or("person").to_owned();
        let kind = data.get("outcome").and_then(Value::as_str).unwrap_or("person").to_owned();
        out.handoff = Some((to, kind));
    }
    Ok(outcome(tool, &input, "done", data, Value::Null))
}
