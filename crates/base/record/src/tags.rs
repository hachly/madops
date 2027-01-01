// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use indexmap::IndexMap;
use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::{Error, ToolError};
use madops_base_core::ids::new_id;
use madops_base_shared::js;
use serde_json::{Value, json};

use crate::choices::Names;
use crate::util::{Place, invalid, iso, rows, text};

#[derive(Clone, Debug, PartialEq)]
pub struct TagRow {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub category: Option<String>,
    pub version: i64,
    pub deleted_at: Option<String>,
}

pub fn to_tag(row: &Row) -> TagRow {
    TagRow {
        id: row.string("id"),
        name: row.string("name"),
        color: row.str("color"),
        category: row.str("category"),
        version: crate::util::row_version(row, "version"),
        deleted_at: iso(&row.value("deleted_at")),
    }
}

pub fn tag_out(tag: &TagRow) -> Value {
    json!({ "id": tag.id, "name": tag.name, "color": tag.color, "category": tag.category })
}

pub async fn tags_by_ids(db: &Db, place: &Place, ids: &[String], lock: bool) -> Result<Vec<TagRow>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        &format!(
            "SELECT id, name, color, category, version, deleted_at FROM tags WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) {}",
            if lock { "FOR UPDATE" } else { "" }
        ),
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(ids)],
    )
    .await?;
    let by_id: IndexMap<String, TagRow> = found.iter().map(|r| (r.string("id"), to_tag(r))).collect();
    Ok(ids.iter().filter_map(|id| by_id.get(id).cloned()).collect())
}

pub async fn tags_by_name(db: &Db, place: &Place, names: &[String]) -> Result<IndexMap<String, TagRow>, Error> {
    let mut out = IndexMap::new();
    if names.is_empty() {
        return Ok(out);
    }
    let found = rows(
        db,
        "SELECT x.wanted, t.id, t.name, t.color, t.category, t.version, t.deleted_at
     FROM unnest($3::text[]) AS x(wanted)
     JOIN tags t ON t.sub_account_id = $1 AND t.account_id = $2 AND t.deleted_at IS NULL
       AND (lower(t.name) = lower(x.wanted) OR lower(t.name COLLATE pg_c_utf8) = lower(x.wanted COLLATE pg_c_utf8))
     ORDER BY t.id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(names)],
    )
    .await?;
    for row in found {
        let key = js::to_lower(&row.string("wanted"));
        if !out.contains_key(&key) {
            out.insert(key, to_tag(&row));
        }
    }
    Ok(out)
}

pub async fn tags_called(db: &Db, place: &Place, names: &[String]) -> Result<IndexMap<String, TagRow>, Error> {
    let found = rows(
        db,
        "SELECT x.wanted, t.id, t.name, t.color, t.category, t.version, t.deleted_at
     FROM unnest($3::text[]) AS x(wanted) JOIN tags t ON t.sub_account_id = $1 AND t.account_id = $2 AND t.id = public.tag_called($1, $2, x.wanted)",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(names)],
    )
    .await?;
    let mut out: IndexMap<String, TagRow> = found.iter().map(|row| (js::to_lower(&row.string("wanted")), to_tag(row))).collect();
    out.extend(tags_by_name(db, place, names).await?);
    Ok(out)
}

pub async fn uncut_tags(db: &Db, place: &Place) -> Result<Vec<String>, Error> {
    let found = rows(
        db,
        "SELECT name FROM tags WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND name ~ '[,;]' ORDER BY name",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    Ok(found.iter().map(|row| row.string("name")).collect())
}

pub fn listed_tags(cell: &str, uncut: &[String], marks: &[char]) -> Vec<String> {
    let cut = |rest: &str| rest.split(marks).map(js::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let names = Names::new(uncut.iter().map(String::as_str).zip(0..));
    names.read(cell).into_iter().flat_map(|piece| piece.map_or_else(cut, |at| vec![uncut[at].clone()])).collect()
}

pub fn tag_names(names: &[String], path: &str) -> Result<Vec<String>, ToolError> {
    let mut out: Vec<String> = Vec::new();
    for (i, raw) in names.iter().enumerate() {
        let name = js::trim(raw).to_owned();
        if name.is_empty() {
            return Err(invalid(format!("{path}.{i}"), "A tag needs a name; this one is empty."));
        }
        if js::len16(&name) > 100 {
            return Err(invalid(format!("{path}.{i}"), "A tag name has at most 100 characters."));
        }
        if !out.iter().any(|n| js::to_lower(n) == js::to_lower(&name)) {
            out.push(name);
        }
    }
    Ok(out)
}

pub async fn ensure_tags(db: &Db, place: &Place, names: &[String], log: &mut (dyn FnMut(&TagRow) + Send)) -> Result<Vec<TagRow>, Error> {
    let mut existing = tags_called(db, place, names).await?;
    let mut made: HashSet<String> = HashSet::new();
    let mut missing: Vec<String> = names.iter().filter(|n| !existing.contains_key(&js::to_lower(n))).cloned().collect();
    missing.sort_by(|a, b| crate::helpers::locale_compare(&js::to_lower(a), &js::to_lower(b)));
    for name in missing {
        let key = js::to_lower(&name);
        let inserted = rows(
            db,
            "INSERT INTO tags (sub_account_id, account_id, id, name) VALUES ($1, $2, $3, $4)
       ON CONFLICT (sub_account_id, lower(name)) WHERE deleted_at IS NULL DO NOTHING
       RETURNING id, name, color, category, version, deleted_at",
            &[text(&place.sub_account_id), text(&place.account_id), text(new_id()), text(&name)],
        )
        .await?;
        let tag = match inserted.first() {
            Some(row) => Some(to_tag(row)),
            None => tags_by_name(db, place, std::slice::from_ref(&name)).await?.get(&key).cloned(),
        };
        let Some(tag) = tag else { return Err(Error::other(format!("the tag {name} another call made is not there"))) };
        if !inserted.is_empty() {
            made.insert(key.clone());
        }
        existing.insert(key, tag);
    }
    let mut out = Vec::new();
    for name in names {
        let key = js::to_lower(name);
        let Some(tag) = existing.get(&key).cloned() else { return Err(Error::other(format!("the tag {name} is not there"))) };
        if made.remove(&key) {
            log(&tag);
        }
        out.push(tag);
    }
    Ok(out)
}
