// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::same_value;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, changed, input_key, not_found, read_cursor, record_tool, require_right, write_cursor};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, PublicToken, RoleAction, Tool, VisitorEntry, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::access::{Caller, Reach, reach, refused_by, table_of};
use crate::deps::{open_backend, row_out};
use crate::schemas::{id, page_input, row};
use crate::store::{BACKEND_TOKEN, MODULE, ROW_KIND, RowQuery, RowRecord, RowState, insert_row, limit_key_of, list_rows, row_state_of, rows_by_id, save_row, within_limit};
use crate::values::{MAX_PROBLEMS, Problem, ROW_TOO_LARGE, check_values, fits_in_row, refuse, refuse_one};

pub fn page_principals() -> Vec<PrincipalKind> {
    PRINCIPALS.iter().copied().chain([PrincipalKind::Member, PrincipalKind::Visitor]).collect()
}

pub const APP_DATA: CopyRule = CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An app backend's rows and app users are its data, never copied.") };

const MAX_WRITE: usize = 100;
const ROWS_PER_MINUTE: i64 = 120;

pub fn project_token() -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: Arc::new(|input: &Value| Some(PublicToken { kind: BACKEND_TOKEN.to_owned(), value: input.get("projectId").and_then(Value::as_str).unwrap_or("").to_owned() })),
        host: false,
        portal_host: false,
        form_on: None,
        may_call: Vec::new(),
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

pub fn project_object() -> Option<Arc<dyn Fn(Value, Ctx) -> madops_base::tool::BoxFuture<Result<Option<String>, Error>> + Send + Sync>> {
    Some(Arc::new(|input: Value, _ctx: Ctx| Box::pin(async move { Ok(input.get("projectId").and_then(Value::as_str).map(str::to_owned)) })))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let project_id = input["projectId"].as_str().unwrap_or("").to_owned();
    let opened = open_backend(&ctx, &project_id, false).await?;
    let table = table_of(&opened.backend, input["table"].as_str().unwrap_or(""))?;
    let may = reach(&table.access, &opened.caller);
    if may == Reach::None {
        return Err(refused_by(&table, &opened.caller).into());
    }
    let limit = input.get("limit").and_then(Value::as_f64).map_or(50, |n| n as i64);
    let key = input_key("sites.backend.rows.list", &input);
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let owner_id = match (&opened.caller, may) {
        (Caller::AppUser { user_id }, Reach::Own) => Some(user_id.clone()),
        _ => None,
    };
    let id = input.get("id").and_then(Value::as_str).map(str::to_owned);
    let found = list_rows(opened.db, &opened.place, &RowQuery { project_id: &opened.backend.project_id, table: &table.name, owner_id, id: id.clone(), limit, offset }).await?;
    if id.is_some() && found.is_empty() {
        return Err(not_found().into());
    }
    let more = found.len() as i64 > limit;
    let rows: Vec<Value> = found.iter().take(limit as usize).map(row_out).collect();
    Ok(json!({ "rows": rows, "cursor": if more { Some(write_cursor(offset + limit, &key)) } else { None } }))
}

pub fn list_tool() -> Tool {
    let page: Vec<(&str, z::Schema)> = [("projectId", id()), ("table", z::string().min(1).max(100)), ("id", id().optional())].into_iter().chain(page_input()).collect();
    record_tool(Tool {
        name: "sites.backend.rows.list",
        title: "List an app backend's rows",
        description: "Lists a table's rows, newest first, or reads one by id. Staff with view in Sites and the project's own functions see every row; the project's pages see what the table's access rule allows (anyone, signed-in app users, or only the row's own app user), and a row the rule hides is not found.",
        input: z::object(page),
        output: z::object([("rows", z::array(row())), ("cursor", z::string().nullable())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        principals: page_principals(),
        visitor: Some(project_token()),
        limited_object: project_object(),
        copy: APP_DATA,
        examples: vec![json!({ "projectId": EXAMPLE_ID, "table": "requests" })],
        handler: handler(list),
        ..Tool::default()
    })
}

fn visible(row: Option<&RowRecord>, may: Reach, caller: &Caller) -> Result<RowRecord, Error> {
    let Some(row) = row else { return Err(not_found().into()) };
    if may == Reach::Own {
        let own = matches!(caller, Caller::AppUser { user_id } if row.owner_id.as_deref() == Some(user_id.as_str()));
        if !own {
            return Err(not_found().into());
        }
    }
    Ok(row.clone())
}

async fn write(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let project_id = input["projectId"].as_str().unwrap_or("").to_owned();
    let opened = open_backend(&ctx, &project_id, false).await?;
    let (db, place, now, backend, caller) = (opened.db, &opened.place, &opened.now, &opened.backend, &opened.caller);
    let table = table_of(backend, input["table"].as_str().unwrap_or(""))?;
    let may = reach(&table.access, caller);
    if may == Reach::None {
        return Err(refused_by(&table, caller).into());
    }
    let asked: Vec<Value> = input.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut removing: Vec<String> = Vec::new();
    for id in input.get("remove").and_then(Value::as_array).cloned().unwrap_or_default() {
        let id = id.as_str().unwrap_or("").to_owned();
        if !removing.contains(&id) {
            removing.push(id);
        }
    }
    let row_id = |r: &Value| r.get("id").and_then(Value::as_str).map(str::to_owned);
    let changing: Vec<String> = asked.iter().filter_map(row_id).collect();
    if *caller == Caller::Staff {
        if !changing.is_empty() {
            require_right(&ctx, place, MODULE, RoleAction::Edit, "changing rows").await?;
        }
        if !removing.is_empty() {
            require_right(&ctx, place, MODULE, RoleAction::Delete, "removing rows").await?;
        }
    }
    let empty = Map::new();
    let values_of = |r: &Value| r.get("values").and_then(Value::as_object).cloned().unwrap_or_else(|| empty.clone());
    let mut problems: Vec<Problem> = Vec::new();
    for (n, r) in asked.iter().enumerate() {
        check_values(&table, &values_of(r), &format!("rows.{n}.values"), &mut problems);
    }
    let mut named: Vec<String> = removing.clone();
    let mut seen: BTreeSet<String> = removing.iter().cloned().collect();
    for (n, r) in asked.iter().enumerate() {
        let Some(id) = row_id(r) else { continue };
        if seen.contains(&id) && problems.len() < MAX_PROBLEMS {
            problems.push(Problem::new(format!("rows.{n}.id"), format!("The row {id} is named more than once in this write; name each row once.")));
        }
        if seen.insert(id.clone()) {
            named.push(id);
        }
    }
    if !problems.is_empty() {
        return Err(refuse(&problems).into());
    }
    let existing = rows_by_id(db, place, &backend.project_id, &table.name, &named, true).await?;
    let client = limit_key_of(&ctx, caller);
    within_limit(db, place, "app_backend_rows", &backend.project_id, client.as_deref(), (asked.len() - changing.len()) as i64, ROWS_PER_MINUTE, 60, now, "rows").await?;
    let mut out: Vec<RowRecord> = Vec::new();
    for (n, r) in asked.iter().enumerate() {
        let values = values_of(r);
        let Some(id) = row_id(r) else {
            let id = new_id();
            let owner_id = match caller {
                Caller::AppUser { user_id } => Some(user_id.clone()),
                _ => None,
            };
            let state = RowState { project_id: backend.project_id.clone(), table: table.name.clone(), values: Value::Object(values), owner_id, deleted_at: None };
            let made = insert_row(db, place, &id, &state, now, client.as_deref()).await?;
            changed(&ctx, ROW_KIND, &id, None, (&state.to_json(), 1));
            out.push(made);
            continue;
        };
        let row = visible(existing.get(&id), may, caller)?;
        let before = row_state_of(&row);
        let mut merged = before.values.as_object().cloned().unwrap_or_default();
        for (key, value) in values {
            merged.insert(key, value);
        }
        let next = RowState { values: Value::Object(merged), ..before.clone() };
        if same_value(&next.values, &before.values) {
            out.push(row);
            continue;
        }
        if !fits_in_row(&next.values) {
            return Err(refuse_one(format!("rows.{n}.values"), format!("{} With the values the row holds already, this change would leave it larger.", ROW_TOO_LARGE.as_str())).into());
        }
        let version = save_row(db, place, &row.id, &next, now).await?;
        changed(&ctx, ROW_KIND, &row.id, Some((&before.to_json(), row.version)), (&next.to_json(), version));
        out.push(RowRecord { data: next.values.clone(), version, ..row });
    }
    for id in &removing {
        let row = visible(existing.get(id), may, caller)?;
        let before = row_state_of(&row);
        let next = RowState { deleted_at: Some(now.clone()), ..before.clone() };
        let version = save_row(db, place, &row.id, &next, now).await?;
        changed(&ctx, ROW_KIND, &row.id, Some((&before.to_json(), row.version)), (&next.to_json(), version));
    }
    let answer = json!({ "rows": out.iter().map(row_out).collect::<Vec<Value>>() });
    Ok(if ctx.activity.recorded() { answer } else { kept(&ctx, answer) })
}

pub fn write_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.rows.write",
        title: "Write an app backend's rows",
        description: "Adds rows to a table (no id), changes rows (with their id: the values given replace those fields, the rest stay) and removes rows (remove: their ids), checked against the table's fields. A row's values take at most 64 KB, those a change keeps included, and a write names each row once. A row an app user adds is theirs. The project's pages write what the table's access rule allows; staff need create in Sites to add, edit to change and delete to remove.",
        input: z::object([
            ("projectId", id()),
            ("table", z::string().min(1).max(100)),
            ("rows", z::array(z::object([("id", id().optional()), ("values", z::record(z::string(), z::unknown()))])).max(MAX_WRITE).optional()),
            ("remove", z::array(id()).max(MAX_WRITE).optional()),
        ]),
        output: z::object([("rows", z::array(row()))]),
        tables: vec!["app_backend_rows"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Create },
        principals: page_principals(),
        visitor: Some(project_token()),
        limited_object: project_object(),
        copy: APP_DATA,
        examples: vec![json!({ "projectId": EXAMPLE_ID, "table": "requests", "rows": [{ "values": { "note": "Need a plumber" } }] })],
        handler: handler(write),
        ..Tool::default()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![list_tool(), write_tool()]
}
