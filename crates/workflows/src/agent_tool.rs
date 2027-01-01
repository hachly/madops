// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::shared::wall_clock::is_local_date;
use madops_base::tool::ActionClass;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::catalogue::{CONTACT_FIELDS, tools_of_step};
use crate::definition::{exits, merge_fields, problem, reaches, steps_of, triggers_of};
use crate::enrollments::EnrollmentRow;
use crate::program::{loop_bodies, wait_seconds, waits_for_send, waits_in_place};
use crate::tools::common::catalogue;

pub const TRIGGER: &str = "agent-tool.used";
pub const ANSWER: &str = "answer-agent";
pub const UNSET_SERVER: &str = "https://your-server.example";
const LONGEST_TEXT: usize = 500;

const NOT_SURE: &str = "It is not known yet whether this worked; it may still go through. Do not start it again. Tell them it is not confirmed.";
const TOO_LATE: &str = "There was no answer in time. Nothing was changed, so you may try once more.";
const NO_ANSWER: &str = "It didn't work, and nothing was changed.";
const STRANGER: &str = "It ran. The rest is only for people who have proven who they are.";
const NOT_TOLD: &str = "It ran. What it found can't be told in a conversation.";

fn text<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or("").trim()
}

fn tool_trigger(definition: &Value) -> Option<Value> {
    triggers_of(definition).into_iter().find(|t| t["kind"] == TRIGGER)
}

pub fn offered(definition: &Value) -> Option<Value> {
    let options = &tool_trigger(definition)?["options"];
    let inputs = options["inputs"].as_array().into_iter().flatten().map(|i| {
        json!({ "name": text(i, "name"), "type": i["type"].as_str().unwrap_or("text"), "required": i["required"] == true, "description": text(i, "description"), "options": crate::js::strings(i.get("options")) })
    });
    Some(json!({ "name": text(options, "name"), "when": text(options, "when"), "looksUp": options["looksUp"] == true, "inputs": inputs.collect::<Vec<_>>() }))
}

pub fn typed(tool: &Value, given: &Value) -> Result<Value, String> {
    let empty = Map::new();
    let given = given.as_object().unwrap_or(&empty);
    let wanted = tool["inputs"].as_array().cloned().unwrap_or_default();
    if let Some(name) = given.keys().find(|name| !wanted.iter().any(|w| w["name"] == name.as_str())) {
        return Err(format!("This tool has no input \"{name}\"."));
    }
    let mut out = Map::new();
    for input in &wanted {
        let name = text(input, "name");
        let value = match given.get(name) {
            Some(Value::String(said)) => json!(said.trim()),
            Some(value) => value.clone(),
            None => Value::Null,
        };
        if value.is_null() || value == "" {
            if input["required"] == true {
                return Err(format!("\"{name}\" is missing. Ask for it."));
            }
            continue;
        }
        let options = crate::js::strings(input.get("options"));
        let (fits, wants) = match text(input, "type") {
            "number" => (value.is_number(), "a number".to_owned()),
            "yes-no" => (value.is_boolean(), "true or false".to_owned()),
            "date" => (value.as_str().is_some_and(is_local_date), "a date, written 2026-12-01".to_owned()),
            "choice" => (value.as_str().is_some_and(|v| options.iter().any(|o| o == v)), format!("one of {}", options.join(", "))),
            _ => (value.as_str().is_some_and(|v| v.chars().count() <= LONGEST_TEXT), format!("a text of at most {LONGEST_TEXT} characters")),
        };
        if !fits {
            return Err(format!("\"{name}\" must be {wants}."));
        }
        out.insert(name.to_owned(), value);
    }
    Ok(Value::Object(out))
}

fn disabled(step: &Value) -> bool {
    step["disabled"] == true
}

fn calls_our_tools(step: &Value) -> bool {
    let agent = &step["agent"];
    text(step, "kind") == "ai" && (["tools", "mcpServerIds"].iter().any(|key| agent[*key].as_array().is_some_and(|l| !l.is_empty())) || agent["liveAgentId"].is_string())
}

fn only_reads(step: &Value, looks_up: bool) -> bool {
    if disabled(step) {
        return true;
    }
    if !saved_to(step).is_empty() {
        return false;
    }
    match text(step, "kind") {
        "wait" | "if-else" | "router" | "split" | "ab-test" | "loop" | "goto" | "goal" | "formatter" | ANSWER => true,
        "webhook" => looks_up || text(step, "method") == "GET",
        "code" => step["allowHosts"].as_array().is_none_or(Vec::is_empty),
        "ai" => ["summarise", "translate", "classify", "extract", "decide", "write"].contains(&text(step, "task")) && !calls_our_tools(step),
        "find-create" => !step["create"].is_object() && !step["link"].is_object(),
        kind => {
            let named = if kind == "tool" { vec![text(step, "tool")] } else { tools_of_step(step) };
            let tools = catalogue();
            !named.is_empty() && named.iter().all(|name| tools.iter().any(|t| t.name == *name && t.action_class == ActionClass::Read))
        }
    }
}

fn saved_to(step: &Value) -> Vec<&str> {
    let fields = step["fields"].as_array().into_iter().flatten();
    fields.chain([step]).map(|item| text(item, "writeTo")).filter(|to| !to.is_empty()).collect()
}

fn own_field(field: &str) -> bool {
    !field.is_empty() && !CONTACT_FIELDS.contains(&field) && field != "dnd" && !field.starts_with("dnd.")
}

fn kept_out(step: &Value) -> Option<&'static str> {
    if only_reads(step, false) {
        return None;
    }
    if step["target"].is_object() {
        return Some("changes a linked record. An agent's tool changes only the Contact it is talking to.");
    }
    let fields: Vec<&str> = if text(step, "kind") == "update" { step["changes"].as_array().into_iter().flatten().map(|change| text(change, "field")).collect() } else { saved_to(step) };
    if !fields.iter().all(|field| *field == "note" || own_field(field)) {
        return Some("changes a field an agent's tool can't change. Choose one of your own fields.");
    }
    let known = match text(step, "kind") {
        "webhook" | "code" | "tags" | "note" | "task" | "update" | "formatter" => true,
        "ai" => only_reads(&without_saving(step), false),
        "find-create" => text(step, "recordKind").starts_with("custom:") && !step["link"].is_object(),
        "notify" if step["sms"] == true => return Some("texts your team. An agent's tool can notify them only in the app and by email."),
        "notify" => true,
        "tool" => text(step, "tool") == "custom-objects.records.create",
        _ => false,
    };
    (!known).then_some("can't be part of an agent's tool. Take it out.")
}

fn without_saving(step: &Value) -> Value {
    let mut out = step.clone();
    if let Some(item) = out.as_object_mut() {
        item.remove("writeTo");
        item.remove("fields");
    }
    out
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Hears {
    #[default]
    Anyone,
    Proven,
    Nobody,
}

fn who_hears(step: &Value) -> Hears {
    let input = &step["input"];
    match text(step, "kind") {
        ANSWER | "webhook" | "formatter" | "if-else" | "router" | "split" | "ab-test" | "loop" | "goto" | "wait" | "drip" | "goal" | "notify" => Hears::Anyone,
        "find-create" if text(step, "recordKind").starts_with("custom:") => Hears::Anyone,
        "code" | "ai" if !calls_our_tools(step) => {
            if step["source"].is_string() && step["kind"] == "ai" { Hears::Proven } else { Hears::Anyone }
        }
        "tool" => match text(step, "tool") {
            "payments.products.get" | "payments.products.list" => Hears::Anyone,
            "calendars.slots.list" if input.get("bookingId").is_none() && input.get("token").is_none() => Hears::Anyone,
            name if name.starts_with("custom-objects.records.") => Hears::Anyone,
            _ => Hears::Nobody,
        },
        "find-opportunity" | "opportunity" | "book-appointment" | "appointment-status" | "conversation" | "channel-window" | "comment-reply" | "send" | "interactive" | "call" | "ai-call" | "voicemail-drop"
        | "phone-menu" | "log-call" | "review-request" | "invoice" | "charge" | "offer-access" | "badge" | "channel-access" | "affiliate" | "tags" | "copy-contact" | "update" | "assign" | "note" | "delete" | "task"
        | "manual-action" | "workflow" | "approval" => Hears::Proven,
        _ => Hears::Nobody,
    }
}

fn name_of(step: &Value) -> String {
    match text(step, "name") {
        "" => format!("Step {}", text(step, "id")),
        name => name.to_owned(),
    }
}

fn at(step: &Value, message: String) -> Value {
    let id = text(step, "id");
    problem(Some(id), None, format!("definition.steps.{id}"), message)
}

fn within_reach(definition: &Value, from: &str) -> Vec<Value> {
    let found = std::cell::RefCell::new(Vec::new());
    reaches(definition, from, &|step| {
        found.borrow_mut().push(step.clone());
        false
    }, None, None);
    found.into_inner()
}

pub fn problems(definition: &Value) -> Vec<Value> {
    let Some(trigger) = tool_trigger(definition) else { return Vec::new() };
    let id = text(&trigger, "id");
    let mut out = Vec::new();
    let mut on_trigger = |field: &str, message: &str| out.push(problem(None, Some(id), format!("definition.triggers.{id}.{field}"), message));
    let options = &trigger["options"];
    if triggers_of(definition).len() > 1 {
        on_trigger("kind", "A tool starts only when an agent uses it. Remove the other triggers.");
    }
    if text(options, "name").is_empty() {
        on_trigger("options.name", "Give the tool a name.");
    }
    if text(options, "when").is_empty() {
        on_trigger("options.when", "Say when the agent should use this tool.");
    }
    let mut names = HashSet::new();
    for input in options["inputs"].as_array().into_iter().flatten() {
        let name = text(input, "name");
        if name.is_empty() || name.chars().count() > 60 || name.contains(['.', '{', '}', '|']) {
            on_trigger("options.inputs", "Each input needs a name of at most 60 characters, without . { } or |.");
        } else if !names.insert(name.to_owned()) {
            on_trigger("options.inputs", &format!("Two inputs are called \"{name}\". Rename one."));
        }
        if input["type"] == "choice" && crate::js::strings(input.get("options")).iter().all(|o| o.trim().is_empty()) {
            on_trigger("options.inputs", &format!("Add the options of \"{name}\"."));
        }
    }
    let Some(start) = trigger["start"].as_str() else {
        on_trigger("start", "This path has no answer. Add Answer the agent at its end.");
        return out;
    };
    let looks_up = options["looksUp"] == true;
    let bodies = loop_bodies(definition);
    for step in within_reach(definition, start) {
        let kind = text(&step, "kind");
        let off = disabled(&step);
        if kind == ANSWER && !off {
            if let Some(after) = step["next"].as_str().and_then(|next| steps_of(definition).into_iter().find(|s| s["id"] == next)) {
                out.push(at(&after, "Answer the agent is the last step. Move this one before it.".to_owned()));
            }
            if merge_fields(&step["rows"]).iter().any(|field| field.split('.').any(|part| part == "linked")) {
                out.push(at(&step, "This row reads a linked record. Choose a field of the record itself.".to_owned()));
            }
            continue;
        }
        let branches = step["branches"].as_array().filter(|l| !l.is_empty() && !off);
        let ends = match branches {
            Some(branches) => branches.iter().any(|b| b["next"].is_null()),
            None => !exits(&step).iter().any(Option::is_some),
        };
        if ends && !bodies.contains_key(text(&step, "id")) {
            out.push(at(&step, "This path has no answer. Add Answer the agent at its end.".to_owned()));
        }
        if off {
            continue;
        }
        if (kind != "webhook" && waits_in_place(&step)) || (kind == "wait" && wait_seconds(&step) > 0.0) || waits_for_send(&step) {
            out.push(at(&step, "Nothing can wait before Answer the agent. Move this step out of the tool.".to_owned()));
        }
        if kind == "webhook" && text(&step, "url").starts_with(UNSET_SERVER) {
            out.push(problem(Some(text(&step, "id")), None, format!("definition.steps.{}.url", text(&step, "id")), "Put in the address of your own server."));
        }
        if let Some(why) = kept_out(&step) {
            out.push(at(&step, format!("{} {why}", name_of(&step))));
        } else if looks_up && !only_reads(&step, true) {
            out.push(at(&step, format!("{} changes something. Turn off Only looks things up.", name_of(&step))));
        }
    }
    out
}

pub fn warnings(definition: &Value) -> Vec<Value> {
    let Some(tool) = offered(definition) else { return Vec::new() };
    let steps = steps_of(definition).into_iter().filter(|s| !disabled(s));
    steps
        .filter_map(|step| {
            if step["kind"] == "webhook" && tool["looksUp"] == true && step["method"] != "GET" {
                return Some(at(&step, "This must change nothing on your server.".to_owned()));
            }
            (who_hears(&step) == Hears::Nobody).then(|| at(&step, format!("{} can read anyone's records, so the agent can't pass on this answer.", name_of(&step))))
        })
        .collect()
}

pub struct Heard {
    pub worked: Option<&'static str>,
    pub rows: Value,
    pub note: Option<&'static str>,
}

pub fn over(definition: &Value, run: &EnrollmentRow) -> bool {
    let steps = steps_of(definition);
    let looks_up = offered(definition).is_some_and(|tool| tool["looksUp"] == true);
    let known = |entry: &Value| entry["stepId"].is_null() || steps.iter().any(|step| step["id"] == entry["stepId"]);
    run.status == "active" && run.waiting_on["code"] == "operation_in_progress" && !steps.is_empty() && run.log.iter().all(known) && steps.iter().all(|step| only_reads(step, looks_up))
}

pub const PARTLY: &str = "partly";
pub const ROUNDS: &str = "rounds";

#[derive(Default, Serialize, Deserialize)]
struct Did {
    hears: Hears,
    asked: u32,
    taken: bool,
    unclear: bool,
    changed: bool,
    unsaved: bool,
    untold: bool,
}

pub fn rounds_did(definition: &Value, log: &[Value]) -> Value {
    json!(did(definition, log))
}

fn did(definition: &Value, log: &[Value]) -> Did {
    let steps = steps_of(definition);
    let looks_up = offered(definition).is_some_and(|tool| tool["looksUp"] == true);
    let mut did = Did::default();
    for entry in log {
        if let Some(rounds) = entry.get(ROUNDS).and_then(|rounds| Did::deserialize(rounds).ok()) {
            did.hears = did.hears.max(rounds.hears);
            did.asked += rounds.asked;
            did.taken |= rounds.taken;
            did.unclear |= rounds.unclear;
            did.changed |= rounds.changed;
            did.unsaved |= rounds.unsaved;
            did.untold |= rounds.untold;
        }
        let Some(id) = entry["stepId"].as_str() else { continue };
        if entry["outcome"] == "switched-off" {
            continue;
        }
        let Some(step) = steps.iter().find(|s| s["id"] == id) else {
            (did.hears, did.changed) = (Hears::Nobody, true);
            continue;
        };
        if entry["outcome"] == "skipped" {
            let kind = text(step, "kind");
            let wrote = !only_reads(step, looks_up);
            did.unsaved |= wrote && kind != "notify";
            did.untold |= kind == "notify";
            did.unclear |= wrote && ["webhook", "code"].contains(&kind);
            continue;
        }
        did.hears = did.hears.max(who_hears(step));
        did.unsaved |= entry[PARTLY] == true;
        match text(step, "kind") {
            ANSWER => {}
            "webhook" if text(step, "method") != "GET" => {
                did.asked += 1;
                let status = entry["output"]["status"].as_i64().filter(|s| *s < 500 && *s != 429);
                did.unclear |= status.is_none();
                did.taken |= status.is_none_or(|s| s < 400);
            }
            _ => did.changed |= !only_reads(step, looks_up),
        }
    }
    did
}

pub fn heard(definition: &Value, run: &EnrollmentRow, proven: bool) -> Heard {
    let looks_up = offered(definition).is_some_and(|tool| tool["looksUp"] == true);
    let Did { hears, asked, taken, unclear, changed, unsaved, untold } = did(definition, &run.log);
    let steps = steps_of(definition);
    let answers = |entry: &&Value| entry["outcome"] == "done" && steps.iter().any(|step| step["kind"] == ANSWER && step["id"] == entry["stepId"]);
    let answer = run.log.iter().rev().find(answers).map(|entry| &entry["output"]);
    let nothing_changed = looks_up || !(unclear || changed || (asked > 1 && taken));
    let untouched = nothing_changed && (looks_up || asked == 0);
    let done = !(unsaved || (untold && asked == 0 && !changed));
    let told = |worked, note| Heard { worked: Some(worked), rows: json!([]), note: Some(note) };
    let out = match answer {
        Some(answer) if answer["worked"] == "yes" && done => Heard { worked: Some("yes"), rows: answer["answer"].clone(), note: None },
        Some(answer) if answer["worked"] == "no" && nothing_changed => Heard { worked: Some("no"), rows: answer["answer"].clone(), note: None },
        _ if untouched && run.status == "finished" => told("no", NO_ANSWER),
        None if untouched && (run.status == "ended" || looks_up) => told("no", TOO_LATE),
        _ => told("not sure", NOT_SURE),
    };
    let silent = |note| Heard { worked: None, rows: json!([]), note: Some(note) };
    match hears {
        Hears::Nobody => silent(NOT_TOLD),
        Hears::Proven if !proven => silent(STRANGER),
        _ => out,
    }
}
