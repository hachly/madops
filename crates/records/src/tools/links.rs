// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, same_value};
use madops_base::kit::{NamedBy, names_id};
use madops_base::record::{
    EXAMPLE_ID, ID, LinkTarget, Place, RECORD_ID, RECORD_KIND, RecordInfo, VisibleOptions, changed, configuration, db_of, find_records, hooks_of, invalid, iso, kind_spec, not_found,
    names_shown, one, place_of, record_tool, require_kind_right, row_version, rows, seen_ids, take_records, text, visible_record,
};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::schemas::{conversation_link, link, link_label};
use crate::types::Records;
use madops_base::json::str_of;

#[derive(Clone, Debug, PartialEq)]
pub struct LabelRow {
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

fn to_label(r: &Row) -> LabelRow {
    LabelRow {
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

fn label_out(l: &LabelRow) -> Value {
    json!({
        "id": l.id,
        "name": l.name,
        "otherName": l.other_name,
        "fromKind": l.from_kind,
        "toKind": l.to_kind,
        "fromMany": l.from_many,
        "toMany": l.to_many,
        "automatic": l.automatic,
    })
}

fn label_snapshot(l: &LabelRow) -> Value {
    let mut out = label_out(l);
    if let Some(map) = out.as_object_mut() {
        map.insert("deletedAt".into(), l.deleted_at.clone().map_or(Value::Null, Value::String));
    }
    out
}

fn place_params(place: &Place) -> [Param; 2] {
    [text(&place.sub_account_id), text(&place.account_id)]
}

pub async fn load_label(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<LabelRow>, Error> {
    let row = one(
        db,
        &format!("SELECT {LABEL_COLUMNS} FROM link_labels WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" }),
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(row.as_ref().map(to_label))
}

fn log_label(ctx: &Ctx, before: Option<&LabelRow>, after: &LabelRow) {
    let was = before.map(|b| (label_snapshot(b), b.version));
    changed(ctx, "link-label", &after.id, was.as_ref().map(|(v, n)| (v, *n)), (&label_snapshot(after), after.version));
}

async fn label_name_free(db: &Db, place: &Place, from_kind: &str, to_kind: &str, name: &str, except: Option<&str>) -> Result<(), Error> {
    let clash = one(
        db,
        "SELECT id, name FROM link_labels WHERE sub_account_id = $1 AND account_id = $2 AND from_kind = $3 AND to_kind = $4 AND lower(name) = lower($5) AND deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(from_kind), text(to_kind), text(name)],
    )
    .await?;
    if let Some(clash) = clash {
        if Some(clash.string("id").as_str()) != except {
            return Err(invalid("name", format!("A label named \"{}\" already joins these kinds.", clash.string("name"))).into());
        }
    }
    Ok(())
}

struct LabelNext {
    name: Value,
    other_name: Value,
    from_many: Value,
    to_many: Value,
    automatic: Value,
    deleted_at: Value,
}

impl LabelNext {
    fn of(l: &LabelRow) -> Self {
        Self {
            name: Value::String(l.name.clone()),
            other_name: Value::String(l.other_name.clone()),
            from_many: Value::Bool(l.from_many),
            to_many: Value::Bool(l.to_many),
            automatic: Value::Bool(l.automatic),
            deleted_at: l.deleted_at.clone().map_or(Value::Null, Value::String),
        }
    }
}

async fn write_label(db: &Db, place: &Place, id: &str, l: &LabelNext) -> Result<LabelRow, Error> {
    let saved = one(
        db,
        &format!(
            "UPDATE link_labels SET name = $4, other_name = $5, from_many = $6, to_many = $7, automatic = $8, deleted_at = $9, version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {LABEL_COLUMNS}"
        ),
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(id),
            Param::from_value(&l.name),
            Param::from_value(&l.other_name),
            Param::from_value(&l.from_many),
            Param::from_value(&l.to_many),
            Param::from_value(&l.automatic),
            Param::from_value(&l.deleted_at),
        ],
    )
    .await?;
    saved.as_ref().map(to_label).ok_or_else(|| Error::other("Cannot read properties of undefined (reading 'id')"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    From,
    To,
}

impl Side {
    fn as_str(self) -> &'static str {
        match self {
            Self::From => "from",
            Self::To => "to",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinkRow {
    pub id: String,
    pub from_id: String,
    pub to_id: String,
    pub label_id: String,
    pub primary_from: bool,
    pub primary_to: bool,
    pub deleted_at: Option<String>,
    pub version: i64,
}

const LINK_COLUMNS: &str = "id, from_id, to_id, label_id, primary_from, primary_to, deleted_at, version";

fn to_link(r: &Row) -> LinkRow {
    LinkRow {
        id: r.string("id"),
        from_id: r.string("from_id"),
        to_id: r.string("to_id"),
        label_id: r.string("label_id"),
        primary_from: r.bool("primary_from").unwrap_or(false),
        primary_to: r.bool("primary_to").unwrap_or(false),
        deleted_at: iso(&r.value("deleted_at")),
        version: row_version(r, "version"),
    }
}

fn primary_on(l: &LinkRow, side: Side) -> bool {
    match side {
        Side::From => l.primary_from,
        Side::To => l.primary_to,
    }
}

fn side_of(l: &LinkRow, record_id: &str) -> Side {
    if l.from_id == record_id { Side::From } else { Side::To }
}

fn primary_for(l: &LinkRow) -> Vec<String> {
    let mut out = Vec::new();
    if l.primary_from {
        out.push(l.from_id.clone());
    }
    if l.primary_to {
        out.push(l.to_id.clone());
    }
    out
}

fn link_out(l: &LinkRow) -> Value {
    json!({ "id": l.id, "fromId": l.from_id, "toId": l.to_id, "labelId": l.label_id, "primaryFor": primary_for(l) })
}

fn link_snapshot(l: &LinkRow) -> Value {
    let mut out = link_out(l);
    if let Some(map) = out.as_object_mut() {
        map.insert("primaryFrom".into(), Value::Bool(l.primary_from));
        map.insert("primaryTo".into(), Value::Bool(l.primary_to));
        map.insert("deletedAt".into(), l.deleted_at.clone().map_or(Value::Null, Value::String));
    }
    out
}

pub async fn load_link(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<LinkRow>, Error> {
    let row = one(
        db,
        &format!("SELECT {LINK_COLUMNS} FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" }),
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(row.as_ref().map(to_link))
}

fn log_link(ctx: &Ctx, before: Option<&LinkRow>, after: &LinkRow) {
    let was = before.map(|b| (link_snapshot(b), b.version));
    changed(ctx, "link", &after.id, was.as_ref().map(|(v, n)| (v, *n)), (&link_snapshot(after), after.version));
}

fn undefined_link() -> Error {
    Error::other("Cannot read properties of undefined (reading 'id')")
}

async fn set_link_deleted(db: &Db, place: &Place, id: &str, deleted_at: &Value) -> Result<LinkRow, Error> {
    let saved = one(
        db,
        &format!("UPDATE record_links SET deleted_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {LINK_COLUMNS}"),
        &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::from_value(deleted_at)],
    )
    .await?;
    saved.as_ref().map(to_link).ok_or_else(undefined_link)
}

async fn set_link_primary(db: &Db, place: &Place, id: &str, side: Side, primary: bool) -> Result<LinkRow, Error> {
    let saved = one(
        db,
        &format!(
            "UPDATE record_links SET primary_{} = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {LINK_COLUMNS}",
            side.as_str()
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::from(primary)],
    )
    .await?;
    saved.as_ref().map(to_link).ok_or_else(undefined_link)
}

async fn primary_links(db: &Db, place: &Place, record_id: &str, kind: &str, except: Option<&str>) -> Result<Vec<LinkRow>, Error> {
    let columns: Vec<String> = LINK_COLUMNS.split(", ").map(|c| format!("l.{c}")).collect();
    let found = rows(
        db,
        &format!(
            "SELECT {} FROM record_links l
       JOIN records o ON o.sub_account_id = l.sub_account_id AND o.account_id = l.account_id
         AND o.id = CASE WHEN l.from_id = $3 THEN l.to_id ELSE l.from_id END AND o.kind = $4
       WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.deleted_at IS NULL AND l.id IS DISTINCT FROM $5
         AND ((l.primary_from AND l.from_id = $3) OR (l.primary_to AND l.to_id = $3))
       ORDER BY l.id FOR UPDATE OF l",
            columns.join(", ")
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(record_id), text(kind), except.map_or(Param::Null, text)],
    )
    .await?;
    Ok(found.iter().map(to_link).collect())
}

fn symmetric(l: &LabelRow) -> bool {
    l.from_kind == l.to_kind && js::to_lower(&l.name) == js::to_lower(&l.other_name)
}

async fn taken(db: &Db, place: &Place, label: &LabelRow, record_id: &str, sides: &[&str], except: Option<&str>) -> Result<bool, Error> {
    let tests: Vec<String> = sides.iter().map(|s| format!("{s} = $4")).collect();
    let found = one(
        db,
        &format!(
            "SELECT count(*) AS n FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND label_id = $3 AND deleted_at IS NULL
         AND id IS DISTINCT FROM $5 AND ({})",
            tests.join(" OR ")
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(&label.id), text(record_id), except.map_or(Param::Null, text)],
    )
    .await?;
    Ok(found.as_ref().map_or(0, |r| row_version(r, "n")) > 0)
}

async fn check_sides(db: &Db, place: &Place, label: &LabelRow, from: &RecordInfo, to: &RecordInfo, except: Option<&str>, seen_by: Option<&Ctx>) -> Result<(), Error> {
    let both = symmetric(label);
    for (record, many, side) in [(from, label.from_many, "from_id"), (to, label.to_many, "to_id")] {
        if many {
            continue;
        }
        let sides: Vec<&str> = if both { vec!["from_id", "to_id"] } else { vec![side] };
        if taken(db, place, label, &record.id, &sides, except).await? {
            let name = match seen_by {
                None => None,
                Some(seen_by) => names_shown(seen_by, place, std::slice::from_ref(&record.id)).await?.get(&record.id).cloned(),
            }
            .unwrap_or_else(|| "This Record".to_owned());
            return Err(invalid(
                "labelId",
                format!(
                    "{name} already has a {} link, and the label \"{}\" takes only one.",
                    if side == "from_id" { &label.other_name } else { &label.name },
                    label.name
                ),
            )
            .into());
        }
    }
    Ok(())
}

fn id_of(input: &Value, key: &str) -> String {
    str_of(input, key).unwrap_or("").to_owned()
}

fn bool_of(input: &Value, key: &str) -> Option<bool> {
    input.get(key).and_then(Value::as_bool)
}

async fn now_iso(db: &Db) -> Result<String, Error> {
    Ok(iso_ms(database_now(db).await?))
}

async fn label_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let name = id_of(&input, "name");
    let from_kind = id_of(&input, "fromKind");
    let to_kind = id_of(&input, "toKind");
    label_name_free(db, &place, &from_kind, &to_kind, &name, None).await?;
    let other_name = str_of(&input, "otherName").map_or_else(|| name.clone(), str::to_owned);
    let made = one(
        db,
        &format!(
            "INSERT INTO link_labels (sub_account_id, account_id, id, name, other_name, from_kind, to_kind, from_many, to_many)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING {LABEL_COLUMNS}"
        ),
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(new_id()),
            text(&name),
            text(other_name),
            text(&from_kind),
            text(&to_kind),
            Param::from(bool_of(&input, "fromMany").unwrap_or(true)),
            Param::from(bool_of(&input, "toMany").unwrap_or(true)),
        ],
    )
    .await?;
    let label = made.as_ref().map(to_label).ok_or_else(|| Error::other("Cannot read properties of undefined (reading 'id')"))?;
    log_label(&ctx, None, &label);
    Ok(label_out(&label))
}

async fn label_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = match load_label(db, &place, &id_of(&input, "id"), true).await? {
        Some(before) if before.deleted_at.is_none() => before,
        _ => return Err(not_found().into()),
    };
    let next = LabelRow {
        name: str_of(&input, "name").map_or_else(|| before.name.clone(), str::to_owned),
        other_name: str_of(&input, "otherName").map_or_else(|| before.other_name.clone(), str::to_owned),
        from_many: bool_of(&input, "fromMany").unwrap_or(before.from_many),
        to_many: bool_of(&input, "toMany").unwrap_or(before.to_many),
        automatic: bool_of(&input, "automatic").unwrap_or(before.automatic),
        deleted_at: None,
        ..before.clone()
    };
    if same_value(&label_snapshot(&next), &label_snapshot(&before)) {
        return Ok(kept(&ctx, label_out(&before)));
    }
    if next.name != before.name {
        label_name_free(db, &place, &before.from_kind, &before.to_kind, &next.name, Some(&before.id)).await?;
    }
    if next.automatic && !before.automatic {
        let others = rows(
            db,
            &format!("SELECT {LABEL_COLUMNS} FROM link_labels WHERE sub_account_id = $1 AND account_id = $2 AND from_kind = $3 AND to_kind = $4 AND automatic AND id <> $5 FOR UPDATE"),
            &[text(&place.sub_account_id), text(&place.account_id), text(&before.from_kind), text(&before.to_kind), text(&before.id)],
        )
        .await?;
        for was in others.iter().map(to_label) {
            let now = write_label(db, &place, &was.id, &LabelNext::of(&LabelRow { automatic: false, ..was.clone() })).await?;
            log_label(&ctx, Some(&was), &now);
        }
    }
    let after = write_label(db, &place, &before.id, &LabelNext::of(&next)).await?;
    log_label(&ctx, Some(&before), &after);
    Ok(label_out(&after))
}

async fn label_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = match load_label(db, &place, &id_of(&input, "id"), true).await? {
        Some(before) if before.deleted_at.is_none() => before,
        _ => return Err(not_found().into()),
    };
    let next = LabelRow { deleted_at: Some(now_iso(db).await?), ..before.clone() };
    let after = write_label(db, &place, &before.id, &LabelNext::of(&next)).await?;
    log_label(&ctx, Some(&before), &after);
    Ok(label_out(&after))
}

async fn label_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db_of(&ctx)?,
        &format!("SELECT {LABEL_COLUMNS} FROM link_labels WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY lower(name), id"),
        &place_params(&place),
    )
    .await?;
    Ok(json!({ "labels": found.iter().map(|r| label_out(&to_label(r))).collect::<Vec<_>>() }))
}

async fn label_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    match load_label(db_of(&ctx)?, &place_of(&ctx.tenant)?, &id_of(&input, "id"), false).await? {
        Some(label) if label.deleted_at.is_none() => Ok(label_out(&label)),
        _ => Err(not_found().into()),
    }
}

async fn link_add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let from_id = id_of(&input, "fromId");
    let to_id = id_of(&input, "toId");
    if from_id == to_id {
        return Err(invalid("toId", "A Record cannot be linked to itself.").into());
    }
    let both = [from_id.clone(), to_id.clone()];
    take_records(db, &place, &both, &both).await?;
    let mut from = visible_record(&ctx, &place, &from_id, VisibleOptions::default()).await?;
    let mut to = visible_record(&ctx, &place, &to_id, VisibleOptions::default()).await?;
    let label = match load_label(db, &place, &id_of(&input, "labelId"), false).await? {
        Some(label) if label.deleted_at.is_none() => label,
        _ => return Err(not_found().into()),
    };
    if from.kind != label.from_kind || to.kind != label.to_kind {
        if from.kind == label.to_kind && to.kind == label.from_kind {
            std::mem::swap(&mut from, &mut to);
        } else {
            let names = names_shown(&ctx, &place, &[from.id.clone(), to.id.clone()]).await?;
            let wrong = if from.kind != label.from_kind { &from } else { &to };
            return Err(invalid(
                "labelId",
                format!(
                    "The label \"{}\" joins a {} to a {}, but {} is a {}.",
                    label.name,
                    kind_spec(&label.from_kind).word,
                    kind_spec(&label.to_kind).word,
                    names.get(&wrong.id).cloned().unwrap_or_else(|| "one Record".to_owned()),
                    kind_spec(&wrong.kind).word
                ),
            )
            .into());
        }
    }
    require_kind_right(&ctx, &place, &from.kind, RoleAction::Edit, None, None).await?;
    require_kind_right(&ctx, &place, &to.kind, RoleAction::Edit, None, None).await?;
    let existing = one(
        db,
        &format!(
            "SELECT {LINK_COLUMNS} FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND label_id = $3 AND deleted_at IS NULL
           AND ((from_id = $4 AND to_id = $5) OR ($6 AND from_id = $5 AND to_id = $4))"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(&label.id), text(&from.id), text(&to.id), Param::from(symmetric(&label))],
    )
    .await?;
    if let Some(existing) = existing {
        return Ok(kept(&ctx, link_out(&to_link(&existing))));
    }
    check_sides(db, &place, &label, &from, &to, None, Some(&ctx)).await?;
    let made = one(
        db,
        &format!("INSERT INTO record_links (sub_account_id, account_id, id, from_id, to_id, label_id) VALUES ($1, $2, $3, $4, $5, $6) RETURNING {LINK_COLUMNS}"),
        &[text(&place.sub_account_id), text(&place.account_id), text(new_id()), text(&from.id), text(&to.id), text(&label.id)],
    )
    .await?;
    let link = made.as_ref().map(to_link).ok_or_else(undefined_link)?;
    log_link(&ctx, None, &link);
    Ok(link_out(&link))
}

async fn remove_link(ctx: &Ctx, place: &Place, id: &str) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let before = match load_link(db, place, id, true).await? {
        Some(before) if before.deleted_at.is_none() => before,
        _ => return Err(not_found().into()),
    };
    for end in [&before.from_id, &before.to_id] {
        let record = visible_record(ctx, place, end, VisibleOptions { lock: false, trash: true }).await?;
        require_kind_right(ctx, place, &record.kind, RoleAction::Edit, None, None).await?;
    }
    let after = set_link_deleted(db, place, &before.id, &Value::String(now_iso(db).await?)).await?;
    log_link(ctx, Some(&before), &after);
    Ok(link_out(&after))
}

async fn link_remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    remove_link(&ctx, &place, &id_of(&input, "id")).await
}

async fn link_remove_between(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut from = visible_record(&ctx, &place, &id_of(&input, "fromId"), VisibleOptions::default()).await?;
    let mut to = visible_record(&ctx, &place, &id_of(&input, "toId"), VisibleOptions::default()).await?;
    let label = match load_label(db, &place, &id_of(&input, "labelId"), false).await? {
        Some(label) if label.deleted_at.is_none() => label,
        _ => return Err(not_found().into()),
    };
    if (from.kind != label.from_kind || to.kind != label.to_kind) && from.kind == label.to_kind && to.kind == label.from_kind {
        std::mem::swap(&mut from, &mut to);
    }
    require_kind_right(&ctx, &place, &from.kind, RoleAction::Edit, None, None).await?;
    require_kind_right(&ctx, &place, &to.kind, RoleAction::Edit, None, None).await?;
    let found = one(
        db,
        "SELECT id FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND label_id = $3 AND deleted_at IS NULL
           AND ((from_id = $4 AND to_id = $5) OR ($6 AND from_id = $5 AND to_id = $4))
         ORDER BY created_at, id LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(&label.id), text(&from.id), text(&to.id), Param::from(symmetric(&label))],
    )
    .await?;
    let Some(found) = found else { return Ok(kept(&ctx, json!({ "removed": null }))) };
    Ok(json!({ "removed": remove_link(&ctx, &place, &found.string("id")).await? }))
}

async fn link_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record = visible_record(&ctx, &place, &id_of(&input, "recordId"), VisibleOptions::default()).await?;
    let found = rows(
        db,
        "SELECT l.id, CASE WHEN b.deleted_at IS NULL THEN l.label_id END AS label_id,
                CASE WHEN b.deleted_at IS NOT NULL THEN NULL WHEN l.from_id = $3 THEN b.other_name ELSE b.name END AS label,
                (l.primary_from AND l.from_id = $3) OR (l.primary_to AND l.to_id = $3) AS primary,
                o.id AS other_id, o.kind AS other_kind
         FROM record_links l
         JOIN link_labels b ON b.sub_account_id = l.sub_account_id AND b.account_id = l.account_id AND b.id = l.label_id
         CROSS JOIN LATERAL (
           SELECT r.id, r.kind FROM records r WHERE r.sub_account_id = l.sub_account_id AND r.account_id = l.account_id
             AND r.id = CASE WHEN l.from_id = $3 THEN l.to_id ELSE l.from_id END AND r.deleted_at IS NULL OFFSET 0
         ) o
         WHERE l.sub_account_id = $1 AND l.account_id = $2 AND (l.from_id = $3 OR l.to_id = $3) AND l.deleted_at IS NULL
         ORDER BY l.created_at, l.id",
        &[text(&place.sub_account_id), text(&place.account_id), text(&record.id)],
    )
    .await?;
    let other_ids: Vec<String> = found.iter().map(|f| f.string("other_id")).collect();
    let others = find_records(db, &place, &other_ids, false).await?;
    let other_infos: Vec<RecordInfo> = others.values().cloned().collect();
    let seen_others = seen_ids(&ctx, &place, &other_infos).await?;
    let seen: Vec<&Row> = found.iter().filter(|f| seen_others.contains(&f.string("other_id"))).collect();
    let seen_ids_list: Vec<String> = seen.iter().map(|f| f.string("other_id")).collect();
    let names = names_shown(&ctx, &place, &seen_ids_list).await?;
    let links: Vec<Value> = seen
        .iter()
        .map(|f| {
            let other_id = f.string("other_id");
            json!({
                "id": f.string("id"),
                "labelId": f.value("label_id"),
                "label": f.value("label"),
                "primary": f.value("primary"),
                "other": { "id": other_id, "kind": f.string("other_kind"), "name": names.get(&other_id).cloned().unwrap_or_default() },
            })
        })
        .collect();
    Ok(json!({ "links": links }))
}

async fn primary_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record_id = id_of(&input, "recordId");
    let other_id = str_of(&input, "otherId").map(str::to_owned);
    let given_kind = str_of(&input, "kind").map(str::to_owned);
    if other_id.as_deref() == Some(record_id.as_str()) {
        return Err(invalid("otherId", "A Record is never its own primary link.").into());
    }
    let ids: Vec<String> = match &other_id {
        None => vec![record_id.clone()],
        Some(other) => vec![record_id.clone(), other.clone()],
    };
    take_records(db, &place, &ids, std::slice::from_ref(&record_id)).await?;
    let record = visible_record(&ctx, &place, &record_id, VisibleOptions { lock: true, trash: false }).await?;
    require_kind_right(&ctx, &place, &record.kind, RoleAction::Edit, None, None).await?;
    let mut chosen: Option<LinkRow> = None;
    let kind = match &other_id {
        None => match &given_kind {
            None => return Err(invalid("kind", "Name the kind whose primary link to clear, such as company.").into()),
            Some(kind) => kind.clone(),
        },
        Some(other_id) => {
            let other = visible_record(&ctx, &place, other_id, VisibleOptions::default()).await?;
            let kind = other.kind.clone();
            if let Some(given) = &given_kind {
                if *given != kind {
                    return Err(invalid("kind", format!("That Record is a {}, not a {}.", kind_spec(&kind).word, kind_spec(given).word)).into());
                }
            }
            let found = one(
                db,
                &format!(
                    "SELECT {LINK_COLUMNS} FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
             AND ((from_id = $3 AND to_id = $4) OR (from_id = $4 AND to_id = $3))
           ORDER BY ((primary_from AND from_id = $3) OR (primary_to AND to_id = $3)) DESC, created_at, id LIMIT 1 FOR UPDATE"
                ),
                &[text(&place.sub_account_id), text(&place.account_id), text(&record.id), text(&other.id)],
            )
            .await?;
            let Some(found) = found else {
                let names = names_shown(&ctx, &place, &[record.id.clone(), other.id.clone()]).await?;
                return Err(invalid(
                    "otherId",
                    format!(
                        "{} is not linked to {}. Link them first (records.links.add, or companies.contacts.link for a Contact and a Company).",
                        names.get(&other.id).cloned().unwrap_or_else(|| "That Record".to_owned()),
                        names.get(&record.id).cloned().unwrap_or_else(|| "this Record".to_owned())
                    ),
                )
                .into());
            };
            chosen = Some(to_link(&found));
            kind
        }
    };
    let others = primary_links(db, &place, &record.id, &kind, chosen.as_ref().map(|c| c.id.as_str())).await?;
    let already = chosen.as_ref().is_some_and(|c| primary_on(c, side_of(c, &record.id)));
    let out = json!({ "recordId": record.id, "kind": kind, "otherId": other_id, "linkId": chosen.as_ref().map(|c| c.id.clone()) });
    if others.is_empty() && (chosen.is_none() || already) {
        return Ok(kept(&ctx, out));
    }
    for before in &others {
        let after = set_link_primary(db, &place, &before.id, side_of(before, &record.id), false).await?;
        log_link(&ctx, Some(before), &after);
    }
    if let Some(chosen) = &chosen {
        if !already {
            let after = set_link_primary(db, &place, &chosen.id, side_of(chosen, &record.id), true).await?;
            log_link(&ctx, Some(chosen), &after);
        }
    }
    Ok(out)
}

async fn linkable(ctx: &Ctx, place: &Place, targets: Vec<LinkTarget>) -> Result<Option<HashMap<String, HashSet<String>>>, Error> {
    match hooks_of("conversation").and_then(|h| h.linkable.clone()) {
        Some(hook) => Ok(Some(hook(ctx.clone(), place.clone(), targets).await?.into_iter().collect())),
        None => Ok(None),
    }
}

fn conversation_out(id: &str, conversation_id: &str, message_ids: &Value, record_id: &str) -> Value {
    json!({ "id": id, "conversationId": conversation_id, "messageIds": message_ids, "recordId": record_id })
}

fn with_deleted(out: &Value, deleted_at: Value) -> Value {
    let mut out = out.clone();
    if let Some(map) = out.as_object_mut() {
        map.insert("deletedAt".into(), deleted_at);
    }
    out
}

async fn conversation_add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record = visible_record(&ctx, &place, &id_of(&input, "recordId"), VisibleOptions { lock: true, trash: false }).await?;
    require_kind_right(&ctx, &place, &record.kind, RoleAction::Edit, None, None).await?;
    let conversation_id = id_of(&input, "conversationId");
    let given: Option<Vec<String>> = input.get("messageIds").and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    let message_ids = given.clone().unwrap_or_default();
    let found = linkable(&ctx, &place, vec![LinkTarget { id: conversation_id.clone(), parts: message_ids.clone() }]).await?;
    let Some(parts) = found.as_ref().and_then(|f| f.get(&conversation_id)) else {
        return Err(ToolError::new(ErrorCode::NotFound, format!("There is no conversation {conversation_id} here that you can see; it may have been deleted.")).into());
    };
    for (i, id) in message_ids.iter().enumerate() {
        if !parts.contains(id) {
            return Err(invalid(format!("messageIds.{i}"), format!("The message {id} is not in that conversation.")).into());
        }
    }
    let made = one(
        db,
        "INSERT INTO conversation_links (sub_account_id, account_id, id, conversation_id, message_ids, record_id)
         VALUES ($1, $2, $3, $4, $5::uuid[], $6) RETURNING id, conversation_id, message_ids, record_id, version",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(new_id()),
            text(&conversation_id),
            given.as_ref().map_or(Param::Null, |ids| Param::array(ids)),
            text(&record.id),
        ],
    )
    .await?;
    let Some(made) = made else { return Err(Error::other("a new conversation link came back empty")) };
    let out = conversation_out(&made.string("id"), &made.string("conversation_id"), &made.value("message_ids"), &made.string("record_id"));
    changed(&ctx, "conversation-link", &made.string("id"), None, (&with_deleted(&out, Value::Null), row_version(&made, "version")));
    Ok(out)
}

async fn conversation_remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = one(
        db,
        "SELECT id, conversation_id, message_ids, record_id, version, deleted_at FROM conversation_links WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), text(id_of(&input, "id"))],
    )
    .await?;
    let row = match row {
        Some(row) if row.value("deleted_at").is_null() => row,
        _ => return Err(not_found().into()),
    };
    let record = visible_record(&ctx, &place, &row.string("record_id"), VisibleOptions::default()).await?;
    require_kind_right(&ctx, &place, &record.kind, RoleAction::Edit, None, None).await?;
    let saved = one(
        db,
        "UPDATE conversation_links SET deleted_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version, deleted_at",
        &[text(&place.sub_account_id), text(&place.account_id), text(row.string("id"))],
    )
    .await?;
    let out = conversation_out(&row.string("id"), &row.string("conversation_id"), &row.value("message_ids"), &row.string("record_id"));
    let deleted_at = saved.as_ref().and_then(|s| iso(&s.value("deleted_at"))).map_or(Value::Null, Value::String);
    changed(
        &ctx,
        "conversation-link",
        &row.string("id"),
        Some((&with_deleted(&out, Value::Null), row_version(&row, "version"))),
        (&with_deleted(&out, deleted_at), saved.as_ref().map_or(0, |s| row_version(s, "version"))),
    );
    Ok(out)
}

async fn conversation_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record = visible_record(&ctx, &place, &id_of(&input, "recordId"), VisibleOptions::default()).await?;
    let found = rows(
        db,
        "SELECT id, conversation_id, message_ids FROM conversation_links WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND deleted_at IS NULL ORDER BY id",
        &[text(&place.sub_account_id), text(&place.account_id), text(&record.id)],
    )
    .await?;
    if found.is_empty() {
        return Ok(json!({ "links": [] }));
    }
    let targets: Vec<LinkTarget> = found
        .iter()
        .map(|f| LinkTarget {
            id: f.string("conversation_id"),
            parts: f.value("message_ids").as_array().map_or_else(Vec::new, |ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        })
        .collect();
    let seen = linkable(&ctx, &place, targets).await?.unwrap_or_default();
    let links: Vec<Value> = found
        .iter()
        .filter(|f| seen.contains_key(&f.string("conversation_id")))
        .map(|f| conversation_out(&f.string("id"), &f.string("conversation_id"), &f.value("message_ids"), &record.id))
        .collect();
    Ok(json!({ "links": links }))
}

pub fn tools(_records: &Arc<Records>) -> Vec<Tool> {
    let settings = Permission { module: "contacts", action: RoleAction::ManageSettings };
    let edit = Permission { module: "contacts", action: RoleAction::Edit };
    let view = Permission { module: "contacts", action: RoleAction::View };
    let label_create = record_tool(Tool {
        name: "records.link-labels.create",
        title: "Add a link label",
        description: "Adds a label for links between two kinds of Record, named on each side (employee and employer), each side taking one link or many.",
        input: z::object([
            ("name", z::string().trim().min(1)),
            ("otherName", z::string().trim().min(1).optional()),
            ("fromKind", RECORD_KIND.clone()),
            ("toKind", RECORD_KIND.clone()),
            ("fromMany", z::boolean().default(json!(true))),
            ("toMany", z::boolean().default(json!(true))),
        ]),
        output: link_label(),
        tables: vec!["link_labels"],
        action_class: ActionClass::Reversible,
        permission: settings,
        copy: configuration(),
        examples: vec![json!({ "name": "mentor", "otherName": "mentee", "fromKind": "contact", "toKind": "contact" })],
        handler: handler(label_create),
        ..Tool::default()
    });
    let label_update = record_tool(Tool {
        name: "records.link-labels.update",
        title: "Change a link label",
        description: "Renames either side of a link label, changes how many links each side takes, or makes it the automatic label for its kinds. Every link shows the change.",
        input: z::object([
            ("id", ID.clone()),
            ("name", z::string().trim().min(1).optional()),
            ("otherName", z::string().trim().min(1).optional()),
            ("fromMany", z::boolean().optional()),
            ("toMany", z::boolean().optional()),
            ("automatic", z::boolean().optional()),
        ]),
        output: link_label(),
        tables: vec!["link_labels"],
        action_class: ActionClass::Reversible,
        permission: settings,
        copy: configuration(),
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "partner", "otherName": "partner" })],
        handler: handler(label_update),
        ..Tool::default()
    });
    let label_delete = record_tool(Tool {
        name: "records.link-labels.delete",
        title: "Delete a link label",
        description: "Deletes a link label. Links that use it stay, with no label; undoing the delete gives them the label back.",
        input: z::object([("id", ID.clone())]),
        output: link_label(),
        tables: vec!["link_labels"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: settings,
        copy: configuration(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(label_delete),
        ..Tool::default()
    });
    let label_list = record_tool(Tool {
        name: "records.link-labels.list",
        title: "List link labels",
        description: "Use this to see the Sub-account's link labels, such as spouse or employer, each with its name from both sides and the kinds of Record it links: the labelId records.links.add takes.",
        input: z::object([]),
        output: z::object([("labels", z::array(link_label()))]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: view,
        examples: vec![json!({})],
        handler: handler(label_list),
        ..Tool::default()
    });
    let label_get = record_tool(Tool {
        name: "records.link-labels.get",
        title: "Get a link label",
        description: "Use this to read one link label (id from records.link-labels.list): its name from each side, the kinds of Record it links, and whether each side may have more than one such link.",
        input: z::object([("id", ID.clone())]),
        output: link_label(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: view,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(label_get),
        ..Tool::default()
    });
    let link_add = record_tool(Tool {
        name: "records.links.add",
        title: "Link two Records",
        description: "Links two Records with a label, such as Ada as the spouse of Bob. Both show the link on their pages, each with its side of the label. To link Contacts to a Company before the Sub-account has a label between them, use companies.contacts.link with the companyId.",
        input: z::object([("fromId", RECORD_ID.clone()), ("toId", RECORD_ID.clone()), ("labelId", names_id(NamedBy::Read("records.link-labels.get".into())))]),
        output: link(),
        tables: vec!["record_links"],
        action_class: ActionClass::Reversible,
        permission: edit,
        examples: vec![json!({ "fromId": EXAMPLE_ID, "toId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c", "labelId": EXAMPLE_ID })],
        handler: handler(link_add),
        ..Tool::default()
    });
    let link_remove = record_tool(Tool {
        name: "records.links.remove",
        title: "Remove a link",
        description: "Use this to remove one link between two Records (its id from records.links.list); both Records stay as they are, and Undo puts the link back.",
        input: z::object([("id", ID.clone())]),
        output: link(),
        tables: vec!["record_links"],
        action_class: ActionClass::Reversible,
        permission: edit,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(link_remove),
        ..Tool::default()
    });
    let link_remove_between = record_tool(Tool {
        name: "records.links.between.remove",
        title: "Remove the link between two Records",
        description: "Removes the link a label makes between two Records, named by the Records and the label as records.links.add takes them (such as a workflow's enrolled Record and another). Two Records with no such link are left as they are: removed is null.",
        input: z::object([("fromId", ID.clone()), ("toId", ID.clone()), ("labelId", ID.clone())]),
        output: z::object([("removed", link().nullable())]),
        tables: vec!["record_links"],
        action_class: ActionClass::Reversible,
        permission: edit,
        examples: vec![json!({ "fromId": EXAMPLE_ID, "toId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c", "labelId": EXAMPLE_ID })],
        handler: handler(link_remove_between),
        ..Tool::default()
    });
    let link_list = record_tool(Tool {
        name: "records.links.list",
        title: "List a Record's links",
        description: "The Records linked to one Record, each with the label's name for the other Record's side (null for a link whose label was deleted) and whether it is this Record's primary link to that kind (a Contact's primary Company).",
        input: z::object([("recordId", ID.clone())]),
        output: z::object([(
            "links",
            z::array(z::object([
                ("id", ID.clone()),
                ("labelId", ID.clone().nullable()),
                ("label", z::string().nullable()),
                ("primary", z::boolean()),
                ("other", z::object([("id", ID.clone()), ("kind", RECORD_KIND.clone()), ("name", z::string())])),
            ])),
        )]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: view,
        examples: vec![json!({ "recordId": EXAMPLE_ID })],
        handler: handler(link_list),
        ..Tool::default()
    });
    let primary_set = record_tool(Tool {
        name: "records.links.primary.set",
        title: "Choose a primary link",
        description: "Makes a linked Record this Record's primary one of its kind, such as Acme as Ada's primary Company; the one primary before it stays linked, as a plain link. Only this Record's choice changes: Acme keeps its own primary Contact. With otherId null, this Record has no primary one of `kind` any more. The two must be linked already (records.links.add, or companies.contacts.link for a Contact and a Company).",
        input: z::object([
            ("recordId", ID.clone()),
            ("otherId", ID.clone().nullable().describe("The linked Record to make primary, or null to have none of `kind`.")),
            ("kind", RECORD_KIND.clone().optional().describe("With otherId null: the kind whose primary link to clear, such as company.")),
        ]),
        output: z::object([("recordId", ID.clone()), ("kind", RECORD_KIND.clone()), ("otherId", ID.clone().nullable()), ("linkId", ID.clone().nullable())]),
        tables: vec!["record_links"],
        action_class: ActionClass::Reversible,
        permission: edit,
        examples: vec![json!({ "recordId": EXAMPLE_ID, "otherId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" })],
        handler: handler(primary_set),
        ..Tool::default()
    });
    let conversation_add = record_tool(Tool {
        name: "records.conversation-links.add",
        title: "Link a conversation to a Record",
        description: "Links a conversation, or some of its messages, to a Record so they show on its timeline.",
        input: z::object([("conversationId", ID.clone()), ("messageIds", z::array(ID.clone()).optional()), ("recordId", ID.clone())]),
        output: conversation_link(),
        tables: vec!["conversation_links"],
        action_class: ActionClass::Reversible,
        permission: edit,
        examples: vec![json!({ "conversationId": EXAMPLE_ID, "recordId": EXAMPLE_ID })],
        handler: handler(conversation_add),
        ..Tool::default()
    });
    let conversation_remove = record_tool(Tool {
        name: "records.conversation-links.remove",
        title: "Unlink a conversation",
        description: "Removes a link between a conversation and a Record.",
        input: z::object([("id", ID.clone())]),
        output: conversation_link(),
        tables: vec!["conversation_links"],
        action_class: ActionClass::Reversible,
        permission: edit,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(conversation_remove),
        ..Tool::default()
    });
    let conversation_list = record_tool(Tool {
        name: "records.conversation-links.list",
        title: "List a Record's linked conversations",
        description: "The conversations, or single messages of them, linked to a Record (records.conversation-links.add), oldest first: only those of conversations you can see, as the inbox shows them, on a Record you can see. Each link's id is what records.conversation-links.remove takes.",
        input: z::object([("recordId", ID.clone())]),
        output: z::object([("links", z::array(conversation_link()))]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: view,
        examples: vec![json!({ "recordId": EXAMPLE_ID })],
        handler: handler(conversation_list),
        ..Tool::default()
    });
    vec![
        label_create,
        label_update,
        label_delete,
        label_list,
        label_get,
        link_add,
        link_remove,
        link_remove_between,
        link_list,
        primary_set,
        conversation_add,
        conversation_remove,
        conversation_list,
    ]
}

fn field<'a>(state: &'a Map<String, Value>, key: &str) -> &'a Value {
    state.get(key).unwrap_or(&Value::Null)
}

pub async fn restore_label(db: &Db, place: &Place, id: &str, state: Option<&Map<String, Value>>) -> Result<i64, Error> {
    let Some(before) = load_label(db, place, id, true).await? else { return Ok(0) };
    let next = match state {
        None => LabelNext { deleted_at: Value::String(now_iso(db).await?), ..LabelNext::of(&before) },
        Some(state) => LabelNext {
            name: field(state, "name").clone(),
            other_name: field(state, "otherName").clone(),
            from_many: field(state, "fromMany").clone(),
            to_many: field(state, "toMany").clone(),
            automatic: field(state, "automatic").clone(),
            deleted_at: field(state, "deletedAt").clone(),
        },
    };
    Ok(write_label(db, place, id, &next).await?.version)
}

fn ends_of(value: &Value) -> Vec<String> {
    let Some(map) = value.as_object() else { return Vec::new() };
    ["fromId", "toId"].iter().filter_map(|key| map.get(*key).and_then(Value::as_str).map(str::to_owned)).collect()
}

fn unique(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|id| seen.insert(id.clone())).collect()
}

pub async fn take_link_records(db: &Db, place: &Place, lines: &[(&str, &str, &Value, &Value)]) -> Result<(), Error> {
    let links: Vec<&(&str, &str, &Value, &Value)> = lines.iter().filter(|l| l.0 == "link").collect();
    if links.is_empty() {
        return Ok(());
    }
    let ids = unique(links.iter().map(|l| l.1.to_owned()));
    let mut taken: HashSet<String> = HashSet::new();
    for _round in 0..3 {
        let now = rows(
            db,
            "SELECT from_id, to_id FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
        )
        .await?;
        let named = links.iter().flat_map(|l| ends_of(l.2).into_iter().chain(ends_of(l.3)));
        let current = now.iter().flat_map(|r| [r.string("from_id"), r.string("to_id")]);
        let ends: Vec<String> = unique(named.chain(current)).into_iter().filter(|id| !taken.contains(id)).collect();
        if ends.is_empty() {
            return Ok(());
        }
        take_records(db, place, &ends, &ends).await?;
        taken.extend(ends);
    }
    Ok(())
}

pub async fn restore_link(db: &Db, place: &Place, id: &str, state: Option<&Map<String, Value>>) -> Result<i64, Error> {
    let deleted_at = match state {
        None => Value::String(now_iso(db).await?),
        Some(state) => field(state, "deletedAt").clone(),
    };
    let before = load_link(db, place, id, true).await?;
    if let Some(before) = &before {
        let ends = [before.from_id.clone(), before.to_id.clone()];
        take_records(db, place, &ends, &ends).await?;
    }
    if let (Some(before), Some(state)) = (&before, state) {
        let was = |side: Side| -> bool {
            let flag = state.get(if side == Side::From { "primaryFrom" } else { "primaryTo" });
            match flag {
                Some(Value::Bool(flag)) => *flag,
                _ => state.get("primarySide").and_then(Value::as_str) == Some(side.as_str()),
            }
        };
        let coming_back = before.deleted_at.is_some() && deleted_at.is_null();
        for side in [Side::From, Side::To] {
            let mut primary = was(side);
            if primary && deleted_at.is_null() && (coming_back || !primary_on(before, side)) {
                let (record_id, other_id) = if side == Side::From { (&before.from_id, &before.to_id) } else { (&before.to_id, &before.from_id) };
                let found = find_records(db, place, std::slice::from_ref(other_id), false).await?;
                let other = match found.get(other_id) {
                    Some(other) if other.deleted_at.is_none() => other.clone(),
                    _ => return Err(invalid("entryId", "The link cannot be primary again: the Record it leads to is in the trash or gone.").into()),
                };
                if !primary_links(db, place, record_id, &other.kind, Some(&before.id)).await?.is_empty() {
                    primary = false;
                }
            }
            if primary != primary_on(before, side) {
                set_link_primary(db, place, id, side, primary).await?;
            }
        }
    }
    if let Some(before) = &before {
        if before.deleted_at.is_some() && deleted_at.is_null() {
            let label = load_label(db, place, &before.label_id, false).await?;
            let found = find_records(db, place, &[before.from_id.clone(), before.to_id.clone()], false).await?;
            let (from, to) = match (found.get(&before.from_id), found.get(&before.to_id)) {
                (Some(from), Some(to)) if from.deleted_at.is_none() && to.deleted_at.is_none() => (from.clone(), to.clone()),
                _ => return Err(invalid("entryId", "A Record of this link is in the trash or gone, so the link cannot come back.").into()),
            };
            let again = one(
                db,
                "SELECT id FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND label_id = $3 AND deleted_at IS NULL AND id <> $4
         AND ((from_id = $5 AND to_id = $6) OR ($7 AND from_id = $6 AND to_id = $5)) LIMIT 1",
                &[
                    text(&place.sub_account_id),
                    text(&place.account_id),
                    text(&before.label_id),
                    text(&before.id),
                    text(&before.from_id),
                    text(&before.to_id),
                    Param::from(label.as_ref().is_some_and(symmetric)),
                ],
            )
            .await?;
            if again.is_some() {
                return Err(invalid("entryId", "The link cannot come back: the two Records were linked with the same label again since.").into());
            }
            if let Some(label) = label.as_ref().filter(|l| l.deleted_at.is_none()) {
                if let Err(error) = check_sides(db, place, label, &from, &to, Some(&before.id), None).await {
                    return Err(invalid("entryId", format!("The link cannot come back: {error}")).into());
                }
            }
        }
    }
    Ok(set_link_deleted(db, place, id, &deleted_at).await?.version)
}

pub async fn restore_conversation_link(db: &Db, place: &Place, id: &str, state: Option<&Map<String, Value>>) -> Result<i64, Error> {
    let deleted_at = match state {
        None => Value::String(now_iso(db).await?),
        Some(state) => field(state, "deletedAt").clone(),
    };
    let row = one(
        db,
        "UPDATE conversation_links SET deleted_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
        &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::from_value(&deleted_at)],
    )
    .await?;
    Ok(row.as_ref().map_or(0, |r| row_version(r, "version")))
}
