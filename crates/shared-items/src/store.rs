// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::indexmap::IndexSet;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::params;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, json_object, live_reach, one, row_snapshot, rows};
use madops_base::seams::engine::{JobItemStatus, JobStatus, read_job};
use madops_base::tool::RoleAction;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::define::MODULE;
use madops_base::json::string_of as text_of;

pub const ITEM_KIND: &str = "shared-item";
pub const COPY_KIND: &str = "shared-item-copy";
pub const PUSH_KIND: &str = "shared-item-push";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BindingValue {
    pub name: String,
    pub kind: String,
    pub value: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ItemRow {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub setting_key: Option<String>,
    pub version: i64,
    pub locked: bool,
    pub linked: Vec<String>,
    pub saved: Value,
    pub row_version: i64,
    pub deleted_at: Option<String>,
}

impl ItemRow {
    pub fn saved_sub_account(&self) -> Option<String> {
        if self.saved.is_null() {
            return None;
        }
        Some(self.saved.get("subAccountId").and_then(Value::as_str).unwrap_or_default().to_owned())
    }
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

fn to_item(r: &Row) -> ItemRow {
    ItemRow {
        id: r.string("id"),
        kind: r.string("kind"),
        name: r.string("name"),
        setting_key: r.str("setting_key"),
        version: r.i64("version").unwrap_or(0),
        locked: r.bool("locked").unwrap_or(false),
        linked: strings(&r.value("linked")),
        saved: r.value("saved"),
        row_version: r.i64("row_version").unwrap_or(0),
        deleted_at: r.ms("deleted_at").map(iso_ms),
    }
}

const ITEM_COLUMNS: &str = "id, kind, name, setting_key, version, locked, linked::text[] AS linked, saved, row_version, deleted_at";

pub async fn load_item(db: &Db, id: &str, lock: bool) -> Result<Option<ItemRow>, Error> {
    let sql = format!("SELECT {ITEM_COLUMNS} FROM shared_items WHERE account_id = tenancy.account_id() AND id = $1 {}", if lock { "FOR UPDATE" } else { "" });
    let row = one(db, &sql, params![id]).await?;
    Ok(row.map(|r| to_item(&r)).filter(|item| item.deleted_at.is_none()))
}

pub async fn load_items(db: &Db, kind: Option<&str>) -> Result<Vec<ItemRow>, Error> {
    let found = rows(
        db,
        &format!("SELECT {ITEM_COLUMNS} FROM shared_items WHERE account_id = tenancy.account_id() AND deleted_at IS NULL AND ($1::text IS NULL OR kind = $1) ORDER BY id"),
        params![kind],
    )
    .await?;
    Ok(found.iter().map(to_item).collect())
}

async fn any_item(db: &Db, id: &str) -> Result<Option<ItemRow>, Error> {
    let row = one(db, &format!("SELECT {ITEM_COLUMNS} FROM shared_items WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE"), params![id]).await?;
    Ok(row.map(|r| to_item(&r)))
}

pub async fn save_item(db: &Db, item: &ItemRow) -> Result<ItemRow, Error> {
    let row = one(
        db,
        &format!(
            "INSERT INTO shared_items (account_id, id, kind, name, setting_key, version, locked, linked, saved, deleted_at)
     VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6, $7::uuid[], $8::jsonb, $9)
     ON CONFLICT (account_id, id) DO UPDATE SET kind = EXCLUDED.kind, name = EXCLUDED.name, setting_key = EXCLUDED.setting_key,
       version = EXCLUDED.version, locked = EXCLUDED.locked, linked = EXCLUDED.linked, saved = EXCLUDED.saved, deleted_at = EXCLUDED.deleted_at,
       row_version = shared_items.row_version + 1
     RETURNING {ITEM_COLUMNS}"
        ),
        &[
            Param::from(item.id.as_str()),
            Param::from(item.kind.as_str()),
            Param::from(item.name.as_str()),
            Param::from(item.setting_key.as_deref()),
            Param::from(item.version),
            Param::from(item.locked),
            Param::array(&item.linked),
            if item.saved.is_null() { Param::Null } else { Param::json(&item.saved) },
            Param::from(item.deleted_at.as_deref()),
        ],
    )
    .await?;
    row.map(|r| to_item(&r)).ok_or_else(|| Error::other("a Shared item write returned nothing"))
}

pub async fn save_version(db: &Db, item_id: &str, version: i64, definition: &JsonObject) -> Result<(), Error> {
    db.query(
        "INSERT INTO shared_item_versions (account_id, item_id, version, definition) VALUES (tenancy.account_id(), $1, $2, $3::jsonb)
     ON CONFLICT (account_id, item_id, version) DO UPDATE SET definition = EXCLUDED.definition, created_at = now()",
        &[Param::from(item_id), Param::from(version), Param::json(&Value::Object(definition.clone()))],
    )
    .await?;
    Ok(())
}

pub async fn definition_of(db: &Db, item: &ItemRow, version: Option<i64>) -> Result<JsonObject, Error> {
    let version = version.unwrap_or(item.version);
    let row = one(db, "SELECT definition FROM shared_item_versions WHERE account_id = tenancy.account_id() AND item_id = $1 AND version = $2", params![item.id.as_str(), version]).await?;
    match row {
        Some(row) => Ok(json_object(&row.value("definition"))),
        None => Err(Error::other(format!("Shared item {} has no version {version}", item.id))),
    }
}

pub async fn definitions_at(db: &Db, copies: &[&CopyRow]) -> Result<HashMap<String, Value>, Error> {
    if copies.is_empty() {
        return Ok(HashMap::new());
    }
    let item_ids: Vec<String> = copies.iter().map(|c| c.item_id.clone()).collect();
    let versions: Vec<String> = copies.iter().map(|c| c.version.to_string()).collect();
    let found = rows(
        db,
        "SELECT item_id, version, definition FROM shared_item_versions WHERE account_id = tenancy.account_id() AND (item_id, version) IN (SELECT * FROM unnest($1::uuid[], $2::int[]))",
        &[Param::array(&item_ids), Param::array(&versions)],
    )
    .await?;
    let by_version: HashMap<String, Value> = found.iter().map(|r| (format!("{}:{}", r.string("item_id"), r.i64("version").unwrap_or(0)), r.value("definition"))).collect();
    Ok(copies.iter().filter_map(|c| by_version.get(&format!("{}:{}", c.item_id, c.version)).map(|d| (c.id.clone(), d.clone()))).collect())
}

pub async fn saved_names(db: &Db, user_id: Option<&str>, sub_account_id: &str) -> Result<(Option<String>, Option<String>), Error> {
    let named = |row: Option<Row>| row.and_then(|r| r.str("name")).filter(|name| !madops_base::shared::js::trim(name).is_empty());
    let user = match user_id {
        None => None,
        Some(user_id) => one(db, "SELECT name FROM users WHERE account_id = tenancy.account_id() AND id = $1", params![user_id]).await?,
    };
    let sub = one(db, "SELECT name FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = $1", params![sub_account_id]).await?;
    Ok((named(user), named(sub)))
}

pub fn for_adapter(item: &ItemRow, definition: &JsonObject) -> JsonObject {
    let mut out = definition.clone();
    if let Some(key) = &item.setting_key {
        out.insert("key".into(), Value::String(key.clone()));
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct CopyRow {
    pub id: String,
    pub sub_account_id: String,
    pub item_id: String,
    pub object_id: String,
    pub version: i64,
    pub state: String,
    pub bindings: Vec<BindingValue>,
    pub parts: JsonObject,
    pub enabled: bool,
    pub placed: JsonObject,
    pub note: Option<String>,
    pub row_version: i64,
}

fn bindings_of(value: &Value) -> Vec<BindingValue> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|b| BindingValue {
                    name: b.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    kind: b.get("kind").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    value: b.get("value").and_then(Value::as_str).map(str::to_owned),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn to_copy(r: &Row) -> CopyRow {
    let placed = r.value("placed");
    CopyRow {
        id: r.string("id"),
        sub_account_id: r.string("sub_account_id"),
        item_id: r.string("item_id"),
        object_id: r.string("object_id"),
        version: r.i64("version").unwrap_or(0),
        state: r.string("state"),
        bindings: bindings_of(&r.value("bindings")),
        parts: json_object(&r.value("parts")),
        enabled: r.bool("enabled").unwrap_or(false),
        placed: json_object(&placed),
        note: r.str("note"),
        row_version: r.i64("row_version").unwrap_or(0),
    }
}

const COPY_COLUMNS: [&str; 12] = ["id", "sub_account_id", "item_id", "object_id", "version", "state", "bindings", "parts", "enabled", "placed", "note", "row_version"];

fn copy_columns() -> String {
    COPY_COLUMNS.join(", ")
}

pub async fn load_copies(db: &Db, item_id: &str, lock: bool, all: bool) -> Result<Vec<CopyRow>, Error> {
    let sql = format!(
        "SELECT {} FROM shared_item_copies WHERE account_id = tenancy.account_id() AND item_id = $1 {}
     ORDER BY sub_account_id {}",
        copy_columns(),
        if all { "" } else { "AND state <> 'unlinked'" },
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(rows(db, &sql, params![item_id]).await?.iter().map(to_copy).collect())
}

pub async fn load_copy(db: &Db, sub_account_id: &str, item_id: &str, lock: bool) -> Result<Option<CopyRow>, Error> {
    let sql = format!(
        "SELECT {} FROM shared_item_copies WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND item_id = $2 {}",
        copy_columns(),
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, params![sub_account_id, item_id]).await?.map(|r| to_copy(&r)))
}

fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

#[derive(Clone, Debug, PartialEq)]
pub struct CopyOfObject {
    pub copy: CopyRow,
    pub item_kind: String,
    pub item_name: String,
    pub locked: bool,
    pub saved: Value,
}

fn copy_of_object(r: &Row) -> CopyOfObject {
    CopyOfObject { copy: to_copy(r), item_kind: r.string("item_kind"), item_name: r.string("item_name"), locked: r.bool("locked").unwrap_or(false), saved: r.value("saved") }
}

fn joined_columns() -> String {
    COPY_COLUMNS.iter().map(|c| format!("c.{c}")).collect::<Vec<_>>().join(", ")
}

pub const COPIES_OF_KINDS_MOST: usize = 500;

pub async fn copies_of_kinds(db: &Db, sub_account_id: &str, kinds: &[String]) -> Result<Vec<CopyOfObject>, Error> {
    let sql = format!(
        "SELECT {}, i.kind AS item_kind, i.name AS item_name, i.locked, i.saved
     FROM shared_item_copies c JOIN shared_items i ON i.account_id = c.account_id AND i.id = c.item_id
     WHERE c.sub_account_id = $1 AND c.account_id = tenancy.account_id() AND i.kind = ANY ($2::text[]) AND c.state <> 'unlinked' AND i.deleted_at IS NULL
     ORDER BY c.item_id DESC LIMIT {COPIES_OF_KINDS_MOST}",
        joined_columns()
    );
    Ok(rows(db, &sql, &[Param::from(sub_account_id), Param::array(kinds)]).await?.iter().map(copy_of_object).collect())
}

pub async fn copies_of_objects(db: &Db, sub_account_id: &str, object_ids: &[String], lock: bool, undone_items: bool) -> Result<Vec<CopyOfObject>, Error> {
    let ids: Vec<String> = object_ids.iter().filter(|id| is_uuid(id)).collect::<IndexSet<_>>().into_iter().cloned().collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT {}, i.kind AS item_kind, i.name AS item_name, i.locked, i.saved
     FROM shared_item_copies c JOIN shared_items i ON i.account_id = c.account_id AND i.id = c.item_id
     WHERE c.sub_account_id = $1 AND c.account_id = tenancy.account_id() AND c.object_id = ANY ($2::uuid[]) AND c.state <> 'unlinked'
       {}
     ORDER BY c.object_id, c.item_id {}",
        joined_columns(),
        if undone_items { "" } else { "AND i.deleted_at IS NULL" },
        if lock { "FOR UPDATE OF c" } else { "" }
    );
    Ok(rows(db, &sql, &[Param::from(sub_account_id), Param::array(&ids)]).await?.iter().map(copy_of_object).collect())
}

pub async fn save_copy(db: &Db, copy: &CopyRow) -> Result<CopyRow, Error> {
    let sql = format!(
        "INSERT INTO shared_item_copies (sub_account_id, account_id, item_id, id, object_id, version, state, bindings, parts, enabled, placed, note)
     VALUES ($1, tenancy.account_id(), $2, $3, $4, $5, $6, $7::jsonb, $8::jsonb, $9, $10::jsonb, $11)
     ON CONFLICT (sub_account_id, account_id, item_id) DO UPDATE SET id = EXCLUDED.id, object_id = EXCLUDED.object_id, version = EXCLUDED.version,
       state = EXCLUDED.state, bindings = EXCLUDED.bindings, parts = EXCLUDED.parts, enabled = EXCLUDED.enabled, placed = EXCLUDED.placed, note = EXCLUDED.note,
       row_version = shared_item_copies.row_version + 1
     RETURNING {}",
        copy_columns()
    );
    let note = if copy.state == "overridden" { copy.note.as_deref() } else { None };
    let row = one(
        db,
        &sql,
        &[
            Param::from(copy.sub_account_id.as_str()),
            Param::from(copy.item_id.as_str()),
            Param::from(copy.id.as_str()),
            Param::from(copy.object_id.as_str()),
            Param::from(copy.version),
            Param::from(copy.state.as_str()),
            Param::json(&serde_json::to_value(&copy.bindings)?),
            Param::json(&Value::Object(copy.parts.clone())),
            Param::from(copy.enabled),
            Param::json(&Value::Object(copy.placed.clone())),
            Param::from(note),
        ],
    )
    .await?;
    row.map(|r| to_copy(&r)).ok_or_else(|| Error::other("a copy write returned nothing"))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushResult {
    pub sub_account_id: String,
    pub status: String,
    pub reason: Option<String>,
    #[serde(default)]
    pub from_version: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PushRow {
    pub id: String,
    pub item_id: String,
    pub version: i64,
    pub stage_size: i64,
    pub status: String,
    pub results: Vec<PushResult>,
    pub entry_id: Option<String>,
    pub row_version: i64,
    pub started_at: String,
}

fn results_of(value: &Value) -> Vec<PushResult> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|r| PushResult {
                    sub_account_id: r.get("subAccountId").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    status: r.get("status").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    reason: r.get("reason").and_then(Value::as_str).map(str::to_owned),
                    from_version: r.get("fromVersion").and_then(Value::as_f64).map(|n| n as i64),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn to_push(r: &Row) -> PushRow {
    PushRow {
        id: r.string("id"),
        item_id: r.string("item_id"),
        version: r.i64("version").unwrap_or(0),
        stage_size: r.i64("stage_size").unwrap_or(0),
        status: r.string("status"),
        results: results_of(&r.value("results")),
        entry_id: r.str("entry_id"),
        row_version: r.i64("row_version").unwrap_or(0),
        started_at: r.ms("started_at").map(iso_ms).unwrap_or_default(),
    }
}

const PUSH_COLUMNS: &str = "id, item_id, version, stage_size, status, results, entry_id, row_version, started_at";

pub async fn load_push(db: &Db, id: &str, lock: bool) -> Result<Option<PushRow>, Error> {
    let sql = format!("SELECT {PUSH_COLUMNS} FROM shared_item_pushes WHERE account_id = tenancy.account_id() AND id = $1 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, params![id]).await?.map(|r| to_push(&r)))
}

pub async fn latest_held_back(db: &Db, item: &ItemRow) -> Result<bool, Error> {
    let sql = "SELECT status FROM shared_item_pushes WHERE account_id = tenancy.account_id() AND item_id = $1 AND version = $2 ORDER BY started_at DESC LIMIT 1";
    Ok(one(db, sql, params![&item.id, item.version]).await?.is_some_and(|r| matches!(r.string("status").as_str(), "rolled-back" | "paused")))
}

pub async fn save_push(db: &Db, push: &PushRow) -> Result<PushRow, Error> {
    let row = one(
        db,
        &format!(
            "INSERT INTO shared_item_pushes (account_id, id, item_id, version, stage_size, status, results, entry_id, started_at)
     VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6::jsonb, $7, $8)
     ON CONFLICT (account_id, id) DO UPDATE SET status = EXCLUDED.status, results = EXCLUDED.results, entry_id = EXCLUDED.entry_id,
       row_version = shared_item_pushes.row_version + 1
     RETURNING {PUSH_COLUMNS}"
        ),
        &[
            Param::from(push.id.as_str()),
            Param::from(push.item_id.as_str()),
            Param::from(push.version),
            Param::from(push.stage_size),
            Param::from(push.status.as_str()),
            Param::json(&serde_json::to_value(&push.results)?),
            Param::from(push.entry_id.as_deref()),
            Param::from(push.started_at.as_str()),
        ],
    )
    .await?;
    row.map(|r| to_push(&r)).ok_or_else(|| Error::other("a push write returned nothing"))
}

fn from_job(status: JobItemStatus) -> &'static str {
    match status {
        JobItemStatus::Pending => "pending",
        JobItemStatus::Done => "updated",
        JobItemStatus::Failed => "failed",
        JobItemStatus::Skipped => "skipped",
    }
}

pub async fn with_job(db: &Db, push: PushRow) -> Result<PushRow, Error> {
    if push.status == "rolled-back" || !push.results.iter().any(|r| r.status == "pending") {
        return Ok(push);
    }
    let Some(job) = read_job(db, &push.id).await? else { return Ok(push) };
    let results = push
        .results
        .iter()
        .map(|r| {
            let item = if r.status == "pending" { job.items.iter().find(|i| i.sub_account_id == r.sub_account_id) } else { None };
            match item {
                Some(item) => PushResult { status: from_job(item.status).to_owned(), reason: item.reason.clone(), ..r.clone() },
                None => r.clone(),
            }
        })
        .collect();
    let status = match job.status {
        JobStatus::Running => "running",
        JobStatus::Paused => "paused",
        _ => "finished",
    };
    Ok(PushRow { status: status.to_owned(), results, ..push })
}

pub async fn reach(db: &Db, with_trash: bool) -> Result<HashSet<String>, Error> {
    let ids = if with_trash { "tenancy.sub_account_ids()" } else { live_reach!() };
    let found = rows(db, &format!("SELECT unnest({ids})::text AS id"), &[]).await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

pub async fn account_name(db: &Db) -> Result<String, Error> {
    Ok(one(db, "SELECT name FROM accounts WHERE id = tenancy.account_id()", &[]).await?.and_then(|r| r.str("name")).unwrap_or_else(|| "the Account".to_owned()))
}

fn item_value(i: &ItemRow) -> JsonObject {
    let value = json!({
        "id": i.id,
        "kind": i.kind,
        "name": i.name,
        "settingKey": i.setting_key,
        "version": i.version,
        "locked": i.locked,
        "linked": i.linked,
        "saved": i.saved,
        "deletedAt": i.deleted_at,
    });
    row_snapshot("public.shared_items", &json_object(&value))
}

fn copy_value(c: &CopyRow) -> JsonObject {
    let value = json!({
        "id": c.id,
        "subAccountId": c.sub_account_id,
        "itemId": c.item_id,
        "objectId": c.object_id,
        "version": c.version,
        "state": c.state,
        "bindings": c.bindings,
        "parts": c.parts,
        "enabled": c.enabled,
        "placed": c.placed,
        "note": c.note,
    });
    row_snapshot("public.shared_item_copies", &json_object(&value))
}

fn push_value(p: &PushRow) -> JsonObject {
    let value = json!({
        "id": p.id,
        "itemId": p.item_id,
        "version": p.version,
        "stageSize": p.stage_size,
        "status": p.status,
        "results": p.results,
        "entryId": p.entry_id,
        "startedAt": p.started_at,
    });
    row_snapshot("public.shared_item_pushes", &json_object(&value))
}

pub fn log_item(ctx: &Ctx, before: Option<&ItemRow>, after: &ItemRow) {
    let mut line = ChangeLine::new(ITEM_KIND, after.id.as_str(), before.map(item_value), Some(item_value(after)), before.map(|b| b.row_version), after.row_version);
    line.sub_account = LinePlace::Account;
    ctx.activity.change(line);
}

pub fn log_copy(ctx: &Ctx, before: Option<&CopyRow>, after: &CopyRow) {
    let mut line = ChangeLine::new(COPY_KIND, after.id.as_str(), before.map(copy_value), Some(copy_value(after)), before.map(|b| b.row_version), after.row_version);
    line.sub_account = LinePlace::SubAccount(after.sub_account_id.clone());
    ctx.activity.change(line);
}

pub fn log_push(ctx: &Ctx, before: Option<&PushRow>, after: &PushRow) {
    let mut line = ChangeLine::new(PUSH_KIND, after.id.as_str(), before.map(push_value), Some(push_value(after)), before.map(|b| b.row_version), after.row_version);
    line.sub_account = LinePlace::Account;
    ctx.activity.change(line);
}

async fn refuse_leaving_copies_ahead(db: &Db, item_id: &str, version: i64) -> Result<(), Error> {
    let in_reach = reach(db, true).await?;
    let pushes = rows(
        db,
        &format!("SELECT {PUSH_COLUMNS} FROM shared_item_pushes WHERE account_id = tenancy.account_id() AND item_id = $1 AND version > $2 AND status <> 'rolled-back'"),
        params![item_id, version],
    )
    .await?;
    let mut outside = HashSet::new();
    for p in &pushes {
        for r in with_job(db, to_push(p)).await?.results {
            if r.status == "updated" && !in_reach.contains(&r.sub_account_id) {
                outside.insert(r.sub_account_id);
            }
        }
    }
    if outside.is_empty() {
        return Ok(());
    }
    let places = if outside.len() == 1 { "a Sub-account".to_owned() } else { format!("{} Sub-accounts", outside.len()) };
    Err(ToolError::new(
        ErrorCode::Forbidden,
        format!(
            "This change also updated copies in {places} you cannot reach. Roll back its push for the copies you reach, or ask someone who reaches them all to undo it."
        ),
    )
    .with_next("Roll back the push for the copies you reach with shared-items.pushes.rollback, or ask someone who reaches every copy to undo this change.")
    .into())
}

fn int_of(state: &Value, key: &str) -> i64 {
    state.get(key).and_then(Value::as_f64).map_or(0, |n| n as i64)
}

fn item_of_state(state: &Value) -> ItemRow {
    ItemRow {
        id: text_of(state, "id").unwrap_or_default(),
        kind: text_of(state, "kind").unwrap_or_default(),
        name: text_of(state, "name").unwrap_or_default(),
        setting_key: text_of(state, "settingKey"),
        version: int_of(state, "version"),
        locked: state.get("locked") == Some(&Value::Bool(true)),
        linked: strings(state.get("linked").unwrap_or(&Value::Null)),
        saved: state.get("saved").cloned().unwrap_or(Value::Null),
        row_version: 0,
        deleted_at: text_of(state, "deletedAt"),
    }
}

fn copy_of_state(state: &Value) -> CopyRow {
    CopyRow {
        id: text_of(state, "id").unwrap_or_default(),
        sub_account_id: text_of(state, "subAccountId").unwrap_or_default(),
        item_id: text_of(state, "itemId").unwrap_or_default(),
        object_id: text_of(state, "objectId").unwrap_or_default(),
        version: int_of(state, "version"),
        state: text_of(state, "state").unwrap_or_default(),
        bindings: bindings_of(state.get("bindings").unwrap_or(&Value::Null)),
        parts: json_object(state.get("parts").unwrap_or(&Value::Null)),
        enabled: state.get("enabled") == Some(&Value::Bool(true)),
        placed: json_object(state.get("placed").unwrap_or(&Value::Null)),
        note: text_of(state, "note"),
        row_version: 0,
    }
}

fn push_of_state(state: &Value) -> PushRow {
    PushRow {
        id: text_of(state, "id").unwrap_or_default(),
        item_id: text_of(state, "itemId").unwrap_or_default(),
        version: int_of(state, "version"),
        stage_size: int_of(state, "stageSize"),
        status: text_of(state, "status").unwrap_or_default(),
        results: results_of(state.get("results").unwrap_or(&Value::Null)),
        entry_id: text_of(state, "entryId"),
        row_version: 0,
        started_at: text_of(state, "startedAt").unwrap_or_default(),
    }
}

fn account_undo() -> Option<(String, RoleAction)> {
    Some((MODULE.to_owned(), RoleAction::Edit))
}

pub struct ItemUndo;

#[async_trait]
impl RecordUndoTarget for ItemUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        account_undo()
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(any_item(db, id).await?.map(|i| i.row_version))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = any_item(db, id).await?;
        if state.is_null() {
            let Some(now) = now else { return Err(Error::other(format!("no Shared item {id}"))) };
            let deleted_at = iso_ms(database_now(db).await?);
            let saved = save_item(db, &ItemRow { deleted_at: Some(deleted_at), ..now }).await?;
            return Ok(Restored { version: saved.row_version, ..Restored::default() });
        }
        let s = item_of_state(state);
        if let Some(now) = &now {
            if s.version < now.version {
                refuse_leaving_copies_ahead(db, id, s.version).await?;
            }
        }
        Ok(Restored { version: save_item(db, &s).await?.row_version, ..Restored::default() })
    }
}

pub struct CopyUndo;

#[async_trait]
impl RecordUndoTarget for CopyUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        account_undo()
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT row_version FROM shared_item_copies WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE", params![id]).await?;
        Ok(row.and_then(|r| r.i64("row_version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let row = one(db, &format!("SELECT {} FROM shared_item_copies WHERE account_id = tenancy.account_id() AND id = $1", copy_columns()), params![id]).await?;
            let Some(row) = row else { return Err(Error::other(format!("no copy {id}"))) };
            let saved = save_copy(db, &CopyRow { state: "unlinked".to_owned(), ..to_copy(&row) }).await?;
            return Ok(Restored { version: saved.row_version, ..Restored::default() });
        }
        Ok(Restored { version: save_copy(db, &copy_of_state(state)).await?.row_version, ..Restored::default() })
    }
}

pub struct PushUndo;

#[async_trait]
impl RecordUndoTarget for PushUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        account_undo()
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(load_push(db, id, true).await?.map(|p| p.row_version))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let Some(now) = load_push(db, id, true).await? else { return Err(Error::other(format!("no push {id}"))) };
            let saved = save_push(db, &PushRow { status: "rolled-back".to_owned(), ..now }).await?;
            return Ok(Restored { version: saved.row_version, ..Restored::default() });
        }
        let back = push_of_state(state);
        if (back.status == "running" || back.status == "paused") && read_job(db, id).await?.is_some() {
            db.query("SELECT was, became FROM engine.job_control($1, $2)", params![id, if back.status == "paused" { "pause" } else { "resume" }]).await?;
        }
        Ok(Restored { version: save_push(db, &back).await?.row_version, ..Restored::default() })
    }
}
