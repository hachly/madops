// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{Ctx, NestedCallOptions};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::record::visitor_fields::carry_visitor_fields;
use madops_base::record::{EXAMPLE_ID, FieldDef, ID, LoadFields, Place, db_of, hidden_keys, invalid, load_fields, not_found, record_tool, text};
use madops_base::seams::copying::{CopyAsk, copy_target};
use madops_base::shared::js;
use madops_base::shared::wall_clock::is_full_time_zone_name;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::contact::CONTACT_CREATE_TABLES;
use crate::schemas::contact;
use crate::store::without_hidden;

fn accepts(source: &FieldDef, destination: &FieldDef, value: &Value) -> bool {
    if source.type_ != destination.type_ || ["file", "users", "calculated"].contains(&source.type_.as_str()) {
        return false;
    }
    if source.type_ != "single-choice" && source.type_ != "multiple-choice" {
        return true;
    }
    let options: Vec<String> = destination.options.iter().map(|v| js::to_lower(v)).collect();
    let values: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    values.iter().all(|v| v.as_str().is_some_and(|s| options.contains(&js::to_lower(s))))
}

async fn read_here(ctx: &Ctx, id: &str, sub_account_id: &str) -> Result<Value, Error> {
    let read = ctx
        .tools()
        .call_with("contacts.get", json!({ "id": id }), NestedCallOptions { sub_account_id: Some(sub_account_id.to_owned()), as_own_action: true, ..NestedCallOptions::default() })
        .await?
        .into_result()?;
    contact().parse(&read).map_err(|_| Error::other("contacts.get answered no Contact"))
}

async fn copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input["id"].as_str().unwrap_or("");
    let from = input["fromSubAccountId"].as_str().unwrap_or("");
    let to = input["toSubAccountId"].as_str().unwrap_or("");
    if js::to_lower(from) == js::to_lower(to) {
        return Err(invalid("toSubAccountId", "Choose a different Sub-account for the new Contact.").into());
    }
    copy_target(&ctx, CopyAsk { from: Some(from), to: Some(to), path: "toSubAccountId", as_tool: Some("contacts.create") }).await?;
    let source = read_here(&ctx, id, from).await?;
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let from_place = Place::new(from, account_id.clone());
    let to_place = Place::new(to, account_id.clone());
    let destinations = load_fields(db, &to_place, Some("contact"), LoadFields::default()).await?;
    let hidden = hidden_keys(&destinations, &ctx.services.visibility_in(to).await?);
    let dnd = source.get("dnd").and_then(Value::as_array);
    if dnd.is_none_or(|d| !d.is_empty() && hidden.contains("dnd")) {
        return Err(ToolError::new(ErrorCode::Forbidden, "Your Role must allow the copy to preserve the Contact’s Do Not Disturb settings.").into());
    }
    let dnd = dnd.cloned().unwrap_or_default();
    let mut fields = Map::new();
    let source_fields = source.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
    if !source_fields.is_empty() {
        let definitions = load_fields(db, &from_place, Some("contact"), LoadFields::default()).await?;
        for field in &definitions {
            let next = destinations.iter().rev().find(|d| d.key == field.key);
            let value = source_fields.get(&field.key);
            if let (Some(next), Some(value)) = (next, value) {
                if !value.is_null() && !hidden.contains(&field.key) && accepts(field, next, value) {
                    fields.insert(field.key.clone(), value.clone());
                }
            }
        }
    }
    let mut made = Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value.filter(|v| !v.is_null()) {
            made.insert(key.to_owned(), value);
        }
    };
    let get = |key: &str| source.get(key).cloned();
    put("firstName", get("firstName"));
    put("lastName", get("lastName"));
    put("emails", get("emails"));
    put(
        "phones",
        source.get("phones").and_then(Value::as_array).map(|phones| {
            Value::Array(phones.iter().map(|p| json!({ "value": p.get("value"), "label": p.get("label"), "primary": p.get("primary") })).collect())
        }),
    );
    put("type", get("type"));
    put("city", get("city"));
    put("companyName", get("companyName"));
    put("dateOfBirth", get("dateOfBirth"));
    put("address", get("address"));
    put("timeZone", get("timeZone").filter(|zone| zone.as_str().is_some_and(is_full_time_zone_name)));
    put("source", get("source"));
    put("unconfirmed", get("unconfirmed"));
    put("dnd", (!dnd.is_empty()).then(|| Value::Array(dnd.clone())));
    put("tags", Some(Value::Array(source.get("tags").and_then(Value::as_array).into_iter().flatten().map(|t| t.get("name").cloned().unwrap_or(Value::Null)).collect())));
    put("fields", Some(Value::Object(fields)));
    let made_input = without_hidden(&Value::Object(made), &hidden);
    let created = ctx
        .tools()
        .call_with("contacts.create", made_input, NestedCallOptions { sub_account_id: Some(to.to_owned()), as_own_action: true, ..NestedCallOptions::default() })
        .await?
        .into_result()?;
    let copied = contact().parse(&created).map_err(|_| Error::other("contacts.create answered no Contact"))?;
    carry_visitor_fields(db, &from_place, &source, &to_place, &copied).await?;
    Ok(json!({ "id": copied.get("id") }))
}

async fn replayed(saved: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = saved.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let found = db_of(&ctx)?.query("SELECT sub_account_id FROM records WHERE account_id = $1 AND id = $2 AND kind = $3", &[text(&ctx.tenant.account_id), text(&id), text("contact")]).await?;
    let Some(destination) = found.first() else { return Err(not_found().into()) };
    read_here(&ctx, &id, &destination.string("sub_account_id")).await?;
    Ok(saved)
}

pub fn copy_contact() -> Tool {
    record_tool(Tool {
        name: "contacts.copy",
        title: "Copy a Contact to another Sub-account",
        description: "Use this to make a new Contact in another Sub-account of this Account, from fields and tag names you can read. File and User references, Channel handles, activity and consent history stay with the original. Do Not Disturb is carried over. The destination must have room and accept the new Contact under its duplicate and required-field rules.",
        scope: ToolScope::Account,
        input: z::object([("id", ID.clone()), ("fromSubAccountId", ID.clone()), ("toSubAccountId", ID.clone())]),
        output: z::object([("id", ID.clone())]),
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Create },
        calls: Some(Calls::Only(vec!["contacts.get", "contacts.create"])),
        tables: CONTACT_CREATE_TABLES.to_vec(),
        examples: vec![json!({ "id": EXAMPLE_ID, "fromSubAccountId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c", "toSubAccountId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1d" })],
        answer_replay: Some(Arc::new(|saved: Value, ctx: Ctx, _input: Value| Box::pin(replayed(saved, ctx)))),
        handler: handler(copy),
        ..Tool::default()
    })
}
