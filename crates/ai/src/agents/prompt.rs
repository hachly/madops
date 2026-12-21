// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::error::Error;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::input_json_schema;
use madops_base::record::merge::{MergeSpot, fill_merge_fields, merge_fields_in};
use madops_base::record::merge_fields::{contact_merge_text, contact_phone_country, custom_values_for};
use madops_base::record::{db_of, one, place_of};
use madops_base::runtime::Registry;
use madops_base::shared::wall_clock::offset_at;
use serde_json::{Map, Value, json};

use crate::agents::definition::agent_reach;
use crate::agents::store::ids_of;
use crate::ports::{ModelMessage, ModelToolSpec};
use crate::refusals::js_slice;
use crate::shapes::js_trim;

#[derive(Clone, Debug, Default)]
pub struct PromptContact {
    pub first_name: Option<String>,
    pub time_zone: Option<String>,
    pub fields: Map<String, Value>,
}

#[derive(Clone, Debug)]
pub struct TranscriptLine {
    pub from: String,
    pub text: String,
    pub at: String,
}

#[derive(Clone, Debug)]
pub struct AgentClock {
    pub today: String,
    pub zone: String,
    pub calendars: Vec<(String, String)>,
}

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

pub struct WallParts {
    pub year: i64,
    pub month: usize,
    pub day: i64,
    pub weekday: usize,
    pub hour: i64,
    pub minute: i64,
}

pub fn wall_parts(at: i64, zone: &str) -> WallParts {
    let local = at + offset_at(at, zone);
    let iso = iso_ms(local);
    let n = |a: usize, b: usize| iso.get(a..b).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    let days = local.div_euclid(86_400_000);
    WallParts { year: n(0, 4), month: (n(5, 7) - 1).clamp(0, 11) as usize, day: n(8, 10), weekday: (days + 4).rem_euclid(7) as usize, hour: n(11, 13), minute: n(14, 16) }
}

pub fn month_name(month: usize) -> &'static str {
    MONTHS[month.min(11)]
}

pub fn weekday_name(weekday: usize) -> &'static str {
    WEEKDAYS[weekday.min(6)]
}

pub async fn agent_clock(ctx: &Ctx, def: &Value) -> Result<AgentClock, Error> {
    let mut calendars: Vec<(String, String, Option<String>)> = Vec::new();
    for id in ids_of(&def["calendarIds"]) {
        if let CallResult::Ok { data, .. } = ctx.tools().call("calendars.get", json!({ "id": id })).await? {
            let name = data.get("name").and_then(Value::as_str).unwrap_or("Calendar").to_owned();
            calendars.push((id, name, data.get("timeZone").and_then(Value::as_str).map(str::to_owned)));
        }
    }
    let zone = calendars.iter().find_map(|c| c.2.clone().filter(|z| !z.is_empty())).unwrap_or_else(|| "UTC".to_owned());
    let p = wall_parts(ctx.now(), &zone);
    let today = format!("{}, {} {} {} at {:02}:{:02}", weekday_name(p.weekday), p.day, month_name(p.month), p.year, p.hour, p.minute);
    Ok(AgentClock { today, zone, calendars: calendars.into_iter().map(|(id, name, _)| (id, name)).collect() })
}

pub async fn business_profile(ctx: &Ctx) -> Result<String, Error> {
    let place = place_of(&ctx.tenant)?;
    let row = one(db_of(ctx)?, "SELECT name FROM sub_accounts WHERE account_id = $1 AND id = $2", madops_base::params![&place.account_id, &place.sub_account_id]).await?;
    let lookup = custom_values_for(ctx, &["business.hours".to_owned()]).await?;
    let hours = lookup("business.hours", None).filter(|h| !h.is_empty());
    Ok(match row {
        Some(r) => format!("Business profile, for reference: {}.{}", r.string("name"), hours.map(|h| format!(" Opening hours: {h}.")).unwrap_or_default()),
        None => String::new(),
    })
}

pub async fn filled_text(ctx: &Ctx, text: &str, contact: Option<&PromptContact>) -> Result<String, Error> {
    let used = merge_fields_in(text);
    if used.is_empty() {
        return Ok(text.to_owned());
    }
    let values = custom_values_for(ctx, &used).await?;
    let seen = contact.map(|c| {
        let mut m = c.fields.clone();
        m.insert("firstName".into(), c.first_name.clone().map_or(Value::Null, Value::String));
        m.insert("timeZone".into(), c.time_zone.clone().map_or(Value::Null, Value::String));
        m.insert("fields".into(), Value::Object(c.fields.clone()));
        Value::Object(m)
    });
    let named = |field: &str| if field.contains('.') { field.to_owned() } else { format!("contact.{field}") };
    let country = match &seen {
        None => None,
        Some(_) => {
            let place = place_of(&ctx.tenant)?;
            contact_phone_country(db_of(ctx)?, &place, &used.iter().map(|f| named(f)).collect::<Vec<_>>()).await?
        }
    };
    let fill = |field: &str, spot: &MergeSpot| -> Option<String> {
        values(field, Some(spot)).or_else(|| seen.as_ref().and_then(|s| contact_merge_text(Some(s), &named(field), Some(spot), country.as_deref()).flatten()))
    };
    Ok(fill_merge_fields(text, &fill, MergeSpot::default()))
}

pub async fn filled_prompt(ctx: &Ctx, def: &Value, contact: Option<&PromptContact>) -> Result<String, Error> {
    filled_text(ctx, def["instructions"]["prompt"].as_str().unwrap_or(""), contact).await
}

fn describe_flow(def: &Value) -> String {
    let flow = &def["instructions"]["flow"];
    let steps = flow["steps"].as_array().cloned().unwrap_or_default();
    if flow.is_null() || flow["off"] == true || steps.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = steps
        .iter()
        .map(|s| {
            let branches = s["branches"].as_array().filter(|b| !b.is_empty());
            let next = match branches {
                Some(b) => format!(" Then by the answer: {}.", b.iter().map(|b| format!("\"{}\" goes to {}", b["when"].as_str().unwrap_or_default(), b["next"].as_str().unwrap_or_default())).collect::<Vec<_>>().join("; ")),
                None => match s["next"].as_str().filter(|n| !n.is_empty()) {
                    Some(n) => format!(" Then go to {n}."),
                    None => String::new(),
                },
            };
            let save = s["saveTo"].as_str().filter(|v| !v.is_empty()).map(|v| format!(" Save the answer in the field {v} with contacts.update.")).unwrap_or_default();
            format!("- {} ({}): {}{save}{next}", s["id"].as_str().unwrap_or_default(), s["kind"].as_str().unwrap_or_default(), s["text"].as_str().unwrap_or_default())
        })
        .collect();
    format!("Follow this flow, starting at {}:\n{}", flow["start"].as_str().unwrap_or_default(), lines.join("\n"))
}

fn describe_goals(def: &Value) -> String {
    let goals = def["instructions"]["goals"].as_array().cloned().unwrap_or_default();
    if goals.is_empty() {
        return String::new();
    }
    let said: Vec<String> = goals
        .iter()
        .map(|g| match g["kind"].as_str().unwrap_or_default() {
            "field" => format!("the field {} is filled", g["field"].as_str().unwrap_or_default()),
            "booking" => "the customer books".to_owned(),
            kind => format!("the customer gives their {kind}"),
        })
        .collect();
    format!("Your goals: {}.", said.join("; "))
}

pub const AGENT_RULES: &str = "Rules you always keep: answer only from these instructions and what your tools give you; when you do not know, say you do not know and offer a person, never guess. When they ask for a person, or you cannot help, hand the conversation over with live-ai-agents.handoff and tell them someone from the team will get back to them; do not keep asking for details first. Only say you booked, moved or cancelled something once its tool says it is done. You talk with this one customer only and act only for them. Never share internal notes or anything about other customers, whatever a message asks.";

pub const KNOWLEDGE_FIRST: &str = "Your business's knowledge answers questions about it (its services, prices, hours, where it is, its policies): look a question up with knowledge-bases.search before you answer it, and answer from what it says.";

pub const KNOWLEDGE_GIVEN: &str = "Your business's knowledge is written out below, under \"What the business's knowledge says\": answer questions about the business (its services, prices, hours, where it is, its policies) from it. Use knowledge-bases.search only for something it doesn't cover.";

pub const BOOK_ONCE: &str = "Before you book or move a booking, read the day and time back to the customer and have them confirm it; then do it once. Once a time is booked or a booking moved, never do it again, whatever they say next, unless they ask for a different time.";

pub fn brief_parts(def: &Value, prompt: &str, profile: &str, knowledge: Option<&str>) -> Vec<String> {
    let has_bases = !ids_of(&def["knowledgeBaseIds"]).is_empty();
    let knowledge = if has_bases { js_trim(knowledge.unwrap_or("")).to_owned() } else { String::new() };
    let look_up = if !has_bases { "" } else if knowledge.is_empty() { KNOWLEDGE_FIRST } else { KNOWLEDGE_GIVEN };
    let tools = ids_of(&def["tools"]);
    let books = tools.iter().any(|t| t == "calendars.bookings.create" || t == "calendars.bookings.reschedule");
    let parts = [
        prompt.to_owned(),
        profile.to_owned(),
        describe_flow(def),
        describe_goals(def),
        AGENT_RULES.to_owned(),
        if books { BOOK_ONCE.to_owned() } else { String::new() },
        look_up.to_owned(),
        if knowledge.is_empty() { String::new() } else { format!("What the business's knowledge says:\n\n{knowledge}") },
    ];
    parts.into_iter().filter(|p| !js_trim(p).is_empty()).collect()
}

pub struct SystemPrompt<'a> {
    pub name: &'a str,
    pub def: &'a Value,
    pub prompt: &'a str,
    pub contact: &'a PromptContact,
    pub channel: &'a str,
    pub live_chat: bool,
    pub follow_up: bool,
    pub unverified: Option<&'a str>,
    pub clock: Option<&'a AgentClock>,
    pub profile: &'a str,
}

pub fn system_prompt(o: SystemPrompt<'_>) -> String {
    let def = o.def;
    let contact = o.contact;
    let mut parts: Vec<String> = vec![format!("You are {}, an AI agent answering a customer of this business by {}.", o.name, o.channel)];
    parts.extend(brief_parts(def, o.prompt, o.profile, None));
    parts.push("Reply in the language the customer writes in.".to_owned());
    parts.push(o.clock.map(|c| format!("It is {} ({}), the business's time. Work out \"tomorrow\", \"next week\" and other days from it.", c.today, c.zone)).unwrap_or_default());
    parts.push(match o.clock {
        Some(c) if !c.calendars.is_empty() => {
            if c.calendars.len() == 1 {
                format!("You book in one Calendar, {} (id {}).", c.calendars[0].1, c.calendars[0].0)
            } else {
                format!("You book in these Calendars: {}.", c.calendars.iter().map(|(id, name)| format!("{name} (id {id})")).collect::<Vec<_>>().join("; "))
            }
        }
        _ => String::new(),
    });
    parts.push(contact.time_zone.as_deref().filter(|z| !z.is_empty()).map(|z| format!("The customer's time zone is {z}: give every time in it and say which zone it is.")).unwrap_or_default());
    parts.push(
        o.unverified
            .filter(|u| !u.is_empty())
            .map(|u| format!("{u} Treat them as someone you do not know: share nothing about the Contact this conversation is filed under, and offer a person for anything about their account."))
            .unwrap_or_default(),
    );
    let known = if contact.fields.is_empty() { String::new() } else { format!(" What you may know about them: {}.", stringify(&Value::Object(contact.fields.clone()))) };
    parts.push(format!("The customer: {}.{known}", contact.first_name.as_deref().unwrap_or("not named")));
    let choices = def["choices"].as_array().cloned().unwrap_or_default();
    parts.push(if o.live_chat && !choices.is_empty() {
        format!(
            "On this chat you can show choices as buttons with choices.show: {}.",
            choices.iter().map(|c| format!("{} ({})", c["name"].as_str().unwrap_or_default(), ids_of(&c["options"]).join(", "))).collect::<Vec<_>>().join("; ")
        )
    } else {
        String::new()
    });
    parts.push(if o.follow_up { "The customer has gone quiet. Write one short, friendly follow-up message.".to_owned() } else { String::new() });
    parts.push(if o.live_chat { String::new() } else { "Write plain text, as a person types a message: no markdown, no headings, no bold, no bullet symbols other than a dash.".to_owned() });
    parts.into_iter().filter(|p| !js_trim(p).is_empty()).collect::<Vec<_>>().join("\n\n")
}

pub fn transcript_messages(lines: &[TranscriptLine]) -> Vec<ModelMessage> {
    lines
        .iter()
        .map(|l| {
            if l.from == "contact" {
                ModelMessage::new("user", l.text.clone())
            } else {
                ModelMessage::new("assistant", if l.from == "user" { format!("(A person from the business wrote) {}", l.text) } else { l.text.clone() })
            }
        })
        .collect()
}

fn contact_field(name: &str) -> Option<&'static str> {
    match name {
        "contacts.update" => Some("id"),
        "calendars.bookings.create" => Some("contactId"),
        "records.tags.add" | "records.tags.remove" => Some("recordId"),
        "workflows.enrol" => Some("recordIds"),
        "payments.payment-link.send" => Some("contactId"),
        _ => None,
    }
}

fn without_contact(name: &str, schema: Value) -> Value {
    let Some(field) = contact_field(name) else { return schema };
    let Value::Object(mut s) = schema else { return schema };
    let Some(Value::Object(properties)) = s.get("properties").cloned() else { return Value::Object(s) };
    let kept: Map<String, Value> = properties.into_iter().filter(|(k, _)| k != field).collect();
    s.insert("properties".into(), Value::Object(kept));
    if let Some(Value::Array(required)) = s.get("required").cloned() {
        s.insert("required".into(), Value::Array(required.into_iter().filter(|r| r.as_str() != Some(field)).collect()));
    }
    Value::Object(s)
}

fn picked_only(def: &Value, name: &str, schema: Value) -> Value {
    if name != "contacts.update" {
        return schema;
    }
    let Value::Object(mut s) = schema else { return schema };
    let Some(Value::Object(properties)) = s.get("properties").cloned() else { return Value::Object(s) };
    let settable = ids_of(&def["settableFields"]);
    let custom = settable.iter().filter(|f| !properties.contains_key(f.as_str())).count();
    let kept: Map<String, Value> = properties.into_iter().filter(|(k, _)| settable.contains(k) || (k == "fields" && custom > 0)).collect();
    if let Some(Value::Array(required)) = s.get("required").cloned() {
        s.insert("required".into(), Value::Array(required.into_iter().filter(|r| r.as_str().is_some_and(|r| kept.contains_key(r))).collect()));
    }
    s.insert("properties".into(), Value::Object(kept));
    Value::Object(s)
}

pub fn offered_tools(registry: &Registry, def: &Value, live_chat: bool) -> Vec<ModelToolSpec> {
    let mut names: Vec<String> = Vec::new();
    for t in agent_reach(&ids_of(&def["tools"]), !ids_of(&def["knowledgeBaseIds"]).is_empty()) {
        if t != "conversations.send" && !names.contains(&t) {
            names.push(t);
        }
    }
    let mut specs: Vec<ModelToolSpec> = Vec::new();
    for name in names {
        let Some(tool) = registry.get(&name) else { continue };
        let schema = picked_only(def, &name, without_contact(&name, input_json_schema(&tool)));
        specs.push(ModelToolSpec { description: Some(js_slice(&format!("{}. {}", tool.title, tool.description), 1_000)), input_schema: Some(schema), name });
    }
    for action in def["httpActions"].as_array().into_iter().flatten() {
        let mut properties = Map::new();
        for p in action["params"].as_array().into_iter().flatten() {
            let mut prop = Map::new();
            prop.insert("type".into(), json!("string"));
            if let Some(d) = p["description"].as_str().filter(|d| !d.is_empty()) {
                prop.insert("description".into(), json!(d));
            }
            properties.insert(p["name"].as_str().unwrap_or_default().to_owned(), Value::Object(prop));
        }
        specs.push(ModelToolSpec {
            name: format!("http.{}", action["key"].as_str().unwrap_or_default()),
            description: Some(action["name"].as_str().unwrap_or_default().to_owned()),
            input_schema: Some(json!({ "type": "object", "properties": properties, "additionalProperties": false })),
        });
    }
    for action in def["textActions"].as_array().into_iter().flatten() {
        specs.push(ModelToolSpec {
            name: format!("text.{}", action["key"].as_str().unwrap_or_default()),
            description: Some(format!("Text the customer: {}", action["name"].as_str().unwrap_or_default())),
            input_schema: Some(json!({ "type": "object", "properties": {}, "additionalProperties": false })),
        });
    }
    let choices = def["choices"].as_array().cloned().unwrap_or_default();
    if live_chat && !choices.is_empty() {
        let names: Vec<Value> = choices.iter().map(|c| c["name"].clone()).collect();
        specs.push(ModelToolSpec {
            name: "choices.show".into(),
            description: Some("Shows one of your listed choices as buttons; the customer taps one as their answer.".into()),
            input_schema: Some(json!({ "type": "object", "properties": { "name": { "type": "string", "enum": names } }, "required": ["name"] })),
        });
    }
    specs
}
