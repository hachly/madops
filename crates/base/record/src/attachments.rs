// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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

use crate::access::may_do;
use crate::fields::hidden_file_fields;
use crate::util::{Place, db_of, one, rows, text};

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
    pub owner: Option<(&'a str, &'a str)>,
    pub created_by: CreatedBy,
}

pub async fn add_record_file(db: &Db, place: &Place, store: &dyn FilePut, file: RecordFile<'_>) -> Result<StoredFile, Error> {
    let id = new_id();
    let key = format!("{}/{}/{}", place.sub_account_id, file.record_id, id);
    store.put(db, place, &key, file.content).await?;
    link_record_file(db, place, &id, &key, file.content.len(), file.record_id, None, file.owner, file.name, file.content_type, file.created_by).await
}

#[allow(clippy::too_many_arguments)]
pub async fn link_record_file(db: &Db, place: &Place, id: &str, key: &str, size: usize, record_id: &str, field_id: Option<&str>, owner: Option<(&str, &str)>, name: &str, content_type: &str, created_by: CreatedBy) -> Result<StoredFile, Error> {
    let found = rows(
        db,
        "INSERT INTO record_files (sub_account_id, account_id, id, record_id, name, content_type, size, storage_key, created_by_kind, created_by_id, field_id, owner_kind, owner_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) RETURNING version",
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
            field_id.map_or(Param::Null, text),
            owner.map_or(Param::Null, |(kind, _)| text(kind)),
            owner.map_or(Param::Null, |(_, id)| text(id)),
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
    #[serde(skip)]
    primary: (bool, bool),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrimaryEnds {
    pub id: String,
    pub from: bool,
    pub to: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachments {
    pub notes: Vec<String>,
    pub links: Vec<AttachedLink>,
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folders: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversations: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_were: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primaries: Option<Vec<PrimaryEnds>>,
}

pub fn attached_across(before: [Attachments; 2], after: [Attachments; 2]) -> [(Attachments, Attachments); 2] {
    let ends = |of: &[Attachments; 2]| of.iter().flat_map(|a| &a.links).map(|l| (l.id.clone(), l.primary)).collect::<IndexMap<_, _>>();
    let (was, is) = (ends(&before), ends(&after));
    let changed = |state: &IndexMap<String, (bool, bool)>| {
        Some(state.iter().filter(|(id, _)| was.get(*id).zip(is.get(*id)).is_some_and(|(was, is)| was != is)).map(|(id, (from, to))| PrimaryEnds { id: id.clone(), from: *from, to: *to }).collect())
    };
    let ([keep, other], [kept, merged]) = (before, after);
    [(keep, kept), (other, merged)].map(|(before, after)| {
        (
            Attachments { notes_were: Some(after.notes.clone()), primaries: changed(&was), ..before.clone() },
            Attachments { notes_were: Some(before.notes), primaries: changed(&is), ..after },
        )
    })
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AttachmentsOptions {
    pub trashed_notes: bool,
    pub folders_and_conversations: bool,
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
        "SELECT id, CASE WHEN from_id = $3 THEN 'from' ELSE 'to' END AS side, primary_from, primary_to FROM record_links
     WHERE sub_account_id = $1 AND account_id = $2 AND (from_id = $3 OR to_id = $3) AND deleted_at IS NULL ORDER BY 1",
        &args,
    )
    .await?;
    let files = rows(db, "SELECT id FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND deleted_at IS NULL ORDER BY 1", &args).await?;
    let (mut folders, mut conversations) = (None, None);
    if options.folders_and_conversations {
        for (table, ids) in [("record_file_folders", &mut folders), ("conversation_links", &mut conversations)] {
            let found = rows(db, &format!("SELECT id FROM {table} WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 ORDER BY 1"), &args).await?;
            *ids = Some(found.iter().map(|r| r.string("id")).collect::<Vec<_>>());
        }
    }
    Ok(Attachments {
        notes: notes.iter().map(|r| r.string("id")).collect(),
        links: links
            .iter()
            .map(|r| AttachedLink {
                id: r.string("id"),
                side: if r.string("side") == "from" { LinkSide::From } else { LinkSide::To },
                primary: (r.bool("primary_from") == Some(true), r.bool("primary_to") == Some(true)),
            })
            .collect(),
        files: files.iter().map(|r| r.string("id")).collect(),
        folders,
        conversations,
        notes_were: None,
        primaries: None,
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
       CROSS JOIN LATERAL (
         SELECT r.id, r.kind FROM records r WHERE r.sub_account_id = l.sub_account_id AND r.account_id = l.account_id AND r.id = x.other AND r.deleted_at IS NULL OFFSET 0
       ) o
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
    async fn opens(&self, ctx: &Ctx, place: &Place, files: &[(String, String)]) -> Result<HashSet<String>, Error> {
        let mut out = HashSet::new();
        for (owner_id, file_id) in files {
            if self.can_open(ctx, place, owner_id, Some(file_id)).await? {
                out.insert(file_id.clone());
            }
        }
        Ok(out)
    }
    fn right(&self) -> Option<(String, RoleAction)> {
        None
    }
}

pub struct RightOwner(pub &'static str);

#[async_trait]
impl FileOwner for RightOwner {
    async fn can_open(&self, _ctx: &Ctx, _place: &Place, _owner_id: &str, _file_id: Option<&str>) -> Result<bool, Error> {
        Ok(true)
    }

    fn right(&self) -> Option<(String, RoleAction)> {
        Some((self.0.to_owned(), RoleAction::View))
    }
}

pub const NOTE_FILES: &str = "note";
pub const PORTAL_FILES: &str = "member";

pub async fn hidden_files(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<HashSet<String>, Error> {
    let mut out = HashSet::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let found = rows(
        db_of(ctx)?,
        &format!(
            "SELECT f.id, f.field_id, r.kind,
            coalesce(f.owner_kind, CASE WHEN f.note_id IS NOT NULL THEN '{NOTE_FILES}' WHEN f.created_by_kind = 'member' THEN '{PORTAL_FILES}' END) AS owner_kind,
            coalesce(f.owner_id, f.note_id, f.record_id) AS owner_id
       FROM record_files f JOIN records r ON r.sub_account_id = f.sub_account_id AND r.account_id = f.account_id AND r.id = f.record_id
      WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = ANY ($3::uuid[])"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(ids)],
    )
    .await?;
    let mut fields: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut owned: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for row in &found {
        if let Some(field_id) = row.str("field_id") {
            let kind = row.string("kind");
            if !fields.contains_key(&kind) {
                fields.insert(kind.clone(), hidden_file_fields(ctx, place, &kind).await?);
            }
            if fields[&kind].contains(&field_id) {
                out.insert(row.string("id"));
            }
        }
        if let Some(kind) = row.str("owner_kind") {
            owned.entry(kind).or_default().push((row.string("owner_id"), row.string("id")));
        }
    }
    let owners = ctx.services.seams().keyed::<dyn FileOwner>();
    for (kind, files) in owned {
        let open = match owners.get(&kind) {
            Some(owner) if role_opens(ctx, place, owner.as_ref()).await? => owner.opens(ctx, place, &files).await?,
            _ => HashSet::new(),
        };
        out.extend(files.into_iter().map(|(_, id)| id).filter(|id| !open.contains(id)));
    }
    Ok(out)
}

async fn role_opens(ctx: &Ctx, place: &Place, owner: &dyn FileOwner) -> Result<bool, Error> {
    match owner.right() {
        Some((module, action)) => may_do(ctx, place, &module, action).await,
        None => Ok(true),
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

pub fn owned_file_key(place: &Place, owner_kind: &str, owner_id: &str, id: &str) -> String {
    format!("{}/{owner_kind}/{owner_id}/{id}", place.sub_account_id)
}

pub async fn add_owned_file(db: &Db, place: &Place, store: &dyn FilePut, file: OwnedFile<'_>) -> Result<StoredFile, Error> {
    add_owned_file_as(db, place, store, new_id(), file).await
}

pub async fn add_owned_file_as(db: &Db, place: &Place, store: &dyn FilePut, id: String, file: OwnedFile<'_>) -> Result<StoredFile, Error> {
    let key = owned_file_key(place, file.owner_kind, file.owner_id, &id);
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

const DOUBLES: &str = "SELECT DISTINCT ON (l.id) l.id AS behind, k.id AS stays, CASE WHEN l.from_id = $3 THEN l.primary_to ELSE l.primary_from END AS primary_there,
              CASE WHEN l.from_id = $3 THEN l.primary_from ELSE l.primary_to END AND NOT CASE WHEN k.from_id = $4 THEN k.primary_from ELSE k.primary_to END AS primary_here
       FROM record_links l
       JOIN link_labels b ON b.sub_account_id = l.sub_account_id AND b.account_id = l.account_id AND b.id = l.label_id
       JOIN record_links k ON k.sub_account_id = l.sub_account_id AND k.account_id = l.account_id AND k.label_id = l.label_id AND k.deleted_at IS NULL
        AND ((l.from_id = $3 AND k.from_id = $4 AND k.to_id = l.to_id) OR (l.to_id = $3 AND k.to_id = $4 AND k.from_id = l.from_id)
          OR (b.from_kind = b.to_kind AND lower(b.name) = lower(b.other_name)
            AND ((l.from_id = $3 AND k.to_id = $4 AND k.from_id = l.to_id) OR (l.to_id = $3 AND k.from_id = $4 AND k.to_id = l.from_id))))
      WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.deleted_at IS NULL AND (l.from_id = $3 OR l.to_id = $3)
      ORDER BY l.id, k.created_at, k.id";

pub async fn doubles_of(db: &Db, place: &Place, from_id: &str, to_id: &str) -> Result<Vec<Row>, Error> {
    rows(db, DOUBLES, &[text(&place.sub_account_id), text(&place.account_id), text(from_id), text(to_id)]).await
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
    let doubles = doubles_of(db, place, from_id, to_id).await?;
    for double in &doubles {
        let (here, there) = (double.bool("primary_here") == Some(true), double.bool("primary_there") == Some(true));
        if here || there {
            db.execute(
                "UPDATE record_links SET primary_from = primary_from OR CASE WHEN from_id = $3 THEN $5::boolean ELSE $6::boolean END, primary_to = primary_to OR CASE WHEN to_id = $3 THEN $5::boolean ELSE $6::boolean END, version = version + 1
                  WHERE sub_account_id = $1 AND account_id = $2 AND id = $4",
                &[text(&place.sub_account_id), text(&place.account_id), text(to_id), text(double.string("stays")), Param::from(here), Param::from(there)],
            )
            .await?;
            db.execute(
                "UPDATE record_links SET primary_from = primary_from AND from_id = $3, primary_to = primary_to AND to_id = $3, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $4",
                &[text(&place.sub_account_id), text(&place.account_id), text(from_id), text(double.string("behind"))],
            )
            .await?;
        }
    }
    let moving: Vec<Param> = args.iter().cloned().chain([Param::from(doubles.iter().map(|d| d.string("behind")).collect::<Vec<_>>())]).collect();
    let primaries = rows(
        db,
        "SELECT id FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND NOT (id = ANY ($5::uuid[]))
       AND ((primary_from AND from_id = $3 AND to_id <> $4) OR (primary_to AND to_id = $3 AND from_id <> $4))",
        &moving,
    )
    .await?;
    let took_over = doubles.iter().filter(|d| d.bool("primary_here") == Some(true)).map(|d| d.string("stays"));
    let primaries: Vec<String> = primaries.iter().map(|p| p.string("id")).chain(took_over).collect();
    let from_links = db
        .execute(
            "UPDATE record_links SET from_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND from_id = $3 AND to_id <> $4 AND deleted_at IS NULL AND NOT (id = ANY ($5::uuid[]))",
            &moving,
        )
        .await?;
    let to_links = db
        .execute("UPDATE record_links SET to_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND to_id = $3 AND from_id <> $4 AND deleted_at IS NULL AND NOT (id = ANY ($5::uuid[]))", &moving)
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
        &[text(&place.sub_account_id), text(&place.account_id), text(to_id), Param::from(primaries)],
    )
    .await?;
    db.execute("UPDATE record_files SET record_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND deleted_at IS NULL", &args).await?;
    Ok(Moved { notes: from.notes.len() as i64, links: (from_links + to_links) as i64, files: from.files.len() as i64 })
}

pub async fn move_folders_and_conversations(db: &Db, place: &Place, from_id: &str, to_id: &str) -> Result<(), Error> {
    let args = [text(&place.sub_account_id), text(&place.account_id), text(from_id), text(to_id)];
    db.execute("UPDATE record_file_folders SET record_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3", &args).await?;
    db.execute(
        "UPDATE conversation_links l SET record_id = $4 WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.record_id = $3 AND l.deleted_at IS NULL
       AND NOT EXISTS (SELECT 1 FROM conversation_links k WHERE k.sub_account_id = $1 AND k.account_id = $2 AND k.record_id = $4 AND k.deleted_at IS NULL
         AND k.conversation_id = l.conversation_id AND k.message_ids IS NOT DISTINCT FROM l.message_ids)",
        &args,
    )
    .await?;
    Ok(())
}

async fn set_primaries(db: &Db, place: &Place, wanted: &[PrimaryEnds]) -> Result<(), Error> {
    let ids = |of: fn(&PrimaryEnds) -> bool| Param::from(wanted.iter().filter(|p| of(p)).map(|p| p.id.clone()).collect::<Vec<_>>());
    let args = [text(&place.sub_account_id), text(&place.account_id), ids(|_| true), ids(|p| p.from), ids(|p| p.to)];
    db.execute("SELECT 1 FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY id FOR UPDATE", &args[..3]).await?;
    let free = |end: &str, other: &str| {
        format!(
            "NOT EXISTS (
         SELECT 1 FROM record_links p
           JOIN records po ON po.sub_account_id = p.sub_account_id AND po.account_id = p.account_id AND po.id = CASE WHEN p.from_id = l.{end} THEN p.to_id ELSE p.from_id END
           JOIN records o ON o.sub_account_id = l.sub_account_id AND o.account_id = l.account_id AND o.id = l.{other} AND o.kind = po.kind
         WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.deleted_at IS NULL AND NOT (p.id = ANY ($3::uuid[]))
           AND ((p.primary_from AND p.from_id = l.{end}) OR (p.primary_to AND p.to_id = l.{end})))"
        )
    };
    db.execute(
        &format!(
            "UPDATE record_links k SET primary_from = w.of_from, primary_to = w.of_to, version = k.version + 1
     FROM (SELECT l.id, l.id = ANY ($4::uuid[]) AND {} AS of_from, l.id = ANY ($5::uuid[]) AND {} AS of_to
             FROM record_links l WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.id = ANY ($3::uuid[]) AND l.deleted_at IS NULL) w
     WHERE k.sub_account_id = $1 AND k.account_id = $2 AND k.id = w.id AND (k.primary_from, k.primary_to) IS DISTINCT FROM (w.of_from, w.of_to)",
            free("from_id", "to_id"),
            free("to_id", "from_id")
        ),
        &args,
    )
    .await?;
    Ok(())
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
    if let Some(primaries) = wanted.primaries.as_deref().filter(|p| !p.is_empty()) {
        set_primaries(db, place, primaries).await?;
    }
    db.execute(
        "UPDATE record_files SET record_id = $3 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($4::uuid[]) AND record_id <> $3",
        &with(wanted.files.clone()),
    )
    .await?;
    for (table, ids) in [("record_file_folders", &wanted.folders), ("conversation_links", &wanted.conversations)] {
        if let Some(ids) = ids {
            db.execute(&format!("UPDATE {table} SET record_id = $3 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($4::uuid[]) AND record_id <> $3"), &with(ids.clone())).await?;
        }
    }
    Ok(())
}
