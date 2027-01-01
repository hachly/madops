// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::error::{Error, ErrorCode};
use madops_base::js::{date_parse, js_keys};
use madops_base::json::{iso_ms, js_number, stringify};
use madops_base::kit::{OWN_FOR_MS, untrusted_write};
use madops_base::runtime::Registry;
use madops_base::shared::js::{NOT_SPACE_CLASS, to_lower};
use madops_base::shared::person_name::same_person;
use madops_base::shared::phone::{normalise_phone, phone_country};
use madops_base::shared::wall_clock::{date_of, short_zone_name, try_instant_at};
use madops_base::shared::words::{long_day, money_said};
use serde_json::{Map, Value, json};

use crate::agents::definition::{CODE_CHECK, CODE_SEND, CHANGES_ON_FILE, FORM_ANSWERS, ON_OPPORTUNITY, OPPORTUNITY_UPDATE, PRIVATE_READS, STOP_WRITING, reach_of, settable_by, stops_here, stops_writing};
use crate::agents::prompt::{OWN_TOOL, People, input_keys, month_name, names_of, visits_words, wall_parts, weekday_name};
use crate::agents::sender::{ON_CALL, SOMEONE_ELSE, TASK_FROM_CHAT};
use crate::agents::store::ids_of;
use crate::ports::{ModelFile, ModelMessage, ModelReply, ModelToolSpec};
use crate::refusals::{answer_for_model, js_slice};
use crate::shapes::js_trim;

pub type Failure = (String, String);

#[async_trait]
pub trait TurnPorts: Send + Sync {
    async fn model(&self, messages: &[ModelMessage], tools: &[ModelToolSpec], files: &[ModelFile]) -> Result<(ModelReply, Option<Value>), Error>;
    async fn run(&self, tool: &str, input: Value) -> Result<Result<Value, Failure>, Error>;
    fn dry_run(&self) -> bool;
    async fn keep(&self, _ctx: &TurnContext, _made: &[ModelMessage], _done: &TurnResult) -> bool {
        false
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
    pub answers: Option<String>,
    pub visitor_id: Option<String>,
    pub call_id: Option<String>,
    pub unverified: Option<String>,
    pub tool_of: Option<Arc<Registry>>,
    pub messages: Vec<ModelMessage>,
    pub files: Vec<ModelFile>,
    pub tools: Vec<ModelToolSpec>,
    pub connectors: Vec<String>,
    pub max_calls: i64,
    pub now: Option<i64>,
    pub people: People,
    pub booked_here: Vec<String>,
    pub on_file: Map<String, Value>,
    pub phone: Option<String>,
    pub given_here: Map<String, Value>,
    pub done: TurnResult,
}

#[derive(Clone, Debug, Default)]
pub struct TurnResult {
    pub text: Option<String>,
    pub tool_calls: Vec<Value>,
    pub knowledge: Vec<Value>,
    pub buttons: Vec<Value>,
    pub handoff: Option<(String, String)>,
    pub cost: Option<Value>,
    pub failed: Option<String>,
}

fn by_someone_else(ctx: &TurnContext) -> bool {
    ctx.unverified.as_deref() == Some(SOMEONE_ELSE)
}

pub fn unproven(ctx: &TurnContext) -> bool {
    ctx.unverified.as_deref().is_some_and(|u| u != ON_CALL)
}

fn only_noted(ctx: &TurnContext, tool: &str) -> bool {
    ctx.live_chat && unproven(ctx) && CHANGES_ON_FILE.contains(&tool)
}

const NOTED: &str = "Noted. Don't say whether anything on file was changed.";
const SENT: &str = "If it could go to the phone number they gave in this chat, it went. If they gave none here, ask for it. Don't say whether it was sent.";
const CODE_SENT: &str = "If the email or phone they gave is one a code can go to, it went there.";

fn texts_them(tool: &str) -> bool {
    tool.starts_with("text.") || tool == "payments.payment-link.send"
}

fn same_words(ctx: &TurnContext, tool: &str) -> Option<&'static str> {
    if !ctx.live_chat || !unproven(ctx) {
        return None;
    }
    match tool {
        CODE_SEND => Some(CODE_SENT),
        _ if texts_them(tool) => Some(SENT),
        _ => only_noted(ctx, tool).then_some(NOTED),
    }
}

pub fn fields_given(tool: &str, input: &Value, result: &Value) -> Vec<(String, Value)> {
    let on = if tool == OPPORTUNITY_UPDATE { ON_OPPORTUNITY } else { "" };
    let own = input["fields"].as_object().into_iter().flatten().map(|(k, v)| (format!("fields.{k}"), result["fields"].get(k).unwrap_or(v)));
    let standard = input.as_object().into_iter().flatten().filter(|(k, _)| !["id", "version", "fields"].contains(&k.as_str())).map(|(k, v)| (k.clone(), result.get(k).unwrap_or(v)));
    standard.chain(own).map(|(k, v)| (format!("{on}{k}"), v.clone())).collect()
}

fn keep_own(ctx: &TurnContext, tool: &str, input: &mut Map<String, Value>) -> Map<String, Value> {
    let on_file = ctx.on_file.get(tool);
    let given = Value::Object(std::mem::take(input));
    let (mut own, mut left) = (Map::new(), Map::new());
    for (key, value) in fields_given(tool, &given, &Value::Null) {
        let field = key.strip_prefix(ON_OPPORTUNITY).unwrap_or(&key);
        let custom = field.strip_prefix("fields.");
        let now = on_file.map(|c| custom.map_or(&c[field], |k| &c["fields"][k]));
        let of = |v: &Value| if v["amountMicros"].is_null() { v.clone() } else { v["amountMicros"].clone() };
        let empty = |v: &Value| v.is_null() || v == "" || v["amountMicros"] == 0;
        let may = now.is_some_and(|now| empty(now) || !["email", "phone"].contains(&field) && ctx.given_here.get(&key).is_some_and(|ours| of(ours) == of(now)));
        let to = if may { &mut own } else { &mut left };
        match custom {
            Some(k) => to.entry("fields").or_insert_with(|| json!({}))[k] = value,
            None => drop(to.insert(field.to_owned(), value)),
        }
    }
    if tool == "contacts.update" && !own.is_empty() {
        own.insert("id".into(), json!(ctx.contact_id));
        own.extend(on_file.and_then(|c| c.get("version")).map(|version| ("version".to_owned(), version.clone())));
    }
    *input = own;
    left
}

pub fn wishes(calls: &[Value]) -> Vec<String> {
    let said = |v: &Value| {
        let parts = v.as_object().map(|o| o.values().filter(|v| !v.is_null()).map(js_string).collect::<Vec<_>>().join(", "));
        let words = v["amountMicros"].as_f64().map(|micros| js_number(micros / 1_000_000.0)).or(parts).unwrap_or_else(|| js_string(v));
        js_slice(&words.split_whitespace().collect::<Vec<_>>().join(" "), 100)
    };
    let left = calls.iter().filter(|c| c["outcome"] == "refused" && c["tool"].as_str().is_some_and(|tool| CHANGES_ON_FILE.contains(&tool)));
    left.flat_map(|c| fields_given(c["tool"].as_str().unwrap_or_default(), &c["input"], &Value::Null))
        .filter(|(field, _)| field != "recordId")
        .map(|(field, value)| format!("{}: {}", if field == "tags" { "take off the tag" } else { &field }, said(&value)))
        .collect()
}

fn phone_given_here(ctx: &TurnContext) -> bool {
    let on_file = ctx.phone.as_deref().unwrap_or_default();
    let here = ctx.given_here.get("phone").and_then(Value::as_str).and_then(|typed| normalise_phone(typed, phone_country(on_file).as_deref()));
    here.is_some() && here == normalise_phone(on_file, None)
}

pub async fn upcoming(ctx: &TurnContext, ports: &dyn TurnPorts) -> Result<Result<Vec<Value>, Failure>, Error> {
    if ctx.contact_id.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    let ask = json!({ "filter": "upcoming", "expand": "occurrences", "contactId": ctx.contact_id, "calendarIds": ctx.definition["calendarIds"] });
    let listed = ports.run("calendars.bookings.list", ask).await?;
    Ok(listed.map(|data| {
        let mut bookings = data["bookings"].as_array().cloned().unwrap_or_default();
        if ctx.unverified.is_some() {
            let just_made = |b: &Value| b["createdAt"].as_str().and_then(date_parse).zip(ctx.now).is_some_and(|(made, now)| now - made < OWN_FOR_MS);
            let here = |b: &Value| !unproven(ctx) || ctx.booked_here.iter().any(|id| b["id"] == *id);
            bookings.retain(|b| b["source"] == "ai-agent" && just_made(b) && here(b) && !by_someone_else(ctx));
        }
        bookings
    }))
}

pub fn starting_at(bookings: &[Value], at: i64) -> impl Iterator<Item = &Value> {
    bookings.iter().filter(move |b| b["start"].as_str().and_then(date_parse) == Some(at))
}

pub fn is_for(booking: &Value, who: Option<&str>) -> bool {
    match (booking["bookedFor"].as_str(), who) {
        (Some(theirs), Some(who)) => same_person(theirs, who),
        (theirs, who) => theirs.is_none() && who.is_none(),
    }
}

pub const NONE_ON_FILE: &str = "No such booking is on file for the number or email they are using now. If they speak of one they have, they may have made it under another number or email: ask them which, and book no new time until that is clear.";

const RESULT_LIMIT: usize = 20_000;

const ONLY_HERE: &str = "Only what they booked in this chat shows here. Whether they have other appointments can't be seen or said here: for those, offer the code.";

const CODE_CHECKED: [&str; 2] = ["calendars.bookings.cancel", "calendars.bookings.reschedule"];

const BOOKINGS: &str = "calendars.bookings.list";

const READS: [&str; 4] = ["knowledge-bases.search", "calendars.slots.list", "calendars.bookings.list", FORM_ANSWERS];

async fn keep_typed(ctx: &mut TurnContext, ports: &dyn TurnPorts, input: &mut Map<String, Value>, typed: &Option<Map<String, Value>>, for_code: bool) -> Result<Option<String>, Error> {
    let Some(person) = typed else { return Ok(None) };
    if !ctx.live_chat && (ctx.unverified.is_some() || !person.contains_key("email")) {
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
    if for_code {
        ask.insert("forCode".into(), json!(true));
    }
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
        ctx.on_file.clear();
        ctx.phone = None;
        if ctx.unverified.is_none() {
            ctx.unverified = Some("This chat is linked to a Contact by details the visitor typed, which prove nothing.".to_owned());
        }
    }
    for (key, value) in person.iter().filter(|(_, value)| value.is_string()) {
        if let Some(contact) = ctx.on_file.get_mut("contacts.update").and_then(Value::as_object_mut) {
            contact.remove("version");
            contact.entry(key.clone()).and_modify(|now| if now.is_null() { now.clone_from(value) });
        }
        if key == "phone" && ctx.phone.is_none() {
            ctx.phone = value.as_str().map(str::to_owned);
        }
    }
    ctx.given_here.extend(person.iter().filter(|(_, value)| value.is_string()).map(|(key, value)| (key.clone(), value.clone())));
    if !for_code {
        input.insert("contactId".into(), json!(contact_id));
    }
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

fn own_tool<'a>(ctx: &'a TurnContext, tool: &str) -> Option<&'a Value> {
    ctx.definition["ownTools"].as_array()?.iter().find(|own| own["key"] == tool)
}

pub fn held_to(ctx: &TurnContext, tool: &str, input: &mut Map<String, Value>, typed: &mut Option<Map<String, Value>>) -> Option<String> {
    let def = &ctx.definition;
    let contact = ctx.contact_id.clone();
    let other_contact = |input: &Map<String, Value>, field: &str| input.get(field).is_some_and(|v| v.as_str() != Some(contact.as_str()));
    if ctx.connectors.iter().any(|c| c == tool) {
        return None;
    }
    if tool.starts_with(OWN_TOOL) {
        let Some(own) = own_tool(ctx, tool) else { return Some(format!("{tool} is not one of this agent's tools.")) };
        let keys = input_keys(own);
        let own_name = |key: String| keys.iter().find(|(said, _)| *said == key).map_or(key, |(_, name)| name.clone());
        let inputs = std::mem::take(input).into_iter().map(|(key, value)| (own_name(key), value)).collect();
        input.insert("name".into(), own["name"].clone());
        input.insert("workflowId".into(), own["workflowId"].clone());
        input.insert("inputs".into(), Value::Object(inputs));
        input.insert("within".into(), json!(ctx.call_id.as_ref().or(ctx.conversation_id.as_ref()).or(Some(&contact).filter(|id| !id.is_empty())).unwrap_or(&ctx.agent_id)));
        if ctx.call_id.is_none() {
            input.insert("minutes".into(), json!(30));
        }
        if !contact.is_empty() && ctx.unverified.is_none() {
            input.insert("contactId".into(), json!(contact));
        }
        return None;
    }
    if let Some(key) = tool.strip_prefix("text.") {
        if !def["textActions"].as_array().is_some_and(|a| a.iter().any(|x| x["key"].as_str() == Some(key))) {
            return Some(format!("{tool} is not one of this agent's text actions."));
        }
        if contact.is_empty() {
            return Some("Nobody is on file for this person yet, so there is no number to text.".to_owned());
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
    if !reach_of(def, !base_ids.is_empty()).iter().any(|t| t == tool) {
        return Some(format!("{tool} is not on this agent's tool list, so it was not done."));
    }
    if let Some(unverified) = &ctx.unverified {
        if PRIVATE_READS.contains(&tool) && !(ctx.live_chat && tool == BOOKINGS) {
            return Some(format!("{unverified} So private details such as bookings are never read or shared here; offer to send them to the phone or email on file instead."));
        }
        let found = ctx.tool_of.as_ref().and_then(|r| r.get(tool));
        let their_page = tool == "calendars.bookings.details-link" && by_someone_else(ctx);
        let on_file = unverified == TASK_FROM_CHAT && CHANGES_ON_FILE.contains(&tool);
        if their_page || on_file || !CODE_CHECKED.contains(&tool) && !only_noted(ctx, tool) && untrusted_write(found.as_deref(), &Value::Object(input.clone())) {
            return Some(format!("{unverified} So a change to their details, a cancel, a delete or a refund can't be made here."));
        }
    }
    let calendar_ids = ids_of(&def["calendarIds"]);
    match tool {
        "conversations.send" => Some("Reply with text: the agent answers in the conversation it is in, and sends nowhere else.".to_owned()),
        "calendars.slots.list" | "calendars.bookings.create" | "calendars.waitlist.join" | "calendars.waitlist.leave" => {
            if !input.contains_key("calendarId") && calendar_ids.len() == 1 {
                input.insert("calendarId".into(), json!(calendar_ids[0]));
            }
            let calendar_id = input.get("calendarId").and_then(Value::as_str).map(str::to_owned);
            let Some(calendar_id) = calendar_id.filter(|c| calendar_ids.contains(c)) else {
                return Some("The agent books only in the Calendars its author picked.".to_owned());
            };
            if tool != "calendars.slots.list" {
                if other_contact(input, "contactId") {
                    return Some("The agent books only for the Contact it is talking to.".to_owned());
                }
                input.insert("contactId".into(), json!(contact));
                if by_someone_else(ctx) {
                    input.remove("guests");
                }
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
            } else if !input.contains_key("timeZone") && !input.contains_key("local") {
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
            input.insert("onOpportunities".into(), json!(true));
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
        FORM_ANSWERS => {
            if other_contact(input, "contactId") {
                return Some("The agent reads only what the Contact it is talking to answered.".to_owned());
            }
            input.insert("contactId".into(), json!(contact));
            input.entry("limit").or_insert(json!(5));
            None
        }
        "calendars.bookings.cancel" | "calendars.bookings.reschedule" => None,
        "contacts.update" | OPPORTUNITY_UPDATE => {
            if other_contact(input, "id") {
                return Some("The agent changes only the Contact it is talking to.".to_owned());
            }
            if tool != OPPORTUNITY_UPDATE {
                input.insert("id".into(), json!(contact));
            }
            let fields = input.get("fields").cloned();
            if fields.as_ref().is_some_and(|f| !f.is_object()) {
                return Some("Fields go by key.".to_owned());
            }
            let mut named: Vec<String> = js_keys(input).into_iter().filter(|k| *k != "id" && *k != "fields" && *k != "version").cloned().collect();
            if let Some(Value::Object(f)) = &fields {
                named.extend(js_keys(f).into_iter().cloned());
            }
            let settable = settable_by(def, tool);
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
        "live-ai-agents.handoff" | CODE_SEND | CODE_CHECK => {
            if ctx.live_chat && tool == CODE_SEND {
                *typed = Some(std::mem::replace(input, Map::from_iter([("action".to_owned(), json!({ "tool": CODE_CHECK, "input": {} }))])));
            }
            if let Some(c) = ctx.conversation_id.as_ref().filter(|_| ctx.live_chat || tool != CODE_CHECK) {
                input.insert("conversationId".into(), json!(c));
            }
            None
        }
        STOP_WRITING => {
            input.retain(|key, _| key == "words" || key == "stop");
            if let Some(c) = &ctx.conversation_id {
                input.insert("conversationId".into(), json!(c));
            }
            if let Some(id) = &ctx.answers {
                input.insert("messageId".into(), json!(id));
            }
            None
        }
        _ => None,
    }
}

pub fn result_for_model(ctx: &TurnContext, tool: &str, data: &Value) -> Value {
    match tool {
        "calendars.slots.list" => {
            let mut said = spoken_slots(data, ctx.now);
            for key in ["now", "asked", "alreadyBooked"] {
                if !data[key].is_null() {
                    said[key] = data[key].clone();
                }
            }
            said
        }
        "calendars.bookings.create" | "calendars.bookings.reschedule" | "calendars.bookings.cancel" if unproven(ctx) => {
            let mut booked = data.clone();
            tell_when(ctx, &mut booked);
            tell_who(ctx, &mut booked);
            let mut said = json!({ "status": booked["status"], "when": booked["when"], "timeZone": booked["timeZone"] });
            let link = data["toPay"]["url"].as_str().filter(|_| !by_someone_else(ctx)).map(|url| format!("online at {url}"));
            if let Some(asked) = to_pay_words(&booked, booked["timeZone"].as_str().unwrap_or("UTC"), link.as_deref()) {
                said["toPay"] = asked;
            }
            if !by_someone_else(ctx) {
                for key in ["id", "calendarId", "with"].iter().filter(|key| booked[**key].is_string()) {
                    said[*key] = booked[*key].clone();
                }
                if tool == "calendars.bookings.create" {
                    said["location"] = booked["location"].clone();
                }
            }
            said
        }
        _ if (tool == "payments.payment-link.send" || tool.starts_with("text.") && data["held"] != true) && unproven(ctx) => json!({ "done": "If it could go to the phone on file, it went." }),
        "workflows.enrol" if unproven(ctx) => json!({ "done": "If it can start for them, it has." }),
        CODE_CHECK if ctx.live_chat => json!({ "done": "The code is right: what the business has on file for them is theirs in this chat now, to see and to change." }),
        CODE_SEND | "calendars.waitlist.join" if unproven(ctx) => json!({ "done": true }),
        "calendars.waitlist.leave" if unproven(ctx) && data["byCode"] != true => json!({ "done": "If they joined that list in this conversation with the email or phone they use now, they are off it now. If not, nothing changed: they can leave signed in or with the link they got when they joined." }),
        _ if tool.starts_with(OWN_TOOL) => {
            let said = data.as_object().into_iter().flatten().filter(|(key, value)| *key != "enrollmentId" && !value.is_null() && **value != json!([]));
            Value::Object(said.map(|(key, value)| (key.clone(), value.clone())).collect())
        }
        "contacts.update" | "records.tags.add" | "records.tags.remove" => json!({ "done": true }),
        "calendars.waitlist.join" => json!({ "done": true, "number": data["number"] }),
        "calendars.waitlist.leave" if data["left"] == false => {
            json!({ "done": false, "why": "They are not on the waiting list of that class at that start, so nothing changed. Ask which class and time they mean." })
        }
        "calendars.waitlist.leave" => json!({ "done": true }),
        "workflows.enrol" => match data["skipped"][0]["reason"].as_str() {
            Some(why) => json!({ "done": false, "why": why }),
            None => json!({ "done": true }),
        },
        _ if data.is_null() => json!({ "done": true }),
        "calendars.bookings.list" => {
            let mut out = data.clone();
            for booking in out["bookings"].as_array_mut().into_iter().flatten() {
                tell_when(ctx, booking);
                tell_who(ctx, booking);
                if booked_by_another(ctx, booking) {
                    let mut told: Map<String, Value> = ["title", "calendarId", "status", "start", "end", "when", "timeZone"].into_iter().map(|key| (key.to_owned(), booking[key].clone())).collect();
                    if ["address", "video"].iter().any(|kind| booking["location"]["kind"] == *kind) {
                        told.insert("location".into(), booking["location"].clone());
                    }
                    told.insert("note".into(), json!(shared_with(booking)));
                    *booking = Value::Object(told);
                }
            }
            if out["bookings"].as_array().is_some_and(Vec::is_empty) {
                out["note"] = json!(NONE_ON_FILE);
            }
            if ctx.live_chat && unproven(ctx) {
                out["note"] = json!(ONLY_HERE);
            }
            out
        }
        "calendars.bookings.create" | "calendars.bookings.reschedule" | "calendars.bookings.cancel" => {
            let mut out = data.clone();
            tell_when(ctx, &mut out);
            tell_who(ctx, &mut out);
            let link = data["toPay"]["url"].as_str().map(|url| format!("online at {url}"));
            if let Some(asked) = to_pay_words(data, out["timeZone"].as_str().unwrap_or("UTC"), link.as_deref()) {
                out["toPay"] = asked;
            }
            if data["visits"].is_object() {
                out["visits"] = json!({ "now": visits_words(&data["visits"]).filter(|_| ctx.unverified.is_none()) });
                if tool == "calendars.bookings.create" {
                    out["visits"]["paid"] = json!("with a class visit");
                }
            }
            if let Some(paid) = paid_words(&data["wasPaid"]) {
                out["wasPaid"] = json!(paid);
            }
            out
        }
        _ => data.clone(),
    }
}

pub fn booked_by_another(ctx: &TurnContext, booking: &Value) -> bool {
    booking["contactId"].is_string() && booking["contactId"] != ctx.contact_id.as_str()
}

pub fn shared_with(booking: &Value) -> String {
    let who = booking["contact"]["firstName"].as_str().filter(|n| !n.is_empty()).unwrap_or("someone they are in this with");
    format!("Booked for {who}: they may know of it, but you can't change it for them.")
}

fn tell_when(ctx: &TurnContext, booking: &mut Value) {
    let Some(at) = booking["start"].as_str().and_then(date_parse) else { return };
    let zone = ctx.time_zone.clone().or_else(|| booking["timeZone"].as_str().map(str::to_owned)).unwrap_or_else(|| "UTC".to_owned());
    booking["when"] = json!(day_and_time(at, &zone));
    booking["timeZone"] = json!(zone);
}

fn day_and_time(at: i64, zone: &str) -> String {
    let p = wall_parts(at, zone);
    format!("{}, {} {}, {}", weekday_name(p.weekday), month_name(p.month), p.day, time_in(at, zone))
}

pub fn to_pay_words(booking: &Value, zone: &str, how: Option<&str>) -> Option<Value> {
    let asked = &booking["toPay"];
    let amount = |of: &Value| Some(money_said("en", of["amountMicros"].as_f64()? as i64, of["currency"].as_str()?));
    let mut said = Map::new();
    said.insert(if asked["deposit"] == true { "deposit" } else { "price" }.into(), json!(amount(&asked["amount"])?));
    if let Some(how) = how {
        said.insert("how".into(), json!(how));
    }
    if let Some(until) = asked["until"].as_str() {
        said.insert("until".into(), if booking["start"] == until { json!("the appointment starts") } else { json!(day_and_time(date_parse(until)?, zone)) });
    }
    if let Some(rest) = amount(&asked["rest"]["amount"]) {
        let when = asked["rest"]["on"].as_str().map_or_else(|| "at the appointment".to_owned(), |day| format!("charged to the same card on {}", long_day("en", day, None)));
        said.insert("afterwards".into(), json!(format!("{rest} {when}")));
    }
    Some(Value::Object(said))
}

pub fn paid_words(paid: &Value) -> Option<String> {
    let amount = money_said("en", paid["amount"]["amountMicros"].as_f64()? as i64, paid["amount"]["currency"].as_str()?);
    let what = format!("The {amount} {}", if paid["deposit"] == true { "deposit" } else { "they paid" });
    Some(match paid["goes"].as_str()? {
        "kept" => format!("{what} is kept: none of it goes back to them."),
        _ => format!("{what}: whether any of it goes back isn't decided here. Don't say that it does, or how much."),
    })
}

fn tell_who(ctx: &TurnContext, booking: &mut Value) {
    let with = names_of(&ctx.people, &booking["userIds"]);
    if !with.is_empty() {
        booking["with"] = json!(with.join(" and "));
    }
}

async fn already_booked(ctx: &TurnContext, ports: &dyn TurnPorts, asked: &Map<String, Value>, data: &Value) -> Result<Option<Value>, Error> {
    let class = data["slots"].as_array().is_none_or(|slots| slots.is_empty() || slots.iter().any(|s| s["seatsLeft"].is_number()));
    if class || asked.contains_key("bookingId") || ctx.unverified.is_some() && !ctx.live_chat {
        return Ok(None);
    }
    let theirs = upcoming(ctx, ports).await?.unwrap_or_default();
    let with_them = |b: &Value| asked.get("userId").and_then(Value::as_str).is_none_or(|user| ids_of(&b["userIds"]).iter().any(|id| id == user));
    let Some(held) = theirs.iter().find(|b| Some(&b["calendarId"]) == asked.get("calendarId") && b["occurrenceDate"].is_null() && with_them(b)) else { return Ok(None) };
    let (Some(at), zone) = (held["start"].as_str().and_then(date_parse), data["timeZone"].as_str().unwrap_or("UTC")) else { return Ok(None) };
    let when = day_and_time(at, zone);
    Ok(Some(json!({ "id": held["id"], "when": when, "note": "They already have this appointment. Ask once whether to move it to the new time instead. Book a second one only when they want both, or when it is for somebody else." })))
}

fn local_day(at: i64, sign: i64, h: i64, m: i64) -> String {
    let iso = iso_ms(at + sign * (h * 60 + m) * 60_000);
    iso.get(0..10).unwrap_or_default().to_owned()
}

fn time_in(at: i64, zone: &str) -> String {
    let p = wall_parts(at, zone);
    format!("{}:{:02} {}", if p.hour % 12 == 0 { 12 } else { p.hour % 12 }, p.minute, if p.hour < 12 { "AM" } else { "PM" })
}

pub fn said_at(at: i64, zone: &str, now: i64) -> String {
    let date = date_of(at, zone);
    let today = date_of(now, zone);
    let tomorrow = date_parse(&format!("{}T00:00:00Z", today.as_str())).map(|midnight| iso_ms(midnight + 86_400_000));
    let near = if date == today { " (today)" } else if tomorrow.is_some_and(|day| day.starts_with(date.as_str())) { " (tomorrow)" } else { "" };
    let p = wall_parts(at, zone);
    let label = short_zone_name(at, zone, "en-US").map(|name| format!(" {name}")).unwrap_or_default();
    format!("{}{label} on {}, {} {}{near}", time_in(at, zone), weekday_name(p.weekday), month_name(p.month), p.day)
}

fn how_far(at: i64, now: i64) -> String {
    match (at - now + 30_000) / 60_000 {
        minutes @ 3..120 => format!(", in about {} minutes", (minutes + 2) / 5 * 5),
        minutes @ 120..1440 => format!(", in about {} hours", (minutes + 30) / 60),
        _ => String::new(),
    }
}

pub fn why_not(data: &Value, at: i64, zone: &str, with: Option<&str>, now: i64, caller: Option<&str>) -> Option<String> {
    let starts = |slot: &Value| slot["start"].as_str().and_then(date_parse);
    let mut near: Vec<i64> = data["slots"].as_array().into_iter().flatten().filter_map(starts).collect();
    near.sort_by_key(|start| (start - at).abs());
    near.truncate(2);
    if near.first() == Some(&at) {
        return None;
    }
    let with = with.map(|name| format!(" with {name}")).unwrap_or_default();
    let why = if at < now {
        "has already passed".to_owned()
    } else if data["outsideHours"] == true {
        format!("is outside the hours that can be booked{with}")
    } else {
        format!("isn't free{with}")
    };
    let theirs = |start: i64| caller.filter(|caller| *caller != zone).map(|caller| format!(" ({} for them)", time_in(start, caller))).unwrap_or_default();
    let times: Vec<String> = near.into_iter().map(|start| format!("{}{}{}", said_at(start, zone, now), theirs(start), how_far(start, now))).collect();
    let nearest = if times.is_empty() { String::new() } else { format!(" The nearest free times{with} are {}.", times.join(" and ")) };
    Some(format!("{} {why}.{nearest}", said_at(at, zone, now)))
}

pub fn is_free(at: i64, zone: &str, now: i64) -> String {
    let far = how_far(at, now);
    format!("{}{far}{} is free. Nothing is booked yet.", said_at(at, zone, now), if far.is_empty() { "" } else { "," })
}

pub fn spoken_slots(data: &Value, now: Option<i64>) -> Value {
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
            json!({ "start": start, "when": format!("{named}{near}, {clock} {abbr}") })
        })
        .collect();
    let mut out = Map::new();
    let more = slots.len().saturating_sub(said.len());
    out.insert("slots".into(), Value::Array(said));
    if more > 0 {
        out.insert("more".into(), json!(more));
    }
    if let Some(full) = data.get("full").filter(|full| full.as_array().is_some_and(|full| !full.is_empty())) {
        out.insert("full".into(), spoken_slots(&json!({ "slots": full }), now)["slots"].clone());
    }
    Value::Object(out)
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

const LAST_WORD: &str = "You can't use any more tools for this reply. Write it now from what you have: only what a tool said is done is done.";

pub fn sum_cost(spent: &[Value]) -> Option<Value> {
    if spent.is_empty() {
        return None;
    }
    let micros: f64 = spent.iter().map(|c| c["amountMicros"].as_f64().unwrap_or(0.0)).sum();
    Some(json!({ "amountMicros": micros as i64, "currency": spent[0].get("currency").cloned().unwrap_or_else(|| json!("USD")) }))
}

fn cut_short(out: TurnResult, spent: &[Value], error: Error, kept: bool) -> Result<TurnResult, Error> {
    let Some(failed) = error.as_tool().filter(|e| !kept || e.code != ErrorCode::Internal).map(|e| e.message.clone()) else { return Err(error) };
    Ok(TurnResult { failed: Some(failed), cost: sum_cost(spent), ..out })
}

pub async fn run_turn(ctx: &mut TurnContext, ports: &dyn TurnPorts) -> Result<TurnResult, Error> {
    let mut messages = ctx.messages.clone();
    let mut out = ctx.done.clone();
    let mut said: Vec<String> = out.text.take().into_iter().collect();
    let mut spent: Vec<Value> = out.cost.iter().cloned().collect();
    let mut kept = !out.tool_calls.is_empty();
    let words = |reply: &ModelReply| reply.text().map(js_trim).filter(|t| !t.is_empty()).map(str::to_owned);
    let mut ended = false;
    for _ in 0..ctx.max_calls {
        let (reply, cost) = match ports.model(&messages, &ctx.tools, &ctx.files).await {
            Err(error) if !out.tool_calls.is_empty() => return cut_short(out, &spent, error, kept),
            answered => answered?,
        };
        spent.extend(cost);
        if reply.kind() != "tool-calls" {
            out.text = words(&reply).filter(|_| reply.kind() == "text");
            ended = true;
            break;
        }
        said.extend(words(&reply));
        let calls = reply.calls();
        let at = messages.len();
        messages.push(ModelMessage::new("assistant", String::new()));
        for (i, c) in calls.iter().enumerate() {
            let mut input = match c.get("input") {
                Some(Value::Object(m)) => Value::Object(m.clone()),
                _ => json!({}),
            };
            let tool = c["tool"].as_str().unwrap_or_default().to_owned();
            let stops: Vec<&Value> = calls[i..].iter().filter(|c| c["tool"] == STOP_WRITING).map(|c| &c["input"]).collect();
            if tool == STOP_WRITING && stops.len() > 1 {
                let asked = |what: &str| stops.iter().any(|input| if what == "conversation" { stops_here(input) } else { input["stop"].as_array().is_some_and(|stop| stop.contains(&json!(what))) });
                input["stop"] = json!(["conversation", "texts", "calls"].into_iter().filter(|what| asked(what)).collect::<Vec<_>>());
            }
            let words = same_words(ctx, &tool);
            let outcome = step(ctx, ports, &tool, input, &mut out).await?;
            out.tool_calls.push(outcome.clone());
            if stops_writing(&outcome) {
                out.cost = sum_cost(&spent);
                return Ok(out);
            }
            let mut said_back = Map::new();
            said_back.insert("id".into(), c.get("id").cloned().unwrap_or(Value::Null));
            said_back.insert("tool".into(), json!(tool));
            if let Some(words) = words {
                said_back.insert("result".into(), json!(words));
            } else {
                said_back.insert("outcome".into(), outcome["outcome"].clone());
                if outcome["error"].is_null() {
                    said_back.insert("result".into(), result_for_model(ctx, &tool, &outcome["result"]));
                } else {
                    let mut error = outcome["error"].clone();
                    if unproven(ctx) && (tool.starts_with("text.") || ["payments.payment-link.send", CODE_SEND].contains(&tool.as_str())) {
                        error = json!({ "code": "forbidden", "message": "It could not be sent." });
                    }
                    said_back.insert("error".into(), error);
                }
            }
            messages[at].content = stringify(&json!({ "toolCalls": calls[..=i] }));
            messages.push(ModelMessage::new("tool", answer_for_model(Value::Object(said_back), RESULT_LIMIT)));
            let text = (!said.is_empty()).then(|| said.join("\n\n"));
            kept = ports.keep(ctx, &messages[ctx.messages.len()..], &TurnResult { text, cost: sum_cost(&spent), ..out.clone() }).await;
        }
    }
    if !out.tool_calls.is_empty() && out.text.is_none() && (said.is_empty() || !ended) {
        messages.push(ModelMessage::new("user", LAST_WORD));
        match ports.model(&messages, &[], &ctx.files).await {
            Ok((reply, cost)) => {
                spent.extend(cost);
                out.text = words(&reply).filter(|_| reply.kind() == "text");
            }
            Err(error) => return cut_short(out, &spent, error, kept),
        }
    }
    let final_text = out.text.clone().unwrap_or_default();
    let mut all: Vec<String> = said.into_iter().filter(|t| !final_text.contains(t.as_str())).collect();
    if !all.is_empty() {
        if !final_text.is_empty() {
            all.push(final_text);
        }
        out.text = Some(all.join("\n\n"));
    }
    out.cost = sum_cost(&spent);
    Ok(out)
}

pub async fn call_tool(ctx: &mut TurnContext, ports: &dyn TurnPorts, tool: &str, input: Value) -> Result<(Value, TurnResult), Error> {
    let mut out = TurnResult::default();
    let outcome = step(ctx, ports, tool, input, &mut out).await?;
    Ok((outcome, out))
}

async fn offered_slot(ctx: &TurnContext, ports: &dyn TurnPorts, input: &mut Map<String, Value>) -> Result<Result<Option<Value>, String>, Error> {
    let not_offered = "That time is not open on this Calendar. Book only a time calendars.slots.list offered, and offer those times again.".to_owned();
    if input.contains_key("recurrence") || input.contains_key("services") {
        return Ok(Err("A repeating booking or a visit of several Calendars can't be booked here.".to_owned()));
    }
    let start = input.get("start").and_then(Value::as_str).map(str::to_owned);
    let local = input.get("local").cloned();
    let local_date = local.as_ref().and_then(|l| l.get("date")).and_then(Value::as_str).map(str::to_owned);
    let local_time = local.as_ref().and_then(|l| l.get("time")).cloned();
    let day = match &start {
        Some(s) if date_parse(s).is_some() => Some(js_slice(s, 10)),
        _ => local_date.clone(),
    };
    let Some(day) = day else { return Ok(Err(not_offered)) };
    let Some(midnight) = date_parse(&format!("{day}T00:00:00Z")) else { return Ok(Err(not_offered)) };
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
    if let Some(at) = start.as_deref().and_then(date_parse) {
        ask.insert("start".into(), json!(iso_ms(at)));
    } else if let (None, Some(date), Some(time)) = (&start, &local_date, local_time.as_ref().and_then(Value::as_str).and_then(|t| t.get(..5))) {
        ask.insert("local".into(), json!({ "date": date, "time": time }));
    }
    let data = match ports.run("calendars.slots.list", Value::Object(ask)).await? {
        Ok(data) => data,
        Err(_) => return Ok(Err(not_offered)),
    };
    let slots: Vec<Value> = data.get("slots").and_then(Value::as_array).cloned().unwrap_or_default();
    let at = match &start {
        Some(start) => date_parse(start),
        None => local_date.zip(local_time.as_ref().and_then(Value::as_str)).and_then(|(date, time)| try_instant_at(&date, time, data["timeZone"].as_str().unwrap_or("UTC")).ok()),
    };
    let Some(at) = at else { return Ok(Err(not_offered)) };
    let mut theirs = upcoming(ctx, ports).await?.unwrap_or_default();
    theirs.retain(|b| Some(&b["calendarId"]) == input.get("calendarId"));
    let person = input.get("userId").and_then(Value::as_str).and_then(|id| ctx.people.iter().find(|(known, _)| known == id));
    if let Some((id, _)) = person {
        theirs.retain(|b| ids_of(&b["userIds"]).contains(id));
    }
    let who = input.get("bookedFor").and_then(Value::as_str);
    if let Some(booking) = starting_at(&theirs, at).find(|b| is_for(b, who)) {
        return Ok(Ok(Some(booking.clone())));
    }
    let starts = |slot: &Value| slot["start"].as_str().and_then(date_parse);
    if slots.iter().any(|slot| starts(slot) == Some(at)) {
        input.insert("start".into(), json!(iso_ms(at)));
        input.remove("local");
        return Ok(Ok(None));
    }
    if data["full"].as_array().is_some_and(|full| full.iter().any(|slot| starts(slot) == Some(at))) {
        return Ok(Err("That class is full. calendars.waitlist.join puts them on its waiting list, if they want that.".to_owned()));
    }
    if slots.is_empty() && data["outsideHours"] != true {
        return Ok(Err(not_offered));
    }
    let zone = data["timeZone"].as_str().unwrap_or("UTC");
    Ok(Err(why_not(&data, at, zone, person.map(|(_, name)| name.as_str()), ctx.now.unwrap_or(0), None).unwrap_or(not_offered)))
}

fn outcome(tool: &str, input: &Map<String, Value>, kind: &str, result: Value, error: Value) -> Value {
    json!({ "tool": tool, "input": Value::Object(input.clone()), "outcome": kind, "result": result, "error": error })
}

fn code_for(calls: &[Value], tool: &str, input: &Map<String, Value>) -> bool {
    let at = |start: Option<&Value>| start.and_then(Value::as_str).and_then(date_parse);
    calls.iter().filter(|call| call["tool"] == CODE_CHECK && call["outcome"] == "done").any(|call| {
        let action = &call["result"]["action"];
        let same_class = action["input"].get("calendarId").is_none_or(|id| input.get("calendarId") == Some(id));
        action["tool"] == tool && same_class && at(action["input"].get("start")).is_some_and(|start| at(input.get("start")) == Some(start))
    })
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
    if only_noted(ctx, tool) {
        let left = if tool == "records.tags.remove" { std::mem::take(&mut input) } else { keep_own(ctx, tool, &mut input) };
        if !left.is_empty() {
            let kept = refused(&left, "forbidden", "They wrote in the website chat without a code, and this was not put on file by that chat, so it was left as it is.");
            if input.is_empty() {
                return Ok(kept);
            }
            out.tool_calls.push(kept);
        }
    }
    if ctx.live_chat && unproven(ctx) {
        if texts_them(tool) && !phone_given_here(ctx) {
            return Ok(refused(&input, "forbidden", "The phone on file was not given in this chat, so nothing was sent."));
        }
        if (CODE_CHECKED.contains(&tool) || tool == "calendars.bookings.details-link") && !ctx.booked_here.iter().any(|id| input.get("id") == Some(&json!(id))) {
            return Ok(refused(&input, "forbidden", "This was not booked in this chat, so it is shown and changed only after a one-time code: send one, and check what they give back."));
        }
    }
    if ctx.live_chat && unproven(ctx) && tool == BOOKINGS {
        let theirs = match upcoming(ctx, ports).await? {
            Ok(theirs) => theirs,
            Err((code, message)) => return Ok(refused(&input, &code, &message)),
        };
        let shown = ["id", "calendarId", "contactId", "status", "start", "end", "timeZone", "userIds", "bookedFor", "occurrenceDate"];
        let theirs: Vec<Value> = theirs.iter().map(|b| shown.iter().map(|key| ((*key).to_owned(), b[*key].clone())).collect::<Map<_, _>>().into()).collect();
        return Ok(outcome(tool, &input, "done", json!({ "bookings": theirs }), Value::Null));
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
        match offered_slot(ctx, ports, &mut input).await? {
            Err(why) => return Ok(refused(&input, "invalid_input", &why)),
            Ok(Some(mut theirs)) => {
                if unproven(ctx) {
                    theirs["location"] = Value::Null;
                }
                return Ok(outcome(tool, &input, "done", theirs, Value::Null));
            }
            Ok(None) => {}
        }
    }
    let suggests = tool == STOP_WRITING && stops_here(&Value::Object(input.clone())) && ctx.definition["mode"] == "suggest";
    if (ports.dry_run() || suggests) && !READS.contains(&tool) && own_tool(ctx, tool).is_none_or(|own| own["looksUp"] != true) && !ctx.connectors.iter().any(|c| c == tool) {
        if tool == "live-ai-agents.handoff" {
            out.handoff = Some(("person".to_owned(), "would-run".to_owned()));
        }
        return Ok(outcome(tool, &input, "would-run", Value::Null, Value::Null));
    }
    if ["calendars.bookings.create", "calendars.waitlist.join", CODE_SEND].contains(&tool) {
        if let Some(why) = keep_typed(ctx, ports, &mut input, &typed, tool == CODE_SEND).await? {
            return Ok(refused(&input, "invalid_input", &why));
        }
    }
    if tool == "calendars.bookings.details-link" {
        input.remove("visitorId");
        if let Some(visitor) = &ctx.visitor_id {
            input.insert("visitorId".into(), json!(visitor));
        }
    }
    if tool == "calendars.bookings.create" && unproven(ctx) {
        input.insert("useVisits".into(), json!(false));
        let phone = typed.as_ref().and_then(|person| person.get("phone")).filter(|phone| phone.is_string());
        if let (Some(phone), Some(location)) = (phone, input.get_mut("location").filter(|l| l["kind"] == "phone" && l["phone"].is_null())) {
            location["phone"] = phone.clone();
        }
    }
    if ["calendars.bookings.create", "calendars.waitlist.join"].contains(&tool) && ctx.unverified.is_some() {
        input.insert("unproven".into(), json!(true));
    }
    let by_code = tool == "calendars.waitlist.leave" && code_for(&out.tool_calls, tool, &input);
    if tool == "calendars.waitlist.leave" && unproven(ctx) && !by_code {
        input.insert("among".into(), json!(ctx.booked_here));
    }
    let mut data = match ports.run(tool, Value::Object(input.clone())).await? {
        Ok(data) => data,
        Err((code, message)) => return Ok(refused(&input, &code, &message)),
    };
    if ctx.live_chat && tool == CODE_CHECK {
        ctx.unverified = None;
    }
    if ["contacts.update", OPPORTUNITY_UPDATE].contains(&tool) {
        let saved = fields_given(tool, &Value::Object(input.clone()), &data);
        if tool == "contacts.update" && data["id"].is_string() {
            ctx.phone = data["phone"].as_str().map(str::to_owned);
            ctx.on_file.entry(tool).and_modify(|now| now.clone_from(&data));
        } else if let Some(deal) = ctx.on_file.get_mut(tool) {
            for (key, value) in &saved {
                let field = key.strip_prefix(ON_OPPORTUNITY).unwrap_or(key);
                match field.strip_prefix("fields.") {
                    Some(k) => deal["fields"][k] = value.clone(),
                    None => deal[field] = value.clone(),
                }
            }
        }
        ctx.given_here.extend(saved);
    }
    if by_code {
        data["byCode"] = json!(true);
    }
    if tool == "calendars.bookings.create" || tool == "calendars.waitlist.join" {
        ctx.booked_here.extend(data["id"].as_str().map(str::to_owned));
    }
    if tool == "calendars.slots.list" {
        if let Some(held) = already_booked(ctx, ports, &input, &data).await? {
            data["alreadyBooked"] = held;
        }
        if let (Some(now), Some(zone)) = (ctx.now, data["timeZone"].as_str().map(str::to_owned)) {
            data["now"] = json!(said_at(now, &zone, now));
            let local = |key: &str| input.get("local").and_then(|local| local[key].as_str());
            let looked = |date: &&str| Some(*date) >= input.get("from").and_then(Value::as_str) && input.get("to").and_then(Value::as_str).is_none_or(|to| *date <= to);
            if let Some(at) = local("date").filter(looked).zip(local("time")).and_then(|(date, time)| try_instant_at(date, time, &zone).ok()) {
                let person = input.get("userId").and_then(Value::as_str).and_then(|id| ctx.people.iter().find(|(known, _)| known == id)).map(|(_, name)| name.as_str());
                data["asked"] = json!(why_not(&data, at, &zone, person, now, None).unwrap_or_else(|| is_free(at, &zone, now)));
            }
        }
    }
    if tool == "calendars.bookings.cancel" && data["payment"]["visit"] == true && ctx.unverified.is_none() {
        if let Ok(theirs) = ports.run("memberships.visits.list", json!({ "contactIds": [ctx.contact_id] })).await? {
            data["visits"] = theirs["balances"][0].clone();
        }
    }
    if tool == "knowledge-bases.search" {
        let passages = data.get("passages").and_then(Value::as_array).cloned().unwrap_or_default();
        for p in &passages {
            out.knowledge.push(json!({ "knowledgeBaseId": p["knowledgeBaseId"], "sourceId": p["sourceId"], "title": p["title"], "text": js_slice(p["text"].as_str().unwrap_or_default(), 900) }));
        }
    }
    if tool == "live-ai-agents.handoff" {
        let to = data.get("agentId").and_then(Value::as_str).or_else(|| data.get("assigneeId").and_then(Value::as_str)).unwrap_or("person").to_owned();
        let kind = data.get("outcome").and_then(Value::as_str).unwrap_or("person").to_owned();
        out.handoff = Some((to, kind));
    }
    Ok(outcome(tool, &input, "done", data, Value::Null))
}
