// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::context::Ctx;
use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::ids::new_id;
use serde_json::{Value, json};

use crate::fields::{FieldDef, index_type_of, load_field};
use crate::util::{Place, changed, iso, lock_key, one, row_version, rows, text};

pub struct NewField<'a> {
    pub kind: &'a str,
    pub key: &'a str,
    pub name: &'a str,
    pub type_: &'a str,
    pub folder_id: &'a str,
    pub required: bool,
    pub options: &'a [String],
}

pub async fn add_field(db: &Db, place: &Place, field: NewField<'_>) -> Result<FieldDef, Error> {
    let id = new_id();
    db.query(
        "INSERT INTO custom_fields (sub_account_id, account_id, id, kind, index_type) VALUES ($1, $2, $3, $4, $5)",
        &[text(&place.sub_account_id), text(&place.account_id), text(&id), text(field.kind), text(index_type_of(field.type_))],
    )
    .await?;
    db.query(
        "INSERT INTO field_definitions (sub_account_id, account_id, id, kind, key, name, type, folder_id, required, options)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::jsonb)",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            text(field.kind),
            text(field.key),
            text(field.name),
            text(field.type_),
            text(field.folder_id),
            Param::from(field.required),
            Param::json(&json!(field.options)),
        ],
    )
    .await?;
    load_field(db, place, &id, false).await?.ok_or_else(|| Error::other("a new field came back empty"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct FolderRow {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub position: i64,
    pub is_default: bool,
    pub deleted_at: Option<String>,
    pub version: i64,
}

pub const FOLDER_COLUMNS: &str = "id, kind, name, position, is_default, deleted_at, version";

pub fn to_folder(row: &Row) -> FolderRow {
    FolderRow {
        id: row.string("id"),
        kind: row.string("kind"),
        name: row.string("name"),
        position: row.i64("position").unwrap_or(0),
        is_default: row.bool("is_default").unwrap_or(false),
        deleted_at: iso(&row.value("deleted_at")),
        version: row_version(row, "version"),
    }
}

pub fn folder_snapshot(f: &FolderRow) -> Value {
    json!({ "id": f.id, "kind": f.kind, "name": f.name, "position": f.position, "isDefault": f.is_default, "deletedAt": f.deleted_at })
}

pub async fn load_folders(db: &Db, place: &Place, kind: &str, deleted: bool) -> Result<Vec<FolderRow>, Error> {
    let found = rows(
        db,
        &format!(
            "SELECT {FOLDER_COLUMNS} FROM field_folders WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 {}
       ORDER BY is_default DESC, position, name",
            if deleted { "" } else { "AND deleted_at IS NULL" }
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(kind)],
    )
    .await?;
    Ok(found.iter().map(to_folder).collect())
}

pub async fn add_folder(db: &Db, place: &Place, kind: &str, name: &str) -> Result<FolderRow, Error> {
    let last = one(db, "SELECT max(position) AS p FROM field_folders WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3", &[text(&place.sub_account_id), text(&place.account_id), text(kind)]).await?;
    let position = last.and_then(|r| r.i64("p")).unwrap_or(0) + 1;
    let made = one(
        db,
        &format!("INSERT INTO field_folders (sub_account_id, account_id, id, kind, name, position) VALUES ($1, $2, $3, $4, $5, $6) RETURNING {FOLDER_COLUMNS}"),
        &[text(&place.sub_account_id), text(&place.account_id), text(new_id()), text(kind), text(name), Param::from(position)],
    )
    .await?;
    made.as_ref().map(to_folder).ok_or_else(|| Error::other("a new folder came back empty"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinkLabel {
    pub id: String,
    pub name: String,
    pub other_name: String,
    pub from_kind: String,
    pub to_kind: String,
    pub from_many: bool,
    pub to_many: bool,
    pub automatic: bool,
    pub deleted_at: Option<String>,
    pub version: i64,
}

const LABEL_COLUMNS: &str = "id, name, other_name, from_kind, to_kind, from_many, to_many, automatic, deleted_at, version";

fn to_label(r: &Row) -> LinkLabel {
    LinkLabel {
        id: r.string("id"),
        name: r.string("name"),
        other_name: r.string("other_name"),
        from_kind: r.string("from_kind"),
        to_kind: r.string("to_kind"),
        from_many: r.bool("from_many").unwrap_or(false),
        to_many: r.bool("to_many").unwrap_or(false),
        automatic: r.bool("automatic").unwrap_or(false),
        deleted_at: iso(&r.value("deleted_at")),
        version: row_version(r, "version"),
    }
}

pub fn link_label_snapshot(l: &LinkLabel) -> Value {
    json!({
        "id": l.id, "name": l.name, "otherName": l.other_name, "fromKind": l.from_kind, "toKind": l.to_kind,
        "fromMany": l.from_many, "toMany": l.to_many, "automatic": l.automatic, "deletedAt": l.deleted_at,
    })
}

pub async fn load_link_label(db: &Db, place: &Place, id: &str) -> Result<Option<LinkLabel>, Error> {
    let row = one(db, &format!("SELECT {LABEL_COLUMNS} FROM link_labels WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
    Ok(row.as_ref().map(to_label))
}

pub async fn link_labels_between(db: &Db, place: &Place, a: &str, b: &str) -> Result<Vec<LinkLabel>, Error> {
    let found = rows(
        db,
        &format!(
            "SELECT {LABEL_COLUMNS} FROM link_labels WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
         AND ((from_kind = $3 AND to_kind = $4) OR (from_kind = $4 AND to_kind = $3)) ORDER BY lower(name), id"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(a), text(b)],
    )
    .await?;
    Ok(found.iter().map(to_label).collect())
}

pub struct NewLinkLabel<'a> {
    pub name: &'a str,
    pub other_name: &'a str,
    pub from_kind: &'a str,
    pub to_kind: &'a str,
    pub automatic: bool,
}

pub async fn add_link_label(db: &Db, place: &Place, label: NewLinkLabel<'_>) -> Result<LinkLabel, Error> {
    let made = one(
        db,
        &format!("INSERT INTO link_labels (sub_account_id, account_id, id, name, other_name, from_kind, to_kind, automatic) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING {LABEL_COLUMNS}"),
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(new_id()),
            text(label.name),
            text(label.other_name),
            text(label.from_kind),
            text(label.to_kind),
            Param::from(label.automatic),
        ],
    )
    .await?;
    made.as_ref().map(to_label).ok_or_else(|| Error::other("a new link label came back empty"))
}

pub async fn lock_standard_link_label(db: &Db, place: &Place, from_kind: &str, to_kind: &str) -> Result<(), Error> {
    let mut kinds = [from_kind, to_kind];
    kinds.sort_by(|a, b| madops_base_shared::js::cmp16(a, b));
    lock_key(db, &["record-core.standard-label", &place.sub_account_id, kinds[0], kinds[1]]).await
}

pub async fn standard_link_label(ctx: &Ctx, db: &Db, place: &Place, name: &str, other_name: &str, from_kind: &str, to_kind: &str) -> Result<LinkLabel, Error> {
    lock_standard_link_label(db, place, from_kind, to_kind).await?;
    let labels = link_labels_between(db, place, from_kind, to_kind).await?;
    let found = labels.iter().find(|l| l.automatic).cloned().or_else(|| {
        let mut sorted = labels.clone();
        sorted.sort_by(|a, b| crate::helpers::locale_compare(&a.id, &b.id));
        sorted.into_iter().next()
    });
    if let Some(found) = found {
        return Ok(found);
    }
    let made = add_link_label(db, place, NewLinkLabel { name, other_name, from_kind, to_kind, automatic: true }).await?;
    changed(ctx, "link-label", &made.id, None, (&link_label_snapshot(&made), made.version));
    Ok(made)
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinkRow {
    pub id: String,
    pub from_id: String,
    pub to_id: String,
    pub label_id: String,
    pub deleted_at: Option<String>,
    pub version: i64,
}

pub fn link_snapshot(l: &LinkRow) -> Value {
    json!({ "id": l.id, "fromId": l.from_id, "toId": l.to_id, "labelId": l.label_id, "deletedAt": l.deleted_at })
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinkToKind {
    pub link: LinkRow,
    pub other_id: String,
}

pub async fn links_to_kind(db: &Db, place: &Place, record_id: &str, kind: &str) -> Result<Vec<LinkToKind>, Error> {
    let found = rows(
        db,
        "SELECT l.id, l.from_id, l.to_id, l.label_id, l.version FROM record_links l
     CROSS JOIN LATERAL (SELECT 1 FROM records r WHERE r.sub_account_id = l.sub_account_id AND r.account_id = l.account_id AND r.id = CASE WHEN l.from_id = $3 THEN l.to_id ELSE l.from_id END AND r.kind = $4 OFFSET 0) o
     WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.deleted_at IS NULL AND (l.from_id = $3 OR l.to_id = $3)
     ORDER BY l.created_at, l.id FOR UPDATE OF l",
        &[text(&place.sub_account_id), text(&place.account_id), text(record_id), text(kind)],
    )
    .await?;
    Ok(found
        .iter()
        .map(|r| {
            let from_id = r.string("from_id");
            let to_id = r.string("to_id");
            let other_id = if from_id == record_id { to_id.clone() } else { from_id.clone() };
            LinkToKind { link: LinkRow { id: r.string("id"), from_id, to_id, label_id: r.string("label_id"), deleted_at: None, version: row_version(r, "version") }, other_id }
        })
        .collect())
}

pub async fn remove_links(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<LinkRow>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let gone = rows(
        db,
        "UPDATE record_links SET deleted_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL
     RETURNING id, from_id, to_id, label_id, deleted_at, version",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(ids)],
    )
    .await?;
    Ok(gone
        .iter()
        .map(|r| LinkRow { id: r.string("id"), from_id: r.string("from_id"), to_id: r.string("to_id"), label_id: r.string("label_id"), deleted_at: iso(&r.value("deleted_at")), version: row_version(r, "version") })
        .collect())
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewLink {
    pub from_id: String,
    pub to_id: String,
    pub label_id: String,
}

pub async fn add_links(db: &Db, place: &Place, links: &[NewLink]) -> Result<Vec<LinkRow>, Error> {
    if links.is_empty() {
        return Ok(Vec::new());
    }
    let set: Vec<Value> = links.iter().map(|l| json!({ "id": new_id(), "from_id": l.from_id, "to_id": l.to_id, "label_id": l.label_id })).collect();
    let made = rows(
        db,
        "INSERT INTO record_links (sub_account_id, account_id, id, from_id, to_id, label_id)
     SELECT $1, $2, x.id, x.from_id, x.to_id, x.label_id FROM jsonb_to_recordset($3::jsonb) AS x(id uuid, from_id uuid, to_id uuid, label_id uuid)
     RETURNING id, from_id, to_id, label_id, version",
        &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(set))],
    )
    .await?;
    Ok(made
        .iter()
        .map(|r| LinkRow { id: r.string("id"), from_id: r.string("from_id"), to_id: r.string("to_id"), label_id: r.string("label_id"), deleted_at: None, version: row_version(r, "version") })
        .collect())
}
