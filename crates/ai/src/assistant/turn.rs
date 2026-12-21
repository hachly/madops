// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use madops_base::context::{CallResult, Caller};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::{same_value, stringify};
use madops_base::kit::{untrusted_in, untrusted_reason, untrusted_write};
use madops_base::runtime::Runtime;
use madops_base::tenant::TenantContext;
use serde_json::{Map, Value, json};

use crate::assistant::agent::{FIND_TOOLS, Offer, READ_ANSWER, RunAs, ToolCatalog, assistant_tenant, carried_on, find_tools, grant_for, run_as};
use crate::assistant::cards::{CardDraft, CardRules, PUTS_LIVE, asks_for_money, card_reason, changes_relay, draft_card, goes_live, moves_money, preview_of};
use crate::gateway::TOO_LONG_FOR_MODEL;
use crate::grounded_search::grounded_answer_id;
use crate::ports::{ModelFile, ModelMessage};
use crate::refusals::{js_len, js_slice, refusal_for_model};
use crate::tools::connectors::CONNECTOR_CALL;
use crate::tools::gateway::GATEWAY_TOOL;

pub enum AgentOf {
    Fixed(TenantContext),
    Lazy { tenant: TenantContext, user_id: String, made: Option<TenantContext>, grant_id: Option<String> },
}

impl AgentOf {
    pub async fn get(&mut self, tools: &Caller) -> Result<TenantContext, Error> {
        match self {
            AgentOf::Fixed(agent) => Ok(agent.clone()),
            AgentOf::Lazy { tenant, user_id, made, grant_id } => {
                if let Some(agent) = made {
                    return Ok(agent.clone());
                }
                let grant = grant_for(tools, user_id, tenant.sub_account_id.as_deref()).await?;
                let agent = assistant_tenant(tenant, &grant, user_id, None);
                *grant_id = Some(grant);
                *made = Some(agent.clone());
                Ok(agent)
            }
        }
    }

    pub fn grant_id(&self) -> Option<String> {
        match self {
            AgentOf::Fixed(agent) => Some(agent.principal.id.clone()),
            AgentOf::Lazy { grant_id, .. } => grant_id.clone(),
        }
    }
}

pub type Stopped = Arc<dyn Fn() -> BoxFuture<'static, Result<bool, Error>> + Send + Sync>;

pub struct TurnOptions {
    pub runtime: Runtime,
    pub tools: Caller,
    pub agent: AgentOf,
    pub rules: CardRules,
    pub web_panel: bool,
    pub messages: Vec<ModelMessage>,
    pub files: Vec<ModelFile>,
    pub offered: Offer,
    pub catalog: ToolCatalog,
    pub own: Vec<String>,
    pub max_calls: i64,
    pub limit: Option<i64>,
    pub deadline: Option<Instant>,
    pub hard_deadline: Option<Instant>,
    pub stopped: Option<Stopped>,
    pub tier: Option<String>,
    pub untrusted: Vec<String>,
    pub answers: Map<String, Value>,
    pub turn_id: String,
    pub open_record_id: Option<String>,
}

const REMEMBER: &str = "assistant.memory.update";

#[derive(Clone, Debug, Default)]
pub struct TurnResult {
    pub text: String,
    pub tool_calls: Vec<Value>,
    pub cards: Vec<CardDraft>,
    pub files: Vec<Value>,
    pub sources: Vec<Value>,
    pub cost: Option<Value>,
    pub calls: Vec<(String, Value)>,
    pub unfinished: bool,
    pub halted: bool,
    pub messages: Vec<ModelMessage>,
    pub untrusted: Vec<String>,
    pub answers: Map<String, Value>,
}

fn for_model(value: &Value) -> String {
    stringify(value)
}

const DIGEST_ABOVE: usize = 6_000;
const DIGEST_START: usize = 1_200;

fn digest_read(messages: &mut [ModelMessage], kept: &mut Map<String, Value>) {
    let read = messages.iter().rposition(|m| m.role == "assistant");
    let Some(read) = read else { return };
    for i in 0..read {
        let message = &messages[i];
        if message.role != "tool" || js_len(&message.content) <= DIGEST_ABOVE {
            continue;
        }
        let Ok(said) = serde_json::from_str::<Value>(&message.content) else { continue };
        let (Some(said_id), Some(said_tool)) = (said.get("id").and_then(Value::as_str), said.get("tool").and_then(Value::as_str)) else { continue };
        let again = said.get("again").and_then(Value::as_str);
        let id = again.unwrap_or(said_id).to_owned();
        if again.is_none() {
            kept.insert(id.clone(), Value::String(message.content.clone()));
        }
        let mut start: Vec<u16> = message.content.encode_utf16().take(DIGEST_START).collect();
        let split = start.pop_if(|unit| (0xd800..=0xdbff).contains(unit));
        let mut content = for_model(&json!({
            "id": said_id,
            "tool": said_tool,
            "ok": said.get("ok") != Some(&Value::Bool(false)),
            "digest": format!(
                "You read this answer in full already; it is shown here in short to save space ({} characters in full). To read all of it again, call {READ_ANSWER} with {{\"id\":\"{id}\"}}. It starts: {}",
                js_len(&message.content),
                String::from_utf16_lossy(&start)
            ),
        }));
        if let Some(unit) = split {
            // A final unmatched UTF-16 unit belongs inside the digest as a JSON escape.
            content.insert_str(content.len() - r#""}"#.len(), &format!("\\u{unit:04x}"));
        }
        messages[i] = ModelMessage::new("tool", content);
    }
}

fn read_again(input: &Value, call_id: &str, kept: &Map<String, Value>, messages: &[ModelMessage]) -> Value {
    let id = if input.is_object() || input.is_array() { input.get("id").and_then(Value::as_str) } else { None };
    let whole = id.and_then(|id| kept.get(id)).and_then(Value::as_str);
    if let Some(id) = id {
        if whole.is_none() && messages.iter().any(|m| m.role == "tool" && m.content.starts_with(&format!("{{\"id\":{},", stringify(&json!(id))))) {
            return json!({ "id": call_id, "tool": READ_ANSWER, "ok": true, "shown": "That answer is still shown in full earlier in this conversation (the tool answer with this id); read it there." });
        }
    }
    let (Some(id), Some(whole)) = (id, whole) else {
        return json!({ "id": call_id, "tool": READ_ANSWER, "ok": false, "error": { "code": "not_found", "message": "No answer of this conversation is kept under that id; give the id a digest names." } });
    };
    let answer = serde_json::from_str::<Value>(whole).map(madops_base::json::normalize_numbers).unwrap_or_else(|_| Value::String(whole.to_owned()));
    json!({ "id": call_id, "tool": READ_ANSWER, "ok": true, "again": id, "result": answer })
}

fn found_pages(tool: &str, data: &Value) -> Vec<Value> {
    if tool != "ai.web.search" || !(data.is_object() || data.is_array()) {
        return Vec::new();
    }
    let Some(pages) = data.get("pages").and_then(Value::as_array) else { return Vec::new() };
    pages
        .iter()
        .filter_map(|p| {
            let url = p.get("url").and_then(Value::as_str)?;
            let title = p.get("title").and_then(Value::as_str).unwrap_or(url);
            Some(json!({ "url": url, "title": title }))
        })
        .collect()
}

fn saved_files(tool: &str, data: &Value) -> Vec<Value> {
    let mut found = Vec::new();
    let mut add = |f: &Value| {
        if let (Some(id), Some(name)) = (f.get("id").and_then(Value::as_str), f.get("name").and_then(Value::as_str)) {
            if f.is_object() || f.is_array() {
                found.push(json!({ "id": id, "name": name }));
            }
        }
    };
    if tool == "media.files.create" || tool == "media.files.upload" {
        add(data);
    } else if data.is_object() && data.get("file").is_some() && tool.starts_with("ai.media.") {
        add(&data["file"]);
    }
    found
}

pub const CHAT_TOO_LONG: &str = "This chat is now longer than the AI model can read at once, so it could not answer. Start a new chat and ask again there; this chat stays here to read. If you attached files, send fewer or smaller ones. Nothing was charged for this message.";
pub const ANSWER_TOO_LONG: &str = "I stopped here: what I read while working on this is more than the AI model can read at once. What I did so far stands, in the steps above. Ask for less at a time, or start a new chat and ask again there.";

const GIVE_UP_EARLY_MS: u64 = 1_500;

async fn within<T, F: std::future::Future<Output = T>>(work: F, at: Option<Instant>) -> Option<T> {
    match at {
        None => Some(work.await),
        Some(at) => tokio::time::timeout(at.saturating_duration_since(Instant::now()), work).await.ok(),
    }
}

const STILL_RUNNING: &str = "This call was still running when this answer had to move on, so whether it took effect is not known. Read what it would have changed before you make it again; never repeat it blindly.";
const NOT_STARTED: &str = "Not started: the answer had to move on first. Make this call again if it is still needed.";
pub const OUT_OF_TIME: &str = "This is taking longer than one answer allows, so I stopped here. What I did so far is in the steps above; ask me to go on.";

struct Out {
    tool_calls: Vec<Value>,
    cards: Vec<CardDraft>,
    files: Vec<Value>,
    sources: Vec<Value>,
    untrusted: Vec<String>,
}

fn past(at: Option<Instant>, early_ms: u64) -> bool {
    at.is_some_and(|at| Instant::now() + Duration::from_millis(early_ms) >= at)
}

pub(crate) trait TurnDriver {
    async fn model(&mut self, call: i64) -> Result<Option<Value>, Error>;
    fn assistant(&mut self, message: ModelMessage);
    async fn tool(&mut self, id: String, name: String, input: Value) -> Result<bool, Error>;
    fn continue_after(&mut self, call: i64) -> bool;

    async fn run_rounds(&mut self, limit: Option<i64>) -> Result<Option<String>, Error> {
        let mut call = 1;
        while limit.is_none_or(|cap| call <= cap) {
            let Some(reply) = self.model(call).await? else { break };
            if reply["kind"] != "tool-calls" {
                return Ok(reply["text"].as_str().map(str::to_owned));
            }
            let Some(calls) = reply["calls"].as_array() else { break };
            self.assistant(ModelMessage::new("assistant", for_model(&json!({"toolCalls":calls}))));
            for item in calls {
                let id = item["id"].as_str().unwrap_or_default().to_owned();
                let name = item["tool"].as_str().unwrap_or_default().to_owned();
                if !self.tool(id, name, item["input"].clone()).await? {
                    return Ok(None);
                }
            }
            if !self.continue_after(call) {
                break;
            }
            call += 1;
        }
        Ok(None)
    }
}

struct AssistantTurn<'a> {
    o: &'a mut TurnOptions,
    messages: Vec<ModelMessage>,
    kept: Map<String, Value>,
    out: Out,
    spent: Vec<Value>,
    calls: Vec<(String, Value)>,
    text: String,
    unfinished: bool,
    halted: bool,
    late: bool,
}

impl TurnDriver for AssistantTurn<'_> {
    async fn model(&mut self, call: i64) -> Result<Option<Value>, Error> {
        let Self { o, messages, kept, halted, unfinished, text, spent, calls, .. } = self;
        if call > 1 {
            if let Some(stopped) = &o.stopped {
                if stopped().await? {
                    *halted = true;
                    return Ok(None);
                }
            }
        }
        digest_read(messages, kept);
        let mut ask = Map::new();
        ask.insert("feature".into(), json!("assistant"));
        ask.insert("messages".into(), json!(messages));
        if Some(call) != o.limit {
            ask.insert("tools".into(), json!(o.offered.list()));
        }
        if !o.files.is_empty() {
            ask.insert("files".into(), json!(o.files));
        }
        ask.insert("turn".into(), json!({ "id": o.turn_id, "maxCalls": o.max_calls }));
        if let Some(tier) = &o.tier {
            ask.insert("tier".into(), json!(tier));
        }
        if let Some(hard) = o.hard_deadline {
            let left = hard.saturating_duration_since(Instant::now()).as_millis() as i64 - GIVE_UP_EARLY_MS as i64;
            ask.insert("timeoutMs".into(), json!(left.max(1_000)));
        }
        let tools = o.tools.clone();
        let asked = within(carried_on(async move { tools.call(GATEWAY_TOOL, Value::Object(ask)).await }), o.hard_deadline).await;
        let asked = match asked {
            None => None,
            Some(result) => Some(result?),
        };
        let late_now = match &asked {
            None => true,
            Some(CallResult::Err(_)) => past(o.hard_deadline, GIVE_UP_EARLY_MS),
            Some(CallResult::Ok { .. }) => false,
        };
        if late_now {
            if o.deadline.is_some() {
                *unfinished = true;
            } else {
                *text = OUT_OF_TIME.into();
            }
            return Ok(None);
        }
        let data = match asked {
            Some(CallResult::Ok { data, .. }) => data,
            Some(CallResult::Err(error)) => {
                let full = error.message == TOO_LONG_FOR_MODEL
                    || (error.code == ErrorCode::InvalidInput && error.fields.as_ref().is_some_and(|f| f.iter().any(|f| f.path == "messages" || f.path.starts_with("messages."))));
                if call == 1 {
                    return Err(if full { ToolError::new(ErrorCode::InvalidInput, CHAT_TOO_LONG).into() } else { error.into() });
                }
                *text = if full { ANSWER_TOO_LONG.into() } else { format!("I could not finish this: {}", error.message) };
                return Ok(None);
            }
            None => return Ok(None),
        };
        let call_id = data["callId"].as_str().unwrap_or_default().to_owned();
        let reply = data["reply"].clone();
        let usage = data["usage"].clone();
        if let Some(cost) = usage.get("cost").filter(|c| c.is_object()) {
            spent.push(cost.clone());
        }
        calls.push((call_id, usage));
        Ok(Some(reply))
    }

    fn assistant(&mut self, message: ModelMessage) {
        self.messages.push(message);
    }

    async fn tool(&mut self, c_id: String, c_tool: String, c_input: Value) -> Result<bool, Error> {
        let Self { o, halted, late, messages, kept, out, .. } = self;
        if let Some(stopped) = &o.stopped {
            if stopped().await? {
                *halted = true;
                return Ok(false);
            }
        }
        let outcome: Option<Map<String, Value>> = if *late || past(o.hard_deadline, 0) {
            None
        } else if c_tool == FIND_TOOLS {
            Some(found(o, &c_input))
        } else if c_tool == READ_ANSWER {
            messages.push(ModelMessage::new("tool", for_model(&read_again(&c_input, &c_id, kept, messages))));
            return Ok(true);
        } else {
            let hard = o.hard_deadline;
            within(handle(o, &c_tool, &c_input, out), hard).await.transpose()?
        };
        let Some(outcome) = outcome else {
            messages.push(ModelMessage::new("tool", for_model(&json!({ "id": c_id, "tool": c_tool, "ok": false, "waiting": if *late { NOT_STARTED } else { STILL_RUNNING } }))));
            *late = true;
            return Ok(true);
        };
        if grounded_answer_id(out.tool_calls.last()).is_some() {
            return Ok(false);
        }
        let mut said = Map::new();
        said.insert("id".into(), json!(c_id));
        said.insert("tool".into(), json!(c_tool));
        for (k, v) in outcome {
            said.insert(k, v);
        }
        messages.push(ModelMessage::new("tool", for_model(&Value::Object(said))));
        Ok(true)
    }

    fn continue_after(&mut self, call: i64) -> bool {
        let Self { o, late, unfinished, text, out, .. } = self;
        if *late {
            if o.deadline.is_some() {
                *unfinished = true;
            } else {
                *text = OUT_OF_TIME.into();
            }
            return false;
        }
        if Some(call) == o.limit {
            *text = if out.cards.is_empty() { "I stopped here; ask me to go on.".into() } else { "The change waits on the card below for you to check.".into() };
        } else if past(o.deadline, 0) {
            *unfinished = true;
            return false;
        }
        true
    }
}

pub async fn run_turn(o: &mut TurnOptions) -> Result<TurnResult, Error> {
    let limit = o.limit;
    let mut turn = AssistantTurn {
        messages: o.messages.clone(),
        kept: o.answers.clone(),
        out: Out { tool_calls: Vec::new(), cards: Vec::new(), files: Vec::new(), sources: Vec::new(), untrusted: o.untrusted.clone() },
        spent: Vec::new(),
        calls: Vec::new(),
        text: String::new(),
        unfinished: false,
        halted: false,
        late: false,
        o,
    };
    if let Some(reply) = turn.run_rounds(limit).await? {
        turn.text = reply;
    }
    let AssistantTurn { messages, kept, out, spent, calls, text, unfinished, halted, .. } = turn;
    let cost = (!spent.is_empty()).then(|| {
        let total: f64 = spent.iter().map(|c| c["amountMicros"].as_f64().unwrap_or(0.0)).sum();
        json!({ "amountMicros": madops_base::json::num(total), "currency": spent[0].get("currency").cloned().unwrap_or_else(|| json!("USD")) })
    });
    Ok(TurnResult {
        text,
        tool_calls: out.tool_calls,
        cards: out.cards,
        files: out.files,
        sources: out.sources,
        cost,
        calls,
        unfinished,
        halted,
        messages,
        untrusted: out.untrusted,
        answers: kept,
    })
}

fn found(o: &mut TurnOptions, input: &Value) -> Map<String, Value> {
    let tools = find_tools(&o.catalog, input);
    o.offered.add(&tools);
    let result = if tools.is_empty() {
        json!({ "tools": [], "note": format!("No tool you may use matches. Areas: {}.", o.catalog.areas.join(", ")) })
    } else {
        json!({
            "tools": tools.iter().map(|t| json!({ "name": t.name, "title": t.title, "description": js_slice(t.description, 300) })).collect::<Vec<_>>(),
            "note": "These are offered from your next step on.",
        })
    };
    madops_base::record::util::json_object(&json!({ "ok": true, "result": result }))
}

fn tool_error(code: &str, message: &str) -> ToolError {
    serde_json::from_value(json!({ "code": code, "message": message })).unwrap_or_else(|_| ToolError::new(ErrorCode::Internal, message))
}

fn refused(out: &mut Out, name: &str, code: &str, message: &str, said: Option<String>) -> Map<String, Value> {
    out.tool_calls.push(json!({ "tool": name, "ok": false, "error": { "code": code, "message": message }, "entryId": null, "result": null }));
    madops_base::record::util::json_object(&json!({ "ok": false, "error": { "code": code, "message": said.unwrap_or_else(|| message.to_owned()) } }))
}

fn obj(value: Value) -> Map<String, Value> {
    madops_base::record::util::json_object(&value)
}

fn handle<'a>(o: &'a mut TurnOptions, called: &'a str, input: &'a Value, out: &'a mut Out) -> BoxFuture<'a, Result<Map<String, Value>, Error>> {
    Box::pin(async move {
        let is_own = o.own.iter().any(|n| n == called);
        let name = if is_own { called.to_owned() } else { o.catalog.get(called).or_else(|| o.catalog.lacking(called)).map_or(called.to_owned(), |t| t.name.to_owned()) };
        let own = o.own.iter().any(|n| *n == name);
        if !own && o.catalog.get(&name).is_none() {
            if let Some(lacking) = o.catalog.lacking(&name) {
                let message = format!("{}: the User's Role does not allow it here, so nothing was done.", lacking.title);
                return Ok(refused(out, &name, "forbidden", &message, None));
            }
            let message = format!("{name} is not a tool you may use here, so nothing was done. {FIND_TOOLS} finds those you may.");
            return Ok(refused(out, &name, "unknown_tool", &message, None));
        }
        let mut args = input.as_object().cloned().unwrap_or_default();
        if name == "ai.web.search" {
            args.shift_remove("panel");
            if o.web_panel {
                args.insert("panel".into(), json!(true));
            }
        }
        if name == REMEMBER && args.get("text").is_some_and(Value::is_string) && args.get("id").is_none() {
            if let Some(open) = &o.open_record_id {
                let mut named: Vec<Value> = args.get("recordIds").and_then(Value::as_array).cloned().unwrap_or_default();
                if !named.iter().any(|v| v.as_str() == Some(open.as_str())) {
                    named.push(json!(open));
                }
                let mut unique: Vec<Value> = Vec::new();
                for v in named {
                    if !unique.contains(&v) {
                        unique.push(v);
                    }
                }
                args.insert("recordIds".into(), Value::Array(unique));
            }
        }
        let args_value = Value::Object(args.clone());
        if own {
            let agent = o.agent.get(&o.tools).await?;
            let r = run_as(&o.runtime, &agent, CONNECTOR_CALL, json!({ "name": name, "input": args_value }), RunAs::default()).await;
            return Ok(match r {
                CallResult::Err(error) => refused(out, &name, error.code.as_str(), &error.message, Some(refusal_for_model(&error))),
                CallResult::Ok { data, operation } => {
                    out.tool_calls.push(json!({ "tool": name, "ok": true, "error": null, "entryId": operation.and_then(|op| op.entry_id), "result": data }));
                    obj(json!({ "ok": true, "result": data }))
                }
            });
        }
        let Some(tool) = o.catalog.get(&name) else {
            let message = format!("{name} is not a tool you may use here, so nothing was done.");
            return Ok(refused(out, &name, "unknown_tool", &message, None));
        };
        o.offered.add(std::slice::from_ref(&tool));
        let agent = o.agent.get(&o.tools).await?;

        if o.rules.remote && changes_relay(&tool) {
            return Ok(refused(
                out,
                &name,
                "forbidden",
                "Nothing was done. The Owner changes the relay connection and backups in the app.",
                None,
            ));
        }
        if o.rules.auto() && !o.rules.remote && !o.rules.publish_asked() && goes_live(&tool, &args_value) {
            let mut draft = args.clone();
            draft.shift_remove("publish");
            let draft = Value::Object(draft);
            let saved = handle(o, &name, &draft, out).await?;
            let Some(id) = args.get("id").and_then(Value::as_str).filter(|_| saved.get("ok") == Some(&Value::Bool(true))) else { return Ok(saved) };
            if let Ok(card) = draft_card(&o.runtime, &agent, &tool, &json!({ "id": id, "publish": true }), PUTS_LIVE).await {
                out.cards.push(card);
            }
            let mut said = saved;
            said.insert("publish".into(), json!("Saved as a draft, not published: the User did not ask to publish. A card offers Publish; tell them."));
            return Ok(said);
        }
        let reason = if !out.untrusted.is_empty() && untrusted_write(Some(&tool), &args_value) {
            Some(untrusted_reason(&out.untrusted))
        } else {
            card_reason(&tool, &args_value, &o.rules, preview_of(&o.runtime, &tool).is_some())
        };
        if let Some(reason) = reason {
            return as_card(o, out, &name, &tool, &agent, &args_value, &reason, None).await;
        }
        let mut r = run_as(&o.runtime, &agent, &name, args_value.clone(), RunAs { auto: o.rules.auto() && !moves_money(&tool), ..RunAs::default() }).await;
        if let CallResult::Err(error) = &r {
            if error.code == ErrorCode::ApprovalRequired && o.rules.auto() {
                if let Some(approval) = &error.approval {
                    let approval_id = approval.id.clone();
                    let asked = o.tools.call("approvals.get", json!({ "id": approval_id })).await?;
                    if let CallResult::Ok { data: request, .. } = asked {
                        let reason_text = request["reason"].as_str().unwrap_or_default();
                        let send_limit = regex::Regex::new(r"(?-u:\b)Send limit(?-u:\b)").is_ok_and(|re| re.is_match(reason_text));
                        if !asks_for_money(approval.kind.as_deref(), request.get("amount").unwrap_or(&Value::Null)) && !send_limit {
                            let decided = o.tools.call("approvals.decide", json!({ "id": approval_id, "decision": "approve", "reason": "Approved by the assistant in Auto mode, as its User chose." })).await?;
                            if decided.ok() {
                                r = run_as(&o.runtime, &agent, &name, args_value.clone(), RunAs { approval_id: Some(approval_id), ..RunAs::default() }).await;
                            }
                        }
                    }
                }
            }
        }
        match r {
            CallResult::Ok { data, operation } => {
                for item in untrusted_in(&data) {
                    if !out.untrusted.contains(&item) {
                        out.untrusted.push(item);
                    }
                }
                out.tool_calls.push(json!({ "tool": name, "ok": true, "error": null, "entryId": operation.and_then(|op| op.entry_id), "result": data }));
                out.files.extend(saved_files(&name, &data));
                for page in found_pages(&name, &data) {
                    if !out.sources.iter().any(|s| s["url"] == page["url"]) {
                        out.sources.push(page);
                    }
                }
                Ok(obj(json!({ "ok": true, "result": data })))
            }
            CallResult::Err(error) if error.code == ErrorCode::ApprovalRequired => {
                let reason = format!("It needs a person's approval: {}", error.message);
                let approval_id = error.approval.as_ref().map(|a| a.id.clone());
                as_card(o, out, &name, &tool, &agent, &args_value, &reason, approval_id).await
            }
            CallResult::Err(error) => Ok(refused(out, &name, error.code.as_str(), &error.message, Some(refusal_for_model(&error)))),
        }
    })
}

#[allow(clippy::too_many_arguments)]
async fn as_card(
    o: &TurnOptions,
    out: &mut Out,
    name: &str,
    tool: &madops_base::tool::Tool,
    agent: &TenantContext,
    args: &Value,
    reason: &str,
    approval_id: Option<String>,
) -> Result<Map<String, Value>, Error> {
    match draft_card(&o.runtime, agent, tool, args, reason).await {
        Err((code, message)) => {
            let said = refusal_for_model(&tool_error(&code, &message));
            Ok(refused(out, name, &code, &message, Some(said)))
        }
        Ok(card) => {
            let summary = card.summary.clone();
            let asked = approval_id.is_some() && same_value(&card.input, args);
            let mut card = card;
            if asked {
                card.approval = approval_id.map(|id| (id, agent.principal.id.clone()));
            }
            out.cards.push(card);
            Ok(obj(json!({ "ok": false, "waiting": "A preview card waits for the User to click Create; nothing was done yet.", "card": summary })))
        }
    }
}
