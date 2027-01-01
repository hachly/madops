// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::runtime::operations::operation_token;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::kit;
use madops_base::tenant::{CHAT_WORK, PrincipalKind, Work};
use madops_base::tool::{ActionClass, Calls, CopyRule, CostEstimate, GuidePrice, Permission, RoleAction, Spends, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use std::sync::{LazyLock, Mutex};
use madops_base::context::{CallResult, Caller, CheckFor, CheckedFor, NestedCallOptions, OutsideAgain, OutsideOptions, kept};
use madops_base::db::Param;
use madops_base::error::{ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{same_value, stringify};
use madops_base::kit::{because_of, input_json_schema, not_by_a_person, untrusted_in, untrusted_write};
use madops_base::record::{changed, db_of, one, place_of};
use madops_base::runtime::{CallOptions, Registry};
use madops_base::tool::{SensitiveKind, Surface, estimate_at};
use madops_base::words::lacks_right;
use serde_json::Map;
use sha2::{Digest, Sha256};
use crate::agents::actions::{VERIFY_NEEDED, WRITER_READS, chat_writer};
use crate::agents::prompt::{business_zone, it_is};
use crate::agents::runtime::{TASK_TOOL, agent_tenant, data_of, result_of, result_value};
use crate::agents::store::{ids_of, load_agent};
use crate::files::{OPEN_FILE, library_files, opened_in, taken_out};
use crate::gateway::{NO_ANSWER, hex};
use crate::items::{ai_place_of, list_items};
use crate::ports::{ModelFile, ModelMessage, ModelReply, ModelToolSpec};
use crate::refusals::{OUTSIDE_IS_DATA, answer_for_model, js_slice, refusal_for_model};
use crate::shapes::{js_trim, reply_estimate};
use crate::tools::connectors::{CONNECTOR_CALL, named_specs};
use crate::tools::draft::record_for;
use crate::tools::gateway::GATEWAY_TOOL;
use madops_base::json::object_of as obj;
use crate::shapes::approval_of;

pub const RUN_TOOL: &str = "live-ai-agents.run";
const HAND_OFF_RIGHTS: [(&str, RoleAction); 2] = [("conversations", RoleAction::Send), ("ai", RoleAction::View)];
pub const TASK_RUN_KIND: &str = "ai-agent-task";
pub const MOST_TOOL_CALLS: i64 = 200;
const TOOL_CALLS: i64 = 100;
const HELD_CALLS: i64 = 21;
const NOT_MADE: &str = "Not made: this run has made all the calls it may.";
pub const LAST_REPORT: &str = "You can't use any more tools in this run. Say what you did and what is still to do, in a few sentences: only what a tool said is done is done.";
const RESULT_TEXT: usize = 8_000;

fn system_words() -> String {
    [
        "You are an agent working on one task inside a business's workflow, about one of its records.",
        "Use the tools you are offered where they help. When the task is done, answer with a short summary of what you did.",
        OUTSIDE_IS_DATA,
    ]
    .join(" ")
}

const UNTRUSTED_TASK_REASON: &str = "Its task quotes what someone outside the business sent (a website's visitor), which anyone can type: a person must approve each change or send it makes.";
const UNPROVEN_REASON: &str = "It answers a website chat whose writer has not shown that they are this Contact: a person must approve each change or send it makes.";
const HELD_FOR_PERSON: &str = "Not made: its task quotes what a website's visitor sent, so it waits for you to approve it.";

fn turn_of(operation_id: Option<&str>) -> String {
    let Some(op) = operation_id else { return new_id() };
    let h = hex(&Sha256::digest(stringify(&json!(["agent-run.turn", op])).as_bytes()));
    let variant = (u8::from_str_radix(&h[16..17], 16).unwrap_or(0) & 0x3) | 0x8;
    format!("{}-{}-8{}-{:x}{}-{}", &h[0..8], &h[8..12], &h[13..16], variant, &h[17..20], &h[20..32])
}

fn logged_call(c: &Value) -> Value {
    let data = c.get("result").filter(|r| r.is_object());
    let made = data.map(|d| {
        let mut made = Map::new();
        for k in ["id", "status", "start", "end", "conversationId"] {
            if let Some(v) = d.get(k).filter(|v| v.is_string()) {
                made.insert(k.to_owned(), v.clone());
            }
        }
        made
    });
    let mut out = json!({ "tool": c["tool"], "ok": c["outcome"] == "done", "error": c["error"].get("message").cloned().unwrap_or(Value::Null), "approvalId": null });
    if let Some(made) = made.filter(|m| !m.is_empty()) {
        out["result"] = Value::Object(made);
    }
    out
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_owned(),
        other => stringify(other),
    }
}

fn tool_message(content: Value) -> ModelMessage {
    ModelMessage::new("tool", answer_for_model(content, RESULT_TEXT))
}

fn error_of(result: &CallResult) -> Value {
    match result {
        CallResult::Ok { .. } => Value::Null,
        CallResult::Err(error) => json!(error.message),
    }
}

struct Run {
    registry: Arc<Registry>,
    allowed: Vec<String>,
    connections: Vec<(String, String)>,
    untrusted_task: bool,
    unproven: bool,
    by_person: bool,
    most: i64,
    wait_for_approval: bool,
    specs: Vec<ModelToolSpec>,
    turn: Value,
    out: Map<String, Value>,
    messages: Vec<ModelMessage>,
    files: Vec<ModelFile>,
    untrusted: Vec<String>,
    held: Arc<Mutex<Vec<(String, Value)>>>,
    spent: i64,
    currency: String,
    made: i64,
    now: String,
}

struct Made {
    waits: Option<(String, Vec<Value>)>,
    unread: Vec<String>,
    limit: bool,
}

async fn writes_to_unproven(tools: &Caller, tool: &str, input: &Value) -> Result<bool, Error> {
    let Some((by, id)) = [("conversationId", "conversationId"), ("answers", "messageId")].into_iter().find_map(|(from, by)| Some((by, input[from].as_str()?))).filter(|_| tool == "conversations.send") else {
        return Ok(false);
    };
    let mut ask = json!({ by: id });
    if let Some(channel) = input["channel"].as_str().or_else(|| input["channelAccountId"].as_str().map(|_| "live-chat")) {
        ask["channel"] = json!(channel);
    }
    Ok(!matches!(tools.call_with(VERIFY_NEEDED, ask, NestedCallOptions::default()).await?, CallResult::Ok { data, .. } if data["needed"] == false))
}

fn named(parts: &Value) -> String {
    hex(&Sha256::digest(stringify(parts).as_bytes()))[..40].to_owned()
}

impl Run {
    fn holds(&self, name: &str) -> bool {
        self.untrusted_task && self.registry.get(name).is_none_or(|t| t.action_class != ActionClass::Read)
    }

    fn untrusted_task_mark(&self) -> (SensitiveKind, String) {
        (SensitiveKind::UntrustedMessage, if self.unproven { UNPROVEN_REASON } else { UNTRUSTED_TASK_REASON }.to_owned())
    }

    fn connection_of(&self, name: &str) -> Option<String> {
        self.connections.iter().rev().find(|(n, _)| n == name).map(|(_, id)| id.clone())
    }

    fn tool_calls(&mut self) -> &mut Vec<Value> {
        self.out.entry("toolCalls").or_insert_with(|| json!([])).as_array_mut().expect("toolCalls is a list")
    }

    fn cost(&self) -> Value {
        json!({ "amountMicros": self.spent, "currency": self.currency })
    }

    fn failed(&self, reason: String) -> Value {
        let mut out = self.out.clone();
        out.insert("outcome".into(), json!("failed"));
        out.insert("reason".into(), json!(reason));
        out.insert("cost".into(), self.cost());
        Value::Object(out)
    }

    fn waiting(&self, approval_id: String, queue: Vec<Value>, round: i64) -> Value {
        let mut out = self.out.clone();
        out.insert("outcome".into(), json!("waiting"));
        out.insert("reason".into(), json!("A call waits for a person to approve it in the Approvals list."));
        out.insert("approvalId".into(), json!(approval_id));
        let mut resume = json!({
            "messages": self.messages,
            "queue": queue,
            "approvalId": approval_id,
            "round": round,
            "turnId": self.turn["id"],
            "toolCalls": self.out["toolCalls"],
            "untrusted": self.untrusted,
            "spent": self.spent,
            "currency": self.currency,
        });
        if self.untrusted_task {
            resume["untrustedTask"] = json!(true);
        }
        out.insert("resume".into(), resume);
        out.insert("cost".into(), self.cost());
        Value::Object(out)
    }

    fn log(&mut self, given: Option<&str>, logged: Value) {
        let before = given.and_then(|g| self.tool_calls().iter().position(|c| c["approvalId"].as_str() == Some(g)));
        match before {
            Some(i) => self.tool_calls()[i] = logged,
            None => self.tool_calls().push(logged),
        }
    }

    async fn ask(&mut self, tools: &Caller, round: i64, specs: &[ModelToolSpec]) -> Result<ModelReply, Error> {
        let mut request = json!({ "feature": "workflow-steps", "messages": self.messages, "turn": self.turn });
        if !specs.is_empty() {
            request["tools"] = json!(specs);
        }
        if !self.files.is_empty() {
            request["files"] = json!(self.files);
        }
        let key = format!("model.{}", named(&json!(stringify(&json!([round, request])).replace(&self.now, ""))));
        let asked = tools.call_with(GATEWAY_TOOL, request, NestedCallOptions { key: Some(key), ..NestedCallOptions::default() }).await?;
        let answer = data_of(asked)?;
        let cost = &answer["usage"]["cost"];
        if !cost.is_null() {
            self.spent += cost["amountMicros"].as_i64().unwrap_or(0);
            self.currency = cost["currency"].as_str().unwrap_or_default().to_owned();
        }
        Ok(ModelReply(answer["reply"].clone()))
    }

    async fn stopped(mut self, tools: &Caller, round: i64) -> Result<Value, Error> {
        self.messages.push(ModelMessage::new("user", LAST_REPORT));
        let said = match self.ask(tools, round, &[]).await {
            Ok(reply) => reply.text().map(|t| js_trim(t).to_owned()).filter(|t| !t.is_empty()),
            Err(error) if error.as_tool().is_some() => None,
            Err(error) => return Err(error),
        };
        let mut out = self.failed(format!("It reached its limit of {} tool calls before the task was done.", self.most));
        if let Some(said) = said {
            out["answer"] = json!(said);
        }
        Ok(out)
    }

    async fn make_calls(&mut self, tools: &Caller, calls: &[Value], resumed_with: Option<String>) -> Result<Made, Error> {
        let mut unread: Vec<String> = Vec::new();
        for (i, asking) in calls.iter().enumerate() {
            let given = if i == 0 { resumed_with.clone() } else { None };
            if given.is_none() && self.tool_calls().len() as i64 >= self.most {
                for left in &calls[i..] {
                    self.messages.push(tool_message(json!({ "id": left["id"], "tool": left["tool"], "ok": false, "error": NOT_MADE })));
                }
                return Ok(Made { waits: None, unread, limit: true });
            }
            let tool = asking["tool"].as_str().unwrap_or_default().to_owned();
            let input = asking.get("input").cloned().unwrap_or(Value::Null);
            let id = asking["id"].clone();
            self.made += 1;
            let key = format!("call.{}", named(&json!([self.made, tool, input, given])));
            let connection_id = self.connection_of(&tool);
            let chat = self.allowed.contains(&tool) && writes_to_unproven(tools, &tool, &input).await?;
            let holding = chat || if connection_id.is_some() { self.holds(CONNECTOR_CALL) } else { self.allowed.contains(&tool) && self.holds(&tool) };
            let object_input = if input.is_object() { input.clone() } else { json!({}) };
            if self.by_person && holding {
                let call = match &connection_id {
                    Some(connection_id) => (CONNECTOR_CALL.to_owned(), json!({ "name": tool, "input": object_input, "connectionId": connection_id })),
                    None => (tool.clone(), input.clone()),
                };
                {
                    let mut held = self.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if !held.iter().any(|h| h.0 == call.0 && same_value(&h.1, &call.1)) {
                        held.push(call);
                    }
                }
                self.tool_calls().push(json!({ "tool": tool, "ok": false, "error": HELD_FOR_PERSON, "approvalId": null }));
                self.messages.push(tool_message(json!({ "id": id, "tool": tool, "ok": false, "error": "This waits for a person to approve it; it has not happened." })));
                continue;
            }
            if let Some(connection_id) = connection_id {
                let options = NestedCallOptions { key: Some(key), sensitive: self.holds(CONNECTOR_CALL).then(|| self.untrusted_task_mark()), approval_id: given.clone(), ..NestedCallOptions::default() };
                let answered = tools.call_with(CONNECTOR_CALL, json!({ "name": tool, "input": object_input, "connectionId": connection_id }), options).await?;
                let approval_id = approval_of(&answered);
                let text = match &answered {
                    CallResult::Ok { data, .. } => Some(data["text"].clone()),
                    CallResult::Err(_) => None,
                };
                let mut logged = json!({ "tool": tool, "ok": answered.ok(), "error": error_of(&answered), "approvalId": approval_id.clone().or(given.clone()) });
                if let Some(text) = &text {
                    logged["result"] = json!(js_slice(text.as_str().unwrap_or_default(), RESULT_TEXT));
                }
                self.log(given.as_deref(), logged);
                if let Some(approval_id) = approval_id.clone().filter(|_| self.wait_for_approval) {
                    return Ok(Made { waits: Some((approval_id, calls[i..].to_vec())), unread, limit: false });
                }
                let content = match (&answered, &approval_id) {
                    (CallResult::Ok { .. }, _) => json!({ "id": id, "tool": tool, "ok": true, "result": { "text": text } }),
                    (_, Some(approval_id)) => json!({ "id": id, "tool": tool, "ok": false, "waitsForApproval": approval_id, "error": "This waits for a person to approve it in the Approvals list; it has not happened." }),
                    (CallResult::Err(error), None) => json!({ "id": id, "tool": tool, "ok": false, "error": refusal_for_model(error) }),
                };
                self.messages.push(tool_message(content));
                continue;
            }
            if !self.allowed.contains(&tool) {
                let error = format!("{tool} is not one of the tools this agent may use.");
                self.tool_calls().push(json!({ "tool": tool, "ok": false, "error": error, "approvalId": null }));
                self.messages.push(tool_message(json!({ "id": id, "tool": tool, "ok": false, "error": error })));
                continue;
            }
            let found = self.registry.get(&tool);
            let forged = !self.untrusted.is_empty() && untrusted_write(found.as_deref(), &input);
            let sensitive = if forged { Some(because_of(&self.untrusted)) } else if chat { Some((SensitiveKind::UntrustedMessage, UNPROVEN_REASON.to_owned())) } else if self.holds(&tool) { Some(self.untrusted_task_mark()) } else { None };
            let options = NestedCallOptions { key: Some(key), as_own_action: true, sensitive, approval_id: given.clone(), ..NestedCallOptions::default() };
            let mut result = tools.call_with(&tool, input, options).await?;
            if let CallResult::Ok { data, .. } = &mut result {
                taken_out(&tool, data, &mut self.files);
                for item in untrusted_in(data) {
                    if !self.untrusted.contains(&item) {
                        self.untrusted.push(item);
                    }
                }
            }
            let approval_id = approval_of(&result);
            let logged = json!({ "tool": tool, "ok": result.ok(), "error": error_of(&result), "approvalId": approval_id.clone().or(given.clone()) });
            self.log(given.as_deref(), logged);
            if let Some(approval_id) = approval_id.clone().filter(|_| self.wait_for_approval) {
                return Ok(Made { waits: Some((approval_id, calls[i..].to_vec())), unread, limit: false });
            }
            let content = match (&result, &approval_id) {
                (CallResult::Ok { data, .. }, _) => json!({ "id": id, "tool": tool, "ok": true, "result": data }),
                (_, Some(approval_id)) => json!({ "id": id, "tool": tool, "ok": false, "waitsForApproval": approval_id, "error": "This waits for a person to approve it in the Approvals list; it has not happened." }),
                (CallResult::Err(error), None) => json!({ "id": id, "tool": tool, "ok": false, "error": refusal_for_model(error) }),
            };
            self.messages.push(tool_message(content));
            if approval_id.is_some() && found.is_some_and(|t| t.action_class == ActionClass::Read) {
                unread.push(tool);
            }
        }
        Ok(Made { waits: None, unread, limit: false })
    }

    fn after(&self, calls: Made, round: i64) -> Option<Value> {
        if let Some((approval_id, queue)) = calls.waits {
            return Some(self.waiting(approval_id, queue, round));
        }
        if !calls.unread.is_empty() {
            let mut names: Vec<String> = Vec::new();
            for name in calls.unread {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            return Some(self.failed(format!("It stopped: reading with {} waits for a person to approve it in the Approvals list.", names.join(", "))));
        }
        None
    }

    async fn work(mut self, tools: Caller, resumed: Option<Value>) -> Result<Value, Error> {
        if let Some(resumed) = &resumed {
            let may = self.allowed.iter().any(|t| t == OPEN_FILE);
            for (i, input) in opened_in(self.messages.iter().filter(|m| may && m.role == "assistant").map(|m| m.content.as_str())).into_iter().enumerate() {
                let options = NestedCallOptions { key: Some(format!("opened.{i}")), as_own_action: true, ..NestedCallOptions::default() };
                if let CallResult::Ok { mut data, .. } = tools.call_with(OPEN_FILE, input, options).await? {
                    taken_out(OPEN_FILE, &mut data, &mut self.files);
                }
            }
            let queue = resumed["queue"].as_array().cloned().unwrap_or_default();
            let calls = self.make_calls(&tools, &queue, resumed["approvalId"].as_str().map(str::to_owned)).await?;
            let round = resumed["round"].as_i64().unwrap_or(0);
            if calls.limit {
                return self.stopped(&tools, round + 1).await;
            }
            if let Some(ended) = self.after(calls, round) {
                return Ok(ended);
            }
            self.messages.push(ModelMessage::new("user", self.now.clone()));
        }
        let first = resumed.as_ref().map_or(0, |r| r["round"].as_i64().unwrap_or(0) + 1);
        let mut n = first;
        while n <= self.most {
            let specs = self.specs.clone();
            let reply = match self.ask(&tools, n, &specs).await {
                Ok(reply) => reply,
                Err(error) => match error.as_tool() {
                    Some(tool) if (tool.code == ErrorCode::Internal || tool.message == NO_ANSWER) && tool.waits_for.is_none() && !self.tool_calls().is_empty() => return Ok(self.failed(tool.message.clone())),
                    _ => return Err(error),
                },
            };
            if reply.kind() == "text" {
                let mut out = self.out.clone();
                out.insert("answer".into(), json!(js_trim(reply.text().unwrap_or_default())));
                out.insert("cost".into(), self.cost());
                return Ok(Value::Object(out));
            }
            if reply.kind() != "tool-calls" {
                return Ok(self.failed("The model answered with something this step cannot use.".to_owned()));
            }
            let calls = reply.0["calls"].as_array().cloned().unwrap_or_default();
            self.messages.push(ModelMessage::new("assistant", stringify(&reply.0["calls"])));
            let made = self.make_calls(&tools, &calls, None).await?;
            if made.limit {
                return self.stopped(&tools, n + 1).await;
            }
            if let Some(ended) = self.after(made, n) {
                return Ok(ended);
            }
            n += 1;
        }
        self.stopped(&tools, n).await
    }
}

async fn live_ai_agents_run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = crate::state::ai_of(&ctx)?;
    ai.gateway.require_feature(&ctx, "workflow-steps").await?;
    let none = json!({ "outcome": "done", "answer": null, "reason": null, "toolCalls": [], "skills": [], "cost": null });
    let early = |reason: String| {
        let mut out = none.clone();
        out["outcome"] = json!("failed");
        out["reason"] = json!(reason);
        kept(&ctx, out)
    };
    let mut untrusted_task = input["untrustedTask"] == true || input["resume"]["untrustedTask"] == true;
    let answers = input.get("answers").and_then(Value::as_str);
    let unproven = match input.get("recordId").and_then(Value::as_str) {
        Some(id) => chat_writer(&ctx, Some(id), answers, None).await?.is_some_and(|(_, proven)| !proven),
        None => false,
    };
    if let Some(live_agent_id) = input.get("liveAgentId").and_then(Value::as_str) {
        for (module, action) in HAND_OFF_RIGHTS {
            let checked = ctx.services.check_for(CheckFor { tool: Some(RUN_TOOL.to_owned()), permission: Some((module.to_owned(), action)), ..CheckFor::default() }).await?;
            if !matches!(checked, CheckedFor::Allow(_)) {
                return Err(ToolError::new(ErrorCode::Forbidden, lacks_right(module, action.as_str(), "handing a task to a Live AI agent")).into());
            }
        }
        if untrusted_task {
            return Ok(early("This task quotes what a website visitor sent, so it is not handed to a Live AI agent. Use an agent step with tools instead. Nothing was charged.".to_owned()));
        }
        let runtime = ai.platform.runtime().clone();
        let record_id = input.get("recordId").and_then(Value::as_str).map(str::to_owned);
        let contact = match &record_id {
            None => None,
            Some(id) => Some(ctx.tools().call("contacts.get", json!({ "id": id })).await?),
        };
        let (Some(record_id), true) = (record_id, contact.as_ref().is_some_and(CallResult::ok)) else {
            return Ok(early("A Live AI agent works with a Contact, and this task is about none it can see; nothing was charged.".to_owned()));
        };
        let place = place_of(&ctx.tenant)?;
        let agent = match load_agent(db_of(&ctx)?, &place, live_agent_id, crate::gateway::DEFAULT_TEXT_MODEL, false, false).await {
            Ok(agent) => agent,
            Err(error) if error.as_tool().is_some_and(|e| e.code == ErrorCode::NotFound) => {
                return Ok(early("The Live AI agent this step hands its task to is gone. Pick another and publish the workflow again; nothing was charged.".to_owned()));
            }
            Err(error) => return Err(error),
        };
        let operation_id = match &ctx.operation_id {
            None => new_id(),
            Some(op) => format!("agent-task.{}", &hex(&Sha256::digest(stringify(&json!([operation_token(&ctx.tenant, op), agent.id])).as_bytes()))[..48]),
        };
        let mut tenant = agent_tenant(&place.account_id, &place.sub_account_id, &agent.id, agent.permission_version, &record_id);
        tenant.work = answers.filter(|_| unproven).map(|id| Work { kind: CHAT_WORK.to_owned(), id: id.to_owned() });
        let task = input["task"].clone();
        let handed = ctx
            .services
            .outside(
                Box::new(move |_tools| {
                    Box::pin(async move {
                        let mut options = CallOptions::new(tenant, Surface::Workflow);
                        options.operation_id = Some(json!(operation_id));
                        Ok(result_value(&runtime.run(TASK_TOOL, json!({ "task": task }), options).await))
                    })
                }),
                Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
            )
            .await?;
        let data = match result_of(&handed) {
            Err(error) => return Ok(early(format!("{} could not take the task: {}", agent.name, error.message))),
            Ok(data) => data,
        };
        let mut out = none.clone();
        out["outcome"] = data["outcome"].clone();
        out["answer"] = data["answer"].clone();
        out["reason"] = data["reason"].clone();
        out["toolCalls"] = Value::Array(data["toolCalls"].as_array().into_iter().flatten().map(logged_call).collect());
        out["cost"] = data["cost"].clone();
        return Ok(kept(&ctx, out));
    }
    untrusted_task = untrusted_task || unproven;
    let db = db_of(&ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let mcp_ids = ids_of(&input["mcpServerIds"]);
    let servers = named_specs(db, &place, &mcp_ids).await?;
    if mcp_ids.iter().any(|id| !servers.iter().any(|s| &s.connection_id == id)) {
        return Ok(early("An outside MCP server it attaches is no longer connected here; connect it again or take it off the step. Nothing was charged.".to_owned()));
    }
    let connections: Vec<(String, String)> = servers.iter().map(|s| (s.spec.name.clone(), s.connection_id.clone())).collect();
    let skill_ids = ids_of(&input["skillIds"]);
    let skills = if skill_ids.is_empty() { Vec::new() } else { list_items(db, &place, "skill", "id = ANY ($4::uuid[]) AND data->>'scope' IN ('sub-account', 'account')", &[Param::array(&skill_ids)]).await? };
    let task = input["task"].as_str().unwrap_or_default();
    let mut parts = vec![format!("The task:\n{task}")];
    if let Some(record_id) = input.get("recordId").and_then(Value::as_str) {
        match record_for(&ctx, record_id, false).await {
            Ok(Some(record)) => {
                untrusted_task = untrusted_task || record.visitor_data;
                parts.push(format!("The {} this is about (its id is {record_id}):\n{}", record.kind, record.text));
            }
            Ok(None) => {}
            Err(error) => match error.as_tool() {
                Some(tool) if tool.code != ErrorCode::Internal => {}
                _ => return Err(error),
            },
        }
    }
    let mut skill_files = false;
    if !skills.is_empty() {
        let mut lines: Vec<String> = Vec::new();
        for s in &skills {
            lines.push(format!("- {}: {}", s.name.as_deref().unwrap_or("Skill"), text_of(&s.data["instructions"])));
            let ids = ids_of(&s.data["fileIds"]);
            for file in library_files(&ctx.tools(), &ids.iter().map(String::as_str).collect::<Vec<_>>()).await? {
                lines.push(format!("  Its file \"{}\" (id {}): open it with {OPEN_FILE} when it may help.", text_of(&file["name"]), text_of(&file["id"])));
                skill_files = true;
            }
        }
        parts.push(format!("Follow these skills where they apply:\n{}", lines.join("\n")));
    }
    let now = it_is(ctx.now(), &business_zone(&ctx).await?);
    let most = input["maxToolCalls"].as_i64().unwrap_or(TOOL_CALLS).min(MOST_TOOL_CALLS);
    parts.push(now.clone());
    if most < TOOL_CALLS {
        parts.push(format!("You can make up to {most} tool calls."));
    }
    let mut messages = vec![ModelMessage::new("system", system_words()), ModelMessage::new("user", parts.join("\n\n"))];
    let mut allowed: Vec<String> = Vec::new();
    for name in ids_of(&input["tools"]).into_iter().chain(skill_files.then(|| OPEN_FILE.to_owned())) {
        if !allowed.contains(&name) {
            allowed.push(name);
        }
    }
    let registry = ai.platform.runtime().registry().clone();
    let mut specs: Vec<ModelToolSpec> = allowed
        .iter()
        .filter_map(|name| {
            let tool = registry.get(name)?;
            Some(ModelToolSpec { name: name.clone(), description: Some(js_slice(&tool.description, 4_000)), input_schema: Some(input_json_schema(&tool)) })
        })
        .collect();
    specs.extend(servers.into_iter().map(|s| s.spec));
    let resumed = input.get("resume").filter(|r| r.is_object()).cloned();
    let mut out = obj(none.clone());
    if untrusted_task {
        out.insert("visitorData".into(), json!(true));
    }
    out.insert("skills".into(), Value::Array(skills.iter().map(|s| json!(s.name.as_deref().unwrap_or("Skill"))).collect()));
    if let Some(r) = &resumed {
        out.insert("toolCalls".into(), r["toolCalls"].clone());
    }
    let untrusted = resumed.as_ref().map(|r| ids_of(&r["untrusted"])).unwrap_or_default();
    let by_person = !not_by_a_person(&ctx);
    let held: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let turn_id = match resumed.as_ref().and_then(|r| r["turnId"].as_str()) {
        Some(id) => id.to_owned(),
        None => turn_of(ctx.operation_id.as_deref().map(|id| operation_token(&ctx.tenant, id)).as_deref()),
    };
    let turn = json!({ "id": turn_id, "maxCalls": (most + 1).min(HELD_CALLS) });
    let spent = resumed.as_ref().and_then(|r| r["spent"].as_i64()).unwrap_or(0);
    let currency = resumed.as_ref().and_then(|r| r["currency"].as_str()).unwrap_or("USD").to_owned();
    if let Some(r) = &resumed {
        messages = r["messages"].as_array().into_iter().flatten().map(|m| ModelMessage::new(m["role"].as_str().unwrap_or_default(), m["content"].as_str().unwrap_or_default())).collect();
    }
    let run = Run {
        registry,
        allowed,
        connections,
        untrusted_task,
        unproven,
        by_person,
        most,
        wait_for_approval: input["waitForApproval"] == true,
        specs,
        turn: turn.clone(),
        out,
        messages,
        files: Vec::new(),
        untrusted,
        held: held.clone(),
        spent,
        currency,
        made: 0,
        now,
    };
    let worked = ctx
        .services
        .outside(Box::new(move |tools: Caller| Box::pin(run.work(tools, resumed))), Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }))
        .await?;
    let held: Vec<(String, Value)> = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    let ended = if held.is_empty() {
        worked
    } else {
        let mut ended = worked;
        ended["held"] = Value::Array(held.into_iter().map(|(tool, input)| json!({ "tool": tool, "input": input })).collect());
        ended
    };
    let snapshot = json!({
        "outcome": ended["outcome"],
        "turn": turn["id"],
        "toolCalls": ended["toolCalls"].as_array().into_iter().flatten().map(|c| json!({ "tool": c["tool"], "ok": c["ok"], "approvalId": c["approvalId"] })).collect::<Vec<_>>(),
        "skills": ended["skills"],
        "cost": ended["cost"],
    });
    changed(&ctx, TASK_RUN_KIND, &new_id(), None, (&snapshot, 1));
    Ok(ended)
}

fn live_ai_agents_run_estimate(_input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    estimate_at(price, &[(madops_base::pricing::NEON_ITEM, 1.0)], reply_estimate())
}

pub(crate) static UUID: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^([0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$").expect("pattern"));

async fn live_ai_agents_run_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = ai_place_of(&ctx.tenant);
    let ids = |list: &Value| -> Vec<String> { list.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|id| UUID.is_match(id)).map(str::to_owned).collect() };
    let servers: Vec<String> = list_items(db, &place, "connector", "id = ANY ($4::uuid[])", &[Param::array(&ids(&input["mcpServerIds"]))]).await?.into_iter().map(|c| c.id).collect();
    let skills: Vec<String> = list_items(db, &place, "skill", "id = ANY ($4::uuid[]) AND data->>'scope' IN ('sub-account', 'account')", &[Param::array(&ids(&input["skillIds"]))]).await?.into_iter().map(|c| c.id).collect();
    let mut problems: Vec<Value> = Vec::new();
    if let Some(live_agent_id) = input.get("liveAgentId").filter(|v| !v.is_null()) {
        let agent_id = ids(&json!([live_agent_id])).into_iter().next();
        let here = match agent_id {
            None => None,
            Some(agent_id) => {
                let here = place_of(&ctx.tenant)?;
                one(db, "SELECT id FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL", madops_base::params![&here.sub_account_id, &here.account_id, &agent_id]).await?
            }
        };
        if here.is_none() {
            problems.push(json!({ "path": "liveAgentId", "message": "Hand the task only to a Live AI agent of this Sub-account." }));
        }
    }
    for (i, id) in input["mcpServerIds"].as_array().into_iter().flatten().enumerate() {
        if !id.as_str().is_some_and(|id| servers.iter().any(|s| s == id)) {
            problems.push(json!({ "path": format!("mcpServerIds.{i}"), "message": "Only an outside MCP server connected here can be attached." }));
        }
    }
    for (i, id) in input["skillIds"].as_array().into_iter().flatten().enumerate() {
        if !id.as_str().is_some_and(|id| skills.iter().any(|s| s == id)) {
            problems.push(json!({ "path": format!("skillIds.{i}"), "message": "Only the Sub-account's or the Account's skills can be attached." }));
        }
    }
    Ok(json!({ "problems": problems }))
}

fn live_ai_agents_run_input() -> Schema {
    z::object([
        ("task", z::string().trim().min(1).max(20000)),
        ("recordId", z::uuid().optional()),
        ("liveAgentId", z::uuid().optional()),
        ("tools", z::array(kit::tool_name(Some(z::string().min(1).max(200)))).max(200).default(json!([]))),
        ("mcpServerIds", z::array(z::uuid()).max(20).default(json!([]))),
        ("skillIds", z::array(z::uuid()).max(20).default(json!([]))),
        ("maxToolCalls", z::int().gt(0).default(json!(TOOL_CALLS))),
        ("waitForApproval", z::boolean().default(json!(false))),
        ("untrustedTask", z::boolean().default(json!(false))),
        ("answers", z::platform_field(z::uuid()).optional().describe("The message that started the run.")),
        (
            "resume",
            z::object([
                ("messages", z::array(z::object([("role", z::enumeration(&["system", "user", "assistant", "tool"])), ("content", z::string())])).max(1000)),
                ("queue", z::array(z::object([("id", z::string().max(200)), ("tool", z::string().min(1).max(200)), ("input", z::unknown())])).min(1).max(MOST_TOOL_CALLS)),
                ("approvalId", z::uuid()),
                ("round", z::int().gte(0).lte(MOST_TOOL_CALLS)),
                ("turnId", z::uuid()),
                (
                    "toolCalls",
                    z::array(z::object([("tool", z::string()), ("ok", z::boolean()), ("error", z::string().nullable()), ("approvalId", z::string().nullable()), ("result", z::unknown().optional())]))
                        .max(MOST_TOOL_CALLS + 1),
                ),
                ("untrusted", z::array(z::string()).max(200)),
                ("spent", z::int().gte(0).lte(1000000000000_i64)),
                ("currency", z::string().regex(r#"^[A-Z]{3}$"#, None)),
                ("untrustedTask", z::literal(json!(true)).optional()),
            ])
            .optional(),
        ),
    ])
}

fn live_ai_agents_run_output() -> Schema {
    z::object([
        ("outcome", z::enumeration(&["done", "failed", "waiting"])),
        ("approvalId", z::string().nullable().optional()),
        (
            "resume",
            z::object([
                ("messages", z::array(z::object([("role", z::enumeration(&["system", "user", "assistant", "tool"])), ("content", z::string())])).max(1000)),
                ("queue", z::array(z::object([("id", z::string().max(200)), ("tool", z::string().min(1).max(200)), ("input", z::unknown())])).min(1).max(MOST_TOOL_CALLS)),
                ("approvalId", z::uuid()),
                ("round", z::int().gte(0).lte(MOST_TOOL_CALLS)),
                ("turnId", z::uuid()),
                (
                    "toolCalls",
                    z::array(z::object([("tool", z::string()), ("ok", z::boolean()), ("error", z::string().nullable()), ("approvalId", z::string().nullable()), ("result", z::unknown().optional())]))
                        .max(MOST_TOOL_CALLS + 1),
                ),
                ("untrusted", z::array(z::string()).max(200)),
                ("spent", z::int().gte(0).lte(1000000000000_i64)),
                ("currency", z::string().regex(r#"^[A-Z]{3}$"#, None)),
                ("untrustedTask", z::literal(json!(true)).optional()),
            ])
            .nullable()
            .optional(),
        ),
        ("answer", z::string().nullable()),
        ("reason", z::string().nullable()),
        (
            "toolCalls",
            z::array(z::object([("tool", z::string()), ("ok", z::boolean()), ("error", z::string().nullable()), ("approvalId", z::string().nullable()), ("result", z::unknown().optional())])),
        ),
        ("skills", z::array(z::string())),
        ("cost", z::object([("amountMicros", z::int()), ("currency", z::string())]).nullable()),
        ("held", z::array(z::object([("tool", z::string()), ("input", z::unknown())])).optional()),
        ("visitorData", z::literal(json!(true)).optional()),
    ])
}

fn live_ai_agents_run_tool() -> Tool {
    Tool {
        name: "live-ai-agents.run",
        title: "Run an agent on a task",
        description: "Works on a task about one Record with the tools named, calling each as the caller, up to its limit of tool calls, and with the skills named. Answers what it did, each tool call and its result, and what it cost. Sensitive actions wait in the Approvals list, as does every call but a read of a task marked untrusted. It is what a workflow's agent step acts through. Charged to the Wallet as AI, and refused when workflow AI steps are switched off.",
        input: live_ai_agents_run_input(),
        output: live_ai_agents_run_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_calls"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A model call cannot be taken back; what it cost stays charged. What its tools changed is in their own entries."),
        spends: Some(Spends { estimate: Arc::new(live_ai_agents_run_estimate), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![
            PrincipalKind::User,
            PrincipalKind::ConnectedAssistant,
            PrincipalKind::InAppAssistant,
            PrincipalKind::LiveAiAgent,
            PrincipalKind::Routine,
            PrincipalKind::WorkflowAiStep,
            PrincipalKind::Workflow,
            PrincipalKind::App,
        ],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "task": "Tag the Contact vip if they asked about the gold plan.", "tools": ["records.tags.add"], "maxToolCalls": 5 })],
        includes: [&["contacts.get", "companies.get", "opportunities.get", "tasks.get", "projects.get", "ai.gateway.call", VERIFY_NEEDED][..], &WRITER_READS].concat(),
        calls: Some(Calls::Any),
        checked_by: Some("live-ai-agents.run.check"),
        handler: handler(live_ai_agents_run),
        ..Tool::default()
    }
}

fn live_ai_agents_run_check_input() -> Schema {
    z::object([("liveAgentId", z::string().max(200).optional()), ("mcpServerIds", z::array(z::string().max(200)).max(50).optional()), ("skillIds", z::array(z::string().max(200)).max(50).optional())])
        .passthrough()
}

fn live_ai_agents_run_check_output() -> Schema {
    z::object([("problems", z::array(z::object([("path", z::string()), ("message", z::string())])))])
}

fn live_ai_agents_run_check_tool() -> Tool {
    Tool {
        name: "live-ai-agents.run.check",
        title: "Check a saved agent step",
        description: "Says what is wrong with an agent task saved to run later (a workflow's agent step), as things are set up now: a Live AI agent it hands to that is not one here, an outside MCP server that is not one connected here from the reviewed list, or a skill that is not the Sub-account's or the Account's. Nothing runs.",
        input: live_ai_agents_run_check_input(),
        output: live_ai_agents_run_check_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![
            PrincipalKind::User,
            PrincipalKind::ConnectedAssistant,
            PrincipalKind::InAppAssistant,
            PrincipalKind::LiveAiAgent,
            PrincipalKind::Routine,
            PrincipalKind::WorkflowAiStep,
            PrincipalKind::Workflow,
            PrincipalKind::App,
        ],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "mcpServerIds": ["0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"] })],
        handler: handler(live_ai_agents_run_check),
        ..Tool::default()
    }
}

pub fn agent_run_tools() -> Vec<Tool> {
    vec![live_ai_agents_run_tool(), live_ai_agents_run_check_tool()]
}
