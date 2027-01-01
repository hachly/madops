// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{PoisonError, RwLock};

use madops_base_core::tool::Tool;
use madops_base_schema::{self as z, Io, Schema};
use serde_json::Value;

static BY_MCP_NAME: RwLock<Option<HashMap<String, String>>> = RwLock::new(None);

fn mcp_name(tool_name: &str) -> String {
    tool_name.replace(['.', '-'], "_")
}

pub fn remember_tool_names<'a>(names: impl IntoIterator<Item = &'a str>) {
    let mut held = BY_MCP_NAME.write().unwrap_or_else(PoisonError::into_inner);
    let map = held.get_or_insert_with(HashMap::new);
    for name in names {
        map.insert(mcp_name(name), name.to_owned());
    }
}

pub fn is_tool_name(name: &str) -> bool {
    let held = BY_MCP_NAME.read().unwrap_or_else(PoisonError::into_inner);
    held.as_ref().and_then(|map| map.get(&mcp_name(name))).is_some_and(|tool| tool == name)
}

pub fn tool_name(schema: Option<Schema>) -> Schema {
    schema.unwrap_or_else(|| z::string().min(1).max(200)).overwrite(|value| match value {
        Value::String(name) if name.contains('_') => {
            let held = BY_MCP_NAME.read().unwrap_or_else(PoisonError::into_inner);
            Value::String(held.as_ref().and_then(|map| map.get(&name)).cloned().unwrap_or(name))
        }
        other => other,
    })
}

fn clean(mut schema: Value) -> Value {
    if let Value::Object(fields) = &mut schema {
        fields.shift_remove("$schema");
    }
    schema
}

pub fn input_json_schema(tool: &Tool) -> Value {
    clean(tool.input.json_schema_io(Io::Input))
}

pub fn output_json_schema(tool: &Tool) -> Value {
    clean(tool.output.json_schema_io(Io::Output))
}
