// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::indexmap::IndexMap;
use madops_base::record::{Place, derived_id, text};
use serde_json::{Value, json};

use crate::objects::{ObjectRow, STATUS, insert_object, load_objects};

#[derive(Clone, Debug, PartialEq)]
pub struct StatusRow {
    pub id: String,
    pub project_id: Option<String>,
    pub name: String,
    pub done: bool,
    pub position: i64,
    pub version: i64,
    pub deleted_at: Option<String>,
}

pub const DEFAULT_STATUSES: [(&str, bool); 3] =
    [("To do", false), ("In progress", false), ("Done", true)];

fn to_status(row: &ObjectRow) -> StatusRow {
    StatusRow {
        id: row.id.clone(),
        project_id: row.str("projectId"),
        name: row.str("name").unwrap_or_default(),
        done: row.get("done").as_bool().unwrap_or(false),
        position: row.get("position").as_i64().unwrap_or(0),
        version: row.version,
        deleted_at: row.deleted_at(),
    }
}

fn virtual_defaults(place: &Place) -> Vec<StatusRow> {
    DEFAULT_STATUSES
        .iter()
        .enumerate()
        .map(|(i, (name, done))| StatusRow {
            id: derived_id(&["task-status", &place.sub_account_id, &i.to_string()]),
            project_id: None,
            name: (*name).to_owned(),
            done: *done,
            position: i as i64,
            version: 1,
            deleted_at: None,
        })
        .collect()
}

pub fn status_state(
    project_id: Option<&str>,
    name: &str,
    done: bool,
    position: i64,
) -> madops_base::json::JsonObject {
    madops_base::record::json_object(
        &json!({ "projectId": project_id, "name": name, "done": done, "position": position, "deletedAt": null }),
    )
}

pub async fn status_list(
    db: &Db,
    place: &Place,
    project_id: Option<&str>,
    lock: bool,
) -> Result<Vec<StatusRow>, Error> {
    let (where_, values) = match project_id {
        None => ("project_id IS NULL", Vec::new()),
        Some(id) => ("project_id = $3", vec![text(id)]),
    };
    let all: Vec<StatusRow> = load_objects(db, place, &STATUS, where_, values, lock)
        .await?
        .iter()
        .map(to_status)
        .collect();
    if project_id.is_none() && all.is_empty() {
        return Ok(virtual_defaults(place));
    }
    Ok(all.into_iter().filter(|s| s.deleted_at.is_none()).collect())
}

pub async fn materialize_defaults(db: &Db, place: &Place) -> Result<(), Error> {
    let any = load_objects(db, place, &STATUS, "project_id IS NULL", Vec::new(), true).await?;
    if !any.is_empty() {
        return Ok(());
    }
    for s in virtual_defaults(place) {
        insert_object(
            db,
            place,
            &STATUS,
            &s.id,
            &status_state(None, &s.name, s.done, s.position),
        )
        .await?;
    }
    Ok(())
}

pub async fn copy_defaults(
    db: &Db,
    place: &Place,
    project_id: &str,
    make: impl Fn() -> String,
) -> Result<Vec<StatusRow>, Error> {
    let defaults = status_list(db, place, None, false).await?;
    let mut out = Vec::new();
    for (i, s) in defaults.iter().enumerate() {
        let id = make();
        let version = insert_object(
            db,
            place,
            &STATUS,
            &id,
            &status_state(Some(project_id), &s.name, s.done, i as i64),
        )
        .await?;
        out.push(StatusRow {
            id,
            project_id: Some(project_id.to_owned()),
            name: s.name.clone(),
            done: s.done,
            position: i as i64,
            version,
            deleted_at: None,
        });
    }
    Ok(out)
}

pub async fn statuses_by_id(
    db: &Db,
    place: &Place,
    ids: &[String],
) -> Result<IndexMap<String, StatusRow>, Error> {
    let mut out = IndexMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let mut unique: Vec<String> = Vec::new();
    for id in ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    for s in load_objects(
        db,
        place,
        &STATUS,
        "id = ANY ($3::uuid[])",
        vec![Param::array(&unique)],
        false,
    )
    .await?
    .iter()
    .map(to_status)
    {
        out.insert(s.id.clone(), s);
    }
    for s in virtual_defaults(place) {
        if ids.contains(&s.id) && !out.contains_key(&s.id) {
            out.insert(s.id.clone(), s);
        }
    }
    Ok(out)
}

pub fn status_out(s: &StatusRow, i: usize) -> Value {
    json!({ "id": s.id, "name": s.name, "done": s.done, "position": i })
}
