// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::LazyLock;

use madops_base::error::{ErrorCode, FieldProblem, ToolError};
use madops_base::js::{date_parse, js_keys};
use madops_base::json::stringify;
use madops_base::shared::js::trim;
use regex::Regex;
use serde_json::{Map, Value};

use crate::schemas::{ACCESS_RULES, FIELD_TYPES, NAME, RESERVED_FIELDS};
use crate::store::TableDef;

#[derive(Clone, Debug)]
pub struct Problem {
    pub path: String,
    pub message: String,
}

impl Problem {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self { path: path.into(), message: message.into() }
    }
}

pub fn refuse(problems: &[Problem]) -> ToolError {
    let message = match problems {
        [only] => only.message.clone(),
        [] => " (and -1 more)".to_owned(),
        [first, ..] => format!("{} (and {} more)", first.message, problems.len() - 1),
    };
    ToolError::new(ErrorCode::InvalidInput, message).with_fields(problems.iter().map(|p| FieldProblem::new(p.path.clone(), p.message.clone())).collect())
}

pub fn refuse_one(path: impl Into<String>, message: impl Into<String>) -> ToolError {
    refuse(&[Problem::new(path, message)])
}

pub const MAX_TABLES: usize = 50;
pub const MAX_FIELDS: usize = 100;
pub const MAX_ROW_BYTES: usize = 64 * 1024;
pub const MAX_PROBLEMS: usize = 50;
pub const MAX_WRITTEN_OUT: usize = 2 * MAX_ROW_BYTES;

pub static ROW_TOO_LARGE: LazyLock<String> =
    LazyLock::new(|| format!("A row's values take at most {} KB as JSON, and {} KB with every digit of their numbers written out.", MAX_ROW_BYTES / 1024, MAX_WRITTEN_OUT / 1024));

fn name_problem(what: &str, name: &str) -> Option<String> {
    if NAME.is_match(name) {
        None
    } else {
        Some(format!("\"{name}\" is not a {what} name: use lower-case letters, digits, \"-\" and \"_\", starting with a letter (at most 63 characters)."))
    }
}

fn text_of(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

pub fn check_tables(input: &[Value]) -> (Vec<TableDef>, Vec<Problem>) {
    let mut problems = Vec::new();
    let mut tables = Vec::new();
    let mut seen = BTreeSet::new();
    for (n, table) in input.iter().enumerate() {
        let path = format!("tables.{n}");
        let name = trim(&text_of(table, "name")).to_owned();
        if let Some(bad) = name_problem("table", &name) {
            problems.push(Problem::new(format!("{path}.name"), bad));
        } else if seen.contains(&name) {
            problems.push(Problem::new(format!("{path}.name"), format!("The table \"{name}\" is named twice.")));
        }
        seen.insert(name.clone());
        let access = text_of(table, "access");
        if !ACCESS_RULES.contains(&access.as_str()) {
            problems.push(Problem::new(
                format!("{path}.access"),
                format!(
                    "\"{access}\" is not an access rule. The rules are: {} (anyone; signed-in app users; only the row's own app user; the Sub-account's staff).",
                    ACCESS_RULES.join(", ")
                ),
            ));
        }
        let given = table.get("fields").and_then(Value::as_array).cloned().unwrap_or_default();
        if given.len() > MAX_FIELDS {
            problems.push(Problem::new(format!("{path}.fields"), format!("A table has at most {MAX_FIELDS} fields.")));
        }
        let mut fields = Vec::new();
        let mut names = BTreeSet::new();
        for (f, field) in given.iter().enumerate() {
            let at = format!("{path}.fields.{f}");
            let field_name = trim(&text_of(field, "name")).to_owned();
            if let Some(bad) = name_problem("field", &field_name) {
                problems.push(Problem::new(format!("{at}.name"), bad));
            } else if RESERVED_FIELDS.contains(&madops_base::shared::js::to_lower(&field_name).as_str()) {
                problems.push(Problem::new(format!("{at}.name"), format!("\"{field_name}\" is kept for every row already (its id, owner and when it was added); choose another name.")));
            } else if names.contains(&field_name) {
                problems.push(Problem::new(format!("{at}.name"), format!("The field \"{field_name}\" is named twice.")));
            }
            names.insert(field_name.clone());
            let kind = text_of(field, "type");
            if !FIELD_TYPES.contains(&kind.as_str()) {
                problems.push(Problem::new(format!("{at}.type"), format!("\"{kind}\" is not a field type. The types are: {}.", FIELD_TYPES.join(", "))));
            }
            fields.push((field_name, kind));
        }
        tables.push(TableDef { name, fields, access });
    }
    (tables, problems)
}

static DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$").expect("a fixed pattern"));

fn type_problem(kind: &str, value: &Value) -> Option<&'static str> {
    if value.is_null() {
        return None;
    }
    match kind {
        "text" => (!value.is_string()).then_some("must be text"),
        "number" => (!value.is_number()).then_some("must be a number"),
        "boolean" => (!value.is_boolean()).then_some("must be true or false"),
        "date" => match value.as_str() {
            Some(text) if DATE.is_match(text) && date_parse(text).is_some() => None,
            _ => Some("must be a date such as 2026-11-08"),
        },
        "datetime" => match value.as_str() {
            Some(text) if date_parse(text).is_some() && text.contains('T') => None,
            _ => Some("must be a date and time such as 2026-11-08T09:30:00Z"),
        },
        _ => None,
    }
}

pub fn check_values(table: &TableDef, values: &Map<String, Value>, path: &str, problems: &mut Vec<Problem>) {
    if problems.len() >= MAX_PROBLEMS {
        return;
    }
    if !fits_in_row(&Value::Object(values.clone())) {
        problems.push(Problem::new(path, ROW_TOO_LARGE.as_str()));
        return;
    }
    for key in js_keys(values) {
        if problems.len() >= MAX_PROBLEMS {
            return;
        }
        let value = &values[key.as_str()];
        let Some((_, kind)) = table.fields.iter().find(|(name, _)| name == key) else {
            let known: Vec<&str> = table.fields.iter().map(|(name, _)| name.as_str()).collect();
            let listed = if known.is_empty() { "It has no fields yet.".to_owned() } else { format!("Its fields are: {}.", known.join(", ")) };
            problems.push(Problem::new(format!("{path}.{key}"), format!("The table \"{}\" has no field \"{key}\". {listed}", table.name)));
            continue;
        };
        if let Some(wrong) = type_problem(kind, value) {
            problems.push(Problem::new(format!("{path}.{key}"), format!("The field \"{key}\" {wrong}.")));
        }
    }
}

pub fn fits_in_row(values: &Value) -> bool {
    stringify(values).len() <= MAX_ROW_BYTES
}
