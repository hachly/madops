// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use madops_base::error::Error;
use madops_base::js::truthy;
use madops_base::seams::engine::{WORKFLOW_CONTACT_COPY, WorkflowDefinitionInput};
use madops_base::tool::BoxFuture;
use serde_json::{Map, Value, json};

use crate::contracts::Contracts;
use crate::definition::{exits, steps_of, triggers_of};
use crate::enrollments::EnrollmentRow;

pub const STEP_TOOL: &str = "workflows.steps.run";

pub const AI_TOOL: &str = "ai.generate";
pub const AGENT_TOOL: &str = "live-ai-agents.run";
pub const CONNECTOR_TOOL: &str = "connectors.call";

fn kind_of(step: &Value) -> &str {
    step.get("kind").and_then(Value::as_str).unwrap_or("")
}

fn disabled(step: &Value) -> bool {
    truthy(step.get("disabled").unwrap_or(&Value::Null))
}

fn id_of(step: &Value) -> &str {
    step.get("id").and_then(Value::as_str).unwrap_or("")
}

pub fn ai_tool_of(step: &Value) -> &'static str {
    if step.get("task").and_then(Value::as_str) == Some("agent") { AGENT_TOOL } else { AI_TOOL }
}

fn add(tools: &mut Vec<String>, tool: &str) {
    if !tools.iter().any(|t| t == tool) {
        tools.push(tool.to_owned());
    }
}

pub fn ai_step_tools(step: &Value) -> Vec<String> {
    let mut tools: Vec<String> = Vec::new();
    add(&mut tools, STEP_TOOL);
    add(&mut tools, ai_tool_of(step));
    let writes_fields = |tools: &mut Vec<String>| {
        add(tools, "contacts.update");
        add(tools, "records.update");
    };
    let task = step.get("task").and_then(Value::as_str);
    if task == Some("media") {
        add(&mut tools, "records.files.upload");
    }
    let write_to = step.get("writeTo").and_then(Value::as_str);
    if write_to == Some("note") {
        add(&mut tools, "records.notes.create");
        writes_fields(&mut tools);
    } else if step.get("writeTo").is_some() && write_to != Some("files") && write_to != Some("") {
        writes_fields(&mut tools);
    }
    let fields = step.get("fields").and_then(Value::as_array).cloned().unwrap_or_default();
    if fields.iter().any(|f| f.get("writeTo").is_some_and(|w| w != &Value::String(String::new()))) {
        writes_fields(&mut tools);
    }
    if task == Some("agent") {
        let agent = step.get("agent");
        for tool in agent.and_then(|a| a.get("tools")).and_then(Value::as_array).cloned().unwrap_or_default() {
            if let Some(tool) = tool.as_str() {
                add(&mut tools, tool);
            }
        }
        if truthy(agent.and_then(|a| a.get("webSearch")).unwrap_or(&Value::Null)) {
            add(&mut tools, "ai.web.search");
        }
        if agent.and_then(|a| a.get("mcpServerIds")).and_then(Value::as_array).is_some_and(|l| !l.is_empty()) {
            add(&mut tools, CONNECTOR_TOOL);
        }
    }
    tools
}

pub const STEP_APPROVAL_TOOL: &str = "workflows.steps.approve";

fn unit_seconds(unit: &str) -> f64 {
    match unit {
        "seconds" => 1.0,
        "minutes" => 60.0,
        "hours" => 3_600.0,
        "days" => 86_400.0,
        _ => f64::NAN,
    }
}

fn present(step: &Value, key: &str) -> bool {
    step.get(key).is_some_and(truthy)
}

pub fn wait_seconds(step: &Value) -> f64 {
    if kind_of(step) != "wait" || disabled(step) || !present(step, "for") || present(step, "until") || present(step, "event") || present(step, "conditions") || present(step, "advanceWindow") || present(step, "branches") {
        return 0.0;
    }
    let for_ = &step["for"];
    let amount = for_.get("amount").and_then(Value::as_f64).unwrap_or(0.0);
    let unit = for_.get("unit").and_then(Value::as_str).unwrap_or("");
    let seconds = amount * unit_seconds(unit);
    if seconds.is_nan() { f64::NAN } else { seconds.max(0.0) }
}

pub fn waits_days(step: &Value) -> bool {
    kind_of(step) == "wait"
        && step.get("for").and_then(|f| f.get("unit")).and_then(Value::as_str) == Some("days")
        && step.get("for").and_then(|f| f.get("amount")).and_then(Value::as_f64).is_some_and(|a| a > 0.0)
}

fn head(id: &str, n: usize) -> String {
    let units: Vec<u16> = id.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

pub fn timer_id(step_id: &str) -> String {
    format!("{}__timer", head(step_id, 57))
}

pub fn sending_id(step_id: &str, later: bool) -> String {
    format!("{}__{}", head(step_id, 54), if later { "later" } else { "sending" })
}

pub fn sent_id(step_id: &str) -> String {
    format!("{}__sent", head(step_id, 57))
}

pub struct SendBranch {
    pub sending: &'static str,
    pub later: &'static str,
    pub on: &'static str,
}

pub const SEND_BRANCH: SendBranch = SendBranch { sending: "sending", later: "later", on: "on" };

pub fn window_id(step_id: &str) -> String {
    format!("{}__window", head(step_id, 56))
}

pub struct SendCheckSeconds {
    pub first: i64,
    pub later: i64,
}

pub const SEND_CHECK_SECONDS: SendCheckSeconds = SendCheckSeconds { first: 1, later: 15 };

pub struct Held {
    pub on: &'static str,
    pub end: &'static str,
    pub wait: &'static str,
    pub body: &'static str,
}

pub const HELD: Held = Held { on: "__on", end: "__end", wait: "__wait", body: "__body" };

pub const LONGEST_WAIT_MS: i64 = 5 * 365 * 86_400_000;

const PAID_KINDS: [&str; 7] = ["code", "ai", "call", "ai-call", "voicemail-drop", "review-request", "tool"];

pub fn pays_wallet(step: &Value) -> bool {
    !disabled(step) && (kind_of(step) == "send" || PAID_KINDS.contains(&kind_of(step)))
}

pub fn windowed_step(step: &Value) -> bool {
    pays_wallet(step) || (kind_of(step) == "invoice" && !disabled(step))
}

pub fn waits_in_place(step: &Value) -> bool {
    if disabled(step) {
        return false;
    }
    let kind = kind_of(step);
    if kind == "wait" {
        let for_amount = step.get("for").and_then(|f| f.get("amount")).and_then(Value::as_f64);
        return wait_seconds(step) == 0.0
            && (step.get("until").is_some() || step.get("event").is_some() || step.get("conditions").is_some() || (step.get("advanceWindow").is_some() && step.get("for").is_some() && for_amount.is_some_and(|a| a > 0.0)));
    }
    ["drip", "approval", "goal", "webhook", "interactive", "charge", "call", "ai-call"].contains(&kind)
}

pub fn until_id(step_id: &str) -> String {
    format!("{}__until", head(step_id, 57))
}

pub fn check_id(step_id: &str) -> String {
    format!("{}__check", head(step_id, 57))
}

pub fn again_id(step_id: &str) -> String {
    format!("{}__again", head(step_id, 57))
}

pub fn loop_bodies(definition: &Value) -> HashMap<String, String> {
    let steps = steps_of(definition);
    let by_id: HashMap<&str, &Value> = steps.iter().map(|s| (id_of(s), s)).collect();
    let mut found: Vec<(String, String, usize)> = Vec::new();
    for loop_ in &steps {
        if kind_of(loop_) != "loop" || disabled(loop_) {
            continue;
        }
        let mut seen: Vec<String> = Vec::new();
        let mut seen_set: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        queue.push_back(loop_.get("body").and_then(Value::as_str).unwrap_or("").to_owned());
        while let Some(id) = queue.pop_front() {
            if id == id_of(loop_) || seen_set.contains(&id) {
                continue;
            }
            seen_set.insert(id.clone());
            seen.push(id.clone());
            if let Some(step) = by_id.get(id.as_str()) {
                for next in exits(step).into_iter().flatten() {
                    if !next.is_empty() {
                        queue.push_back(next);
                    }
                }
            }
        }
        for id in &seen {
            match found.iter_mut().find(|(k, _, _)| k == id) {
                Some(was) => {
                    if was.2 > seen.len() {
                        was.1 = id_of(loop_).to_owned();
                        was.2 = seen.len();
                    }
                }
                None => found.push((id.clone(), id_of(loop_).to_owned(), seen.len())),
            }
        }
    }
    found.into_iter().map(|(id, loop_, _)| (id, loop_)).collect()
}

pub fn waits_for_send(step: &Value) -> bool {
    let listed = step.get("branches").and_then(Value::as_array).is_some_and(|l| !l.is_empty());
    ["send", "comment-reply", "voicemail-drop"].contains(&kind_of(step)) && !disabled(step) && !listed
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pinned {
    pub definition: Value,
    pub contracts: Contracts,
    pub type_: String,
    pub sub_account_id: Option<String>,
    pub pins: Value,
    pub windows: Option<Vec<String>>,
    pub until_timers: Option<Vec<String>>,
}

pub type PinnedOf = Arc<dyn Fn(EnrollmentRow) -> BoxFuture<Result<Arc<Pinned>, Error>> + Send + Sync>;

fn input(step_id: Option<&str>, check: bool) -> Value {
    let mut out = Map::new();
    out.insert("enrollmentId".into(), json!("{{enrollment.id}}"));
    out.insert("stepId".into(), step_id.map_or(Value::Null, |s| Value::String(s.to_owned())));
    if check {
        out.insert("check".into(), Value::Bool(true));
    }
    Value::Object(out)
}

fn with(base: &Map<String, Value>, extra: &[(&str, Value)]) -> Value {
    let mut out = base.clone();
    for (k, v) in extra {
        out.insert((*k).to_owned(), v.clone());
    }
    Value::Object(out)
}

fn branch(id: &str, next: Option<&str>) -> Value {
    json!({ "id": id, "next": next })
}

pub fn engine_program(definition: &Value, contracts: &Contracts, pinned: Option<&Pinned>) -> Result<WorkflowDefinitionInput, Error> {
    let builder = pinned.map(|p| {
        let mut b = Map::new();
        b.insert("definition".into(), definition.clone());
        b.insert("contracts".into(), Value::Object(contracts.clone()));
        b.insert("type".into(), Value::String(p.type_.clone()));
        b.insert("subAccountId".into(), p.sub_account_id.clone().map_or(Value::Null, Value::String));
        if !p.pins.is_null() {
            b.insert("pins".into(), p.pins.clone());
        }
        if let Some(windows) = &p.windows {
            b.insert("windows".into(), json!(windows));
        }
        if let Some(until) = &p.until_timers {
            b.insert("untilTimers".into(), json!(until));
        }
        Value::Object(b)
    });
    let steps_in = steps_of(definition);
    let mut program = Map::new();
    program.insert("format".into(), json!(2));
    program.insert("trigger".into(), Value::Null);
    if let Some(builder) = &builder {
        program.insert("builder".into(), builder.clone());
    }
    if steps_in.is_empty() {
        program.insert("steps".into(), json!([{ "id": "finish", "kind": "tool", "tool": STEP_TOOL, "input": input(None, false), "next": null }]));
        return serde_json::from_value(Value::Object(program)).map_err(|e| Error::other(format!("engine program: {e}")));
    }
    let mut steps: Vec<Value> = Vec::new();
    let back = loop_bodies(definition);
    for step in &steps_in {
        let kind = kind_of(step);
        let id = id_of(step);
        let off = disabled(step);
        let contract = json!({ "kind": kind, "number": contracts.get(kind).and_then(Value::as_i64).unwrap_or(1) });
        let alone = ["code", "app-action", "webhook", "ai"].contains(&kind) && !off;
        let copy = kind == "copy-contact" && !off && pinned.is_some_and(|p| p.sub_account_id.is_none());
        let mut own = Map::new();
        own.insert("id".into(), json!(id));
        own.insert("kind".into(), json!("tool"));
        own.insert("tool".into(), json!(if copy { WORKFLOW_CONTACT_COPY } else { STEP_TOOL }));
        let own_input = if copy {
            let mut i = input(Some(id), false);
            i["toSubAccountId"] = step.get("toSubAccountId").cloned().unwrap_or(Value::Null);
            i
        } else {
            input(Some(id), false)
        };
        own.insert("input".into(), own_input);
        own.insert("contract".into(), contract);
        if alone || copy {
            own.insert("alone".into(), Value::Bool(true));
        }
        if kind == "ai" && !off {
            let cap = step.get("spendingCap").and_then(|c| c.get("amountMicros")).cloned().filter(|v| !v.is_null()).unwrap_or(Value::Null);
            own.insert("agent".into(), json!({ "tools": ai_step_tools(step), "spendingCapMicros": cap }));
        }
        let seconds = wait_seconds(step);
        let after = |next: Option<&Value>| -> Option<String> {
            match next.and_then(Value::as_str) {
                Some(n) => Some(n.to_owned()),
                None => back.get(id).cloned(),
            }
        };
        let next = if kind == "goto" && !off { step.get("target").and_then(Value::as_str).map(str::to_owned) } else { after(step.get("next")) };
        let listed = step.get("branches").and_then(Value::as_array).filter(|l| !l.is_empty() && !off);
        let branches: Option<Vec<Value>> = listed.map(|l| l.iter().map(|b| branch(b.get("id").and_then(Value::as_str).unwrap_or(""), after(b.get("next")).as_deref())).collect());
        let windowed = windowed_step(step);
        let paid = windowed && kind != "send";
        let window: Vec<Value> = if windowed { vec![branch(HELD.wait, Some(&window_id(id)))] } else { Vec::new() };
        let next_value = next.clone().map_or(Value::Null, Value::String);
        if waits_for_send(step) {
            let on = branch(SEND_BRANCH.on, next.as_deref());
            let again = vec![branch(SEND_BRANCH.sending, Some(&sending_id(id, false))), branch(SEND_BRANCH.later, Some(&sending_id(id, true))), on];
            let mut first = again.clone();
            first.extend(window.clone());
            steps.push(with(&own, &[("branches", Value::Array(first))]));
            steps.push(json!({ "id": sending_id(id, false), "kind": "wait", "seconds": SEND_CHECK_SECONDS.first, "next": sent_id(id) }));
            steps.push(json!({ "id": sending_id(id, true), "kind": "wait", "seconds": SEND_CHECK_SECONDS.later, "next": sent_id(id) }));
            steps.push(with(&own, &[("id", json!(sent_id(id))), ("input", input(Some(id), true)), ("branches", Value::Array(again))]));
        } else if seconds > 0.0 {
            steps.push(with(&own, &[("next", json!(timer_id(id)))]));
            if waits_days(step) {
                steps.push(json!({ "id": timer_id(id), "kind": "wait", "until": format!("{{{{steps.{id}.until}}}}"), "next": next_value }));
            } else {
                let capped = seconds.min(f64::from(5 * 366 * 86_400));
                steps.push(json!({ "id": timer_id(id), "kind": "wait", "seconds": crate::js::num_value(capped), "next": next_value }));
            }
        } else if kind == "loop" && !off {
            steps.push(with(&own, &[("branches", json!([branch(HELD.body, step.get("body").and_then(Value::as_str)), branch(HELD.on, next.as_deref())]))]));
        } else if waits_in_place(step) {
            let mut ways = branches.clone().unwrap_or_default();
            ways.push(branch(HELD.on, next.as_deref()));
            if kind == "goal" {
                ways.push(branch(HELD.end, None));
            }
            let mut first = ways.clone();
            first.push(branch(HELD.wait, Some(&until_id(id))));
            steps.push(with(&own, &[("branches", Value::Array(first))]));
            steps.push(json!({ "id": until_id(id), "kind": "wait", "until": format!("{{{{steps.{id}.until}}}}"), "next": check_id(id) }));
            let mut checked = ways;
            checked.push(branch(HELD.wait, Some(&again_id(id))));
            steps.push(with(&own, &[("id", json!(check_id(id))), ("input", input(Some(id), true)), ("branches", Value::Array(checked))]));
            steps.push(json!({ "id": again_id(id), "kind": "wait", "until": format!("{{{{steps.{}.until}}}}", check_id(id)), "next": check_id(id) }));
        } else if let Some(branches) = branches {
            let mut all = branches;
            all.extend(window.clone());
            steps.push(with(&own, &[("branches", Value::Array(all))]));
        } else if paid && !window.is_empty() {
            let mut all = vec![branch(HELD.on, next.as_deref())];
            all.extend(window.clone());
            steps.push(with(&own, &[("branches", Value::Array(all))]));
        } else {
            steps.push(with(&own, &[("next", next_value.clone())]));
        }
        if windowed {
            steps.push(json!({ "id": window_id(id), "kind": "wait", "until": format!("{{{{steps.{id}.until}}}}"), "next": id }));
        }
    }
    let triggers = triggers_of(definition);
    let start = triggers.first().and_then(|t| t.get("start")).and_then(Value::as_str).map(str::to_owned).or_else(|| steps_in.first().map(|s| id_of(s).to_owned()));
    if let Some(start) = start.filter(|s| !s.is_empty()) {
        program.insert("start".into(), Value::String(start));
    }
    program.insert("steps".into(), Value::Array(steps));
    serde_json::from_value(Value::Object(program)).map_err(|e| Error::other(format!("engine program: {e}")))
}
