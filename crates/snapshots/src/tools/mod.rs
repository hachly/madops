// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod apply;
pub mod sharing;
pub mod snapshots;

use madops_base::tool::{Permission, RoleAction, Tool};
use serde_json::Value;

use crate::define::MODULE;

pub fn all() -> Vec<Tool> {
    let mut tools = snapshots::tools();
    tools.extend(apply::tools());
    tools.extend(sharing::tools());
    tools
}

pub fn permission(action: RoleAction) -> Permission {
    Permission { module: MODULE, action }
}

pub fn str_of<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

pub fn int_of(input: &Value, key: &str) -> Option<i64> {
    input.get(key).and_then(Value::as_i64)
}

pub fn ids_of(input: &Value, key: &str) -> Option<Vec<String>> {
    input.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
}
