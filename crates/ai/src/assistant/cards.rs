// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::context::CallResult;
use madops_base::error::ToolError;
use madops_base::ids::new_id;
use madops_base::js::js_keys;
use madops_base::kit::input_json_schema;
use madops_base::record::util::json_object;
use madops_base::runtime::Runtime;
use madops_base::tenant::TenantContext;
use madops_base::tool::{ActionClass, RoleAction, Tool};
use madops_base::typed_secrets::given_as_shown;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::agents::run::RUN_TOOL;
use crate::assistant::agent::{RunAs, rehearsed, run_as};
use crate::shapes::js_trim;

const USES_AI_ONLY: [&str; 1] = ["ai.web.search"];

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
}

impl CardRules {
    pub fn auto(&self) -> bool {
        self.auto == Some(true)
    }
}

fn goes_live(tool: &Tool, input: &Value) -> bool {
    tool.action_class != ActionClass::Read && input.get("publish") == Some(&Value::Bool(true)) && tool.permission.action != RoleAction::Publish && !tool.name.ends_with(".publish")
}

const MONEY_MODULES: [&str; 3] = ["payments", "billing", "wallet"];
static MONEY_NAMES: LazyLock<Regex> =
    LazyLock::new(|| re(r"(^|[.-])(charge|charges|refund|refunds|pay|payouts|topups|checkout|subscribe|purchase|buy)(\.|$)|\.subscription\.start$"));

pub fn moves_money(tool: &Tool, input: &Value) -> bool {
    if tool.action_class == ActionClass::Read {
        return false;
    }
    let of_money = MONEY_MODULES.contains(&tool.permission.module);
    let names_a_card = of_money && input.get("paymentMethodId").is_some_and(Value::is_string);
    let charges_in_a_test = tool.name == WORKFLOW_TESTS[0] && input.get("confirm") == Some(&Value::Bool(true));
    (of_money && tool.action_class == ActionClass::Compensatable) || names_a_card || charges_in_a_test || MONEY_NAMES.is_match(tool.name)
}

const HANDOVER_ANSWERS: [&str; 2] = ["handovers.accept", "handovers.cancel"];

const WORKFLOW_TESTS: [&str; 2] = ["workflows.test.start", "workflows.test.step"];

fn may_send_in_a_test(tool: &Tool, input: &Value) -> bool {
    tool.name == WORKFLOW_TESTS[1] || (tool.name == WORKFLOW_TESTS[0] && input.get("real") == Some(&Value::Bool(true)))
}

pub fn run_reason(runtime: &Runtime, tool: &Tool, input: &Value, rules: &CardRules) -> Option<String> {
    if tool.name != RUN_TOOL {
        return None;
    }
    if input.get("liveAgentId").is_some_and(Value::is_string) && (rules.preview_only || !rules.auto()) {
        return Some("It hands the task to an agent that acts on its own, so it waits for you to confirm it.".into());
    }
    let given = input.get("tools").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    given.filter_map(|name| runtime.registry().get(name)).find_map(|inner| {
        let previewed = preview_of(runtime, &inner).is_some();
        card_reason(&inner, &Value::Null, rules, previewed).map(|_| format!("It lets an agent use '{}', so it waits for you to confirm it.", inner.title))
    })
}

const RELAY_BACKUPS_GUARDED: [&str; 2] = ["relay-backups.delete", "relay-backups.fetch"];

pub fn changes_relay(tool: &Tool) -> bool {
    (tool.action_class != ActionClass::Read && tool.name.starts_with("relay-connection.")) || RELAY_BACKUPS_GUARDED.contains(&tool.name)
}

pub fn preview_of(runtime: &Runtime, tool: &Tool) -> Option<Arc<Tool>> {
    let of = if tool.name == "clients.bulk.start" { "clients.bulk" } else { tool.name };
    runtime.registry().get(&format!("{of}.preview"))
}

static DELETES: LazyLock<Regex> = LazyLock::new(|| re(r"\.(delete|erase|purge|empty)$"));
static EXPORTS: LazyLock<Regex> = LazyLock::new(|| re(r"\.export(?-u:\b)"));

pub fn card_reason(tool: &Tool, input: &Value, rules: &CardRules, previewed: bool) -> Option<String> {
    if changes_relay(tool) {
        if tool.name.starts_with("relay-backups.") {
            return Some("It removes or hands out this install's backup at the relay, so it waits for you to confirm it.".into());
        }
        return Some("It changes where this install's messages and sign-ins go, so it waits for you to confirm it.".into());
    }
    if tool.action_class == ActionClass::Read {
        return None;
    }
    if rules.remote && !rules.auto() {
        return Some("A text to the assistant changes nothing on its own: it waits for you to confirm it in the app.".into());
    }
    let send = sends(tool, input);
    if (send || may_send_in_a_test(tool, input)) && rules.preview_only {
        return Some("Preview-only mode is on, so nothing is sent until you confirm it.".into());
    }
    if moves_money(tool, input) {
        return Some("It moves money, so it waits for you to confirm it.".into());
    }
    if HANDOVER_ANSWERS.contains(&tool.name) {
        return Some("It answers a handover for good, so it waits for you to confirm it.".into());
    }
    if input.get("withPlaceholders") == Some(&Value::Bool(true)) {
        return Some("It puts text still in [square brackets] online, so it waits for you to confirm it.".into());
    }
    let module = tool.permission.module;
    let action = tool.permission.action;
    let deletes = action == RoleAction::Delete || DELETES.is_match(tool.name);
    let picks_many = input.get("selection").is_some() || tool.name.contains(".bulk.");
    if rules.auto() {
        let waits = rules.remote && (deletes || picks_many || madops_base::kit::is_sensitive(tool, input));
        return waits.then(|| "A text to the assistant asked for it, so it waits for you to confirm it in the app.".into());
    }
    if deletes {
        return Some("It deletes, so it waits for you to confirm it.".into());
    }
    if action == RoleAction::Export || EXPORTS.is_match(tool.name) {
        return Some("It exports Records, so it waits for you to confirm it.".into());
    }
    if picks_many || named_records(input).len() > 1 {
        return Some("It changes more than one Record, so it waits for you to confirm it.".into());
    }
    let recipients = ["cc", "bcc"].iter().filter(|k| input.get(**k).and_then(Value::as_array).is_some_and(|l| !l.is_empty())).count();
    if send && (recipients > 0 || input.get("to").is_some_and(Value::is_array)) {
        return Some("It sends to more than one recipient, so it waits for you to confirm it.".into());
    }
    if goes_live(tool, input) {
        return Some("It puts it live for visitors, so it waits for you to confirm it.".into());
    }
    if action == RoleAction::Publish {
        return Some("It goes live, so it waits for you to confirm it.".into());
    }
    if action == RoleAction::ManageSettings || (action == RoleAction::Create && SETUP_MODULES.contains(&module) && !USES_AI_ONLY.contains(&tool.name)) {
        return Some("It sets up something new, so it waits for you to confirm it.".into());
    }
    if madops_base::kit::is_sensitive(tool, input) {
        return Some("It is a Sensitive action, so it waits for you to confirm it.".into());
    }
    if previewed {
        return Some("It shows what it would do first, so it waits for you to confirm it.".into());
    }
    None
}

const RECIPIENTS_SHOWN: usize = 50;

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
    pub id: String,
    pub tool: String,
    pub input: Value,
    pub summary: String,
    pub words: Value,
    pub record_ids: Vec<String>,
    pub recipients: Vec<Value>,
    pub cost: Value,
    pub reason: String,
    pub approval: Option<(String, String)>,
}

pub const DESCRIBE: &str = "approvals.describe";
pub const CHOSEN: &str = "records.bulk.preview";

pub fn words_asked<'a>(cards: impl Iterator<Item = (&'a str, &'a str, &'a Value)>) -> Value {
    json!({ "actions": cards.map(|(key, tool, input)| json!({ "key": key, "tool": tool, "input": input })).collect::<Vec<_>>() })
}

pub fn words_told(answer: &CallResult, key: &str) -> Value {
    let found = answer.data().and_then(|data| data["described"].as_array()?.iter().find(|words| words["key"] == key).cloned());
    let Some(Value::Object(mut words)) = found else { return Value::Null };
    words.shift_remove("key");
    Value::Object(words)
}

pub fn card_summary(words: &Value, title: &str, reason: &str) -> String {
    let said = words["summary"].as_str().unwrap_or(title).trim_end_matches('.');
    [&format!("{said}."), reason, words["note"].as_str().unwrap_or_default()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

fn said_in(words: &Value) -> Vec<String> {
    words["details"].as_array().into_iter().flatten().filter_map(|d| Some(format!("{}: {}", d["label"].as_str()?, d["value"].as_str()?))).collect()
}

pub fn card_stands(id: &str, card: &Value) -> Map<String, Value> {
    let mut said = json_object(&match card["status"].as_str() {
        Some("confirmed") => json!({ "ok": true, "cardId": id, "card": "The User confirmed this card, and it was done.", "result": card["result"] }),
        Some("dismissed") if card["declined"] == true => json!({ "ok": false, "cardId": id, "card": "A person declined this card's request, so nothing was done." }),
        Some("dismissed") => json!({ "ok": false, "cardId": id, "card": "The User dismissed this card, so nothing was done." }),
        _ => json!({ "ok": false, "cardId": id, "waiting": "A preview card waits for the User to confirm it; nothing was done yet. You are called again once they have, so leave until then what depends on it, such as telling somebody it is done.", "card": card["summary"], "details": said_in(&card["words"]) }),
    });
    if card["changed"].is_object() {
        said.insert("changedByUser".into(), card["changed"].clone());
    }
    said
}

pub fn never_on_a_card(tool: &Tool, input: &Value) -> Option<String> {
    if let Some(why) = given_as_shown(&tool.input, input) {
        return Some(why);
    }
    let schema = input_json_schema(tool);
    let properties = schema.get("properties").filter(|p| p.is_object())?;
    let map = input.as_object()?;
    let key = js_keys(map).into_iter().find(|k| properties.get(k.as_str()).is_some_and(|p| p.is_object() && p.get("writeOnly") == Some(&Value::Bool(true))))?;
    Some(format!("{}: {key} is a code to enter yourself in the app, which no card keeps, so nothing was done.", tool.title))
}

pub async fn with_chosen(runtime: &Runtime, agent: &TenantContext, mut input: Value) -> Result<Value, ToolError> {
    let selection = &input["selection"];
    if !selection.is_object() || selection["ids"].is_array() {
        return Ok(input);
    }
    let kind = input["kind"].as_str().unwrap_or("contact");
    let preview = run_as(runtime, agent, CHOSEN, json!({ "kind": kind, "selection": selection, "withIds": true }), RunAs::default()).await;
    match preview {
        CallResult::Ok { data, .. } => input["selection"] = json!({ "ids": data["recordIds"] }),
        CallResult::Err(error) => return Err(error),
    }
    Ok(input)
}

pub fn priced_by(input: &Value) -> Option<Value> {
    (input["action"]["type"] == "send" && input["selection"].is_object()).then(|| json!({ "selection": input["selection"], "action": input["action"], "withIds": true }))
}

pub async fn draft_card(runtime: &Runtime, agent: &TenantContext, tool: &Tool, input: &Value, reason: &str) -> Result<CardDraft, ToolError> {
    if let Some(why) = never_on_a_card(tool, input) {
        return Err(ToolError::invalid(why));
    }
    let mut fixed = with_chosen(runtime, agent, input.clone()).await?;
    let mut record_ids = named_records(input);
    if let Some(chosen) = fixed["selection"]["ids"].as_array() {
        let mut ids: Vec<String> = Vec::new();
        for id in chosen.iter().filter_map(Value::as_str) {
            if !ids.iter().any(|x| x == id) {
                ids.push(id.to_owned());
            }
        }
        record_ids = ids;
    }
    if tool.name == "payments.refunds.create"
        && let CallResult::Ok { data: payment, .. } = run_as(runtime, agent, "payments.payments.get", json!({ "id": fixed["paymentId"] }), RunAs::default()).await
    {
        fixed["left"] = payment["refundable"].clone();
    }
    let said = rehearsed(runtime, agent, tool.name, fixed.clone()).await?;

    let mut recipients: Vec<Value> = Vec::new();
    if sends(tool, &fixed) {
        let action = fixed.get("action").filter(|a| a.is_object()).cloned().unwrap_or_else(|| json!({}));
        let channel = fixed.get("channel").and_then(Value::as_str).or_else(|| action.get("channel").and_then(Value::as_str)).unwrap_or("sms").to_owned();
        let mut writer: Option<String> = None;
        if let Some(id) = fixed.get("conversationId").and_then(Value::as_str)
            && let CallResult::Ok { data: open, .. } = run_as(runtime, agent, "conversations.get", json!({ "id": id, "markRead": false }), RunAs::default()).await
            && fixed.get("channel").unwrap_or(&open["answerChannel"]) == "email"
        {
            let goes = open["senders"].as_array().and_then(|all| all.iter().find(|s| s["channel"] == "email")).and_then(|s| s["to"][0].as_str());
            writer = fixed.get("to").and_then(Value::as_str).or(goes).map(str::to_owned);
        }
        if let Some(address) = writer {
            recipients.push(json!({ "name": address, "address": address }));
            if address.contains('@') {
                fixed["to"] = json!(address);
            }
        } else {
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
        }
        for key in ["cc", "bcc"] {
            for address in fixed.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                recipients.push(json!({ "name": address, "address": address }));
            }
        }
    }

    let words = words_told(&run_as(runtime, agent, DESCRIBE, words_asked([("card", tool.name, &fixed)].into_iter()), RunAs::default()).await, "card");
    let summary = card_summary(&words, tool.title, reason);
    let quoted = runtime.quote(tool.name, &fixed, agent, true).await.ok().flatten();
    let mut cost = json!(quoted.map(|quoted| if quoted.amount_micros == 0 { said.unwrap_or(quoted) } else { quoted }));
    if let Some(ask) = priced_by(&fixed) {
        cost = run_as(runtime, agent, CHOSEN, ask, RunAs::default()).await.data().map_or(Value::Null, |data| data["cost"].clone());
    }
    Ok(CardDraft { id: new_id(), tool: tool.name.to_owned(), input: fixed, summary, words, record_ids, recipients, cost, reason: reason.to_owned(), approval: None })
}
