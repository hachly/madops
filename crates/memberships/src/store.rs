// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::same_value;
use madops_base::record::{Place, RecordUndoTarget, UndoItem, db_of, json_object, not_found, one, rows, text};
use madops_base::record::state::Restored;
use madops_base::tool::{CopyRule, Permission, RoleAction};
use madops_base::visibility::RecordVisibility;
use serde_json::{Value, json};

use crate::community::require_may_transfer;
use crate::tools::visits::with_visits;
use crate::util::{at, at_opt, big, iso_value, ms_of};

pub const MEMBERSHIPS: &str = "memberships";

pub fn config_copy() -> CopyRule {
    CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("A portal's Offers, courses and communities are copied by Snapshots; a Shared item does not link them.") }
}

pub fn member_data() -> CopyRule {
    CopyRule::not_applicable("A Member's own access and activity, never copied.")
}

pub const KINDS: [&str; 14] = [
    "offer",
    "plan",
    "course",
    "module",
    "lesson",
    "community",
    "channel",
    "page",
    "event",
    "certificate-template",
    "badge",
    "points-rules",
    "branded-app",
    "app-build",
];

pub fn line_kind(kind: &str) -> String {
    format!("membership-{kind}")
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObjectRow {
    pub id: String,
    pub kind: String,
    pub parent_id: Option<String>,
    pub position: i64,
    pub status: String,
    pub name: String,
    pub data: Value,
    pub version: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

impl ObjectRow {
    pub fn from_row(row: &Row) -> Self {
        let data = row.value("data");
        Self {
            id: row.string("id"),
            kind: row.string("kind"),
            parent_id: row.str("parent_id"),
            position: row.i64("position").unwrap_or(0),
            status: row.string("status"),
            name: row.string("name"),
            data: if data.is_object() { data } else { json!({}) },
            version: big(row, "version"),
            created_at: ms_of(row, "created_at"),
            updated_at: ms_of(row, "updated_at"),
            deleted_at: row.ms("deleted_at"),
        }
    }
}

pub const COLUMNS: &str = "o.id, o.kind, o.parent_id, o.position, o.status, o.name, o.data, o.version, o.created_at, o.updated_at, o.deleted_at";

#[derive(Clone, Copy, Debug, Default)]
pub struct Find {
    pub lock: bool,
    pub trash: bool,
}

pub async fn find_object(db: &Db, place: &Place, kind: &str, id: &str, options: Find) -> Result<Option<ObjectRow>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM membership_objects o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3 AND o.kind = $4\n       {} {}",
        if options.trash { "" } else { "AND o.deleted_at IS NULL" },
        if options.lock { "FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id), text(kind)]).await?.map(|r| ObjectRow::from_row(&r)))
}

pub async fn get_object(db: &Db, place: &Place, kind: &str, id: &str, options: Find) -> Result<ObjectRow, Error> {
    find_object(db, place, kind, id, options).await?.ok_or_else(|| not_found().into())
}

#[derive(Clone, Debug, Default)]
pub struct ListOptions {
    pub parent_ids: Option<Vec<String>>,
    pub status: Option<String>,
    pub ids: Option<Vec<String>>,
}

impl ListOptions {
    pub fn parents(ids: Vec<String>) -> Self {
        Self { parent_ids: Some(ids), ..Self::default() }
    }

    pub fn status(status: &str) -> Self {
        Self { status: Some(status.to_owned()), ..Self::default() }
    }

    pub fn ids(ids: Vec<String>) -> Self {
        Self { ids: Some(ids), ..Self::default() }
    }
}

pub async fn list_objects(db: &Db, place: &Place, kind: &str, options: ListOptions) -> Result<Vec<ObjectRow>, Error> {
    let mut values: Vec<Param> = vec![text(&place.sub_account_id), text(&place.account_id), text(kind)];
    let mut clauses: Vec<String> = Vec::new();
    if let Some(parents) = &options.parent_ids {
        values.push(Param::array(parents));
        clauses.push(format!("o.parent_id = ANY (${}::uuid[])", values.len()));
    }
    if let Some(ids) = &options.ids {
        values.push(Param::array(ids));
        clauses.push(format!("o.id = ANY (${}::uuid[])", values.len()));
    }
    if let Some(status) = &options.status {
        values.push(text(status));
        clauses.push(format!("o.status = ${}", values.len()));
    }
    let sql = format!(
        "SELECT {COLUMNS} FROM membership_objects o\n      WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.kind = $3 AND o.deleted_at IS NULL {}\n      ORDER BY o.position, o.created_at, o.id",
        clauses.iter().map(|w| format!("AND {w}")).collect::<Vec<_>>().join(" ")
    );
    Ok(rows(db, &sql, &values).await?.iter().map(ObjectRow::from_row).collect())
}

#[derive(Clone, Debug)]
pub struct NewObject {
    pub kind: &'static str,
    pub parent_id: Option<String>,
    pub position: Option<i64>,
    pub status: Option<String>,
    pub name: Option<String>,
    pub data: Value,
}

impl NewObject {
    pub fn new(kind: &'static str, data: Value) -> Self {
        Self { kind, parent_id: None, position: None, status: None, name: None, data }
    }
}

pub async fn insert_object(db: &Db, place: &Place, at_ms: i64, init: NewObject) -> Result<ObjectRow, Error> {
    let sql = format!(
        "INSERT INTO membership_objects AS o (sub_account_id, account_id, id, kind, parent_id, position, status, name, data, created_at, updated_at)\n     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9::jsonb, $10, $10)\n     RETURNING {COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(new_id()),
            text(init.kind),
            Param::from(init.parent_id),
            Param::from(init.position.unwrap_or(0)),
            text(init.status.unwrap_or_else(|| "draft".to_owned())),
            text(init.name.unwrap_or_default()),
            Param::json(&init.data),
            at(at_ms),
        ],
    )
    .await?;
    row.map(|r| ObjectRow::from_row(&r)).ok_or_else(|| Error::other("a new membership object came back empty"))
}

#[derive(Clone, Debug, Default)]
pub struct ObjectPatch {
    pub parent_id: Option<Option<String>>,
    pub position: Option<i64>,
    pub status: Option<String>,
    pub name: Option<String>,
    pub data: Option<Value>,
    pub deleted_at: Option<Option<i64>>,
}

pub async fn update_object(db: &Db, place: &Place, row: &ObjectRow, at_ms: i64, patch: ObjectPatch) -> Result<ObjectRow, Error> {
    let parent_id = match patch.parent_id {
        None => row.parent_id.clone(),
        Some(next) => next,
    };
    let deleted_at = match patch.deleted_at {
        None => row.deleted_at,
        Some(next) => next,
    };
    let sql = format!(
        "UPDATE membership_objects o SET parent_id = $4, position = $5, status = $6, name = $7, data = $8::jsonb, deleted_at = $9, updated_at = $10, version = o.version + 1\n      WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3\n      RETURNING {COLUMNS}"
    );
    let updated = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&row.id),
            Param::from(parent_id),
            Param::from(patch.position.unwrap_or(row.position)),
            text(patch.status.unwrap_or_else(|| row.status.clone())),
            text(patch.name.unwrap_or_else(|| row.name.clone())),
            Param::json(patch.data.as_ref().unwrap_or(&row.data)),
            at_opt(deleted_at),
            at(at_ms),
        ],
    )
    .await?;
    updated.map(|r| ObjectRow::from_row(&r)).ok_or_else(|| not_found().into())
}

pub fn patch_holds(row: &ObjectRow, patch: &ObjectPatch) -> bool {
    patch.parent_id.as_ref().is_none_or(|p| *p == row.parent_id)
        && patch.position.is_none_or(|p| p == row.position)
        && patch.status.as_ref().is_none_or(|s| *s == row.status)
        && patch.name.as_ref().is_none_or(|n| *n == row.name)
        && patch.data.as_ref().is_none_or(|d| same_value(d, &row.data))
        && patch.deleted_at.as_ref().is_none_or(|d| d.is_none() == row.deleted_at.is_none())
}

fn object_state(row: &ObjectRow) -> Value {
    json!({
        "parentId": row.parent_id,
        "position": row.position,
        "status": row.status,
        "name": row.name,
        "data": row.data,
        "deletedAt": iso_value(row.deleted_at),
    })
}

pub fn log_object(ctx: &Ctx, before: Option<&ObjectRow>, after: &ObjectRow) {
    ctx.activity.change(ChangeLine::new(
        line_kind(&after.kind),
        after.id.clone(),
        before.map(|b| json_object(&object_state(b))),
        Some(json_object(&object_state(after))),
        before.map(|b| b.version),
        after.version,
    ));
}

pub struct ObjectUndo {
    pub kind: &'static str,
}

#[async_trait]
impl RecordUndoTarget for ObjectUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(
            db,
            "SELECT version FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind = $4 FOR UPDATE",
            &[text(&place.sub_account_id), text(&place.account_id), text(id), text(self.kind)],
        )
        .await?;
        Ok(row.map(|r| big(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let row = one(
                db,
                "UPDATE membership_objects SET deleted_at = coalesce(deleted_at, now()), updated_at = now(), version = version + 1\n            WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind = $4 RETURNING version",
                &[text(&place.sub_account_id), text(&place.account_id), text(id), text(self.kind)],
            )
            .await?;
            let row = row.ok_or_else(not_found)?;
            return Ok(Restored { version: big(&row, "version"), ..Restored::default() });
        }
        let mut data = match state.get("data") {
            None | Some(Value::Null) => json!({}),
            Some(d) => d.clone(),
        };
        if self.kind == "plan" {
            let now = one(db, "SELECT data FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.map_or(Value::Null, |r| r.value("data"));
            let mut former = data["formerPriceIds"].as_array().cloned().unwrap_or_default();
            for id in now["formerPriceIds"].as_array().into_iter().flatten().chain([&now["priceId"]]) {
                if id.is_string() && *id != data["priceId"] && !former.contains(id) {
                    former.push(id.clone());
                }
            }
            data["formerPriceIds"] = json!(former);
            data["formerVisits"] = with_visits(&now, &data["visits"], ctx.map_or(0, Ctx::now))["formerVisits"].clone();
        }
        let row = one(
            db,
            "UPDATE membership_objects SET parent_id = $5, position = $6, status = $7, name = $8, data = $9::jsonb, deleted_at = $10::timestamptz, updated_at = now(), version = version + 1\n          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind = $4 RETURNING version",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(id),
                text(self.kind),
                Param::from(state.get("parentId").and_then(Value::as_str)),
                Param::from(state.get("position").filter(|p| !p.is_null()).cloned().unwrap_or(json!(0))),
                text(state.get("status").and_then(Value::as_str).unwrap_or("draft")),
                text(state.get("name").and_then(Value::as_str).unwrap_or("")),
                Param::json(&data),
                Param::from(state.get("deletedAt").and_then(Value::as_str)),
            ],
        )
        .await?;
        let row = row.ok_or_else(not_found)?;
        Ok(Restored { version: big(&row, "version"), ..Restored::default() })
    }

    async fn describe(&self, db: &Db, place: &Place, id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let row = one(
            db,
            "SELECT name, status, deleted_at FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind = $4",
            &[text(&place.sub_account_id), text(&place.account_id), text(id), text(self.kind)],
        )
        .await?;
        let Some(row) = row else { return Ok(Some(String::new())) };
        let name = row.string("name");
        Ok(Some(if row.ms("deleted_at").is_some() { format!("\"{name}\" is in the trash") } else { format!("\"{name}\" is now {}", row.string("status")) }))
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        if self.kind != "community" {
            return Ok(());
        }
        for item in items {
            let Some(was) = item.was.as_ref().filter(|was| !was.is_null()) else { continue };
            let owner = was["data"]["ownerId"].as_str();
            let now = get_object(db_of(ctx)?, place, self.kind, &item.record_id, Find { lock: false, trash: true }).await?;
            if now.data["ownerId"].as_str() != owner {
                require_may_transfer(ctx, place, owner).await?;
            }
        }
        Ok(())
    }
}

pub(crate) fn permission(action: RoleAction) -> Permission {
    Permission { module: MEMBERSHIPS, action }
}
