// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{CallResult, Ctx, NestedCallOptions};
use madops_base::error::{ErrorCode, Error};
use madops_base::record::{EXAMPLE_ID, FILTER, ID, RECORD_KIND, ahead_choice, ahead_shown, contact_display_name, invalid, json_param, record_tool};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, OBJECT_PROTOTYPE, Schema};
use serde_json::{Map, Value, json};

use crate::types::Records;
use madops_base::json::text_of as str_of;

fn any_record() -> Schema {
    z::object([("kind", RECORD_KIND.clone()), ("id", ID.clone()), ("name", z::string()), ("fields", z::record(z::string(), z::unknown()))])
}

const GROUPS: [(&str, &str); 6] = [
    ("contact", "contacts"),
    ("company", "companies"),
    ("opportunity", "opportunities"),
    ("task", "tasks"),
    ("project", "projects"),
    ("ticket", "tickets"),
];

fn is_custom(kind: &str) -> bool {
    kind.starts_with("custom:")
}

pub(super) fn tool_of(kind: &str, action: &str) -> Result<String, Error> {
    if is_custom(kind) {
        return Ok(format!("custom-objects.records.{action}"));
    }
    let Some((_, group)) = GROUPS.iter().find(|(k, _)| *k == kind) else {
        return Err(invalid("kind", format!("Records of kind {kind} are not changed through these tools.")).into());
    };
    Ok(format!("{group}.{action}"))
}

fn data_of(result: CallResult, tool: &str) -> Result<Map<String, Value>, Error> {
    match result {
        CallResult::Ok { data, .. } => Ok(match data {
            Value::Object(map) => map,
            _ => Map::new(),
        }),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Err(invalid("kind", format!("{tool} is not available here yet.")).into()),
        CallResult::Err(error) => Err(error.into()),
    }
}

fn shaped(records: &Records, tool: &str, kind: &str, values: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    if is_custom(kind) {
        out.insert("fields".into(), Value::Object(values.clone()));
        return out;
    }
    let def = records.tool(tool);
    let in_shape = |key: &str| def.as_ref().and_then(|d| d.input.shape()).is_some_and(|shape| shape.iter().any(|(k, _)| k == key)) || OBJECT_PROTOTYPE.contains(&key);
    let mut custom = Map::new();
    for (key, value) in values {
        if in_shape(key) && key != "id" && key != "fields" && key != "version" && key != "objectId" {
            out.insert(key.clone(), value.clone());
        } else {
            custom.insert(key.clone(), value.clone());
        }
    }
    if !custom.is_empty() {
        out.insert("fields".into(), Value::Object(custom));
    }
    out
}

fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => js::number_string(n.as_f64().unwrap_or(0.0)),
        Some(Value::Array(items)) => items.iter().map(|v| if v.is_null() { String::new() } else { js_string(Some(v)) }).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

fn as_record(kind: &str, data: &Map<String, Value>) -> Value {
    let mut rest = data.clone();
    let id = rest.remove("id");
    let fields = rest.remove("fields");
    rest.remove("version");
    let text = |key: &str| rest.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    let mut who = json!({ "firstName": text("firstName"), "lastName": text("lastName") });
    if kind == "contact" {
        who["email"] = Value::String(text("email"));
        who["phone"] = Value::String(text("phone"));
    }
    let person = contact_display_name(&who);
    let name = [text("name"), person, text("title"), text("subject")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
    let mut all = rest.clone();
    if let Some(Value::Object(own)) = fields {
        for (key, value) in own {
            all.insert(key, value);
        }
    }
    json!({ "kind": kind, "id": js_string(id.as_ref()), "name": name, "fields": Value::Object(all) })
}

fn object_of(kind: &str) -> Map<String, Value> {
    let mut out = Map::new();
    if is_custom(kind) {
        out.insert("objectId".into(), Value::String(kind["custom:".len()..].to_owned()));
    }
    out
}

async fn call(ctx: &Ctx, tool: &str, input: Map<String, Value>, key: &str) -> Result<Map<String, Value>, Error> {
    let result = ctx.tools().call_with(tool, Value::Object(input), NestedCallOptions { key: Some(key.to_owned()), ..Default::default() }).await?;
    data_of(result, tool)
}

fn values_of(input: &Value, key: &str) -> Map<String, Value> {
    match input.get(key) {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

async fn search(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let kind = str_of(&input, "kind");
    let conditions: Vec<Value> = values_of(&input, "equals").into_iter().map(|(field, value)| json!({ "field": field, "op": "is", "value": value })).collect();
    if conditions.is_empty() {
        return Err(invalid("equals", "Give at least one field to search by.").into());
    }
    let filter = if conditions.len() == 1 { conditions[0].clone() } else { json!({ "all": conditions }) };
    if FILTER.parse(&filter).is_err() {
        return Err(invalid("equals", "Each value must be text, a number, true or false.").into());
    }
    let tool = tool_of(kind, "list")?;
    let limit = input.get("limit").cloned().unwrap_or(Value::from(20));
    let mut body = object_of(kind);
    body.insert("filter".into(), filter);
    body.insert("sort".into(), json!([{ "field": "createdAt", "direction": "asc" }]));
    body.insert("limit".into(), limit);
    let page = call(&ctx, &tool, body, "list").await?;
    let found = page.values().find_map(Value::as_array);
    let count = match page.get("count") {
        Some(Value::Number(n)) => Value::Number(n.clone()),
        _ => Value::from(found.map_or(0, Vec::len)),
    };
    let records: Vec<Value> = found.map_or_else(Vec::new, |items| {
        items
            .iter()
            .map(|data| match data {
                Value::Object(map) => as_record(kind, map),
                _ => as_record(kind, &Map::new()),
            })
            .collect()
    });
    Ok(json!({ "records": records, "count": count }))
}

async fn create(records: Arc<Records>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let kind = str_of(&input, "kind");
    let tool = tool_of(kind, "create")?;
    let mut body = object_of(kind);
    body.extend(shaped(&records, &tool, kind, &values_of(&input, "fields")));
    let made = call(&ctx, &tool, body, "create").await?;
    Ok(as_record(kind, &made))
}

async fn update(records: Arc<Records>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let kind = str_of(&input, "kind");
    let tool = tool_of(kind, "update")?;
    let mut body = Map::new();
    body.insert("id".into(), input.get("id").cloned().unwrap_or(Value::Null));
    body.extend(shaped(&records, &tool, kind, &values_of(&input, "fields")));
    let saved = call(&ctx, &tool, body, "update").await?;
    Ok(as_record(kind, &saved))
}

async fn delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let kind = str_of(&input, "kind");
    let tool = tool_of(kind, "delete")?;
    let mut body = Map::new();
    body.insert("id".into(), input.get("id").cloned().unwrap_or(Value::Null));
    for key in ["appointments", "appointmentsShown"] {
        if let Some(chosen) = input.get(key) {
            body.insert(key.into(), chosen.clone());
        }
    }
    let gone = call(&ctx, &tool, body, "delete").await?;
    Ok(as_record(kind, &gone))
}

pub fn tools(records: &Arc<Records>) -> Vec<Tool> {
    let search = record_tool(Tool {
        name: "records.search",
        title: "Find Records by their fields",
        description: "Use this to find Contacts, Companies or other Records whose fields exactly equal the values given, such as an email or phone. Returns the matches, oldest first, and how many matched.",
        input: z::object([
            ("kind", RECORD_KIND.clone()),
            (
                "equals",
                json_param(z::record(z::string(), z::unknown()))
                    .describe("The values every match has, such as {\"email\": \"ada@example.com\"}: standard fields by name, custom fields by key; emails ignore case."),
            ),
            ("limit", z::coerce_number().int().min(1).max(100).optional()),
        ]),
        output: z::object([("records", z::array(any_record())), ("count", z::number().int())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({ "kind": "company", "equals": { "name": "Northwind" } }), json!({ "kind": "contact", "equals": { "email": "ada@example.com" } })],
        mcp_core: true,
        handler: handler(search),
        ..Tool::default()
    });
    let made = records.clone();
    let create = record_tool(Tool {
        name: "records.create",
        calls: Some(Calls::Any),
        title: "Add a Record of any kind",
        description: "Adds a Record of one kind through that kind's own add tool, with its rights, checks and duplicate rules: standard fields by name, custom fields by key.",
        input: z::object([("kind", RECORD_KIND.clone()), ("fields", z::record(z::string(), z::unknown()))]),
        output: any_record(),
        tables: vec!["records"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Create },
        examples: vec![json!({ "kind": "company", "fields": { "name": "Contoso" } })],
        handler: handler(move |input, ctx| create(made.clone(), input, ctx)),
        ..Tool::default()
    });
    let saved = records.clone();
    let update = record_tool(Tool {
        name: "records.update",
        calls: Some(Calls::Any),
        title: "Change a Record of any kind",
        description: "Changes fields of a Record of one kind through that kind's own edit tool, with its rights and checks: only the fields given change, null clears one.",
        input: z::object([("kind", RECORD_KIND.clone()), ("id", ID.clone()), ("fields", z::record(z::string(), z::unknown()))]),
        output: any_record(),
        tables: vec!["records"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        examples: vec![json!({ "kind": "company", "id": EXAMPLE_ID, "fields": { "city": "Lyon" } })],
        handler: handler(move |input, ctx| update(saved.clone(), input, ctx)),
        ..Tool::default()
    });
    let remove = record_tool(Tool {
        name: "records.delete",
        calls: Some(Calls::Any),
        title: "Delete a Record of any kind",
        description: "Moves a Record of one kind to the trash through that kind's own delete tool, with its rights and its approval for an agent deleting many Records.",
        input: z::object([("kind", RECORD_KIND.clone()), ("id", ID.clone()), ("appointments", ahead_choice()), ("appointmentsShown", ahead_shown())]),
        output: any_record(),
        tables: vec!["records"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Delete },
        examples: vec![json!({ "kind": "company", "id": EXAMPLE_ID })],
        handler: handler(delete),
        ..Tool::default()
    });
    vec![search, create, update, remove]
}
