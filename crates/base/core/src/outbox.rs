// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::context::{BusinessEventInput, ChangeLine, NeededRight, Place};
use crate::db::{Db, Param};
use crate::error::Error;
use crate::ids::new_id;
use crate::json::stringify;
use crate::params;
use crate::tenant::TenantContext;
use crate::tool::ActionClass;

pub const TOKEN_USAGE_RECORDED: &str = "usage.tokens.recorded";
pub const WORK_REFERENCE: &str = "work-reference";

#[derive(Clone, Debug, Default)]
pub struct ActionInput {
    pub action: String,
    pub action_class: Option<ActionClass>,
    pub lines: Vec<ChangeLine>,
    pub events: Vec<BusinessEventInput>,
    pub reason: Option<String>,
    pub entry_id: Option<String>,
    pub undo_of: Option<String>,
    pub needs: Vec<NeededRight>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedAction {
    pub entry_id: String,
    pub event_ids: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AppendOptions {
    pub tenant_entered: bool,
    pub continues: Option<String>,
}

fn action_error(message: String) -> Error {
    Error::Other(message)
}

fn tenant_of(tenant: &TenantContext, given: &Place, action: &str) -> Result<Option<String>, Error> {
    match given {
        Place::Unset => Ok(tenant.sub_account_id.clone()),
        Place::Account => Ok(None),
        Place::SubAccount(id) => {
            if tenant.sub_account_id.as_ref().is_some_and(|here| here != id) {
                return Err(action_error(format!("{action}: a Sub-account scope action cannot write to another Sub-account")));
            }
            Ok(Some(id.clone()))
        }
    }
}

fn needed_of(action: &ActionInput) -> Value {
    let mut seen: Vec<(String, Value)> = Vec::new();
    for need in &action.needs {
        let key = format!("{}:{}:{}", need.sub_account_id.clone().unwrap_or_default(), need.module, need.action);
        let value = json!({ "module": need.module, "action": need.action, "subAccountId": need.sub_account_id });
        match seen.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => seen.push((key, value)),
        }
    }
    if seen.is_empty() { Value::Null } else { Value::Array(seen.into_iter().map(|(_, v)| v).collect()) }
}

fn obj_or_null(value: &Option<Map<String, Value>>) -> Value {
    value.clone().map_or(Value::Null, Value::Object)
}

fn line_row(line: &ChangeLine, sub: &Option<String>, i: usize, needs: &Value) -> Value {
    json!({
        "needs": needs,
        "line": i + 1,
        "sub_account_id": sub,
        "record_kind": line.record_kind,
        "record_id": line.record_id,
        "before": obj_or_null(&line.before),
        "after": obj_or_null(&line.after),
        "version_before": line.version_before,
        "version_after": line.version_after,
    })
}

const CHUNK_CHARS: usize = 8 * 1024 * 1024;

fn json_chunks(items: &[Value]) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut parts: Vec<String> = Vec::new();
    let mut size = 0;
    for item in items {
        let text = stringify(item);
        let len = text.encode_utf16().count();
        if !parts.is_empty() && size + len > CHUNK_CHARS {
            chunks.push(format!("[{}]", parts.join(",")));
            parts.clear();
            size = 0;
        }
        parts.push(text);
        size += len + 1;
    }
    if !parts.is_empty() {
        chunks.push(format!("[{}]", parts.join(",")));
    }
    chunks
}

const LINES_FROM_JSON: &str = "FROM jsonb_to_recordset($3::jsonb) AS x(line integer, sub_account_id uuid, record_kind text, record_id uuid,
         before jsonb, after jsonb, version_before bigint, version_after bigint, needs jsonb)";

fn append_lines_sql() -> String {
    format!(
        "INSERT INTO activity_log_lines (account_id, entry_id, line, sub_account_id, record_kind, record_id, before, after, version_before, version_after, needs)
       SELECT $1, $2, x.line, x.sub_account_id, x.record_kind, x.record_id, x.before, x.after, x.version_before, x.version_after, x.needs
       {LINES_FROM_JSON}"
    )
}

pub async fn append_action(db: &Db, tenant: &TenantContext, action: &ActionInput, options: &AppendOptions) -> Result<RecordedAction, Error> {
    if action.lines.is_empty() && action.events.is_empty() {
        return Err(action_error(format!("{}: an action records at least one changed Record or business event", action.action)));
    }
    let mut lines: Vec<(ChangeLine, Option<String>)> = Vec::with_capacity(action.lines.len());
    for line in &action.lines {
        let sub = tenant_of(tenant, &line.sub_account, &action.action)?;
        lines.push((line.clone(), sub));
    }
    let event_place = |sub: Option<String>| -> Option<String> { if tenant.sub_account_id.is_some() { tenant.sub_account_id.clone() } else { sub } };
    if let Some(entry_id) = &options.continues {
        return continue_entry(db, tenant, entry_id, action, &lines, &event_place, options.tenant_entered).await;
    }
    let entry_id = action.entry_id.clone().unwrap_or_else(new_id);
    let needs = needed_of(action);
    let mut stored: Vec<Value> = lines.iter().enumerate().map(|(i, (line, sub))| line_row(line, sub, i, &needs)).collect();
    if let Some(work) = &tenant.work {
        if !lines.iter().any(|(line, _)| line.record_id == work.id) {
            let reference = ChangeLine::new(WORK_REFERENCE, work.id.clone(), None, Some(json!({ "kind": work.kind }).as_object().cloned().unwrap_or_default()), None, 0);
            stored.push(line_row(&reference, &tenant.sub_account_id, stored.len(), &Value::Null));
        }
    }
    let chunks = json_chunks(&stored);
    let first = chunks.first().cloned().unwrap_or_else(|| "[]".to_owned());
    db.query(
        &format!(
            "WITH entry AS (
         INSERT INTO activity_log (account_id, sub_account_id, id, principal_kind, principal_id, on_behalf_of, action, action_class, reason, undo_of, caused_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $12::timestamptz)
       )
       INSERT INTO activity_log_lines (account_id, entry_id, line, sub_account_id, record_kind, record_id, before, after, version_before, version_after, needs)
       SELECT $1, $3, x.line, x.sub_account_id, x.record_kind, x.record_id, x.before, x.after, x.version_before, x.version_after, x.needs
       {}",
            LINES_FROM_JSON.replace("$3", "$11")
        ),
        params![
            tenant.account_id.as_str(),
            tenant.sub_account_id.clone(),
            entry_id.as_str(),
            tenant.principal.kind.as_str(),
            tenant.principal.id.as_str(),
            tenant.principal.on_behalf_of.clone(),
            action.action.as_str(),
            action.action_class.map(ActionClass::as_str),
            action.reason.clone(),
            action.undo_of.clone(),
            first,
            tenant.caused_at.clone()
        ],
    )
    .await?;
    for chunk in chunks.iter().skip(1) {
        db.query(&append_lines_sql(), params![tenant.account_id.as_str(), entry_id.as_str(), chunk.as_str()]).await?;
    }
    let mut rows: Vec<Value> = Vec::new();
    for (line, sub) in &lines {
        rows.push(change_row(line, event_place(sub.clone())));
    }
    for event in &action.events {
        let sub = tenant_of(tenant, &event.sub_account, &action.action)?;
        rows.push(business_row(event, event_place(sub)));
    }
    insert_events(db, tenant, &entry_id, &rows, &action.action, options.tenant_entered).await?;
    Ok(RecordedAction { entry_id, event_ids: rows.iter().map(|r| r["event_id"].as_str().unwrap_or_default().to_owned()).collect() })
}

fn change_row(line: &ChangeLine, sub: Option<String>) -> Value {
    json!({
        "event_id": new_id(),
        "sub_account_id": sub,
        "kind": "change",
        "record_kind": line.record_kind,
        "record_id": line.record_id,
        "record_version": line.version_after,
        "tombstone": line.after.is_none(),
        "event_type": null,
        "schema_version": null,
        "data": null,
    })
}

fn business_row(event: &BusinessEventInput, sub: Option<String>) -> Value {
    json!({
        "event_id": new_id(),
        "sub_account_id": sub,
        "kind": "business",
        "record_kind": event.record_kind,
        "record_id": event.record_id,
        "record_version": null,
        "tombstone": false,
        "event_type": event.type_,
        "schema_version": event.schema_version,
        "data": Value::Object(event.data.clone()),
    })
}

pub fn called_reason(tools: &[String]) -> Option<String> {
    (!tools.is_empty()).then(|| format!("Called {}.", tools.join(", ")))
}

pub fn called_in(reason: Option<&str>) -> Vec<String> {
    let named = reason.and_then(|r| r.strip_prefix("Called ")?.strip_suffix('.')).unwrap_or_default();
    let names: Vec<String> = named.split(", ").map(str::to_owned).collect();
    if names.iter().any(|name| name.is_empty() || name.contains(char::is_whitespace)) { Vec::new() } else { names }
}

async fn continue_entry(
    db: &Db,
    tenant: &TenantContext,
    entry_id: &str,
    action: &ActionInput,
    lines: &[(ChangeLine, Option<String>)],
    event_place: &(dyn Fn(Option<String>) -> Option<String> + Send + Sync),
    tenant_entered: bool,
) -> Result<RecordedAction, Error> {
    let entered = if tenant_entered { Some(tenant.account_id.clone()) } else { transaction_tenant(db).await? };
    if entered.is_none() {
        return Err(action_error(format!("{}: an entry is continued inside a tenant transaction", action.action)));
    }
    let mut names = vec![action.action.clone()];
    names.extend(called_in(action.reason.as_deref()));
    let row = db.query_opt("SELECT outbox_continue_entry($1::uuid, $2::text[]) AS last", params![entry_id, names]).await?;
    let last = usize::try_from(row.and_then(|r| r.i64("last")).unwrap_or(0)).unwrap_or(0);
    let needs = needed_of(action);
    let stored: Vec<Value> = lines.iter().enumerate().map(|(i, (line, sub))| line_row(line, sub, last + i, &needs)).collect();
    for chunk in json_chunks(&stored) {
        db.query(&append_lines_sql(), params![tenant.account_id.as_str(), entry_id, chunk]).await?;
    }
    let mut rows: Vec<Value> = lines.iter().map(|(line, sub)| change_row(line, event_place(sub.clone()))).collect();
    for event in &action.events {
        let sub = tenant_of(tenant, &event.sub_account, &action.action)?;
        rows.push(business_row(event, event_place(sub)));
    }
    insert_events(db, tenant, entry_id, &rows, &action.action, true).await?;
    Ok(RecordedAction { entry_id: entry_id.to_owned(), event_ids: rows.iter().map(|r| r["event_id"].as_str().unwrap_or_default().to_owned()).collect() })
}

async fn insert_events(db: &Db, tenant: &TenantContext, entry_id: &str, rows: &[Value], action: &str, tenant_entered: bool) -> Result<(), Error> {
    if rows.is_empty() {
        return Ok(());
    }
    if rows.iter().any(|row| row.get("kind").and_then(Value::as_str) == Some("change")) {
        db.mark_changed();
    }
    let entered = if tenant_entered { Some(tenant.account_id.clone()) } else { transaction_tenant(db).await? };
    if let Some(account) = entered {
        if account != tenant.account_id {
            return Err(action_error(format!("{action}: the context's Account is not the transaction's tenant")));
        }
        for chunk in json_chunks(rows) {
            db.query("SELECT outbox_append_events($1::uuid, $2::jsonb)", params![entry_id, chunk]).await?;
        }
        return Ok(());
    }
    for chunk in json_chunks(rows) {
        db.query(
            "INSERT INTO outbox_events (event_id, account_id, sub_account_id, kind, record_kind, record_id, record_version,
       tombstone, event_type, schema_version, data, activity_id)
     SELECT x.event_id, $1, x.sub_account_id, x.kind, x.record_kind, x.record_id, x.record_version,
       x.tombstone, x.event_type, x.schema_version, x.data, $2
     FROM jsonb_array_elements($3::jsonb) WITH ORDINALITY AS e(doc, n),
       jsonb_to_record(e.doc) AS x(event_id uuid, sub_account_id uuid, kind text, record_kind text, record_id uuid,
         record_version bigint, tombstone boolean, event_type text, schema_version integer, data jsonb)
     ORDER BY e.n",
            params![tenant.account_id.as_str(), entry_id, chunk],
        )
        .await?;
    }
    Ok(())
}

pub async fn append_notices(db: &Db, account_id: &str, sub_account_id: Option<&str>, kind: &str, ids: &[String]) -> Result<(), Error> {
    let Some(sub_account_id) = sub_account_id.filter(|_| !ids.is_empty()) else { return Ok(()) };
    db.mark_changed();
    db.execute(
        "INSERT INTO outbox_events (event_id, account_id, sub_account_id, kind, record_kind, record_id, record_version)
     SELECT gen_random_uuid(), $1, $2, 'change', $3, x.id, 0 FROM unnest($4::uuid[]) AS x(id)",
        params![account_id, sub_account_id, kind, Param::array(ids)],
    )
    .await?;
    Ok(())
}

pub async fn append_read(db: &Db, tenant: &TenantContext, action: &str, kind: &str, ids: &[String], input: &Value) -> Result<String, Error> {
    let mut seen = HashSet::new();
    let unique: Vec<&str> = ids.iter().map(String::as_str).filter(|id| seen.insert(*id)).collect();
    let entry_id = new_id();
    let input = stringify(if input.is_null() { &Value::Null } else { input });
    let input = if input == "null" { "{}".to_owned() } else { input };
    let units: Vec<u16> = input.encode_utf16().collect();
    let reason = if units.len() > 4000 { format!("read {}…", String::from_utf16_lossy(&units[..4000])) } else { format!("read {input}") };
    db.query(
        "WITH entry AS (
         INSERT INTO activity_log (account_id, sub_account_id, id, principal_kind, principal_id, on_behalf_of, action, action_class, reason, caused_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'irreversible', $10, $11::timestamptz)
       )
       INSERT INTO activity_log_lines (account_id, entry_id, line, sub_account_id, record_kind, record_id, before, after, version_before, version_after)
       SELECT $1, $3, (x.n - 1)::integer, $2, coalesce((SELECT r.kind FROM records r WHERE r.account_id = $1 AND r.id = x.id LIMIT 1), $8), x.id, NULL, NULL, NULL, 0
       FROM unnest($9::uuid[]) WITH ORDINALITY AS x(id, n)",
        params![
            tenant.account_id.as_str(),
            tenant.sub_account_id.clone(),
            entry_id.as_str(),
            tenant.principal.kind.as_str(),
            tenant.principal.id.as_str(),
            tenant.principal.on_behalf_of.clone(),
            action,
            kind,
            Param::array(&unique),
            reason,
            tenant.caused_at.clone()
        ],
    )
    .await?;
    Ok(entry_id)
}

pub async fn transaction_tenant(db: &Db) -> Result<Option<String>, Error> {
    let row = db.query_opt("SELECT tenancy.account_id() AS account_id", &[]).await?;
    Ok(row.and_then(|r| r.str("account_id")))
}
