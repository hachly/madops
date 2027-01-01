// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use madops_base::attention::fix_page;
use madops_base::context::{CallResult, Caller};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::stringify;
use madops_base::kit::{untrusted_in, untrusted_reason, untrusted_write};
use madops_base::runtime::Runtime;
use madops_base::tenant::TenantContext;
use madops_base::tool::ActionClass;
use serde_json::{Map, Value, json};

use crate::assistant::agent::{FIND_TOOLS, Offer, RunAs, ToolCatalog, assistant_tenant, carried_on, found, grant_for, run_as};
use crate::assistant::cards::{CardDraft, CardRules, card_reason, card_stands, changes_relay, draft_card, moves_money, preview_of, run_reason, sends, with_chosen};
use crate::assistant::shapes::about_in;
use crate::files::{filled_in, taken_out};
use crate::gateway::{NO_ANSWER, TOO_LONG_FOR_MODEL};
use crate::grounded_search::kept;
use crate::ports::{ModelFile, ModelMessage};
use crate::refusals::refusal_for_model;
use crate::shapes::js_trim;
use crate::tools::connectors::CONNECTOR_CALL;
use crate::tools::gateway::GATEWAY_TOOL;

pub enum AgentOf {
    Fixed(TenantContext),
    Lazy { tenant: TenantContext, user_id: String, asks_first: bool, made: Option<TenantContext>, grant_id: Option<String> },
}

impl AgentOf {
    pub async fn get(&mut self, tools: &Caller) -> Result<TenantContext, Error> {
        match self {
            AgentOf::Fixed(agent) => Ok(agent.clone()),
            AgentOf::Lazy { tenant, user_id, asks_first, made, grant_id } => {
                if let Some(agent) = made {
                    return Ok(agent.clone());
                }
                let grant = grant_for(tools, user_id, tenant.sub_account_id.as_deref(), *asks_first).await?;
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

pub type Stopped = Arc<dyn Fn(bool) -> BoxFuture<'static, Result<bool, Error>> + Send + Sync>;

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
    pub deadline: Instant,
    pub hard_deadline: Option<Instant>,
    pub stopped: Option<Stopped>,
    pub tier: Option<String>,
    pub untrusted: Vec<String>,
    pub turn_id: String,
    pub open_record_id: Option<String>,
}

const REMEMBER: &str = "assistant.memory.update";

#[derive(Clone, Debug, Default)]
pub struct TurnResult {
    pub text: String,
    pub refusal: Option<String>,
    pub tool_calls: Vec<Value>,
    pub cards: Vec<CardDraft>,
    pub files: Vec<Value>,
    pub cost: Option<Value>,
    pub calls: Vec<(String, Value)>,
    pub unfinished: bool,
    pub halted: bool,
    pub cut: bool,
    pub messages: Vec<ModelMessage>,
    pub untrusted: Vec<String>,
}

pub fn why_midway(message: &str) -> &str {
    if message == NO_ANSWER { "AI could not answer just now." } else { message }
}

fn for_model(value: &Value) -> String {
    stringify(value)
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
pub const ANSWER_TOO_LONG: &str = "I stopped here: what I read while working on this is more than the AI model can read at once. Ask for less at a time, or start a new chat and ask again there.";

const GIVE_UP_EARLY_MS: u64 = 1_500;
const STOP_CHECK_MS: u64 = 1_000;

async fn once_stopped(stopped: Option<Stopped>) {
    let Some(stopped) = stopped else { return std::future::pending().await };
    loop {
        tokio::time::sleep(Duration::from_millis(STOP_CHECK_MS)).await;
        if stopped(false).await.unwrap_or(false) {
            return;
        }
    }
}

async fn within<T, F: std::future::Future<Output = T>>(work: F, at: Option<Instant>) -> Option<T> {
    match at {
        None => Some(work.await),
        Some(at) => tokio::time::timeout(at.saturating_duration_since(Instant::now()), work).await.ok(),
    }
}

const STILL_RUNNING: &str = "This call was still running when this answer had to move on, so whether it took effect is not known. Read what it would have changed before you make it again: it may have gone through, and a second one would be a second message or charge.";
const NOT_STARTED: &str = "Not started: the answer had to move on first. Make this call again if it is still needed.";
const NOT_SENT_YET: &str = "Not sent yet: a card you made in this same step waits for the User. Make this call again now if it holds whatever they press; otherwise leave it until they have.";
const NO_LAST_WORD: &str = "The AI model stopped here without saying more.";

struct Out {
    tool_calls: Vec<Value>,
    cards: Vec<CardDraft>,
    cards_before_step: usize,
    files: Vec<Value>,
    untrusted: Vec<String>,
}

fn past(at: Option<Instant>, early_ms: u64) -> bool {
    at.is_some_and(|at| Instant::now() + Duration::from_millis(early_ms) >= at)
}

pub(crate) trait TurnDriver {
    async fn model(&mut self, call: i64) -> Result<Option<Value>, Error>;
    fn assistant(&mut self, message: ModelMessage);
    async fn tool(&mut self, id: String, name: String, input: Value) -> Result<bool, Error>;
    fn continue_after(&mut self) -> bool;

    async fn run_rounds(&mut self) -> Result<Option<String>, Error> {
        let mut call = 1;
        loop {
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
            if !self.continue_after() {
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
    out: Out,
    spent: Vec<Value>,
    calls: Vec<(String, Value)>,
    text: String,
    refusal: Option<String>,
    said: String,
    asked_again: bool,
    unfinished: bool,
    halted: bool,
    cut: bool,
    late: bool,
}

impl TurnDriver for AssistantTurn<'_> {
    async fn model(&mut self, call: i64) -> Result<Option<Value>, Error> {
        let Self { o, messages, halted, unfinished, cut, text, refusal, spent, calls, .. } = self;
        if call > 1 {
            if let Some(stopped) = &o.stopped {
                if stopped(false).await? {
                    *halted = true;
                    return Ok(None);
                }
            }
        }
        let mut ask = Map::new();
        ask.insert("feature".into(), json!("assistant"));
        ask.insert("messages".into(), json!(messages));
        ask.insert("tools".into(), json!(o.offered.list(&o.catalog.areas)));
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
        let stop = o.stopped.clone().filter(|_| o.hard_deadline.is_some());
        let asked = tokio::select! {
            asked = within(carried_on(async move { tools.call(GATEWAY_TOOL, Value::Object(ask)).await }), o.hard_deadline) => asked,
            () = once_stopped(stop) => {
                *halted = true;
                return Ok(None);
            }
        };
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
            *unfinished = true;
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
                *cut = true;
                *text = if full { ANSWER_TOO_LONG.into() } else { format!("I could not finish this: {}", why_midway(&error.message)) };
                refusal.clone_from(&error.reason);
                return Ok(None);
            }
            None => return Ok(None),
        };
        let call_id = data["callId"].as_str().unwrap_or_default().to_owned();
        let mut reply = data["reply"].clone();
        let usage = data["usage"].clone();
        if let Some(cost) = usage.get("cost").filter(|c| c.is_object()) {
            spent.push(cost.clone());
        }
        calls.push((call_id, usage));
        let wrote = js_trim(reply["text"].as_str().unwrap_or_default());
        if reply["kind"] == "tool-calls" {
            self.said = wrote.to_owned();
        } else if wrote.is_empty() && !self.said.is_empty() {
            reply["text"] = json!(std::mem::take(&mut self.said));
        } else if wrote.is_empty() && !std::mem::replace(&mut self.asked_again, true) {
            return Box::pin(self.model(call)).await;
        }
        Ok(Some(reply))
    }

    fn assistant(&mut self, message: ModelMessage) {
        self.out.cards_before_step = self.out.cards.len();
        self.messages.push(message);
    }

    async fn tool(&mut self, c_id: String, c_tool: String, c_input: Value) -> Result<bool, Error> {
        let Self { o, halted, late, messages, out, calls, .. } = self;
        if let Some(stopped) = &o.stopped {
            let acts = c_tool != FIND_TOOLS && o.catalog.get(&c_tool).is_none_or(|t| t.action_class != ActionClass::Read);
            if stopped(acts).await? {
                *halted = true;
                return Ok(false);
            }
        }
        let outcome: Option<Map<String, Value>> = if *late || past(o.hard_deadline, 0) {
            None
        } else if c_tool == FIND_TOOLS {
            let result = found(&o.catalog, &mut o.offered, &c_input);
            Some(madops_base::record::util::json_object(&json!({ "ok": true, "result": result })))
        } else {
            let hard = o.hard_deadline;
            let had = out.tool_calls.len();
            let outcome = within(handle(o, &c_tool, &c_input, out), hard).await.transpose()?;
            for call in &mut out.tool_calls[had..] {
                call["by"] = json!(calls.last().map(|(id, _)| id));
                call["about"] = json!(about_in(&c_input));
            }
            outcome
        };
        let Some(outcome) = outcome else {
            messages.push(ModelMessage::new("tool", for_model(&json!({ "id": c_id, "tool": c_tool, "ok": false, "waiting": if *late { NOT_STARTED } else { STILL_RUNNING } }))));
            *late = true;
            return Ok(true);
        };
        let mut said = Map::new();
        said.insert("id".into(), json!(c_id));
        said.insert("tool".into(), json!(c_tool));
        for (k, v) in outcome {
            said.insert(k, v);
        }
        messages.push(ModelMessage::new("tool", for_model(&Value::Object(said))));
        Ok(true)
    }

    fn continue_after(&mut self) -> bool {
        self.unfinished = self.late || Instant::now() >= self.o.deadline;
        !self.unfinished
    }
}

fn close(messages: &mut Vec<ModelMessage>) {
    let Some(at) = messages.iter().rposition(|m| m.role == "assistant") else { return };
    let Ok(said) = serde_json::from_str::<Value>(&messages[at].content) else { return };
    for call in said["toolCalls"].as_array().into_iter().flatten().skip(messages.len() - at - 1) {
        messages.push(ModelMessage::new("tool", for_model(&json!({ "id": call["id"], "tool": call["tool"], "ok": false, "waiting": NOT_STARTED }))));
    }
}

pub async fn run_turn(o: &mut TurnOptions) -> Result<TurnResult, Error> {
    let mut turn = AssistantTurn {
        messages: o.messages.clone(),
        out: Out { tool_calls: Vec::new(), cards: Vec::new(), cards_before_step: 0, files: Vec::new(), untrusted: o.untrusted.clone() },
        spent: Vec::new(),
        calls: Vec::new(),
        text: String::new(),
        refusal: None,
        said: String::new(),
        asked_again: false,
        unfinished: false,
        halted: false,
        cut: false,
        late: false,
        o,
    };
    match turn.run_rounds().await {
        Ok(Some(reply)) => turn.text = reply,
        Ok(None) => {}
        Err(error) if turn.out.tool_calls.is_empty() && turn.out.cards.is_empty() => return Err(error),
        Err(error) => {
            crate::report_failure("ai", "ai.assistant (turn)", &error.to_string());
            let why = error.as_tool().map_or("something went wrong on our side.", |e| e.message.as_str());
            turn.cut = true;
            turn.text = format!("I could not finish this: {why}");
            turn.refusal = error.as_tool().and_then(|e| e.reason.clone());
        }
    }
    if js_trim(&turn.text).is_empty() && !turn.unfinished && !turn.halted {
        turn.cut = true;
        turn.text = NO_LAST_WORD.into();
    }
    let AssistantTurn { mut messages, out, spent, calls, text, refusal, unfinished, halted, cut, o, .. } = turn;
    let mut messages = messages.split_off(o.messages.len());
    close(&mut messages);
    let cost = (!spent.is_empty()).then(|| {
        let total: f64 = spent.iter().map(|c| c["amountMicros"].as_f64().unwrap_or(0.0)).sum();
        json!({ "amountMicros": madops_base::json::num(total), "currency": spent[0].get("currency").cloned().unwrap_or_else(|| json!("USD")) })
    });
    Ok(TurnResult {
        text,
        refusal,
        tool_calls: out.tool_calls,
        cards: out.cards,
        files: out.files,
        cost,
        calls,
        unfinished,
        halted,
        cut,
        messages: messages.into_iter().map(message_kept).collect(),
        untrusted: out.untrusted,
    })
}

fn message_kept(message: ModelMessage) -> ModelMessage {
    match serde_json::from_str::<Value>(&message.content) {
        Ok(mut said) if message.role == "tool" && said["result"]["groundedAnswerId"].is_string() => {
            said["result"] = kept(&said["result"]);
            ModelMessage { content: for_model(&said), ..message }
        }
        _ => message,
    }
}

pub fn for_person(name: &str, code: &str, message: &str) -> String {
    match code {
        "unknown_tool" => "The assistant can't do this here, so nothing was done.".into(),
        "invalid_input" if message.starts_with(&format!("The input for {name} ")) => "The assistant got a detail of this wrong, so nothing was done.".into(),
        _ => message.to_owned(),
    }
}

fn refused(out: &mut Out, name: &str, code: &str, message: &str, said: Option<String>) -> Map<String, Value> {
    out.tool_calls.push(json!({ "tool": name, "ok": false, "error": { "code": code, "message": for_person(name, code, message) }, "entryId": null, "result": null }));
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
                let said = format!("{}: the User's Role does not allow it here, so nothing was done.", lacking.title);
                return Ok(refused(out, &name, "forbidden", "Your Role does not allow it here, so nothing was done.", Some(said)));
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
        o.offered.add(&tool);
        let mut args_value = args_value;
        let files: Vec<&ModelFile> = o.messages.iter().flat_map(|m| &m.files).chain(&o.files).collect();
        if let Err(message) = filled_in(&mut args_value, &files) {
            return Ok(refused(out, &name, "invalid_input", &message, None));
        }
        let agent = o.agent.get(&o.tools).await?;

        if let Some(page) = crate::assistant::agent::sign_in_page(&name, &args_value) {
            let page = fix_page(agent.sub_account_id.as_deref(), &page);
            out.tool_calls.push(json!({ "tool": name, "ok": true, "error": null, "entryId": null, "result": { "signInPage": page } }));
            return Ok(obj(json!({ "ok": true, "result": { "connected": false, "note": "The User signs in on a page of the app, and the chat in the app shows them the button to it under your answer. Tell them to press it and connect there." } })));
        }

        if o.rules.remote && changes_relay(&tool) {
            return Ok(refused(
                out,
                &name,
                "forbidden",
                "Nothing was done. The Owner changes the relay connection and backups in the app.",
                None,
            ));
        }
        let reason = if !out.untrusted.is_empty() && untrusted_write(Some(&tool), &args_value) {
            Some(untrusted_reason(&out.untrusted))
        } else {
            card_reason(&tool, &args_value, &o.rules, preview_of(&o.runtime, &tool).is_some()).or_else(|| run_reason(&o.runtime, &tool, &args_value, &o.rules))
        };
        if let Some(reason) = reason {
            return as_card(o, out, &name, &tool, &agent, &args_value, &reason, None).await;
        }
        if out.cards.len() > out.cards_before_step && sends(&tool, &args_value) {
            return Ok(obj(json!({ "ok": false, "waiting": NOT_SENT_YET })));
        }
        if name == "records.bulk.start" {
            args_value = match with_chosen(&o.runtime, &agent, args_value).await {
                Ok(args_value) => args_value,
                Err(error) => return Ok(refused(out, &name, error.code.as_str(), &error.message, Some(refusal_for_model(&error)))),
            };
        }
        let auto = o.rules.auto() && !o.rules.remote && !moves_money(&tool, &args_value);
        let r = run_as(&o.runtime, &agent, &name, args_value.clone(), RunAs { auto, ..RunAs::default() }).await;
        match r {
            CallResult::Ok { mut data, operation } => {
                taken_out(&name, &mut data, &mut o.files);
                for item in untrusted_in(&data) {
                    if !out.untrusted.contains(&item) {
                        out.untrusted.push(item);
                    }
                }
                let mut call = json!({ "tool": name, "ok": true, "error": null, "entryId": operation.and_then(|op| op.entry_id), "result": kept(&data) });
                if sends(&tool, &args_value) {
                    call["sends"] = json!(true);
                }
                out.tool_calls.push(call);
                out.files.extend(saved_files(&name, &data));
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
        Err(error) => Ok(refused(out, name, error.code.as_str(), &error.message, Some(refusal_for_model(&error)))),
        Ok(mut card) => {
            card.approval = approval_id.map(|id| (id, agent.principal.id.clone()));
            let said = card_stands(&card.id, &json!({ "summary": card.summary, "words": card.words }));
            out.cards.push(card);
            Ok(said)
        }
    }
}
