// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::error::Error;
use madops_base_core::tool::Tool;
use serde_json::{Map, Value, json};

use crate::define_tool::changes;
use crate::tool_names::input_json_schema;

const RESERVED: [&str; 6] = ["json", "input", "operation-id", "approval-id", "sub-account", "help"];

fn flag_name(property: &str) -> String {
    property.chars().map(|c| if c.is_ascii_uppercase() { format!("-{}", c.to_ascii_lowercase()) } else { c.to_string() }).collect()
}

fn flag_for(name: &str, property: &str, schema: &Value, required: bool) -> Value {
    let mut flag = Map::new();
    flag.insert("name".into(), json!(name));
    flag.insert("property".into(), json!(property));
    flag.insert("type".into(), json!("json"));
    flag.insert("multiple".into(), json!(false));
    flag.insert("required".into(), json!(required));
    if let Some(description) = schema.get("description").filter(|d| d.is_string()) {
        flag.insert("description".into(), description.clone());
    }
    let mut item = schema;
    if schema.get("type").and_then(Value::as_str) == Some("array") && schema.get("items").is_some_and(|i| i.is_object() || i.is_array()) {
        flag.insert("multiple".into(), json!(true));
        item = &schema["items"];
    }
    let alternatives = schema.get("anyOf").or_else(|| schema.get("oneOf"));
    if let Some(Value::Array(parts)) = alternatives {
        if !parts.is_empty() && parts.iter().all(|part| part.get("type").and_then(Value::as_str) == Some("string")) {
            flag.insert("acceptsBareString".into(), json!(true));
        }
    }
    if let Some(kind) = item.get("type").and_then(Value::as_str).filter(|t| matches!(*t, "string" | "number" | "integer" | "boolean")) {
        flag.insert("type".into(), json!(kind));
    }
    if let Some(Value::Array(choices)) = item.get("enum") {
        flag.insert("type".into(), json!("string"));
        let choices: Vec<Value> = choices
            .iter()
            .map(|c| match c {
                Value::String(s) => json!(s),
                Value::Null => json!("null"),
                Value::Object(_) => json!("[object Object]"),
                other => json!(madops_base_core::json::stringify(other)),
            })
            .collect();
        flag.insert("choices".into(), Value::Array(choices));
    }
    let multiple = flag.get("multiple") == Some(&json!(true));
    let kind = flag.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
    if multiple && (kind == "json" || kind == "boolean") {
        flag.insert("multiple".into(), json!(false));
        flag.insert("type".into(), json!("json"));
    }
    Value::Object(flag)
}

pub fn cli_manifest<'a>(tools: impl IntoIterator<Item = &'a Tool>) -> Result<Value, Error> {
    let mut commands = Vec::new();
    for tool in tools {
        let schema = input_json_schema(tool);
        let empty = Map::new();
        let properties = schema.get("properties").and_then(Value::as_object).unwrap_or(&empty);
        let required: Vec<&str> = schema.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let mut flags = Vec::new();
        for (property, property_schema) in properties {
            let name = flag_name(property);
            if name == "input" {
                continue;
            }
            if RESERVED.contains(&name.as_str()) {
                return Err(Error::other(format!("{}: input \"{property}\" clashes with the CLI flag --{name}", tool.name)));
            }
            flags.push(flag_for(&name, property, property_schema, required.contains(&property.as_str())));
        }
        commands.push(json!({
            "tool": tool.name,
            "words": tool.name.split('.').collect::<Vec<_>>(),
            "title": tool.title,
            "description": tool.description,
            "changes": changes(tool),
            "flags": flags,
        }));
    }
    Ok(json!({ "commands": commands }))
}
