// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::context::CallResult;
use madops_base::js::js_keys;
use madops_base::json::{js_number, stringify};
use madops_base::kit::input_json_schema;
use madops_base::runtime::Runtime;
use madops_base::tenant::TenantContext;
use madops_base::tool::{ActionClass, RoleAction, Tool};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::assistant::agent::{RunAs, run_as};
use crate::refusals::{js_len, js_slice};
use crate::shapes::js_trim;

const USES_AI_ONLY: [&str; 2] = ["ai.web.search", "computer-use.tasks.start"];

const SETUP_MODULES: [&str; 24] = [
    "calendars",
    "workflows",
    "ai",
    "live-ai-agents",
    "routines",
    "pipelines",
    "sites",
    "funnels",
    "forms",
    "surveys",
    "builder",
    "brands",
    "settings",
    "custom-fields",
    "custom-objects",
    "phone",
    "channels",
    "email",
    "payments",
    "products",
    "snapshots",
    "shared-items",
    "users",
    "roles",
];

const ONE_RECORD: [&str; 6] = ["id", "recordId", "contactId", "companyId", "opportunityId", "taskId"];
const MANY_RECORDS: [&str; 3] = ["ids", "recordIds", "contactIds"];

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|_| Regex::new("$^").unwrap_or_else(|_| unreachable!()))
}

pub fn sends(tool: &Tool, input: &Value) -> bool {
    if tool.permission.action == RoleAction::Send {
        return true;
    }
    input.get("action").is_some_and(|a| a.is_object() && a["type"] == "send")
}

pub fn named_records(input: &Value) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for key in ONE_RECORD {
        if let Some(id) = input.get(key).and_then(Value::as_str) {
            ids.push(id.to_owned());
        }
    }
    for key in MANY_RECORDS {
        for id in input.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            ids.push(id.to_owned());
        }
    }
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out.into_iter().filter(|id| crate::assistant::shapes::is_uuid_text(id)).collect()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardRules {
    pub remote: bool,
    pub preview_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_asked: Option<bool>,
}

impl CardRules {
    pub fn auto(&self) -> bool {
        self.auto == Some(true)
    }

    pub fn publish_asked(&self) -> bool {
        self.publish_asked == Some(true)
    }
}

pub fn goes_live(tool: &Tool, input: &Value) -> bool {
    tool.action_class != ActionClass::Read && input.get("publish") == Some(&Value::Bool(true)) && tool.permission.action != RoleAction::Publish && !tool.name.ends_with(".publish")
}

static PUBLISH_WORDS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?-u:\b)(publish[A-Za-z0-9_]*|go(es|ing)? live|(put|make|push|set) (it |them |this |that )?live)(?-u:\b)"));
static NOT_NOW: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?-u:\b)(don'?t|do not|not|never|without|no need to|hold off)(?-u:\b)[^.!?]{0,30}(?-u:\b)(publish[A-Za-z0-9_]*|live|launch)"));
static YES: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^\s*(yes|yep|yeah|sure|ok(ay)?|go ahead|do it|please do|sounds good)(,? please)?[\s.!]*$"));

pub fn asks_to_publish(said: &str, last_answer: Option<&str>) -> bool {
    if NOT_NOW.is_match(said) {
        return false;
    }
    PUBLISH_WORDS.is_match(said) || (YES.is_match(said) && last_answer.is_some_and(|a| PUBLISH_WORDS.is_match(a)))
}

const MONEY_MODULES: [&str; 3] = ["payments", "billing", "wallet"];
static MONEY_NAMES: LazyLock<Regex> =
    LazyLock::new(|| re(r"(^|[.-])(charge|charges|refund|refunds|pay|payouts|topups|checkout|subscribe|purchase|buy)(\.|$)|\.subscription\.start$"));

pub fn moves_money(tool: &Tool) -> bool {
    if tool.action_class == ActionClass::Read {
        return false;
    }
    (tool.action_class == ActionClass::Compensatable && MONEY_MODULES.contains(&tool.permission.module)) || MONEY_NAMES.is_match(tool.name)
}

const RELAY_BACKUPS_GUARDED: [&str; 2] = ["relay-backups.delete", "relay-backups.fetch"];

pub fn changes_relay(tool: &Tool) -> bool {
    (tool.action_class != ActionClass::Read && tool.name.starts_with("relay-connection.")) || RELAY_BACKUPS_GUARDED.contains(&tool.name)
}

pub fn asks_for_money(kind: Option<&str>, amount: &Value) -> bool {
    kind == Some("money-above-cap") || !amount.is_null()
}

pub fn preview_of(runtime: &Runtime, tool: &Tool) -> Option<Arc<Tool>> {
    runtime.registry().get(&format!("{}.preview", tool.name))
}

pub const PUTS_LIVE: &str = "It puts it live for visitors, which your message did not ask for, so it waits for you to click Create.";

static DELETES: LazyLock<Regex> = LazyLock::new(|| re(r"\.(delete|erase|purge|empty)$"));
static EXPORTS: LazyLock<Regex> = LazyLock::new(|| re(r"\.export(?-u:\b)"));

pub fn card_reason(tool: &Tool, input: &Value, rules: &CardRules, previewed: bool) -> Option<String> {
    if changes_relay(tool) {
        if tool.name.starts_with("relay-backups.") {
            return Some("It removes or hands out this install's backup at the relay, so it waits for you to click Create.".into());
        }
        return Some("It changes where this install's messages and sign-ins go, so it waits for you to click Create.".into());
    }
    if tool.action_class == ActionClass::Read {
        return None;
    }
    if rules.remote {
        return Some("A text to the assistant changes nothing on its own: it waits for you to click Create in the app.".into());
    }
    let send = sends(tool, input);
    if send && rules.preview_only {
        return Some("Preview-only mode is on, so nothing is sent until you click Create.".into());
    }
    if rules.auto() {
        return if moves_money(tool) {
            Some("It moves money, so it waits for you to click Create.".into())
        } else if goes_live(tool, input) && !rules.publish_asked() {
            Some(PUTS_LIVE.into())
        } else {
            None
        };
    }
    let module = tool.permission.module;
    let action = tool.permission.action;
    if action == RoleAction::Delete || DELETES.is_match(tool.name) {
        return Some("It deletes, so it waits for you to click Create.".into());
    }
    if action == RoleAction::Export || EXPORTS.is_match(tool.name) {
        return Some("It exports Records, so it waits for you to click Create.".into());
    }
    if input.get("selection").is_some() || tool.name.contains(".bulk.") || named_records(input).len() > 1 {
        return Some("It changes more than one Record, so it waits for you to click Create.".into());
    }
    let recipients = ["cc", "bcc"].iter().filter(|k| input.get(**k).and_then(Value::as_array).is_some_and(|l| !l.is_empty())).count();
    if send && (recipients > 0 || input.get("to").is_some_and(Value::is_array)) {
        return Some("It sends to more than one recipient, so it waits for you to click Create.".into());
    }
    if goes_live(tool, input) && !rules.publish_asked() {
        return Some(PUTS_LIVE.into());
    }
    if action == RoleAction::Publish || action == RoleAction::ManageSettings || (action == RoleAction::Create && SETUP_MODULES.contains(&module) && !USES_AI_ONLY.contains(&tool.name)) {
        return Some("It sets up something new, so it waits for you to click Create.".into());
    }
    if madops_base::kit::is_sensitive(tool, input) {
        return Some("It is a Sensitive action, so it waits for you to click Create.".into());
    }
    if previewed {
        return Some("It shows what it would do first, so it waits for you to click Create.".into());
    }
    None
}

const PREVIEW_SHOWN: usize = 1_500;
const RECIPIENTS_SHOWN: usize = 50;

fn text_of(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(js_trim).filter(|t| !t.is_empty()).map(str::to_owned)
}

fn falsy_or(text: Option<&Value>) -> Option<String> {
    text.and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_owned)
}

fn name_of(c: &Value) -> String {
    let parts: Vec<&str> = ["firstName", "lastName"].iter().filter_map(|k| c.get(*k).and_then(Value::as_str)).filter(|p| !js_trim(p).is_empty()).collect();
    let joined = parts.join(" ");
    if !joined.is_empty() {
        return joined;
    }
    falsy_or(c.get("email")).or_else(|| falsy_or(c.get("phone"))).unwrap_or_else(|| "A Contact".into())
}

#[derive(Clone, Debug, PartialEq)]
pub struct CardDraft {
    pub tool: String,
    pub input: Value,
    pub summary: String,
    pub record_ids: Vec<String>,
    pub recipients: Vec<Value>,
    pub cost: Value,
    pub reason: String,
    pub approval: Option<(String, String)>,
}

fn described(input: &Value) -> String {
    let mut shown = Map::new();
    if let Some(map) = input.as_object() {
        for key in js_keys(map) {
            if key != "selection" && !MANY_RECORDS.contains(&key.as_str()) {
                shown.insert(key.clone(), map[key].clone());
            }
        }
    }
    let text = stringify(&Value::Object(shown));
    if js_len(&text) > 400 { format!("{}…", js_slice(&text, 400)) } else { text }
}

static ID_KEY: LazyLock<Regex> = LazyLock::new(|| re(r"^(id|[a-z][A-Za-z0-9]*Id)$"));
static IDS_KEY: LazyLock<Regex> = LazyLock::new(|| re(r"^(ids|[a-z][A-Za-z0-9]*Ids)$"));
const NAMED_EACH: usize = 3;
const RECORD_READS: [&str; 4] = ["contacts.get", "companies.get", "opportunities.get", "custom-objects.records.get"];

fn kebab(word: &str) -> String {
    let mut out = String::new();
    for c in word.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn plural_of(word: &str) -> String {
    if word.ends_with('s') {
        word.to_owned()
    } else if let Some(stem) = word.strip_suffix('y') {
        format!("{stem}ies")
    } else {
        format!("{word}s")
    }
}

fn singular_of(word: &str) -> String {
    if let Some(stem) = word.strip_suffix("ies") {
        format!("{stem}y")
    } else if let Some(stem) = word.strip_suffix('s') {
        stem.to_owned()
    } else {
        word.to_owned()
    }
}

fn strip_ids(key: &str) -> &str {
    key.strip_suffix("Ids").or_else(|| key.strip_suffix("Id")).unwrap_or(key)
}

fn word_of(tool: &Tool, key: &str) -> String {
    if key == "id" || key == "ids" {
        let parts: Vec<&str> = tool.name.split('.').collect();
        let thing = if parts.len() >= 2 { parts[parts.len() - 2] } else { "item" };
        return singular_of(thing).replace('-', " ");
    }
    kebab(strip_ids(key)).replace('-', " ")
}

fn readers_for(runtime: &Runtime, tool: &Tool, key: &str) -> Vec<Arc<Tool>> {
    let registry = runtime.registry();
    let parts: Vec<&str> = tool.name.split('.').collect();
    let area = parts.first().copied().unwrap_or_default();
    let mut names: Vec<String> = Vec::new();
    if (ONE_RECORD.contains(&key) && key != "id") || (MANY_RECORDS.contains(&key) && key != "ids") {
        names.extend(RECORD_READS.iter().map(|s| (*s).to_owned()));
    } else {
        let mut stems: Vec<String> = Vec::new();
        if key == "id" || key == "ids" {
            stems.push(parts[..parts.len().saturating_sub(1)].join("."));
        } else {
            let word = kebab(strip_ids(key));
            let last = word.split('-').next_back().unwrap_or(&word).to_owned();
            for w in [word.clone(), last] {
                stems.push(format!("{area}.{}", plural_of(&w)));
                stems.push(plural_of(&w));
            }
        }
        for stem in stems {
            names.push(format!("{stem}.get"));
            names.push(format!("{stem}.list"));
        }
    }
    let mut found: Vec<Arc<Tool>> = Vec::new();
    for name in names {
        if let Some(read) = registry.get(&name).filter(|r| r.action_class == ActionClass::Read) {
            found.push(read);
        }
    }
    for read in registry.tools() {
        if read.action_class == ActionClass::Read && read.name.starts_with(&format!("{area}.")) && read.name.ends_with(".list") && !found.iter().any(|f| Arc::ptr_eq(f, read)) {
            found.push(read.clone());
        }
    }
    let mut out: Vec<Arc<Tool>> = Vec::new();
    for f in found {
        if !out.iter().any(|o| Arc::ptr_eq(o, &f)) {
            out.push(f);
        }
    }
    out
}

fn object_in(answer: &Value, id: &str) -> Option<Value> {
    let map = answer.as_object()?;
    if map.get("id").and_then(Value::as_str) == Some(id) {
        return Some(answer.clone());
    }
    for key in js_keys(map) {
        let value = &map[key];
        if value.is_object() && value.get("id").and_then(Value::as_str) == Some(id) {
            return Some(value.clone());
        }
        if let Some(items) = value.as_array() {
            for item in items {
                if item.is_object() && item.get("id").and_then(Value::as_str) == Some(id) {
                    return Some(item.clone());
                }
            }
        }
    }
    None
}

async fn find_object(runtime: &Runtime, agent: &TenantContext, readers: &[Arc<Tool>], id: &str) -> Option<Value> {
    for read in readers {
        let takes_id = read.input.field("id").is_some();
        let r = run_as(runtime, agent, read.name, if takes_id { json!({ "id": id }) } else { json!({}) }, RunAs::default()).await;
        let CallResult::Ok { data, .. } = r else { continue };
        if let Some(found) = object_in(&data, id) {
            return Some(found);
        }
    }
    None
}

fn money_text(v: Option<&Value>) -> Option<String> {
    let v = v.filter(|v| v.is_object())?;
    let amount = v.get("amountMicros").and_then(Value::as_f64)?;
    let currency = v.get("currency").and_then(Value::as_str)?;
    Some(madops_base::shared::money::display(amount.round() as i128, currency))
}

fn name_in(o: &Value) -> Option<String> {
    let person = [text_of(o.get("firstName")), text_of(o.get("lastName"))].into_iter().flatten().collect::<Vec<_>>().join(" ");
    text_of(o.get("name"))
        .or_else(|| text_of(o.get("title")))
        .or_else(|| (!person.is_empty()).then_some(person))
        .or_else(|| text_of(o.get("email")))
        .or_else(|| text_of(o.get("number")))
        .or_else(|| text_of(o.get("subject")))
}

async fn label_of(runtime: &Runtime, agent: &TenantContext, tool: &Tool, o: &Value) -> String {
    let mut bits: Vec<String> = Vec::new();
    let name = name_in(o);
    if let Some(name) = &name {
        bits.push(format!("\"{name}\""));
    }
    if let Some(usage) = o.get("usage").and_then(Value::as_object) {
        for kind in js_keys(usage) {
            if let Some(n) = usage[kind].as_f64().filter(|n| *n > 0.0) {
                bits.push(format!("on {} {kind} {}", js_number(n), if n == 1.0 { "Record" } else { "Records" }));
            }
        }
    }
    if name.is_none() {
        for part in [money_text(o.get("amount")), text_of(o.get("method")), text_of(o.get("status"))].into_iter().flatten() {
            bits.push(part);
        }
    }
    if let Some(map) = o.as_object() {
        for key in js_keys(map) {
            let Some(value) = map[key].as_str().filter(|_| key.ends_with("AccountId")) else { continue };
            let account = find_object(runtime, agent, &readers_for(runtime, tool, key), value).await;
            let account_name = account.as_ref().and_then(name_in);
            bits.push(format!("{} {}", word_of(tool, key), account_name.map_or(value.to_owned(), |n| format!("\"{n}\" ({value})"))));
        }
    }
    bits.join(", ")
}

async fn names_in(runtime: &Runtime, agent: &TenantContext, tool: &Tool, input: &Value) -> (Vec<String>, Vec<String>) {
    let mut out: Vec<String> = Vec::new();
    let mut named: Vec<String> = Vec::new();
    let Some(map) = input.as_object() else { return (out, named) };
    for key in js_keys(map) {
        let value = &map[key];
        let ids: Vec<String> = if ID_KEY.is_match(key) && value.is_string() {
            vec![value.as_str().unwrap_or_default().to_owned()]
        } else if IDS_KEY.is_match(key) && value.as_array().is_some_and(|l| l.len() <= NAMED_EACH) {
            value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
        } else {
            Vec::new()
        };
        if ids.is_empty() {
            continue;
        }
        let readers = readers_for(runtime, tool, key);
        for id in ids {
            let Some(found) = find_object(runtime, agent, &readers, &id).await else { continue };
            if !named.contains(&id) {
                named.push(id.clone());
            }
            let label = label_of(runtime, agent, tool, &found).await;
            out.push(js_trim(&format!("{} {label}", word_of(tool, key))).to_owned());
        }
    }
    (out, named)
}

pub fn holds_write_only(tool: &Tool, input: &Value) -> Option<String> {
    let schema = input_json_schema(tool);
    let properties = schema.get("properties").filter(|p| p.is_object())?;
    let map = input.as_object()?;
    let key = js_keys(map).into_iter().find(|k| properties.get(k.as_str()).is_some_and(|p| p.is_object() && p.get("writeOnly") == Some(&Value::Bool(true))))?;
    Some(format!("{}: {key} is a code to enter yourself in the app, which no card keeps, so nothing was done.", tool.title))
}

pub async fn draft_card(runtime: &Runtime, agent: &TenantContext, tool: &Tool, input: &Value, reason: &str) -> Result<CardDraft, (String, String)> {
    if let Some(write_only) = holds_write_only(tool, input) {
        return Err(("invalid_input".into(), write_only));
    }
    let mut fixed = input.clone();
    let mut record_ids = named_records(input);
    let selection = input.get("selection").filter(|s| s.is_object());
    if let Some(selection) = selection {
        if !selection.get("ids").is_some_and(Value::is_array) {
            let kind = input.get("kind").and_then(Value::as_str).unwrap_or("contact");
            let preview = run_as(runtime, agent, "records.bulk.preview", json!({ "kind": kind, "selection": selection, "withIds": true }), RunAs::default()).await;
            match preview {
                CallResult::Ok { data, .. } => {
                    record_ids = data.get("recordIds").and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
                    if let Some(map) = fixed.as_object_mut() {
                        map.insert("selection".into(), json!({ "ids": record_ids }));
                    }
                }
                CallResult::Err(error) => return Err((error.code.as_str().to_owned(), error.message)),
            }
        } else {
            let mut ids: Vec<String> = Vec::new();
            for id in selection["ids"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                if !ids.iter().any(|x| x == id) {
                    ids.push(id.to_owned());
                }
            }
            record_ids = ids;
        }
    }

    let mut recipients: Vec<Value> = Vec::new();
    if sends(tool, &fixed) {
        let action = fixed.get("action").filter(|a| a.is_object()).cloned().unwrap_or_else(|| json!({}));
        let channel = fixed.get("channel").and_then(Value::as_str).or_else(|| action.get("channel").and_then(Value::as_str)).unwrap_or("sms").to_owned();
        for id in record_ids.iter().take(RECIPIENTS_SHOWN) {
            let CallResult::Ok { data: c, .. } = run_as(runtime, agent, "contacts.get", json!({ "id": id }), RunAs::default()).await else { continue };
            let address = match fixed.get("to").and_then(Value::as_str) {
                Some(to) => Some(to.to_owned()),
                None => falsy_or(if channel == "email" { c.get("email") } else { c.get("phone") }),
            };
            if let Some(address) = address.filter(|a| !a.is_empty()) {
                recipients.push(json!({ "name": name_of(&c), "address": address }));
            }
        }
        for key in ["cc", "bcc"] {
            for address in fixed.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                recipients.push(json!({ "name": address, "address": address }));
            }
        }
    }

    let (names_text, names_named) = names_in(runtime, agent, tool, &fixed).await;
    let previewed = match preview_of(runtime, tool) {
        None => None,
        Some(preview) => Some(run_as(runtime, agent, preview.name, fixed.clone(), RunAs::default()).await),
    };
    let would = match &previewed {
        Some(CallResult::Ok { data, .. }) => stringify(data),
        _ => String::new(),
    };
    let shown = if would.is_empty() { String::new() } else { format!(" It would: {}", if js_len(&would) > PREVIEW_SHOWN { format!("{}…", js_slice(&would, PREVIEW_SHOWN)) } else { would.clone() }) };
    let n = record_ids.len();
    let records = if n == 0 || (n == 1 && record_ids.iter().all(|id| names_named.contains(id))) { String::new() } else { format!(" on {n} {}", if n == 1 { "Record" } else { "Records" }) };
    let named = if names_text.is_empty() { String::new() } else { format!(" ({})", names_text.join("; ")) };
    let to = if recipients.is_empty() {
        String::new()
    } else {
        let first: Vec<String> = recipients.iter().take(3).map(|r| format!("{} ({})", r["name"].as_str().unwrap_or_default(), r["address"].as_str().unwrap_or_default())).collect();
        format!(", to {}{}", first.join(", "), if recipients.len() > 3 { format!(" and {} more", recipients.len() - 3) } else { String::new() })
    };
    let final_words = if tool.action_class == ActionClass::Irreversible { " It cannot be undone." } else { "" };
    let summary = format!("{}{named}{records}{to}: {}. {reason}{final_words}{shown}", tool.title, described(&fixed));
    let cost = runtime.quote(tool.name, &fixed, agent, true).await.ok().flatten().map_or(Value::Null, |c| serde_json::to_value(c).unwrap_or(Value::Null));
    Ok(CardDraft { tool: tool.name.to_owned(), input: fixed, summary, record_ids, recipients, cost, reason: reason.to_owned(), approval: None })
}
