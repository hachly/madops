// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::record::attachments::{FileOwner, PORTAL_FILES, hidden_files};
use madops_base::record::exports::EXPORT_KINDS;
use madops_base::record::state::Restored;
use madops_base::record::{Place, RecordUndoTarget, invalid, json_object, not_found, one, rows, text};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::visibility::RecordVisibility;
use serde_json::{Value, json};

use crate::access::opened_for;
use crate::members::{is_member, member_row};
use crate::portal::{part_on, portal_of_place};
use crate::tools::common::visible_contacts;
use crate::util::{at, big, iso_value, ms_of, string_of};

pub const SHARE_LINE: &str = "membership-file-share";
pub const SHARE_OWNER: &str = "membership-share";

#[derive(Clone, Debug, PartialEq)]
pub struct ShareRow {
    pub id: String,
    pub batch_id: String,
    pub contact_id: String,
    pub kind: String,
    pub target_id: String,
    pub name: String,
    pub files: Value,
    pub created_at: i64,
    pub deleted_at: Option<i64>,
    pub version: i64,
}

impl ShareRow {
    pub fn from_row(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            batch_id: row.string("batch_id"),
            contact_id: row.string("contact_id"),
            kind: row.string("kind"),
            target_id: row.string("target_id"),
            name: row.string("name"),
            files: row.value("files"),
            created_at: ms_of(row, "created_at"),
            deleted_at: row.ms("deleted_at"),
            version: big(row, "version"),
        }
    }
}

const COLUMNS: &str = "s.id, s.batch_id, s.contact_id, s.kind, s.target_id, s.name, s.files, s.created_at, s.deleted_at, s.version";

pub async fn live_shares(db: &Db, place: &Place, contact_id: &str, lock: bool) -> Result<Vec<ShareRow>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM membership_file_shares s WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.contact_id = $3 AND s.deleted_at IS NULL ORDER BY s.created_at, s.id {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)]).await?.iter().map(ShareRow::from_row).collect())
}

fn share_state(s: &ShareRow) -> Value {
    json!({ "contactId": s.contact_id, "kind": s.kind, "targetId": s.target_id, "name": s.name, "deletedAt": iso_value(s.deleted_at) })
}

pub fn log_share(ctx: &Ctx, before: Option<&ShareRow>, after: &ShareRow) {
    ctx.activity.change(ChangeLine::new(SHARE_LINE, after.id.clone(), before.map(|b| json_object(&share_state(b))), Some(json_object(&share_state(after))), before.map(|b| b.version), after.version));
}

fn table_of(kind: &str) -> &'static str {
    if kind == "file" { "record_files" } else { "record_file_folders" }
}

pub async fn file_record(db: &Db, place: &Place, kind: &str, id: &str) -> Result<Option<String>, Error> {
    let sql = format!("SELECT record_id FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL", table_of(kind));
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.map(|r| r.string("record_id")))
}

pub async fn contact_file(db: &Db, place: &Place, contact_id: &str, kind: &str, id: &str) -> Result<Option<(String, String)>, Error> {
    let sql = format!("SELECT id, name FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND id = $4 AND deleted_at IS NULL", table_of(kind));
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(id)]).await?.map(|r| (r.string("id"), r.string("name"))))
}

async fn files_covered(ctx: &Ctx, db: &Db, place: &Place, share: &ShareRow) -> Result<Vec<Row>, Error> {
    let sql = if share.kind == "file" {
        "SELECT f.id, f.name, f.content_type, f.size, f.storage_key, NULL::text AS folder FROM record_files f\n          WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.record_id = $3 AND f.id = $4 AND f.deleted_at IS NULL"
    } else {
        "WITH RECURSIVE inside AS (\n           SELECT d.id, d.name::text AS path FROM record_file_folders d WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.record_id = $3 AND d.id = $4 AND d.deleted_at IS NULL\n           UNION ALL\n           SELECT d.id, inside.path || ' / ' || d.name FROM record_file_folders d JOIN inside ON d.parent_id = inside.id\n            WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.record_id = $3 AND d.deleted_at IS NULL\n         )\n         SELECT f.id, f.name, f.content_type, f.size, f.storage_key, inside.path AS folder FROM record_files f JOIN inside ON f.folder_id = inside.id\n          WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.record_id = $3 AND f.deleted_at IS NULL ORDER BY inside.path, f.name, f.id"
    };
    let mut found = rows(db, sql, &[text(&place.sub_account_id), text(&place.account_id), text(&share.contact_id), text(&share.target_id)]).await?;
    let hidden = hidden_files(ctx, place, &found.iter().map(|f| f.string("id")).collect::<Vec<_>>()).await?;
    found.retain(|f| !hidden.contains(&f.string("id")));
    Ok(found)
}

pub async fn sent_files(db: &Db, place: &Place, contact_id: &str) -> Result<Vec<Row>, Error> {
    let sql = format!("SELECT id, name, content_type, size, created_at FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND created_by_kind = '{PORTAL_FILES}' AND deleted_at IS NULL ORDER BY created_at DESC, id DESC");
    rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)]).await
}

pub struct NewShare {
    pub batch_id: Option<String>,
    pub contact_id: String,
    pub kind: String,
    pub target_id: String,
    pub name: String,
    pub shared_by: Value,
}

pub async fn insert_share(ctx: &Ctx, db: &Db, place: &Place, init: NewShare) -> Result<ShareRow, Error> {
    let id = new_id();
    let now = ctx.now();
    let sql = format!(
        "INSERT INTO membership_file_shares AS s (sub_account_id, account_id, id, batch_id, contact_id, kind, target_id, name, shared_by, created_at)\n     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9::jsonb, $10) RETURNING {COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            text(init.batch_id.unwrap_or_else(|| id.clone())),
            text(&init.contact_id),
            text(&init.kind),
            text(&init.target_id),
            text(&init.name),
            Param::json(&init.shared_by),
            at(now),
        ],
    )
    .await?
    .map(|r| ShareRow::from_row(&r))
    .ok_or_else(|| Error::other("a file share came back empty"))?;
    let mut files = Vec::new();
    for f in files_covered(ctx, db, place, &row).await? {
        let owned = new_id();
        db.query(
            "INSERT INTO owned_files (sub_account_id, account_id, id, owner_kind, owner_id, name, content_type, size, storage_key, created_by_kind, created_by_id, created_at)\n       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(&owned),
                text(SHARE_OWNER),
                text(&row.id),
                Param::from(f.value("name")),
                Param::from(f.value("content_type")),
                Param::from(f.value("size")),
                Param::from(f.value("storage_key")),
                text(ctx.tenant.principal.kind.as_str()),
                text(&ctx.tenant.principal.id),
                at(now),
            ],
        )
        .await?;
        files.push(json!({ "id": owned, "source": f.string("id"), "folder": f.str("folder") }));
    }
    let made = if files.is_empty() {
        row
    } else {
        let sql = format!("UPDATE membership_file_shares s SET files = $4::jsonb WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.id = $3 RETURNING {COLUMNS}");
        one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(&row.id), Param::json(&Value::Array(files))]).await?.map(|r| ShareRow::from_row(&r)).ok_or_else(not_found)?
    };
    log_share(ctx, None, &made);
    Ok(made)
}

pub async fn end_share(ctx: &Ctx, db: &Db, place: &Place, share: &ShareRow) -> Result<ShareRow, Error> {
    let now = ctx.now();
    let sql = format!("UPDATE membership_file_shares s SET deleted_at = $4, version = version + 1 WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.id = $3 RETURNING {COLUMNS}");
    let after = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(&share.id), at(now)]).await?.map(|r| ShareRow::from_row(&r)).ok_or_else(not_found)?;
    set_owned_gone(db, place, &share.id, Gone::At(now)).await?;
    log_share(ctx, Some(share), &after);
    Ok(after)
}

pub async fn no_exports(db: &Db, place: &Place, attachments: &Value) -> Result<(), Error> {
    let ids: Vec<&str> = attachments.as_array().into_iter().flatten().filter_map(|a| a["fileId"].as_str()).collect();
    if ids.is_empty() {
        return Ok(());
    }
    let sql = "SELECT 1 FROM owned_files WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND owner_kind = ANY ($4::text[]) LIMIT 1";
    let export = one(db, sql, &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids), Param::array(&EXPORT_KINDS)]).await?;
    export.map_or(Ok(()), |_| Err(invalid("attachments", "An export's file is deleted after a while, so it can't be attached here.").into()))
}

enum Gone {
    At(i64),
    Now,
    Back,
}

async fn set_owned_gone(db: &Db, place: &Place, share_id: &str, gone: Gone) -> Result<(), Error> {
    let when = match gone {
        Gone::Back => {
            db.query(
                "UPDATE owned_files SET deleted_at = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND owner_kind = $3 AND owner_id = $4 AND deleted_at IS NOT NULL",
                &[text(&place.sub_account_id), text(&place.account_id), text(SHARE_OWNER), text(share_id)],
            )
            .await?;
            return Ok(());
        }
        Gone::Now => Param::Null,
        Gone::At(ms) => at(ms),
    };
    db.query(
        "UPDATE owned_files SET deleted_at = coalesce($5::timestamptz, now()), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND owner_kind = $3 AND owner_id = $4 AND deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(SHARE_OWNER), text(share_id), when],
    )
    .await?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct SharedFile {
    pub id: String,
    pub share_id: Option<String>,
    pub source_file_id: String,
    pub name: String,
    pub content_type: String,
    pub size_bytes: f64,
    pub folder: Option<String>,
}

impl SharedFile {
    pub fn to_json(&self) -> Value {
        json!({ "id": self.id, "shareId": self.share_id, "sourceFileId": self.source_file_id, "name": self.name, "contentType": self.content_type, "sizeBytes": madops_base::json::num(self.size_bytes), "folder": self.folder })
    }
}

pub async fn shared_files(db: &Db, place: &Place, contact_id: &str) -> Result<Vec<SharedFile>, Error> {
    let found = rows(
        db,
        "SELECT o.id, o.owner_id, o.name, o.content_type, o.size, f.source, f.folder FROM membership_file_shares s\n       CROSS JOIN LATERAL jsonb_to_recordset(s.files) AS f(id uuid, source text, folder text)\n       JOIN owned_files o ON o.sub_account_id = s.sub_account_id AND o.account_id = s.account_id AND o.id = f.id AND o.owner_kind = $3 AND o.owner_id = s.id AND o.deleted_at IS NULL\n      WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.contact_id = $4 AND s.deleted_at IS NULL\n      ORDER BY s.created_at, s.id, f.folder NULLS FIRST, o.name, o.id",
        &[text(&place.sub_account_id), text(&place.account_id), text(SHARE_OWNER), text(contact_id)],
    )
    .await?;
    Ok(found
        .iter()
        .map(|f| SharedFile {
            id: f.string("id"),
            share_id: f.str("owner_id"),
            source_file_id: f.str("source").unwrap_or_default(),
            name: f.string("name"),
            content_type: f.string("content_type"),
            size_bytes: js::number(&f.string("size")),
            folder: f.str("folder"),
        })
        .collect())
}

pub async fn library_file(ctx: &Ctx, id: &str) -> Result<Option<Value>, Error> {
    let found = ctx.tools().call("media.files.get", json!({ "id": id })).await?;
    Ok(found.data().filter(|f| !f.get("deletedAt").is_some_and(madops_base::js::truthy)).cloned())
}

pub async fn offered_files(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str) -> Result<Vec<SharedFile>, Error> {
    let opened = opened_for(db, place, contact_id, ctx.now()).await?;
    let mut out = Vec::new();
    for id in opened.items.get("file").into_iter().flatten() {
        let Some(f) = library_file(ctx, id).await? else { continue };
        out.push(SharedFile {
            id: id.clone(),
            share_id: None,
            source_file_id: id.clone(),
            name: string_of(&f, "name"),
            content_type: string_of(&f, "contentType"),
            size_bytes: f["size"].as_f64().unwrap_or(0.0),
            folder: None,
        });
    }
    Ok(out)
}

pub struct ShareFileOwner;

#[async_trait]
impl FileOwner for ShareFileOwner {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, file_id: Option<&str>) -> Result<bool, Error> {
        let Some(db) = ctx.db.as_ref() else { return Ok(false) };
        let share = one(db, "SELECT contact_id, files FROM membership_file_shares WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL", &[text(&place.sub_account_id), text(&place.account_id), text(owner_id)]).await?;
        let Some(share) = share else { return Ok(false) };
        let contact_id = share.string("contact_id");
        let principal = &ctx.tenant.principal;
        if principal.kind == PrincipalKind::Member {
            if principal.id != contact_id || !is_member(member_row(db, place, &contact_id, false).await?.as_ref()) {
                return Ok(false);
            }
            let portal = portal_of_place(db, place, false).await?;
            return Ok(part_on(&portal, "files"));
        }
        if !visible_contacts(ctx, db, place, std::slice::from_ref(&contact_id)).await?.contains(&contact_id) {
            return Ok(false);
        }
        let wanted = file_id.map(js::to_lower);
        let source = share
            .value("files")
            .as_array()
            .and_then(|files| files.iter().find(|f| f.get("id").and_then(Value::as_str).map(js::to_lower) == wanted).and_then(|f| f.get("source")).and_then(Value::as_str).map(str::to_owned));
        let Some(source) = source else { return Ok(false) };
        Ok(hidden_files(ctx, place, &[source]).await?.is_empty())
    }
}

pub struct ShareUndo;

#[async_trait]
impl RecordUndoTarget for ShareUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM membership_file_shares WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
        Ok(row.map(|r| big(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, s: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let ended = s.is_null() || s.get("deletedAt").is_some_and(|d| !d.is_null());
        let sql = format!(
            "UPDATE membership_file_shares SET deleted_at = {}, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
            if ended { "coalesce(deleted_at, now())" } else { "NULL" }
        );
        let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.ok_or_else(not_found)?;
        set_owned_gone(db, place, id, if ended { Gone::Now } else { Gone::Back }).await?;
        Ok(Restored { version: big(&row, "version"), ..Restored::default() })
    }

    async fn describe(&self, _db: &Db, _place: &Place, _id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        Ok(None)
    }
}
