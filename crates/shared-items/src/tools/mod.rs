// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::indexmap::IndexSet;
use madops_base::tool::Tool;
use serde_json::Value;

pub mod items;
pub mod pushes;

pub(crate) fn str_of<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

pub(crate) fn bool_of(input: &Value, key: &str) -> bool {
    input.get(key) == Some(&Value::Bool(true))
}

pub(crate) fn strings_of(input: &Value, key: &str) -> Option<Vec<String>> {
    input.get(key).and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

pub(crate) fn unique(items: Vec<String>) -> Vec<String> {
    items.into_iter().collect::<IndexSet<_>>().into_iter().collect()
}

pub fn all() -> Vec<Tool> {
    let mut tools = items::item_tools();
    tools.extend(pushes::push_tools());
    tools
}
