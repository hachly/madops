// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, Weak};

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use madops_base_core::context::Ctx;
use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::ids::new_id;
use madops_base_core::tool::RoleAction;
use madops_base_shared::js;
use serde::{Deserialize, Serialize};

use crate::util::{Place, one, rows, text};

#[async_trait]
pub trait FilePut: Send + Sync {
    async fn put(&self, db: &Db, place: &Place, key: &str, content: &[u8]) -> Result<(), Error>;
}

const EICAR: &str = "X5O!P%@AP[4\\PZX54(P^)7CC)7}$EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*";

pub fn signature_scan(content: &[u8], _file_name: &str) -> &'static str {
    if content.windows(EICAR.len()).any(|part| part == EICAR.as_bytes()) {
        "infected"
    } else {
        "clean"
    }
}

// The signed event can cross a task boundary before the tenant transaction starts.
type Parts = Vec<Vec<u8>>;
static PENDING: LazyLock<Mutex<HashMap<String, Weak<Parts>>>> = LazyLock::new(Default::default);

pub fn stage_files(reference: &str, parts: &Arc<Parts>) -> Arc<Parts> {
    let mut pending = PENDING.lock().unwrap();
    pending.retain(|_, files| files.strong_count() > 0);
    if let Some(existing) = pending.get(reference).and_then(Weak::upgrade) {
        return existing;
    }
    pending.insert(reference.to_owned(), Arc::downgrade(parts));
    parts.clone()
}

pub fn staged_files(reference: &str) -> Option<Arc<Parts>> {
    PENDING.lock().unwrap().get(reference).and_then(Weak::upgrade)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedBy {
    pub kind: String,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredFile {
    pub id: String,
    pub version: i64,
}

fn version_or(row: Option<&Row>, fallback: i64) -> i64 {
    row.map_or(fallback, |r| {
        let v = r.value("version");
        match &v {
            serde_json::Value::String(s) => js::number(s) as i64,
            serde_json::Value::Number(n) => n.as_f64().unwrap_or(0.0) as i64,
            _ => fallback,
        }
    })
}

pub struct RecordFile<'a> {
    pub record_id: &'a str,
    pub name: &'a str,
    pub content_type: &'a str,
    pub content: &'a [u8],
    pub created_by: CreatedBy,
}

pub async fn add_record_file(db: &Db, place: &Place, store: &dyn FilePut, file: RecordFile<'_>) -> Result<StoredFile, Error> {
    let id = new_id();
    let key = format!("{}/{}/{}", place.sub_account_id, file.record_id, id);
    store.put(db, place, &key, file.content).await?;
    link_record_file(db, place, &id, &key, file.content.len(), file.record_id, file.name, file.content_type, file.created_by).await
}

#[allow(clippy::too_many_arguments)]
pub async fn link_record_file(db: &Db, place: &Place, id: &str, key: &str, size: usize, record_id: &str, name: &str, content_type: &str, created_by: CreatedBy) -> Result<StoredFile, Error> {
    let found = rows(
        db,
        "INSERT INTO record_files (sub_account_id, account_id, id, record_id, name, content_type, size, storage_key, created_by_kind, created_by_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING version",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(id),
            text(record_id),
            text(js::slice(name, 0, Some(255))),
            text(content_type),
            Param::from(size),
            text(key),
            text(&created_by.kind),
            text(&created_by.id),
        ],
    )
    .await?;
    Ok(StoredFile { version: version_or(found.first(), 1), id: id.to_owned() })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkSide {
    From,
    To,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedLink {
    pub id: String,
    pub side: LinkSide,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachments {
    pub notes: Vec<String>,
    pub links: Vec<AttachedLink>,
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_were: Option<Vec<String>>,
}

pub fn attached_across(before: &Attachments, after: &Attachments) -> (Attachments, Attachments) {
    (Attachments { notes_were: Some(after.notes.clone()), ..before.clone() }, Attachments { notes_were: Some(before.notes.clone()), ..after.clone() })
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AttachmentsOptions {
    pub trashed_notes: bool,
}

pub async fn attachments_of(db: &Db, place: &Place, record_id: &str, options: AttachmentsOptions) -> Result<Attachments, Error> {
    let args = [text(&place.sub_account_id), text(&place.account_id), text(record_id)];
    let notes = rows(
        db,
        &format!(
            "SELECT rn.note_id AS id FROM record_note_records rn
     JOIN record_notes n ON n.sub_account_id = rn.sub_account_id AND n.account_id = rn.account_id AND n.id = rn.note_id{}
     WHERE rn.sub_account_id = $1 AND rn.account_id = $2 AND rn.record_id = $3 ORDER BY 1",
            if options.trashed_notes { "" } else { " AND n.deleted_at IS NULL" }
        ),
        &args,
    )
    .await?;
    let links = rows(
        db,
        "SELECT id, CASE WHEN from_id = $3 THEN 'from' ELSE 'to' END AS side FROM record_links
     WHERE sub_account_id = $1 AND account_id = $2 AND (from_id = $3 OR to_id = $3) AND deleted_at IS NULL ORDER BY 1",
        &args,
    )
    .await?;
    let files = rows(db, "SELECT id FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND deleted_at IS NULL ORDER BY 1", &args).await?;
    Ok(Attachments {
        notes: notes.iter().map(|r| r.string("id")).collect(),
        links: links.iter().map(|r| AttachedLink { id: r.string("id"), side: if r.string("side") == "from" { LinkSide::From } else { LinkSide::To } }).collect(),
        files: files.iter().map(|r| r.string("id")).collect(),
        notes_were: None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedRecord {
    pub kind: String,
    pub id: String,
}

pub async fn linked_records(db: &Db, place: &Place, ids: &[String]) -> Result<IndexMap<String, Vec<LinkedRecord>>, Error> {
    let mut out: IndexMap<String, Vec<LinkedRecord>> = IndexMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let unique: Vec<String> = ids.iter().cloned().collect::<IndexSet<_>>().into_iter().collect();
    let found = rows(
        db,
        "SELECT x.record_id, o.id AS other_id, o.kind AS other_kind
       FROM record_links l
       CROSS JOIN LATERAL (VALUES (l.from_id, l.to_id), (l.to_id, l.from_id)) AS x(record_id, other)
       JOIN records o ON o.sub_account_id = l.sub_account_id AND o.account_id = l.account_id AND o.id = x.other AND o.deleted_at IS NULL
      WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.deleted_at IS NULL AND x.record_id = ANY ($3::uuid[])
        AND (l.from_id = ANY ($3::uuid[]) OR l.to_id = ANY ($3::uuid[]))
      ORDER BY l.created_at, l.id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::from(unique)],
    )
    .await?;
    for row in found {
        out.entry(row.string("record_id")).or_default().push(LinkedRecord { kind: row.string("other_kind"), id: row.string("other_id") });
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomaticLabel {
    pub id: String,
    pub first_is_from: bool,
}

pub async fn automatic_label(db: &Db, place: &Place, first: &str, second: &str) -> Result<Option<AutomaticLabel>, Error> {
    let found = one(
        db,
        "SELECT id, from_kind FROM link_labels WHERE sub_account_id = $1 AND account_id = $2 AND automatic AND deleted_at IS NULL
        AND ((from_kind = $3 AND to_kind = $4) OR (from_kind = $4 AND to_kind = $3))
      ORDER BY (from_kind = $3) DESC, id LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(first), text(second)],
    )
    .await?;
    Ok(found.map(|row| AutomaticLabel { id: row.string("id"), first_is_from: row.string("from_kind") == first }))
}

#[async_trait]
pub trait FileOwner: Send + Sync {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, file_id: Option<&str>) -> Result<bool, Error>;
    fn right(&self) -> Option<(String, RoleAction)> {
        None
    }
}

pub struct OwnedFile<'a> {
    pub owner_kind: &'a str,
    pub owner_id: &'a str,
    pub name: &'a str,
    pub content_type: &'a str,
    pub content: &'a [u8],
    pub created_by: CreatedBy,
}

pub async fn add_owned_file(db: &Db, place: &Place, store: &dyn FilePut, file: OwnedFile<'_>) -> Result<StoredFile, Error> {
    let id = new_id();
    let key = format!("{}/{}/{}/{}", place.sub_account_id, file.owner_kind, file.owner_id, id);
    store.put(db, place, &key, file.content).await?;
    let found = rows(
        db,
        "INSERT INTO owned_files (sub_account_id, account_id, id, owner_kind, owner_id, name, content_type, size, storage_key, created_by_kind, created_by_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING version",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            text(file.owner_kind),
            text(file.owner_id),
            text(js::slice(file.name, 0, Some(255))),
            text(file.content_type),
            Param::from(file.content.len()),
            text(&key),
            text(&file.created_by.kind),
            text(&file.created_by.id),
        ],
    )
    .await?;
    Ok(StoredFile { version: version_or(found.first(), 1), id })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Moved {
    pub notes: i64,
    pub links: i64,
    pub files: i64,
}

pub async fn move_attachments(db: &Db, place: &Place, from_id: &str, to_id: &str) -> Result<Moved, Error> {
    let from = attachments_of(db, place, from_id, AttachmentsOptions::default()).await?;
    let args = [text(&place.sub_account_id), text(&place.account_id), text(from_id), text(to_id)];
    db.execute(
        "INSERT INTO record_note_records (sub_account_id, account_id, note_id, record_id)
     SELECT sub_account_id, account_id, note_id, $4 FROM record_note_records WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3
     ON CONFLICT DO NOTHING",
        &args,
    )
    .await?;
    db.execute("DELETE FROM record_note_records WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3", &args[..3]).await?;
    let primaries = rows(
        db,
        "SELECT id FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
       AND ((primary_from AND from_id = $3 AND to_id <> $4) OR (primary_to AND to_id = $3 AND from_id <> $4))",
        &args,
    )
    .await?;
    let from_links = db
        .execute("UPDATE record_links SET from_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND from_id = $3 AND to_id <> $4 AND deleted_at IS NULL", &args)
        .await?;
    let to_links = db
        .execute("UPDATE record_links SET to_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND to_id = $3 AND from_id <> $4 AND deleted_at IS NULL", &args)
        .await?;
    db.execute(
        "UPDATE record_links l SET primary_from = l.primary_from AND l.from_id <> $3, primary_to = l.primary_to AND l.to_id <> $3, version = l.version + 1
     FROM records o
     WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.deleted_at IS NULL AND l.id = ANY ($4::uuid[])
       AND o.sub_account_id = l.sub_account_id AND o.account_id = l.account_id AND o.id = CASE WHEN l.from_id = $3 THEN l.to_id ELSE l.from_id END
       AND EXISTS (
         SELECT 1 FROM record_links p JOIN records po ON po.sub_account_id = p.sub_account_id AND po.account_id = p.account_id
           AND po.id = CASE WHEN p.from_id = $3 THEN p.to_id ELSE p.from_id END
         WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.deleted_at IS NULL AND NOT (p.id = ANY ($4::uuid[])) AND po.kind = o.kind
           AND ((p.primary_from AND p.from_id = $3) OR (p.primary_to AND p.to_id = $3)))",
        &[text(&place.sub_account_id), text(&place.account_id), text(to_id), Param::from(primaries.iter().map(|p| p.string("id")).collect::<Vec<_>>())],
    )
    .await?;
    db.execute("UPDATE record_files SET record_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND deleted_at IS NULL", &args).await?;
    Ok(Moved { notes: from.notes.len() as i64, links: (from_links + to_links) as i64, files: from.files.len() as i64 })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Erased {
    pub object_ids: Vec<String>,
    pub version: i64,
}

pub async fn erase_shared(db: &Db, place: &Place, record_id: &str) -> Result<Erased, Error> {
    let args = [text(&place.sub_account_id), text(&place.account_id), text(record_id)];
    let before = attachments_of(db, place, record_id, AttachmentsOptions::default()).await?;
    db.execute("UPDATE record_state SET owner_id = NULL, fields = '{}', updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3", &args).await?;
    db.execute("DELETE FROM custom_field_index WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3", &args).await?;
    db.execute("DELETE FROM record_followers WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3", &args).await?;
    db.execute("DELETE FROM record_tags WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3", &args).await?;
    db.execute(
        "UPDATE record_links SET deleted_at = coalesce(deleted_at, now()), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND (from_id = $3 OR to_id = $3)",
        &args,
    )
    .await?;
    let files = rows(
        db,
        "UPDATE record_files SET name = 'erased', deleted_at = coalesce(deleted_at, now()), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 RETURNING id, storage_key",
        &args,
    )
    .await?;
    if !files.is_empty() {
        db.execute(
            r"UPDATE record_file_blobs SET content = '\x'::bytea WHERE sub_account_id = $1 AND account_id = $2 AND storage_key = ANY ($3::text[])",
            &[text(&place.sub_account_id), text(&place.account_id), Param::from(files.iter().map(|f| f.string("storage_key")).collect::<Vec<_>>())],
        )
        .await?;
    }
    let notes = rows(db, "DELETE FROM record_note_records WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 RETURNING note_id", &args).await?;
    let lonely = rows(
        db,
        "UPDATE record_notes n SET body = '', deleted_at = coalesce(n.deleted_at, now()), version = n.version + 1
     WHERE n.sub_account_id = $1 AND n.account_id = $2 AND n.id = ANY ($3::uuid[])
       AND NOT EXISTS (SELECT 1 FROM record_note_records o WHERE o.sub_account_id = n.sub_account_id AND o.account_id = n.account_id AND o.note_id = n.id)
     RETURNING n.id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::from(notes.iter().map(|n| n.string("note_id")).collect::<Vec<_>>())],
    )
    .await?;
    let row = one(
        db,
        "UPDATE records SET deleted_at = coalesce(deleted_at, now()), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
        &args,
    )
    .await?;
    let object_ids: IndexSet<String> = lonely.iter().map(|n| n.string("id")).chain(files.iter().map(|f| f.string("id"))).chain(before.files).collect();
    Ok(Erased { object_ids: object_ids.into_iter().collect(), version: version_or(row.as_ref(), 0) })
}

pub async fn set_attachments(db: &Db, place: &Place, record_id: &str, wanted: &Attachments) -> Result<(), Error> {
    let base = || vec![text(&place.sub_account_id), text(&place.account_id), text(record_id)];
    let with = |extra: Vec<String>| {
        let mut args = base();
        args.push(Param::from(extra));
        args
    };
    match &wanted.notes_were {
        None => {
            db.execute(
                "DELETE FROM record_note_records WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND NOT (note_id = ANY ($4::uuid[]))",
                &with(wanted.notes.clone()),
            )
            .await?;
        }
        Some(were) => {
            let gone: Vec<String> = were.iter().filter(|id| !wanted.notes.contains(id)).cloned().collect();
            if !gone.is_empty() {
                db.execute("DELETE FROM record_note_records WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND note_id = ANY ($4::uuid[])", &with(gone)).await?;
            }
        }
    }
    if !wanted.notes.is_empty() {
        db.execute(
            "INSERT INTO record_note_records (sub_account_id, account_id, note_id, record_id)
       SELECT $1, $2, n.id, $3 FROM record_notes n WHERE n.sub_account_id = $1 AND n.account_id = $2 AND n.id = ANY ($4::uuid[])
       ON CONFLICT DO NOTHING",
            &with(wanted.notes.clone()),
        )
        .await?;
    }
    let ends = |side: LinkSide| wanted.links.iter().filter(|l| l.side == side).map(|l| l.id.clone()).collect::<Vec<_>>();
    db.execute(
        "UPDATE record_links SET from_id = $3 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($4::uuid[]) AND to_id <> $3 AND from_id <> $3",
        &with(ends(LinkSide::From)),
    )
    .await?;
    db.execute(
        "UPDATE record_links SET to_id = $3 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($4::uuid[]) AND from_id <> $3 AND to_id <> $3",
        &with(ends(LinkSide::To)),
    )
    .await?;
    db.execute(
        "UPDATE record_files SET record_id = $3 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($4::uuid[]) AND record_id <> $3",
        &with(wanted.files.clone()),
    )
    .await?;
    Ok(())
}
