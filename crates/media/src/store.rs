// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use async_trait::async_trait;
use madops_base::clock::SharedClock;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::indexmap::IndexSet;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{Place, RecordUndoTarget, Restored, TRASH_DAYS, changed, json_object, not_found, one, rows};
use madops_base::tool::RoleAction;
use serde_json::{Value, json};

use crate::Library;

pub const FILE: &str = "media-file";
pub const FOLDER: &str = "media-folder";

pub fn purge_at(now: i64) -> String {
    iso_ms(now + TRASH_DAYS * 86_400_000)
}

const FILE_SELECT: &str = "SELECT f.id, f.name, f.kind, f.folder_id, f.file_version, f.owned_file_id, f.uploaded_by, f.version::text AS row_version,
    f.created_at, f.deleted_at, f.purge_at, f.purged_at, v.content_type, v.size::text AS size, v.width, v.height, v.storage_key, f.versions
  FROM media_files f
  JOIN media_file_versions v ON v.sub_account_id = f.sub_account_id AND v.account_id = f.account_id AND v.file_id = f.id AND v.version = f.file_version";

pub fn not_purged(at: &str) -> String {
    format!("(f.purged_at IS NULL AND (f.purge_at IS NULL OR f.purge_at > {at}))")
}

async fn load_files(db: &Db, place: &Place, ids: &[&str], now: &str, lock: bool) -> Result<HashMap<String, Row>, Error> {
    let lock = if lock { "FOR UPDATE OF f" } else { "" };
    let live = not_purged("$4::timestamptz");
    let found = rows(
        db,
        &format!(
            "{FILE_SELECT} WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = ANY ($3::uuid[]) AND {live}
         ORDER BY f.id {lock}"
        ),
        params![&place.sub_account_id, &place.account_id, ids, now],
    )
    .await?;
    Ok(found.into_iter().map(|row| (row.string("id"), row)).collect())
}

pub async fn load_file(db: &Db, place: &Place, id: &str, now: &str, lock: bool) -> Result<Option<Row>, Error> {
    Ok(load_files(db, place, &[id], now, lock).await?.remove(id))
}

pub async fn require_files(db: &Db, place: &Place, ids: &Value, now: &str) -> Result<Vec<Row>, Error> {
    let ids: IndexSet<_> = ids.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let ids: Vec<_> = ids.into_iter().collect();
    let mut found = load_files(db, place, &ids, now, true).await?;
    ids.into_iter().map(|id| found.remove(id).ok_or_else(|| not_found().into())).collect()
}

pub async fn query_files(db: &Db, filter: &str, order: &str, args: &[Param], limit: usize, offset: usize) -> Result<Vec<Row>, Error> {
    rows(
        db,
        &format!("{FILE_SELECT} WHERE {filter} ORDER BY {order} LIMIT {} OFFSET {offset}", limit + 1),
        args,
    )
    .await
}

pub async fn load_folder(db: &Db, place: &Place, id: &str, lock: bool, trash: bool) -> Result<Option<Row>, Error> {
    let live = if trash { "" } else { "AND deleted_at IS NULL" };
    let lock = if lock { "FOR UPDATE" } else { "" };
    one(
        db,
        &format!(
            "SELECT id, name, parent_id, version::text AS row_version, deleted_at FROM media_folders
        WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {live} {lock}"
        ),
        params![&place.sub_account_id, &place.account_id, id],
    )
    .await
}

pub async fn live_folder(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Row, Error> {
    load_folder(db, place, id, lock, false)
        .await?
        .ok_or_else(|| ToolError::new(ErrorCode::NotFound, "Folder not found: it is missing or was deleted.").into())
}

impl Library {
    pub fn file_out(&self, row: &Row) -> Value {
        let mime = row.string("content_type");
        let owned = row.string("owned_file_id");
        let raster = matches!(
            mime.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp" | "image/avif"
        );
        let thumbnail = (row.value("deleted_at").is_null() && row.string("kind") == "image" && raster).then(|| self.links.issue(&self.file_place, &owned));
        json!({
            "id": row.value("id"), "name": row.value("name"), "kind": row.value("kind"), "contentType": mime,
            "size": row.i64("size"), "width": row.value("width"), "height": row.value("height"),
            "folderId": row.value("folder_id"), "version": row.value("file_version"), "uploadedBy": row.value("uploaded_by"),
            "thumbnail": thumbnail, "publicUrl": self.links.public_url(&self.file_place, &owned), "createdAt": row.value("created_at"),
            "deletedAt": row.value("deleted_at"), "purgeAt": row.value("purge_at")
        })
    }

    pub async fn change_file(&self, row: &Row, next: Value, now: &str) -> Result<Row, Error> {
        let id = row.string("id");
        let before = file_state(row);
        let mut after = before.clone();
        after.as_object_mut().unwrap().extend(json_object(&next));
        let version = save_file(&self.db, &self.place, &id, &after, now).await?;
        changed(&self.ctx, FILE, &id, Some((&before, row.i64("row_version").unwrap())), (&after, version));
        load_file(&self.db, &self.place, &id, "-infinity", false)
            .await?
            .ok_or_else(|| Error::other(format!("media file {id} vanished during the call")))
    }
}

pub fn file_state(row: &Row) -> Value {
    json!({
        "name":row.value("name"), "folderId":row.value("folder_id"), "fileVersion":row.value("file_version"),
        "versions":row.value("versions"), "deletedAt":row.value("deleted_at"), "purgeAt":row.value("purge_at")
    })
}

fn folder_state(row: &Row) -> Value {
    json!({"name":row.value("name"), "parentId":row.value("parent_id"), "deletedAt":row.value("deleted_at")})
}

async fn save_file(db: &Db, place: &Place, id: &str, state: &Value, now: &str) -> Result<i64, Error> {
    let (sub, account) = (&place.sub_account_id, &place.account_id);
    let mut versions: Vec<i64> = state["versions"]
        .as_array()
        .into_iter()
        .flatten()
        .chain([&state["fileVersion"]])
        .filter_map(Value::as_i64)
        .collect();
    versions.sort_unstable();
    versions.dedup();
    let row = one(
        db,
        "UPDATE media_files SET name = $4, folder_id = $5, file_version = $6, versions = $7, deleted_at = $8, purge_at = $9, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        params![
            sub,
            account,
            id,
            &state["name"],
            &state["folderId"],
            &state["fileVersion"],
            json!(versions),
            &state["deletedAt"],
            &state["purgeAt"]
        ],
    )
    .await?
    .ok_or_else(|| Error::other(format!("media file {id} vanished during the call")))?;
    if !state["deletedAt"].is_null() {
        versions.clear();
    }
    db.query(
        "UPDATE media_file_versions SET deleted_at = CASE WHEN version = ANY ($4::int[]) THEN NULL ELSE coalesce(deleted_at, $5::timestamptz) END
         WHERE sub_account_id = $1 AND account_id = $2 AND file_id = $3 AND (deleted_at IS NULL) <> (version = ANY ($4::int[]))",
        params![sub, account, id, json!(versions), now],
    )
    .await?;
    db.query(
        "UPDATE owned_files o SET name = f.name, storage_key = v.storage_key, content_type = v.content_type, size = v.size,
           deleted_at = CASE WHEN f.deleted_at IS NULL AND f.purged_at IS NULL THEN NULL ELSE coalesce(o.deleted_at, $4::timestamptz) END,
           version = o.version + 1
         FROM media_files f
         JOIN media_file_versions v ON v.sub_account_id = f.sub_account_id AND v.account_id = f.account_id AND v.file_id = f.id AND v.version = f.file_version
         WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = $3
           AND o.sub_account_id = f.sub_account_id AND o.account_id = f.account_id AND o.id = f.owned_file_id",
        params![sub, account, id, now],
    )
    .await?;
    Ok(row.i64("version").unwrap())
}

async fn save_folder(db: &Db, place: &Place, id: &str, state: &Value) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE media_folders SET name = $4, parent_id = $5, deleted_at = $6, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        params![
            &place.sub_account_id,
            &place.account_id,
            id,
            &state["name"],
            &state["parentId"],
            &state["deletedAt"]
        ],
    )
    .await?
    .ok_or_else(|| Error::other(format!("media folder {id} vanished during the call")))?;
    Ok(row.i64("version").unwrap())
}

pub type Tree = [(&'static str, Vec<Row>); 2];

pub async fn folder_tree(db: &Db, place: &Place, id: &str) -> Result<Tree, Error> {
    let (sub, account) = (&place.sub_account_id, &place.account_id);
    let folders = rows(
        db,
        "WITH RECURSIVE tree AS (
           SELECT id FROM media_folders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL
           UNION ALL
           SELECT c.id FROM media_folders c JOIN tree t ON c.parent_id = t.id WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.deleted_at IS NULL
         )
         SELECT f.id, f.name, f.parent_id, f.version::text AS row_version, f.deleted_at FROM media_folders f
         WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id IN (SELECT id FROM tree) ORDER BY f.id FOR UPDATE",
        params![sub, account, id],
    )
    .await?;
    let ids: Vec<_> = folders.iter().map(|f| f.string("id")).collect();
    let files = query_files(
        db,
        "f.sub_account_id = $1 AND f.account_id = $2 AND f.deleted_at IS NULL AND f.folder_id = ANY ($3::uuid[])",
        "f.id",
        params![sub, account, ids],
        1_000_000,
        0,
    )
    .await?;
    Ok([(FILE, files), (FOLDER, folders)])
}

pub async fn trash_tree(db: &Db, place: &Place, tree: Tree, now: &str, purge: &str) -> Result<Vec<ChangeLine>, Error> {
    let mut lines = Vec::new();
    for (kind, group) in tree {
        for row in group {
            let id = row.string("id");
            let before = if kind == FILE { file_state(&row) } else { folder_state(&row) };
            let mut after = before.clone();
            after["deletedAt"] = json!(now);
            let version = if kind == FILE {
                after["purgeAt"] = json!(purge);
                save_file(db, place, &id, &after, now).await?
            } else {
                save_folder(db, place, &id, &after).await?
            };
            lines.push(ChangeLine::new(
                kind,
                id,
                Some(json_object(&before)),
                Some(json_object(&after)),
                row.i64("row_version"),
                version,
            ));
        }
    }
    Ok(lines)
}

pub struct FileUndo(pub SharedClock);
pub struct FolderUndo(pub SharedClock);

#[async_trait]
impl RecordUndoTarget for FileUndo {
    fn right(&self) -> Option<(String, RoleAction)> {
        Some(("media".into(), RoleAction::Edit))
    }

    fn after(&self) -> Vec<String> {
        vec![FOLDER.into()]
    }

    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(load_file(db, place, id, &iso_ms(self.0.now()), true).await?.and_then(|r| r.i64("row_version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _: Option<&Value>, _: Option<&Ctx>) -> Result<Restored, Error> {
        let now = iso_ms(self.0.now());
        let row = load_file(db, place, id, &now, true)
            .await?
            .ok_or_else(|| Error::other(format!("media file {id} is gone")))?;
        let mut next = if state.is_null() { file_state(&row) } else { state.clone() };
        if row.value("deleted_at").is_null() && (state.is_null() || !next["deletedAt"].is_null()) {
            next["deletedAt"] = json!(now);
            next["purgeAt"] = json!(purge_at(self.0.now()));
        }
        if let Some(folder) = next["folderId"].as_str().filter(|_| !state.is_null()) {
            if load_folder(db, place, folder, false, false).await?.is_none() {
                next["folderId"] = Value::Null;
            }
        }
        Ok(Restored {
            version: save_file(db, place, id, &next, &now).await?,
            ..Default::default()
        })
    }
}

#[async_trait]
impl RecordUndoTarget for FolderUndo {
    fn right(&self) -> Option<(String, RoleAction)> {
        Some(("media".into(), RoleAction::Edit))
    }

    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(load_folder(db, place, id, true, true).await?.and_then(|r| r.i64("row_version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _: Option<&Value>, _: Option<&Ctx>) -> Result<Restored, Error> {
        let row = load_folder(db, place, id, true, true)
            .await?
            .ok_or_else(|| Error::other(format!("media folder {id} is gone")))?;
        if state.is_null() && row.value("deleted_at").is_null() {
            let mut lines = trash_tree(db, place, folder_tree(db, place, id).await?, &iso_ms(self.0.now()), &purge_at(self.0.now())).await?;
            let index = lines
                .iter()
                .position(|l| l.record_kind == FOLDER && l.record_id == id)
                .ok_or_else(|| Error::other(format!("media folder {id} vanished during the undo")))?;
            return Ok(Restored {
                version: lines.remove(index).version_after,
                also_changed: Some(lines),
                ..Default::default()
            });
        }
        let next = if state.is_null() { folder_state(&row) } else { state.clone() };
        Ok(Restored {
            version: save_folder(db, place, id, &next).await?,
            ..Default::default()
        })
    }
}
