// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::Error;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, call_reach_of, one, row_snapshot, rows, without_secrets};
use madops_base::tool::RoleAction;
use madops_base::seams::copying::setup_kind;
use madops_base::seams::engine::read_job;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const SNAPSHOT_KIND: &str = "snapshot";
pub const VERSION_KIND: &str = "snapshot-version";
pub const JOB_KIND: &str = "snapshot-job";
pub const APPLIED_KIND: &str = "snapshot-applied";
pub const PLAN_SIGNUP_TOOLS: [&str; 2] = ["client-plans.signups.approve", "client-plans.signups.load"];
pub const LINK_KIND: &str = "snapshot-share-link";
pub const PURCHASE_KIND: &str = "snapshot-purchase";

fn int(row: &Row, column: &str) -> i64 {
    row.i64(column).unwrap_or(0)
}

fn opt_int(row: &Row, column: &str) -> Option<i64> {
    row.i64(column)
}

fn obj(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    }
}

fn jsonb(value: &Value) -> Param {
    Param::json(value)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snap {
    pub id: String,
    pub name: String,
    pub latest_version: i64,
    pub source_kind: String,
    #[serde(default)]
    pub source_name: Option<String>,
    pub protected: bool,
    #[serde(default)]
    pub deleted_at: Option<String>,
    #[serde(default, skip_serializing)]
    pub row_version: i64,
}

const SNAP_COLUMNS: &str = "id, name, latest_version, source_kind, source_name, protected, deleted_at, row_version";

fn to_snap(r: &Row) -> Snap {
    Snap {
        id: r.string("id"),
        name: r.string("name"),
        latest_version: int(r, "latest_version"),
        source_kind: r.string("source_kind"),
        source_name: r.str("source_name"),
        protected: r.bool("protected").unwrap_or(false),
        deleted_at: r.str("deleted_at"),
        row_version: int(r, "row_version"),
    }
}

#[derive(Clone, Copy, Default)]
pub struct SnapLoad {
    pub lock: bool,
    pub trash: bool,
}

pub async fn load_snap(db: &Db, id: &str, options: SnapLoad) -> Result<Option<Snap>, Error> {
    let sql = format!("SELECT {SNAP_COLUMNS} FROM snapshots WHERE account_id = tenancy.account_id() AND id = $1 {}", if options.lock { "FOR UPDATE" } else { "" });
    let Some(row) = one(db, &sql, &[Param::from(id)]).await? else { return Ok(None) };
    let snap = to_snap(&row);
    Ok(if snap.deleted_at.is_some() && !options.trash { None } else { Some(snap) })
}

pub async fn list_snaps(db: &Db) -> Result<Vec<Snap>, Error> {
    let found = rows(db, &format!("SELECT {SNAP_COLUMNS} FROM snapshots WHERE account_id = tenancy.account_id() AND deleted_at IS NULL ORDER BY created_at, id"), &[]).await?;
    Ok(found.iter().map(to_snap).collect())
}

pub async fn save_snap(db: &Db, s: &Snap) -> Result<Snap, Error> {
    let row = one(
        db,
        &format!(
            "INSERT INTO snapshots (account_id, id, name, latest_version, source_kind, source_name, protected, deleted_at)
     VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6, $7)
     ON CONFLICT (account_id, id) DO UPDATE SET name = EXCLUDED.name, latest_version = EXCLUDED.latest_version, source_kind = EXCLUDED.source_kind,
       source_name = EXCLUDED.source_name, protected = EXCLUDED.protected, deleted_at = EXCLUDED.deleted_at, row_version = snapshots.row_version + 1
     RETURNING {SNAP_COLUMNS}"
        ),
        &[
            Param::from(s.id.as_str()),
            Param::from(s.name.as_str()),
            Param::from(s.latest_version),
            Param::from(s.source_kind.as_str()),
            Param::from(s.source_name.as_deref()),
            Param::from(s.protected),
            Param::from(s.deleted_at.as_deref()),
        ],
    )
    .await?;
    row.as_ref().map(to_snap).ok_or_else(|| Error::other("a Snapshot write returned nothing"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub id: String,
    pub snapshot_id: String,
    pub version: i64,
    pub from_sub_account_id: Option<String>,
    pub choice: Value,
    pub items: Value,
    pub bindings: Value,
    pub counts: Value,
    pub content: Value,
    pub deleted_at: Option<String>,
    pub created_at: String,
    pub row_version: i64,
}

impl Version {
    pub fn content_list(&self) -> &[Value] {
        self.content.as_array().map_or(&[], Vec::as_slice)
    }

    fn logged(&self) -> Value {
        json!({
            "id": self.id,
            "snapshotId": self.snapshot_id,
            "version": self.version,
            "fromSubAccountId": self.from_sub_account_id,
            "choice": self.choice,
            "items": self.items,
            "bindings": self.bindings,
            "counts": self.counts,
            "content": self.content,
            "deletedAt": self.deleted_at,
            "createdAt": self.created_at,
        })
    }

    fn from_state(state: &Value) -> Self {
        let text = |key: &str| state.get(key).and_then(Value::as_str).map(str::to_owned);
        let raw = |key: &str| state.get(key).cloned().unwrap_or(Value::Null);
        Self {
            id: text("id").unwrap_or_default(),
            snapshot_id: text("snapshotId").unwrap_or_default(),
            version: state.get("version").and_then(Value::as_i64).unwrap_or(0),
            from_sub_account_id: text("fromSubAccountId"),
            choice: raw("choice"),
            items: raw("items"),
            bindings: raw("bindings"),
            counts: raw("counts"),
            content: raw("content"),
            deleted_at: text("deletedAt"),
            created_at: text("createdAt").unwrap_or_default(),
            row_version: 0,
        }
    }
}

const VERSION_COLUMNS: &str = "id, snapshot_id, version, from_sub_account_id, choice, items, bindings, counts, content, deleted_at, created_at, row_version";

fn carried(mut content: Value) -> Value {
    for item in content.as_array_mut().into_iter().flatten() {
        let kind = item["kind"].as_str().and_then(setup_kind);
        if let (Some(kind), Some(definition)) = (kind, item.get_mut("definition").and_then(Value::as_object_mut)) {
            crate::addresses::carried(kind.as_ref(), definition);
        }
    }
    content
}

fn to_version(r: &Row) -> Version {
    Version {
        id: r.string("id"),
        snapshot_id: r.string("snapshot_id"),
        version: int(r, "version"),
        from_sub_account_id: r.str("from_sub_account_id"),
        choice: r.value("choice"),
        items: r.value("items"),
        bindings: r.value("bindings"),
        counts: r.value("counts"),
        content: carried(r.value("content")),
        deleted_at: r.str("deleted_at"),
        created_at: r.string("created_at"),
        row_version: int(r, "row_version"),
    }
}

pub async fn load_versions(db: &Db, snapshot_id: &str, trash: bool) -> Result<Vec<Version>, Error> {
    let sql = format!(
        "SELECT {VERSION_COLUMNS} FROM snapshot_versions WHERE account_id = tenancy.account_id() AND snapshot_id = $1 {} ORDER BY version",
        if trash { "" } else { "AND deleted_at IS NULL" }
    );
    Ok(rows(db, &sql, &[Param::from(snapshot_id)]).await?.iter().map(to_version).collect())
}

pub async fn load_version(db: &Db, snapshot_id: &str, version: i64, lock: bool) -> Result<Option<Version>, Error> {
    let sql = format!(
        "SELECT {VERSION_COLUMNS} FROM snapshot_versions WHERE account_id = tenancy.account_id() AND snapshot_id = $1 AND version = $2 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, &[Param::from(snapshot_id), Param::from(version)]).await?.as_ref().map(to_version))
}

async fn version_by_id(db: &Db, id: &str) -> Result<Option<Version>, Error> {
    let sql = format!("SELECT {VERSION_COLUMNS} FROM snapshot_versions WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE");
    Ok(one(db, &sql, &[Param::from(id)]).await?.as_ref().map(to_version))
}

pub async fn save_version(db: &Db, v: &Version) -> Result<Version, Error> {
    let row = one(
        db,
        &format!(
            "INSERT INTO snapshot_versions (account_id, snapshot_id, version, id, from_sub_account_id, choice, items, bindings, counts, content, deleted_at)
     VALUES (tenancy.account_id(), $1, $2, $3, $4, $5::jsonb, $6::jsonb, $7::jsonb, $8::jsonb, $9::jsonb, $10)
     ON CONFLICT (account_id, snapshot_id, version) DO UPDATE SET id = EXCLUDED.id, from_sub_account_id = EXCLUDED.from_sub_account_id,
       choice = EXCLUDED.choice, items = EXCLUDED.items, bindings = EXCLUDED.bindings, counts = EXCLUDED.counts, content = EXCLUDED.content,
       deleted_at = EXCLUDED.deleted_at, row_version = snapshot_versions.row_version + 1
     RETURNING {VERSION_COLUMNS}"
        ),
        &[
            Param::from(v.snapshot_id.as_str()),
            Param::from(v.version),
            Param::from(v.id.as_str()),
            Param::from(v.from_sub_account_id.as_deref()),
            jsonb(&v.choice),
            jsonb(&v.items),
            jsonb(&v.bindings),
            jsonb(&v.counts),
            jsonb(&v.content),
            Param::from(v.deleted_at.as_deref()),
        ],
    )
    .await?;
    row.as_ref().map(to_version).ok_or_else(|| Error::other("a Snapshot version write returned nothing"))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub snapshot_id: Option<String>,
    #[serde(default)]
    pub starter_id: Option<String>,
    #[serde(default)]
    pub version: Option<i64>,
    pub status: String,
    pub attempt: i64,
    #[serde(default)]
    pub retry_of: Option<String>,
    #[serde(default)]
    pub entry_id: Option<String>,
    #[serde(default)]
    pub undone_at: Option<String>,
    pub at: String,
    #[serde(default, skip_serializing)]
    pub row_version: i64,
}

const JOB_COLUMNS: [&str; 12] = ["id", "kind", "snapshot_id", "starter_id", "version", "status", "attempt", "retry_of", "entry_id", "undone_at", "at", "row_version"];

fn job_columns(prefix: &str) -> String {
    JOB_COLUMNS.iter().map(|c| format!("{prefix}{c}")).collect::<Vec<_>>().join(", ")
}

fn to_job(r: &Row) -> Job {
    Job {
        id: r.string("id"),
        kind: r.string("kind"),
        snapshot_id: r.str("snapshot_id"),
        starter_id: r.str("starter_id"),
        version: opt_int(r, "version"),
        status: r.string("status"),
        attempt: int(r, "attempt"),
        retry_of: r.str("retry_of"),
        entry_id: r.str("entry_id"),
        undone_at: r.str("undone_at"),
        at: r.string("at"),
        row_version: int(r, "row_version"),
    }
}

pub async fn load_job(db: &Db, id: &str, lock: bool) -> Result<Option<Job>, Error> {
    let sql = format!("SELECT {} FROM snapshot_jobs WHERE account_id = tenancy.account_id() AND id = $1 {}", job_columns(""), if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, &[Param::from(id)]).await?.as_ref().map(to_job))
}

#[derive(Default)]
pub struct JobFilter {
    pub job_id: Option<String>,
    pub snapshot_id: Option<String>,
    pub sub_account_id: Option<String>,
}

pub async fn find_jobs(db: &Db, filter: &JobFilter) -> Result<Vec<Job>, Error> {
    let mut clauses: Vec<String> = vec!["j.account_id = tenancy.account_id()".into()];
    let mut values: Vec<Param> = Vec::new();
    if let Some(id) = filter.job_id.as_deref().filter(|s| !s.is_empty()) {
        values.push(Param::from(id));
        clauses.push(format!("j.id = ${}", values.len()));
    }
    if let Some(id) = filter.snapshot_id.as_deref().filter(|s| !s.is_empty()) {
        values.push(Param::from(id));
        clauses.push(format!("j.snapshot_id = ${}", values.len()));
    }
    if let Some(id) = filter.sub_account_id.as_deref().filter(|s| !s.is_empty()) {
        values.push(Param::from(id));
        clauses.push(format!("EXISTS (SELECT 1 FROM snapshot_job_results r WHERE r.sub_account_id = ${} AND r.account_id = j.account_id AND r.job_id = j.id)", values.len()));
    }
    let sql = format!("SELECT {} FROM snapshot_jobs j WHERE {} ORDER BY j.at DESC, j.id DESC LIMIT 200", job_columns("j."), clauses.join(" AND "));
    Ok(rows(db, &sql, &values).await?.iter().map(to_job).collect())
}

pub async fn save_job(db: &Db, j: &Job) -> Result<Job, Error> {
    let row = one(
        db,
        &format!(
            "INSERT INTO snapshot_jobs (account_id, id, kind, snapshot_id, starter_id, version, status, attempt, retry_of, entry_id, undone_at, at)
     VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
     ON CONFLICT (account_id, id) DO UPDATE SET status = EXCLUDED.status, entry_id = EXCLUDED.entry_id, undone_at = EXCLUDED.undone_at,
       row_version = snapshot_jobs.row_version + 1
     RETURNING {}",
            job_columns("")
        ),
        &[
            Param::from(j.id.as_str()),
            Param::from(j.kind.as_str()),
            Param::from(j.snapshot_id.as_deref()),
            Param::from(j.starter_id.as_deref()),
            Param::from(j.version),
            Param::from(j.status.as_str()),
            Param::from(j.attempt),
            Param::from(j.retry_of.as_deref()),
            Param::from(j.entry_id.as_deref()),
            Param::from(j.undone_at.as_deref()),
            Param::from(j.at.as_str()),
        ],
    )
    .await?;
    row.as_ref().map(to_job).ok_or_else(|| Error::other("a job write returned nothing"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct JobResult {
    pub sub_account_id: String,
    pub status: String,
    pub copied: Value,
    pub kept: Value,
    pub error: Option<String>,
    pub warnings: Option<Value>,
}

impl JobResult {
    pub fn pending(sub_account_id: &str) -> Self {
        Self { sub_account_id: sub_account_id.to_owned(), status: "pending".into(), copied: json!([]), kept: json!([]), error: None, warnings: None }
    }

    pub fn out(&self) -> Value {
        let mut out = Map::new();
        out.insert("subAccountId".into(), json!(self.sub_account_id));
        out.insert("status".into(), json!(self.status));
        out.insert("copied".into(), self.copied.clone());
        out.insert("kept".into(), self.kept.clone());
        out.insert("error".into(), json!(self.error));
        if let Some(warnings) = &self.warnings {
            out.insert("warnings".into(), warnings.clone());
        }
        Value::Object(out)
    }
}

pub async fn load_results(db: &Db, job_id: &str) -> Result<Vec<JobResult>, Error> {
    let found = rows(
        db,
        "SELECT sub_account_id, status, copied, kept, error, warnings FROM snapshot_job_results WHERE account_id = tenancy.account_id() AND job_id = $1 ORDER BY sub_account_id",
        &[Param::from(job_id)],
    )
    .await?;
    Ok(found
        .iter()
        .map(|r| JobResult {
            sub_account_id: r.string("sub_account_id"),
            status: r.string("status"),
            copied: r.value("copied"),
            kept: r.value("kept"),
            error: r.str("error"),
            warnings: Some(r.value("warnings")),
        })
        .collect())
}

pub async fn save_result(db: &Db, job_id: &str, r: &JobResult) -> Result<(), Error> {
    db.query(
        "INSERT INTO snapshot_job_results (sub_account_id, account_id, job_id, status, copied, kept, error, warnings) VALUES ($1, tenancy.account_id(), $2, $3, $4::jsonb, $5::jsonb, $6, $7::jsonb)
     ON CONFLICT (sub_account_id, account_id, job_id) DO UPDATE SET status = EXCLUDED.status, copied = EXCLUDED.copied, kept = EXCLUDED.kept, error = EXCLUDED.error, warnings = EXCLUDED.warnings",
        &[
            Param::from(r.sub_account_id.as_str()),
            Param::from(job_id),
            Param::from(r.status.as_str()),
            jsonb(&r.copied),
            jsonb(&r.kept),
            Param::from(r.error.as_deref()),
            jsonb(r.warnings.as_ref().unwrap_or(&json!([]))),
        ],
    )
    .await?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacedItem {
    pub kind: String,
    pub new_id: String,
    pub name: String,
    pub fingerprint: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_print: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub id: String,
    pub sub_account_id: String,
    pub source_key: String,
    pub snapshot_id: Option<String>,
    pub version: i64,
    pub items: JsonObject,
    pub ids: JsonObject,
    pub removed: bool,
    pub row_version: i64,
}

impl Applied {
    pub fn placed(&self, source_id: &str) -> Option<PlacedItem> {
        self.items.get(source_id).and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    pub fn placed_items(&self) -> Vec<PlacedItem> {
        self.items.values().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect()
    }

    fn logged(&self) -> Value {
        json!({
            "id": self.id,
            "subAccountId": self.sub_account_id,
            "sourceKey": self.source_key,
            "snapshotId": self.snapshot_id,
            "version": self.version,
            "items": self.items,
            "ids": self.ids,
            "removed": self.removed,
        })
    }

    fn from_state(state: &Value) -> Self {
        let text = |key: &str| state.get(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            id: text("id").unwrap_or_default(),
            sub_account_id: text("subAccountId").unwrap_or_default(),
            source_key: text("sourceKey").unwrap_or_default(),
            snapshot_id: text("snapshotId"),
            version: state.get("version").and_then(Value::as_i64).unwrap_or(0),
            items: obj(state.get("items").cloned().unwrap_or(Value::Null)),
            ids: obj(state.get("ids").cloned().unwrap_or(Value::Null)),
            removed: state.get("removed").and_then(Value::as_bool).unwrap_or(false),
            row_version: 0,
        }
    }
}

const APPLIED_COLUMNS: &str = "id, sub_account_id, source_key, snapshot_id, version, items, ids, removed, row_version";

fn to_applied(r: &Row) -> Applied {
    Applied {
        id: r.string("id"),
        sub_account_id: r.string("sub_account_id"),
        source_key: r.string("source_key"),
        snapshot_id: r.str("snapshot_id"),
        version: int(r, "version"),
        items: obj(r.value("items")),
        ids: obj(r.value("ids")),
        removed: r.bool("removed").unwrap_or(false),
        row_version: int(r, "row_version"),
    }
}

pub async fn load_applied(db: &Db, sub_account_id: &str, source_key: &str, lock: bool) -> Result<Option<Applied>, Error> {
    let sql = format!(
        "SELECT {APPLIED_COLUMNS} FROM snapshot_applied WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND source_key = $2 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, &[Param::from(sub_account_id), Param::from(source_key)]).await?.as_ref().map(to_applied))
}

pub async fn only_signup_wrote(db: &Db, a: &Applied) -> Result<bool, Error> {
    let found = one(
        db,
        "SELECT coalesce(bool_and(e.action IS NOT NULL AND e.action = ANY ($3::text[])), false) AS own FROM activity_log_lines l
       LEFT JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
      WHERE l.account_id = tenancy.account_id() AND l.sub_account_id = $1 AND l.record_kind = $4 AND l.record_id = $2::uuid",
        &[Param::from(a.sub_account_id.as_str()), Param::from(a.id.as_str()), Param::array(&PLAN_SIGNUP_TOOLS), Param::from(APPLIED_KIND)],
    )
    .await?;
    Ok(found.and_then(|r| r.bool("own")).unwrap_or(false))
}

fn new_ids(items: &Value) -> Vec<String> {
    items.as_object().map_or_else(Vec::new, |m| m.values().map(|p| p.get("newId").and_then(Value::as_str).unwrap_or_default().to_owned()).collect())
}

pub async fn protected_placed(db: &Db, sub_account_id: &str) -> Result<HashSet<String>, Error> {
    protected_in(db, sub_account_id, Param::Null).await
}

async fn protected_in(db: &Db, sub_account_id: &str, account_id: Param) -> Result<HashSet<String>, Error> {
    let found = rows(
        db,
        "SELECT a.items FROM snapshot_applied a JOIN snapshots s ON s.account_id = a.account_id AND s.id = a.snapshot_id
     WHERE a.sub_account_id = $1 AND a.account_id = coalesce($2::uuid, tenancy.account_id()) AND NOT a.removed AND s.protected",
        &[Param::from(sub_account_id), account_id],
    )
    .await?;
    Ok(found.iter().flat_map(|r| new_ids(&r.value("items"))).collect())
}

pub struct PlacedProtected(pub madops_base::Platform);

#[async_trait]
impl madops_base::seams::copying::ProtectedSetup for PlacedProtected {
    async fn placed(&self, account_id: &str, sub_account_id: &str) -> Result<HashSet<String>, Error> {
        self.0.database.system(|db| async move { protected_in(&db, sub_account_id, Param::from(account_id)).await }).await
    }
}

pub async fn protected_placements(db: &Db) -> Result<Vec<(String, PlacedItem)>, Error> {
    let found = rows(
        db,
        "SELECT a.sub_account_id, a.items FROM snapshot_applied a JOIN snapshots s ON s.account_id = a.account_id AND s.id = a.snapshot_id
     WHERE a.account_id = tenancy.account_id() AND s.protected",
        &[],
    )
    .await?;
    let mut out = Vec::new();
    for r in &found {
        let sub = r.string("sub_account_id");
        if let Value::Object(items) = r.value("items") {
            for item in items.values() {
                if let Ok(placed) = serde_json::from_value::<PlacedItem>(item.clone()) {
                    out.push((sub.clone(), placed));
                }
            }
        }
    }
    Ok(out)
}

pub async fn left_by_choice(db: &Db, snapshot_id: &str) -> Result<HashSet<String>, Error> {
    let found = rows(
        db,
        "SELECT sub_account_id FROM (SELECT DISTINCT ON (r.sub_account_id) r.sub_account_id, e.data ? 'skip' AS chosen
       FROM snapshot_job_results r JOIN snapshot_jobs j ON j.account_id = r.account_id AND j.id = r.job_id
       JOIN engine.jobs e ON e.account_id = j.account_id AND e.id = j.id
      WHERE r.account_id = tenancy.account_id() AND j.snapshot_id = $1 AND j.undone_at IS NULL ORDER BY r.sub_account_id, j.at DESC, j.id DESC) last WHERE chosen",
        &[Param::from(snapshot_id)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("sub_account_id")).collect())
}

pub async fn applied_of(db: &Db, source_key: &str) -> Result<Vec<Applied>, Error> {
    let sql = format!(
        "SELECT {APPLIED_COLUMNS} FROM snapshot_applied WHERE account_id = tenancy.account_id() AND source_key = $1 AND NOT removed
         AND tenancy.sub_account_live(account_id, sub_account_id) ORDER BY sub_account_id"
    );
    Ok(rows(db, &sql, &[Param::from(source_key)]).await?.iter().map(to_applied).collect())
}

pub async fn save_applied(db: &Db, a: &Applied) -> Result<Applied, Error> {
    let row = one(
        db,
        &format!(
            "INSERT INTO snapshot_applied (sub_account_id, account_id, id, source_key, snapshot_id, version, items, ids, removed)
     VALUES ($1, tenancy.account_id(), $2, $3, $4, $5, $6::jsonb, $7::jsonb, $8)
     ON CONFLICT (sub_account_id, account_id, source_key) DO UPDATE SET id = EXCLUDED.id, version = EXCLUDED.version, items = EXCLUDED.items,
       ids = EXCLUDED.ids, removed = EXCLUDED.removed, row_version = snapshot_applied.row_version + 1
     RETURNING {APPLIED_COLUMNS}"
        ),
        &[
            Param::from(a.sub_account_id.as_str()),
            Param::from(a.id.as_str()),
            Param::from(a.source_key.as_str()),
            Param::from(a.snapshot_id.as_deref()),
            Param::from(a.version),
            jsonb(&Value::Object(a.items.clone())),
            jsonb(&Value::Object(a.ids.clone())),
            Param::from(a.removed),
        ],
    )
    .await?;
    row.as_ref().map(to_applied).ok_or_else(|| Error::other("an applied write returned nothing"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub id: String,
    pub snapshot_id: String,
    pub version: Option<i64>,
    pub token: String,
    pub expires_at: Option<String>,
    pub protected: bool,
    pub price: Value,
    pub status: String,
    pub row_version: i64,
}

impl Link {
    fn logged(&self) -> Value {
        json!({
            "id": self.id,
            "snapshotId": self.snapshot_id,
            "version": self.version,
            "token": self.token,
            "expiresAt": self.expires_at,
            "protected": self.protected,
            "price": self.price,
            "status": self.status,
        })
    }

    fn from_state(state: &Value) -> Self {
        let text = |key: &str| state.get(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            id: text("id").unwrap_or_default(),
            snapshot_id: text("snapshotId").unwrap_or_default(),
            version: state.get("version").and_then(Value::as_i64),
            token: text("token").unwrap_or_default(),
            expires_at: text("expiresAt"),
            protected: state.get("protected").and_then(Value::as_bool).unwrap_or(false),
            price: state.get("price").cloned().unwrap_or(Value::Null),
            status: text("status").unwrap_or_default(),
            row_version: 0,
        }
    }
}

const LINK_COLUMNS: &str = "id, snapshot_id, version, token, expires_at, protected, price, status, row_version";

fn to_link(r: &Row) -> Link {
    Link {
        id: r.string("id"),
        snapshot_id: r.string("snapshot_id"),
        version: opt_int(r, "version"),
        token: r.string("token"),
        expires_at: r.str("expires_at"),
        protected: r.bool("protected").unwrap_or(false),
        price: r.value("price"),
        status: r.string("status"),
        row_version: int(r, "row_version"),
    }
}

pub async fn load_link(db: &Db, id: &str, lock: bool) -> Result<Option<Link>, Error> {
    let sql = format!("SELECT {LINK_COLUMNS} FROM snapshot_share_links WHERE account_id = tenancy.account_id() AND id = $1 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, &[Param::from(id)]).await?.as_ref().map(to_link))
}

pub async fn links_of(db: &Db, snapshot_id: &str) -> Result<Vec<(Link, String)>, Error> {
    let found = rows(
        db,
        &format!("SELECT {LINK_COLUMNS}, created_at FROM snapshot_share_links WHERE account_id = tenancy.account_id() AND snapshot_id = $1 AND status <> 'revoked' ORDER BY created_at DESC, id DESC"),
        &[Param::from(snapshot_id)],
    )
    .await?;
    Ok(found.iter().map(|r| (to_link(r), r.str("created_at").unwrap_or_default())).collect())
}

pub async fn save_link(db: &Db, l: &Link) -> Result<Link, Error> {
    let row = one(
        db,
        &format!(
            "INSERT INTO snapshot_share_links (account_id, id, snapshot_id, version, token, expires_at, protected, price, status)
     VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6, $7::jsonb, $8)
     ON CONFLICT (account_id, id) DO UPDATE SET status = EXCLUDED.status, expires_at = EXCLUDED.expires_at, protected = EXCLUDED.protected,
       price = EXCLUDED.price, row_version = snapshot_share_links.row_version + 1
     RETURNING {LINK_COLUMNS}"
        ),
        &[
            Param::from(l.id.as_str()),
            Param::from(l.snapshot_id.as_str()),
            Param::from(l.version),
            Param::from(l.token.as_str()),
            Param::from(l.expires_at.as_deref()),
            Param::from(l.protected),
            if l.price.is_null() { Param::Null } else { jsonb(&l.price) },
            Param::from(l.status.as_str()),
        ],
    )
    .await?;
    row.as_ref().map(to_link).ok_or_else(|| Error::other("a share link write returned nothing"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shared {
    pub link_id: String,
    pub account_id: String,
    pub account_name: String,
    pub snapshot_name: String,
    pub version: Option<i64>,
    pub expires_at: Option<String>,
    pub protected: bool,
    pub price: Value,
    pub status: String,
    pub gone: bool,
    pub items: Value,
    pub bindings: Value,
    pub counts: Value,
    pub content: Value,
    pub failed_payments: Vec<String>,
}

pub async fn shared_by_token(db: &Db, token: &str) -> Result<Option<Shared>, Error> {
    let row = one(db, "SELECT public.snapshot_shared_by_token($1) AS shared", &[Param::from(token)]).await?;
    let Some(shared) = row.map(|r| r.value("shared")).filter(|v| v.is_object()) else { return Ok(None) };
    let text = |key: &str| shared.get(key).and_then(Value::as_str).map(str::to_owned);
    let raw = |key: &str| shared.get(key).cloned().unwrap_or(Value::Null);
    Ok(Some(Shared {
        link_id: text("linkId").unwrap_or_default(),
        account_id: text("accountId").unwrap_or_default(),
        account_name: text("accountName").unwrap_or_default(),
        snapshot_name: text("snapshotName").unwrap_or_default(),
        version: shared.get("version").and_then(Value::as_i64),
        expires_at: text("expiresAt"),
        protected: shared.get("protected").and_then(Value::as_bool).unwrap_or(false),
        price: raw("price"),
        status: text("status").unwrap_or_default(),
        gone: shared.get("gone").and_then(Value::as_bool).unwrap_or(false),
        items: raw("items"),
        bindings: raw("bindings"),
        counts: raw("counts"),
        content: carried(raw("content")),
        failed_payments: shared.get("failedPayments").and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()),
    }))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Purchase {
    pub id: String,
    pub link_token: String,
    pub seller_account_id: String,
    pub status: String,
    pub payment_id: Option<String>,
    pub snapshot_id: Option<String>,
    pub bought_by: Option<String>,
    pub row_version: i64,
}

impl Purchase {
    fn logged(&self) -> Value {
        json!({
            "id": self.id,
            "linkToken": self.link_token,
            "sellerAccountId": self.seller_account_id,
            "status": self.status,
            "paymentId": self.payment_id,
            "snapshotId": self.snapshot_id,
            "boughtBy": self.bought_by,
        })
    }
}

pub async fn save_purchase(db: &Db, p: &Purchase) -> Result<Purchase, Error> {
    let row = one(
        db,
        "INSERT INTO snapshot_purchases (account_id, id, link_token, seller_account_id, status, payment_id, snapshot_id)
     VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6)
     ON CONFLICT (account_id, id) DO UPDATE SET status = EXCLUDED.status, payment_id = EXCLUDED.payment_id, snapshot_id = EXCLUDED.snapshot_id,
       row_version = snapshot_purchases.row_version + 1
     RETURNING row_version, bought_by",
        &[
            Param::from(p.id.as_str()),
            Param::from(p.link_token.as_str()),
            Param::from(p.seller_account_id.as_str()),
            Param::from(p.status.as_str()),
            Param::from(p.payment_id.as_deref()),
            Param::from(p.snapshot_id.as_deref()),
        ],
    )
    .await?;
    Ok(Purchase {
        bought_by: row.as_ref().and_then(|r| r.str("bought_by")),
        row_version: row.as_ref().and_then(|r| r.i64("row_version")).unwrap_or(1),
        ..p.clone()
    })
}

pub fn payment_failed(status: &str, payment_id: Option<&str>, shared: &Shared) -> bool {
    status == "pending" && payment_id.is_some_and(|id| shared.failed_payments.iter().any(|f| f == id))
}

pub fn unanswered<'a>(account_id: &str, status: &str, payment_id: Option<&'a str>) -> Option<&'a str> {
    payment_id.filter(|_| status == "pending")?.strip_prefix("account-sale:")?.strip_prefix(account_id)?.strip_prefix(':')
}

pub async fn purchase_status(db: &Db, token: &str, shared: &Shared) -> Result<Option<String>, Error> {
    let row = one(
        db,
        "SELECT account_id, status, payment_id, created_at < now() - interval '1 hour' AS old FROM snapshot_purchases WHERE account_id = tenancy.account_id() AND link_token = $1 AND status <> 'declined' ORDER BY created_at DESC, id DESC LIMIT 1",
        &[Param::from(token)],
    )
    .await?;
    let Some(row) = row else { return Ok(None) };
    let status = row.string("status");
    let payment_id = row.str("payment_id");
    let given_up = row.bool("old") == Some(true) && unanswered(&row.string("account_id"), &status, payment_id.as_deref()).is_some();
    if given_up || payment_failed(&status, payment_id.as_deref(), shared) {
        return Ok(None);
    }
    Ok(Some(status))
}

pub enum PurchaseBy<'a> {
    Token(&'a str),
    Payment { seller_account_id: &'a str, payment_id: &'a str },
}

pub async fn locked_purchase(db: &Db, by: PurchaseBy<'_>) -> Result<Option<Purchase>, Error> {
    let (clause, values) = match by {
        PurchaseBy::Token(token) => ("link_token = $1", vec![Param::from(token)]),
        PurchaseBy::Payment { seller_account_id, payment_id } => ("seller_account_id = $1 AND payment_id = $2", vec![Param::from(seller_account_id), Param::from(payment_id)]),
    };
    let row = one(
        db,
        &format!(
            "SELECT id, link_token, seller_account_id, status, payment_id, snapshot_id, bought_by, row_version::text FROM snapshot_purchases
      WHERE account_id = tenancy.account_id() AND {clause} AND status <> 'declined' ORDER BY created_at DESC, id DESC LIMIT 1 FOR UPDATE"
        ),
        &values,
    )
    .await?;
    Ok(row.map(|r| Purchase {
        id: r.string("id"),
        link_token: r.string("link_token"),
        seller_account_id: r.string("seller_account_id"),
        status: r.string("status"),
        payment_id: r.str("payment_id"),
        snapshot_id: r.str("snapshot_id"),
        bought_by: r.str("bought_by"),
        row_version: int(&r, "row_version"),
    }))
}

fn relation_of(kind: &str) -> Result<&'static str, Error> {
    Ok(match kind {
        SNAPSHOT_KIND => "public.snapshots",
        VERSION_KIND => "public.snapshot_versions",
        JOB_KIND => "public.snapshot_jobs",
        APPLIED_KIND => "public.snapshot_applied",
        LINK_KIND => "public.snapshot_share_links",
        PURCHASE_KIND => "public.snapshot_purchases",
        other => return Err(Error::other(format!("no table for {other} lines"))),
    })
}

pub trait Logged {
    fn line_id(&self) -> &str;
    fn line_version(&self) -> i64;
    fn line_value(&self) -> Value;
}

impl Logged for Snap {
    fn line_id(&self) -> &str {
        &self.id
    }
    fn line_version(&self) -> i64 {
        self.row_version
    }
    fn line_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

impl Logged for Version {
    fn line_id(&self) -> &str {
        &self.id
    }
    fn line_version(&self) -> i64 {
        self.row_version
    }
    fn line_value(&self) -> Value {
        self.logged()
    }
}

impl Logged for Job {
    fn line_id(&self) -> &str {
        &self.id
    }
    fn line_version(&self) -> i64 {
        self.row_version
    }
    fn line_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

impl Logged for Applied {
    fn line_id(&self) -> &str {
        &self.id
    }
    fn line_version(&self) -> i64 {
        self.row_version
    }
    fn line_value(&self) -> Value {
        self.logged()
    }
}

impl Logged for Link {
    fn line_id(&self) -> &str {
        &self.id
    }
    fn line_version(&self) -> i64 {
        self.row_version
    }
    fn line_value(&self) -> Value {
        self.logged()
    }
}

impl Logged for Purchase {
    fn line_id(&self) -> &str {
        &self.id
    }
    fn line_version(&self) -> i64 {
        self.row_version
    }
    fn line_value(&self) -> Value {
        self.logged()
    }
}

fn value_of<T: Logged>(kind: &str, row: &T) -> Result<JsonObject, Error> {
    Ok(row_snapshot(relation_of(kind)?, &obj(row.line_value())))
}

pub fn log_row<T: Logged>(ctx: &Ctx, kind: &str, before: Option<&T>, after: &T, sub_account_id: Option<&str>) -> Result<(), Error> {
    let mut line = ChangeLine::new(
        kind,
        after.line_id(),
        before.map(|b| value_of(kind, b)).transpose()?,
        Some(value_of(kind, after)?),
        before.map(Logged::line_version),
        after.line_version(),
    );
    line.sub_account = LinePlace::of(sub_account_id.map(str::to_owned));
    ctx.activity.change(line);
    Ok(())
}

pub async fn version_logged_as(ctx: Ctx, snapshot: Value) -> Result<Value, Error> {
    let Value::Object(map) = &snapshot else { return Ok(snapshot) };
    if !map.contains_key("content") {
        return Ok(snapshot);
    }
    if let Some(from) = map.get("fromSubAccountId").and_then(Value::as_str) {
        if call_reach_of(&ctx).await?.has(from) {
            return Ok(snapshot);
        }
    }
    let mut out = map.clone();
    out.insert("content".into(), Value::Null);
    Ok(Value::Object(out))
}

async fn now_iso(db: &Db) -> Result<String, Error> {
    Ok(iso_ms(database_now(db).await?))
}

fn account_undo() -> Option<(String, RoleAction)> {
    Some(("snapshots".to_owned(), RoleAction::Edit))
}

async fn applied_by_id(db: &Db, id: &str) -> Result<Option<Applied>, Error> {
    let sql = format!("SELECT {APPLIED_COLUMNS} FROM snapshot_applied WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE");
    Ok(one(db, &sql, &[Param::from(id)]).await?.as_ref().map(to_applied))
}

pub struct SnapUndo;

#[async_trait]
impl RecordUndoTarget for SnapUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        account_undo()
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(load_snap(db, id, SnapLoad { lock: true, trash: true }).await?.map(|s| s.row_version))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = load_snap(db, id, SnapLoad { lock: true, trash: true }).await?.ok_or_else(|| Error::other(format!("no Snapshot {id}")))?;
        let next = if state.is_null() {
            Snap { deleted_at: Some(now_iso(db).await?), ..now }
        } else {
            serde_json::from_value::<Snap>(state.clone()).map_err(|e| Error::other(e.to_string()))?
        };
        Ok(Restored { version: save_snap(db, &next).await?.row_version, ..Restored::default() })
    }
}

pub struct VersionUndo;

#[async_trait]
impl RecordUndoTarget for VersionUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        account_undo()
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(version_by_id(db, id).await?.map(|v| v.row_version))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = version_by_id(db, id).await?.ok_or_else(|| Error::other(format!("no Snapshot version {id}")))?;
        let next = if state.is_null() { Version { deleted_at: Some(now_iso(db).await?), ..now } } else { Version::from_state(state) };
        Ok(Restored { version: save_version(db, &next).await?.row_version, ..Restored::default() })
    }
}

pub struct JobUndo;

#[async_trait]
impl RecordUndoTarget for JobUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        account_undo()
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(load_job(db, id, true).await?.map(|j| j.row_version))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = load_job(db, id, true).await?.ok_or_else(|| Error::other(format!("no job {id}")))?;
        let next = if state.is_null() {
            Job { undone_at: Some(now_iso(db).await?), ..now.clone() }
        } else {
            serde_json::from_value::<Job>(state.clone()).map_err(|e| Error::other(e.to_string()))?
        };
        if !state.is_null() && next.status != now.status && (next.status == "running" || next.status == "paused") && read_job(db, id).await?.is_some() {
            db.query("SELECT was, became FROM engine.job_control($1, $2)", &[Param::from(id), Param::from(if next.status == "paused" { "pause" } else { "resume" })]).await?;
        }
        Ok(Restored { version: save_job(db, &next).await?.row_version, ..Restored::default() })
    }
}

pub struct AppliedUndo;

#[async_trait]
impl RecordUndoTarget for AppliedUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        account_undo()
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(applied_by_id(db, id).await?.map(|a| a.row_version))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = applied_by_id(db, id).await?.ok_or_else(|| Error::other(format!("no placement {id}")))?;
        let next = if state.is_null() { Applied { removed: true, ..now } } else { Applied::from_state(state) };
        Ok(Restored { version: save_applied(db, &next).await?.row_version, ..Restored::default() })
    }
}

pub struct LinkUndo;

#[async_trait]
impl RecordUndoTarget for LinkUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        account_undo()
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(load_link(db, id, true).await?.map(|l| l.row_version))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = load_link(db, id, true).await?.ok_or_else(|| Error::other(format!("no share link {id}")))?;
        let next = if state.is_null() {
            Link { status: "revoked".into(), ..now }
        } else {
            let mut merged = obj(now.logged());
            for (key, value) in without_secrets(&obj(state.clone())) {
                merged.insert(key, value);
            }
            Link::from_state(&Value::Object(merged))
        };
        Ok(Restored { version: save_link(db, &next).await?.row_version, ..Restored::default() })
    }
}
