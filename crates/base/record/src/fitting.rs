// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::context::{CallResult, Caller, ChangeLine, Ctx, NestedCallOptions};
use madops_base_core::error::{Error, ErrorCode};
use madops_base_core::tenant::{PrincipalKind, acts_for_a_user};
use serde_json::{Map, Value, json};

pub fn fills_in(ctx: &Ctx) -> bool {
    let kind = ctx.tenant.principal.kind;
    (ctx.via.is_empty() || ctx.chosen) && (matches!(kind, PrincipalKind::User | PrincipalKind::Operator | PrincipalKind::App) || acts_for_a_user(kind))
}

#[derive(Clone, Debug, PartialEq)]
pub struct LeftOut {
    pub field: String,
    pub written: Value,
    pub why: String,
}

pub struct Fitting {
    pub result: CallResult,
    pub left_out: Vec<LeftOut>,
}

fn field_of(path: &str) -> &str {
    path.strip_prefix("fields.").unwrap_or(path).split('.').next().unwrap_or("")
}

const PLACES: [&str; 13] = ["id", "kind", "objectId", "parentId", "recordId", "recordIds", "contactId", "conversationId", "projectId", "pipelineId", "stageId", "statusId", "status"];

pub fn describes(path: &str, found_by: Option<&str>) -> bool {
    !PLACES.contains(&path.split('.').next().unwrap_or("")) && found_by != Some(field_of(path))
}

fn take_out(input: &mut Map<String, Value>, path: &str) -> Option<(String, Value)> {
    let field = field_of(path).to_owned();
    if !path.starts_with("fields.") && let Some(written) = input.remove(&field) {
        return Some((field, written));
    }
    let written = input.get_mut("fields").and_then(Value::as_object_mut)?.remove(&field)?;
    Some((field, written))
}

pub fn writes_nothing(input: &Map<String, Value>) -> bool {
    input.iter().all(|(key, value)| ["id", "kind", "objectId", "version"].contains(&key.as_str()) || (key == "fields" && value.as_object().is_some_and(Map::is_empty)))
}

pub async fn call_fitting(tools: &Caller, name: &str, mut input: Map<String, Value>, found_by: Option<&str>, mut options: NestedCallOptions) -> Result<Fitting, Error> {
    let mut left_out: Vec<LeftOut> = Vec::new();
    let mut first = None;
    let mut key = options.key.clone();
    loop {
        let error = match tools.call_with(name, Value::Object(input.clone()), NestedCallOptions { key: key.clone(), ..options.clone() }).await? {
            CallResult::Err(error) => error,
            done => return Ok(Fitting { result: done, left_out }),
        };
        if error.fields.iter().flatten().any(|problem| !describes(&problem.path, found_by)) {
            return Ok(Fitting { result: CallResult::Err(error), left_out });
        }
        let had = left_out.len();
        for problem in error.fields.iter().flatten() {
            if let Some((field, written)) = take_out(&mut input, &problem.path) {
                if let Some(keys) = &mut options.visitor_field_keys {
                    keys.retain(|key| key.strip_prefix("fields.").unwrap_or(key) != field);
                }
                left_out.push(LeftOut { field, written, why: problem.message.clone() });
            }
        }
        let done = left_out.len() == had || writes_nothing(&input);
        let refused = if error.code == ErrorCode::InvalidInput { first.get_or_insert(error).clone() } else { error };
        if done {
            return Ok(Fitting { result: CallResult::Err(refused), left_out });
        }
        key = options.key.as_ref().map(|key| format!("{key}-without-{}", left_out.len()));
    }
}

pub const ARRIVAL: &str = "arrival";

pub fn log_arrival(ctx: &Ctx, record_id: &str, note: Option<&str>, left_out: &[LeftOut]) {
    if note.is_none() && left_out.is_empty() {
        return;
    }
    let fields: Map<String, Value> = left_out.iter().map(|l| (l.field.clone(), json!({ "written": l.written, "why": l.why }))).collect();
    let after = Map::from_iter([("recordId".to_owned(), json!(record_id)), ("note".to_owned(), json!(note)), ("fields".to_owned(), Value::Object(fields))]);
    ctx.activity.change(ChangeLine::new(ARRIVAL, record_id, None, Some(after), None, 1));
}

fn words_of(value: &Value) -> String {
    let joined = |values: Vec<&Value>| values.into_iter().map(words_of).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(", ");
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(items) => joined(items.iter().collect()),
        Value::Object(map) => joined(map.values().collect()),
        other => other.to_string(),
    }
}

pub fn left_out_words(label: &str, left_out: &Value) -> String {
    let written = words_of(&left_out["written"]);
    let why = left_out["why"].as_str().unwrap_or("");
    if why.contains(&written) { format!("{label} was not saved: {why}") } else { format!("{label} \"{written}\" was not saved: {why}") }
}
