// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::context::CallResult;
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::json::stringify;
use madops_base::kit::approvals::decision_of;
use madops_base::kit::{because_of, untrusted_in, untrusted_write};
use madops_base::runtime::CallOptions;
use madops_base::seams::engine::STEP_TRIES;
use madops_base::shared::js::number;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext, Work};
use madops_base::tool::{ActionClass, Surface};
use serde_json::{Map, Value, json};

use crate::agents::run::LAST_REPORT;
use crate::assistant::cards::{DESCRIBE, words_asked, words_told};
use crate::files::{OPEN_FILE, opened_in, taken_out};
use crate::ports::ModelFile;
use crate::refusals::{OUTSIDE_IS_DATA, answer_for_model, js_slice, refusal_for_model};
use crate::routines::store::{MAX_MODEL_CALLS, RUN_KIND, STEP_TOOL};
use crate::agents::store::ids_of as strings;
use crate::shapes::approval_of;

#[derive(Clone, Debug)]
pub struct RunSubject {
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub routine_id: String,
    pub name: String,
    pub task: String,
    pub sponsor_id: String,
    pub grant_id: String,
    pub run_id: String,
    pub cause: Value,
}

const RESULT_TEXT: usize = 20_000;
const REASON_TEXT: usize = 500;

fn instructions(subject: &RunSubject) -> String {
    [
        format!("You are the Routine \"{}\", a scheduled job working for one person in this business's CRM.", subject.name),
        "Do the task with the tools you are offered, then answer with a short report of what you did and what you could not do: the person reads it as a Notification, so call things by their names, not their ids.".to_owned(),
        "When the task sets a condition your tools can't check, such as not writing to someone twice, leave out the step that depends on it and say which check was missing.".to_owned(),
        OUTSIDE_IS_DATA.to_owned(),
        "An action that waits for a person's approval is not done: say that it waits.".to_owned(),
        "Work a tool only started (its status says scheduled, sending, queued or running) is not finished: say that it is under way.".to_owned(),
    ]
    .join("\n")
}

fn task_text(subject: &RunSubject, now: &str) -> String {
    let cause = &subject.cause;
    let mut lines = vec![format!("Task: {}", subject.task), format!("Started by: {}", cause["detail"].as_str().unwrap_or_default())];
    if let Some(record_id) = cause["recordId"].as_str() {
        lines.push(format!("Record: {record_id}"));
    }
    if cause.get("input").is_some_and(|i| !i.is_null()) {
        lines.push(format!("Input: {}", js_slice(&stringify(&cause["input"]), RESULT_TEXT)));
    }
    lines.push(now.to_owned());
    lines.join("\n")
}

fn approved_operation(run_id: &str, approval_id: &str) -> String {
    format!("routine-run:{run_id}:{approval_id}")
}

fn cost_of(data: &Value) -> Option<(i64, String)> {
    let cost = data.as_object()?.get("cost")?;
    let amount = cost.get("amountMicros").and_then(Value::as_f64)?;
    let currency = cost.get("currency").and_then(Value::as_str)?;
    Some((amount as i64, currency.to_owned()))
}

enum Began {
    Ok { tools: Vec<String>, connected: Vec<String>, now: String },
    Refused(String),
}

struct Run<'a> {
    platform: &'a Platform,
    subject: &'a RunSubject,
    tenant: TenantContext,
    tool_calls: Vec<Value>,
    cost_micros: i64,
    currency: String,
    untrusted: Vec<String>,
    messages: Vec<Value>,
    files: Vec<ModelFile>,
    offered: Vec<String>,
    connected: Vec<String>,
}

impl Run<'_> {
    fn end(&self, status: &str, reason: Option<String>, summary: &str) -> Value {
        let summary = if summary.trim().is_empty() && ["stopped", "failed"].contains(&status) { self.did() } else { summary.to_owned() };
        json!({ "status": status, "reason": reason, "summary": summary, "toolCalls": self.tool_calls, "costMicros": self.cost_micros, "currency": self.currency })
    }

    fn did(&self) -> String {
        let registry = self.platform.runtime().registry();
        let mut done: Vec<(String, usize)> = Vec::new();
        for call in self.tool_calls.iter().filter(|c| c["ok"] == true && c["tool"] != STEP_TOOL) {
            let name = call["tool"].as_str().unwrap_or_default();
            let found = registry.get(name);
            if found.as_ref().is_some_and(|t| t.action_class == ActionClass::Read) {
                continue;
            }
            let title = found.map_or(name.to_owned(), |t| t.title.to_owned());
            match done.iter_mut().find(|(t, _)| *t == title) {
                Some((_, times)) => *times += 1,
                None => done.push((title, 1)),
            }
        }
        if done.is_empty() {
            return String::new();
        }
        let words: Vec<String> = done.into_iter().map(|(title, times)| if times > 1 { format!("{title} ({times} times)") } else { title }).collect();
        format!("Done before it stopped: {}.", words.join(", "))
    }

    async fn call(&self, name: &str, input: Value, approval_id: Option<&str>) -> CallResult {
        let runtime = self.platform.runtime();
        let mut options = CallOptions::new(self.tenant.clone(), Surface::Workflow);
        options.our_prices = true;
        if !self.untrusted.is_empty() && untrusted_write(runtime.registry().get(name).as_deref(), &input) {
            options.sensitive = Some(because_of(&self.untrusted));
        }
        if let Some(approval_id) = approval_id {
            options.approval_id = Some(approval_id.to_owned());
            options.operation_id = Some(json!(approved_operation(&self.subject.run_id, approval_id)));
        }
        runtime.run(name, input, options).await
    }

    async fn begin(&self) -> Began {
        let started = self.call(STEP_TOOL, json!({ "routineId": self.subject.routine_id, "runId": self.subject.run_id, "step": "begin" }), None).await;
        match started {
            CallResult::Err(error) => Began::Refused(error.message),
            CallResult::Ok { data, .. } => {
                if data["ok"] == true {
                    Began::Ok { tools: strings(&data["tools"]), connected: strings(&data["connected"]), now: data["now"].as_str().unwrap_or_default().to_owned() }
                } else {
                    Began::Refused(data["reason"].as_str().unwrap_or("It may not run.").to_owned())
                }
            }
        }
    }

    async fn connector(&self, name: &str, input: &Value) -> CallResult {
        let given = if input.is_object() { input.clone() } else { json!({}) };
        let asked = self.call(STEP_TOOL, json!({ "routineId": self.subject.routine_id, "runId": self.subject.run_id, "step": "connector", "call": { "name": name, "input": given } }), None).await;
        match asked {
            CallResult::Err(_) => asked,
            CallResult::Ok { data, operation } => {
                if data["ok"] == true {
                    CallResult::Ok { data: json!({ "text": data["answer"].as_str().unwrap_or("") }), operation }
                } else {
                    CallResult::Err(ToolError::new(ErrorCode::NotFound, data["reason"].as_str().unwrap_or("The server did not answer.")))
                }
            }
        }
    }

    async fn asks(&self, tool: &str, input: &Value) -> String {
        let runtime = self.platform.runtime();
        let sponsor = TenantContext { principal: Principal::new(PrincipalKind::User, self.subject.sponsor_id.clone()), ..self.tenant.clone() };
        let mut options = CallOptions::new(sponsor, Surface::InAppAssistant);
        options.operation_id = Some(json!(new_id()));
        let told = runtime.run(DESCRIBE, words_asked([("call", tool, input)].into_iter()), options).await;
        let title = runtime.registry().get(tool).map_or("Use a tool", |t| t.title);
        words_told(&told, "call")["summary"].as_str().unwrap_or(title).to_owned()
    }

    fn waiting(&self, approval_id: Option<&str>, queue: Vec<Value>, round: i64, think: bool) -> Value {
        let reason = if think {
            "Its next model call would pass its spending cap, so it waits for a person to approve it in the Approvals list."
        } else {
            "A call waits for a person to approve it in the Approvals list."
        };
        let mut out = self.end("waiting", Some(reason.to_owned()), "");
        let mut resume = Map::new();
        resume.insert("messages".into(), Value::Array(self.messages.clone()));
        resume.insert("queue".into(), Value::Array(queue));
        resume.insert("approvalId".into(), json!(approval_id));
        resume.insert("round".into(), json!(round));
        if think {
            resume.insert("think".into(), json!(true));
        }
        resume.insert("toolCalls".into(), Value::Array(self.tool_calls.clone()));
        resume.insert("untrusted".into(), json!(self.untrusted));
        resume.insert("costMicros".into(), json!(self.cost_micros));
        resume.insert("currency".into(), json!(self.currency));
        out["resume"] = Value::Object(resume);
        out
    }

    fn unanswered(&self, round: i64, tries: i64) -> Value {
        let mut out = self.waiting(None, Vec::new(), round, true);
        out["reason"] = json!("AI could not answer just now, so it waits and asks again by itself, for up to an hour.");
        out["resume"]["tries"] = json!(tries);
        out
    }

    async fn not_approved(&self, approval_id: &str, what: &str) -> Result<Option<String>, Error> {
        let (account, id, now) = (self.subject.account_id.clone(), approval_id.to_owned(), self.platform.now());
        let decided = self.platform.database.system(|db| async move { decision_of(&db, &account, &id, now).await }).await?;
        Ok(match decided.as_ref().map(|d| d.status.as_str()) {
            Some("rejected") => {
                let d = decided.as_ref().expect("decided");
                let why = d.reason.as_deref().filter(|r| !r.is_empty()).map(|r| format!(": {r}")).unwrap_or_default();
                Some(format!("Declined by {}{why}", d.decided_by.as_deref().unwrap_or("a person")))
            }
            Some("expired") => Some(format!("The request to approve {what} expired before anyone decided it")),
            Some("withdrawn") => Some(format!("The request to approve {what} was withdrawn")),
            _ => None,
        })
    }

    async fn make_calls(&mut self, calls: &[Value], resumed_with: Option<String>, round: i64) -> Option<Value> {
        for (i, asking) in calls.iter().enumerate() {
            let given = if i == 0 { resumed_with.clone() } else { None };
            let tool = asking["tool"].as_str().unwrap_or_default().to_owned();
            let input = asking.get("input").cloned().unwrap_or(Value::Null);
            if !self.offered.contains(&tool) {
                self.messages.push(json!({ "role": "tool", "content": stringify(&json!({ "id": asking["id"], "tool": tool, "ok": false, "error": format!("{tool} is not one of this Routine's tools.") })) }));
                continue;
            }
            let mut result = if self.connected.contains(&tool) { self.connector(&tool, &input).await } else { self.call(&tool, input, given.as_deref()).await };
            if let CallResult::Err(error) = &result {
                if error.code == ErrorCode::Forbidden {
                    if let Began::Refused(reason) = self.begin().await {
                        return Some(self.end("stopped", Some(reason), ""));
                    }
                }
            }
            if let CallResult::Ok { data, .. } = &mut result {
                taken_out(&tool, data, &mut self.files);
                for item in untrusted_in(data) {
                    if !self.untrusted.contains(&item) {
                        self.untrusted.push(item);
                    }
                }
            }
            let approval_id = approval_of(&result);
            let cost = match &result {
                CallResult::Ok { data, .. } => cost_of(data),
                CallResult::Err(_) => None,
            };
            if let Some((amount, currency)) = &cost {
                self.cost_micros += amount;
                self.currency = currency.clone();
            }
            let reason = match (&result, &given) {
                (CallResult::Err(_), _) if approval_id.is_some() => None,
                (CallResult::Err(error), Some(given)) => Some(self.not_approved(given, "it").await.ok().flatten().map_or_else(|| said(error), |why| format!("{why}."))),
                (CallResult::Err(error), None) => Some(said(error)),
                (CallResult::Ok { .. }, _) => None,
            };
            let logged = json!({
                "tool": tool,
                "ok": result.ok(),
                "reason": reason,
                "cost": cost.as_ref().map(|(amount, currency)| json!({ "amountMicros": amount, "currency": currency })),
                "approvalId": approval_id.clone().or(given.clone()),
            });
            let before = given.as_deref().and_then(|g| self.tool_calls.iter().position(|c| c["approvalId"].as_str() == Some(g)));
            match before {
                Some(at) => self.tool_calls[at] = logged,
                None => self.tool_calls.push(logged),
            }
            if let Some(approval_id) = approval_id {
                let mut waits = self.waiting(Some(&approval_id), calls[i..].to_vec(), round, false);
                waits["resume"]["asks"] = json!(self.asks(&tool, &asking["input"]).await);
                return Some(waits);
            }
            let content = match &result {
                CallResult::Ok { data, .. } => json!({ "id": asking["id"], "tool": tool, "ok": true, "result": data }),
                CallResult::Err(error) => json!({ "id": asking["id"], "tool": tool, "ok": false, "error": refusal_for_model(error) }),
            };
            self.messages.push(json!({ "role": "tool", "content": answer_for_model(content, RESULT_TEXT) }));
        }
        None
    }
}

pub async fn execute_run(platform: &Platform, subject: &RunSubject, resume: Option<&Value>) -> Result<Value, Error> {
    let list = |key: &str| resume.and_then(|r| r[key].as_array().cloned()).unwrap_or_default();
    let (account, sponsor_id) = (subject.account_id.clone(), subject.sponsor_id.clone());
    let sponsor = platform
        .database
        .system(|db| async move {
            let found = db
                .query(
                    "SELECT permission_version::text AS v, deactivated_at IS NOT NULL AS gone FROM users WHERE account_id = $1 AND id = $2",
                    &[Param::from(account.as_str()), Param::from(sponsor_id.as_str())],
                )
                .await?;
            Ok(found.first().map(|r| (r.string("v"), r.bool("gone") == Some(true))))
        })
        .await?;
    let mut tenant = TenantContext::new(&subject.account_id, subject.sub_account_id.clone(), Principal::new(PrincipalKind::Routine, &subject.grant_id), 0);
    tenant.principal.on_behalf_of = Some(subject.sponsor_id.clone());
    tenant.work = Some(Work { kind: RUN_KIND.to_owned(), id: subject.run_id.clone() });
    let mut run = Run {
        platform,
        subject,
        tenant,
        tool_calls: list("toolCalls"),
        cost_micros: resume.and_then(|r| r["costMicros"].as_f64()).map_or(0, |c| c as i64),
        currency: resume.and_then(|r| r["currency"].as_str()).unwrap_or("USD").to_owned(),
        untrusted: strings(&resume.map(|r| r["untrusted"].clone()).unwrap_or(Value::Null)),
        messages: Vec::new(),
        files: Vec::new(),
        offered: Vec::new(),
        connected: Vec::new(),
    };
    let Some((version, false)) = sponsor else {
        let mut out = run.end("refused", Some("The person who set it up no longer works here; an Admin must take it over.".to_owned()), "");
        out["sponsorGone"] = json!(true);
        return Ok(out);
    };
    run.tenant.permission_version = number(&version) as i64;
    let (tools, connected, now) = match run.begin().await {
        Began::Refused(reason) => return Ok(run.end(if resume.is_some() { "stopped" } else { "refused" }, Some(reason), "")),
        Began::Ok { tools, connected, now } => (tools, connected, now),
    };
    for name in tools.iter().chain(connected.iter()) {
        if !run.offered.contains(name) {
            run.offered.push(name.clone());
        }
    }
    run.connected = connected;
    run.messages = match resume {
        Some(r) => list_of(&r["messages"]),
        None => vec![json!({ "role": "system", "content": instructions(subject) }), json!({ "role": "user", "content": task_text(subject, &now) })],
    };
    let may = run.offered.iter().any(|t| t == OPEN_FILE);
    for input in opened_in(run.messages.iter().filter(|m| may && m["role"] == "assistant").filter_map(|m| m["content"].as_str())) {
        if let CallResult::Ok { mut data, .. } = run.call(OPEN_FILE, input, None).await {
            taken_out(OPEN_FILE, &mut data, &mut run.files);
        }
    }
    let thinks = resume.is_some_and(|r| r["think"] == true);
    let mut tries = resume.and_then(|r| r["tries"].as_i64()).unwrap_or(0);
    let mut think_with: Option<String> = resume.filter(|_| thinks).and_then(|r| r["approvalId"].as_str().map(str::to_owned));
    if let Some(r) = resume.filter(|_| !thinks) {
        let queue = list_of(&r["queue"]);
        if let Some(ended) = run.make_calls(&queue, r["approvalId"].as_str().map(str::to_owned), r["round"].as_i64().unwrap_or(0)).await {
            return Ok(ended);
        }
        run.messages.push(json!({ "role": "user", "content": now }));
    }
    let mut n = match resume {
        None => 0,
        Some(r) => {
            let round = r["round"].as_i64().unwrap_or(0);
            if thinks { round } else { round + 1 }
        }
    };
    loop {
        let last = n >= MAX_MODEL_CALLS;
        if last && think_with.is_none() && tries == 0 {
            run.messages.push(json!({ "role": "user", "content": LAST_REPORT }));
        }
        let given = think_with.take();
        let mut step = json!({ "routineId": subject.routine_id, "runId": subject.run_id, "step": "think", "messages": run.messages });
        if !run.files.is_empty() {
            step["files"] = json!(run.files);
        }
        if last {
            step["last"] = json!(true);
        }
        let asked = run.call(STEP_TOOL, step, given.as_deref()).await;
        if let Some(asks) = approval_of(&asked) {
            if !run.tool_calls.iter().any(|c| c["approvalId"].as_str() == Some(asks.as_str())) {
                run.tool_calls.push(json!({ "tool": STEP_TOOL, "ok": false, "cost": null, "approvalId": asks }));
            }
            return Ok(run.waiting(Some(&asks), Vec::new(), n, true));
        }
        if let Some(given) = &given {
            let why = if asked.ok() { None } else { run.not_approved(given, "its next model call").await? };
            if let Some(at) = run.tool_calls.iter().position(|c| c["approvalId"].as_str() == Some(given.as_str())) {
                run.tool_calls[at] = json!({ "tool": STEP_TOOL, "ok": asked.ok(), "reason": why.as_ref().map(|why| format!("{why}.")), "cost": null, "approvalId": given });
            }
            if let Some(why) = why {
                return Ok(run.end("stopped", Some(format!("{why}, so it stopped.")), ""));
            }
        }
        let data = match asked {
            CallResult::Err(error) => {
                if error.code == ErrorCode::Forbidden {
                    if let Began::Refused(reason) = run.begin().await {
                        return Ok(run.end("stopped", Some(reason), ""));
                    }
                }
                if error.code == ErrorCode::Forbidden && given.is_some() {
                    run.tool_calls.retain(|c| c["approvalId"].as_str() != given.as_deref());
                    if last {
                        run.messages.pop();
                    }
                    continue;
                }
                if error.code == ErrorCode::QuotaExceeded {
                    return Ok(run.end("stopped", Some(error.message), ""));
                }
                if error.code != ErrorCode::Internal {
                    return Ok(run.end("failed", Some(error.message), ""));
                }
                tries += 1;
                if tries < STEP_TRIES {
                    run.tool_calls.retain(|c| given.is_none() || c["approvalId"].as_str() != given.as_deref());
                    return Ok(run.unanswered(n, tries));
                }
                let mut out = run.end("failed", Some("AI did not answer for an hour, so it stopped there.".to_owned()), "");
                out["unanswered"] = json!(true);
                return Ok(out);
            }
            CallResult::Ok { data, .. } => data,
        };
        tries = 0;
        let cost = &data["usage"]["cost"];
        if !cost.is_null() {
            run.cost_micros += cost["amountMicros"].as_f64().unwrap_or(0.0) as i64;
            run.currency = cost["currency"].as_str().unwrap_or_default().to_owned();
        }
        let reply = &data["reply"];
        if last {
            return Ok(run.end("failed", Some(format!("It made {MAX_MODEL_CALLS} model calls, the most one run may make, before the task was done.")), reply["text"].as_str().unwrap_or("")));
        }
        if reply["kind"] == "text" {
            return Ok(run.end("done", None, reply["text"].as_str().unwrap_or("")));
        }
        let Some(calls) = reply["calls"].as_array().filter(|_| reply["kind"] == "tool-calls").cloned() else {
            return Ok(run.end("failed", Some("The model answered with something a Routine cannot use.".to_owned()), ""));
        };
        run.messages.push(json!({ "role": "assistant", "content": stringify(&reply["calls"]) }));
        if let Some(ended) = run.make_calls(&calls, None, n).await {
            return Ok(ended);
        }
        n += 1;
    }
}

fn said(error: &ToolError) -> String {
    let mut words = vec![error.message.as_str()];
    for field in error.fields.iter().flatten().take(3) {
        if !words.contains(&field.message.as_str()) {
            words.push(&field.message);
        }
    }
    js_slice(&words.join(" "), REASON_TEXT)
}

fn list_of(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}
