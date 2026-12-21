// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::json::same_value;
use madops_base::record::{EXAMPLE_ID, acting_user, db_of, not_found, place_of, record_tool};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::deps::{backend_out, iso_now};
use crate::schemas::{backend, backend_table, id};
use crate::store::{BackendState, MODULE, TableDef, change_backend, create_backend, load_backend, project_of, state_of};
use crate::values::{MAX_TABLES, check_tables, refuse, refuse_one};

pub const DEFINITION: CopyRule = CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("A project's backend is copied with its project.") };

fn tables_out(out: &Value) -> Value {
    out.get("tables").cloned().unwrap_or(Value::Array(Vec::new()))
}

async fn define(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = iso_now(&ctx);
    let project_id = input["projectId"].as_str().unwrap_or("").to_owned();
    if project_of(db, &place, &project_id, &now).await?.is_none() {
        return Err(not_found().into());
    }
    let asked = input["tables"].as_array().cloned().unwrap_or_default();
    let (tables, problems) = check_tables(&asked);
    if !problems.is_empty() {
        return Err(refuse(&problems).into());
    }
    let existing = load_backend(db, &place, &project_id, true).await?;
    let before = state_of(existing.as_ref());
    let mut merged: Vec<Value> = before.tables.as_array().cloned().unwrap_or_default();
    for table in &tables {
        match merged.iter().position(|t| TableDef::of(t).name == table.name) {
            Some(at) => merged[at] = table.to_json(),
            None => merged.push(table.to_json()),
        }
    }
    if merged.len() > MAX_TABLES {
        return Err(refuse_one("tables", format!("A backend has at most {MAX_TABLES} tables.")).into());
    }
    let link_to_contacts = input.get("linkToContacts").and_then(Value::as_bool).unwrap_or(before.link_to_contacts);
    let next = BackendState { tables: Value::Array(merged), link_to_contacts, ..before.clone() };
    if let Some(existing) = &existing
        && same_value(&next.to_json(), &before.to_json())
    {
        let out = backend_out(db, &place, &project_id, Some(existing)).await?;
        return Ok(kept(
            &ctx,
            json!({ "projectId": project_id, "tables": tables_out(&out), "portalId": existing.portal_id, "appId": existing.app_id, "linkToContacts": existing.link_to_contacts }),
        ));
    }
    let row = match &existing {
        Some(row) => row.clone(),
        None => create_backend(db, &place, &project_id, &now, acting_user(&ctx.tenant).is_some()).await?,
    };
    let saved = change_backend(&ctx, db, &place, &row, existing.is_none(), &next, &now).await?;
    let out = backend_out(db, &place, &project_id, Some(&saved)).await?;
    Ok(json!({ "projectId": project_id, "tables": tables_out(&out), "portalId": saved.portal_id, "appId": saved.app_id, "linkToContacts": saved.link_to_contacts }))
}

pub fn define_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.tables.define",
        title: "Define an app backend's tables",
        description: "Defines tables of a site project's backend, each with its fields (text, number, boolean, date, datetime, json) and one access rule: anyone, app-users (signed-in app users), own-row (only the row's own app user) or staff (the Sub-account's staff). A table named again is replaced by the new definition, rows kept; others stay. Our server enforces the rules; the project's code never does. The first definition makes the backend, with the App its functions run as and the sign-in organization of its app users. linkToContacts links each app user to a Contact once they confirm their email. Rows stay out of CRM lists.",
        input: z::object([
            ("projectId", id()),
            (
                "tables",
                z::array(z::object([
                    ("name", z::string().trim().min(1).max(100)),
                    ("fields", z::array(z::object([("name", z::string().max(100)), ("type", z::string().max(40))])).max(200)),
                    ("access", z::string().max(100)),
                ]))
                .max(MAX_TABLES),
            ),
            ("linkToContacts", z::boolean().optional()),
        ]),
        output: z::object([("projectId", id()), ("tables", z::array(backend_table())), ("portalId", id()), ("appId", id()), ("linkToContacts", z::boolean())]),
        tables: vec!["app_backends"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        copy: DEFINITION,
        examples: vec![
            json!({ "projectId": EXAMPLE_ID, "tables": [{ "name": "requests", "fields": [{ "name": "note", "type": "text" }], "access": "own-row" }] }),
            json!({ "projectId": EXAMPLE_ID, "tables": [{ "name": "prices", "fields": [{ "name": "hours", "type": "number" }, { "name": "price", "type": "number" }], "access": "anyone" }], "linkToContacts": true }),
        ],
        handler: handler(define),
        ..Tool::default()
    })
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project_id = input["projectId"].as_str().unwrap_or("").to_owned();
    if project_of(db, &place, &project_id, &iso_now(&ctx)).await?.is_none() {
        return Err(not_found().into());
    }
    let row = load_backend(db, &place, &project_id, false).await?;
    backend_out(db, &place, &project_id, row.as_ref()).await
}

pub fn get_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.get",
        title: "Read a project's app backend",
        description: "Reads a site project's backend: its tables with their fields, access rules and row counts, its functions' preview and live copies (source and the hosts they may reach), whether app users are linked to Contacts, and the App its functions run as. A project without one answers an empty backend.",
        input: z::object([("projectId", id())]),
        output: backend(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        copy: DEFINITION,
        examples: vec![json!({ "projectId": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![define_tool(), get_tool()]
}
