// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::tool::Tool;
use serde_json::Value;

pub mod projects;
pub mod settings;
pub mod tasks;

pub fn all() -> Vec<Tool> {
    let mut out = tasks::tools();
    out.extend(settings::tools());
    out.extend(projects::tools());
    out
}

pub(crate) fn str_of<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

pub(crate) fn owned(input: &Value, key: &str) -> Option<String> {
    str_of(input, key).map(str::to_owned)
}

pub(crate) fn strings_of(input: &Value, key: &str) -> Option<Vec<String>> {
    input.get(key).and_then(Value::as_array).map(|a| {
        a.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    })
}

pub(crate) fn given(input: &Value, key: &str) -> Option<Value> {
    input.get(key).cloned()
}

pub(crate) fn instant_text(text: &str) -> String {
    date_parse(text).map_or_else(|| text.to_owned(), iso_ms)
}
