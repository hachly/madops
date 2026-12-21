// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::{DefinedField, FilterEnv, Place, RecordUndoTarget, Restored, defined_matches, one, rows, text};
use madops_base::tool::RoleAction;
use madops_base::visibility::RecordVisibility;
use serde_json::{Value, json};

use crate::store::MODULE;

pub const SMART_TAG_KIND: &str = "opportunity-smart-tag";
pub const SMART_TAG_FIELD: &str = "smartTag";
pub const SMART_TAG_COLUMN: &str = "smartTags";
pub const SMART_TAG_COLOURS: [&str; 6] = ["blue", "green", "orange", "teal", "pink", "sand"];

#[derive(Clone, Debug, PartialEq)]
pub struct SmartTagState {
    pub name: String,
    pub description: String,
    pub color: String,
    pub pipeline_id: Option<String>,
    pub filter: Value,
    pub deleted_at: Option<String>,
}

impl SmartTagState {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "color": self.color,
            "pipelineId": self.pipeline_id,
            "filter": self.filter,
            "deletedAt": self.deleted_at,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SmartTagRow {
    pub id: String,
    pub version: i64,
    pub state: SmartTagState,
}

const COLUMNS: &str = "id, name, description, color, pipeline_id, filter, deleted_at, version";

fn to_row(row: &Row) -> SmartTagRow {
    SmartTagRow {
        id: row.string("id"),
        version: row.i64("version").unwrap_or(0),
        state: SmartTagState {
            name: row.string("name"),
            description: row.string("description"),
            color: row.string("color"),
            pipeline_id: row.str("pipeline_id"),
            filter: row.value("filter"),
            deleted_at: row.str("deleted_at"),
        },
    }
}

pub async fn load_smart_tags(db: &Db, place: &Place) -> Result<Vec<SmartTagRow>, Error> {
    let found = rows(
        db,
        &format!("SELECT {COLUMNS} FROM opportunity_smart_tags WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at, id"),
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    Ok(found.iter().map(to_row).collect())
}

pub async fn load_smart_tag(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<SmartTagRow>, Error> {
    let row = one(
        db,
        &format!("SELECT {COLUMNS} FROM opportunity_smart_tags WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" }),
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(row.as_ref().map(to_row))
}

fn state_params(place: &Place, id: &str, state: &SmartTagState) -> Vec<Param> {
    vec![
        text(&place.sub_account_id),
        text(&place.account_id),
        text(id),
        text(&state.name),
        text(&state.description),
        text(&state.color),
        Param::from(state.pipeline_id.clone()),
        Param::json(&state.filter),
        Param::from(state.deleted_at.clone()),
    ]
}

pub async fn insert_smart_tag(db: &Db, place: &Place, id: &str, state: &SmartTagState) -> Result<i64, Error> {
    let row = one(
        db,
        "INSERT INTO opportunity_smart_tags (sub_account_id, account_id, id, name, description, color, pipeline_id, filter, deleted_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING version",
        &state_params(place, id, state),
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(1))
}

pub async fn write_smart_tag(db: &Db, place: &Place, id: &str, state: &SmartTagState) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE opportunity_smart_tags SET name = $4, description = $5, color = $6, pipeline_id = $7, filter = $8, deleted_at = $9, version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
        &state_params(place, id, state),
    )
    .await?;
    match row {
        Some(row) => Ok(row.i64("version").unwrap_or(0)),
        None => Err(Error::other(format!("the smart tag {id} is gone"))),
    }
}

pub fn log_smart_tag(ctx: &Ctx, id: &str, before: Option<(&SmartTagState, i64)>, after: (&SmartTagState, i64)) {
    let was = before.map(|(s, v)| (s.to_json(), v));
    madops_base::record::changed(ctx, SMART_TAG_KIND, id, was.as_ref().map(|(v, n)| (v, *n)), (&after.0.to_json(), after.1));
}

pub fn rule_of(pipeline_id: Option<&str>, filter: &Value) -> Value {
    match pipeline_id {
        None => filter.clone(),
        Some(p) => json!({ "all": [{ "field": "pipelineId", "op": "is", "value": p }, filter] }),
    }
}

pub async fn defined_smart_tags(db: Db, place: Place) -> Result<Vec<DefinedField>, Error> {
    let tags = rows(
        &db,
        "SELECT id, pipeline_id, CASE WHEN deleted_at IS NULL THEN filter END AS rule FROM opportunity_smart_tags
     WHERE sub_account_id = $1 AND account_id = $2 ORDER BY created_at, id",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    let mut rules: Vec<(String, Value)> = Vec::new();
    let mut gone: HashSet<String> = HashSet::new();
    for tag in tags {
        let id = tag.string("id");
        let rule = tag.value("rule");
        if rule.is_null() {
            gone.insert(id);
        } else {
            let value = rule_of(tag.str("pipeline_id").as_deref(), &rule);
            match rules.iter_mut().find(|(k, _)| *k == id) {
                Some(slot) => slot.1 = value,
                None => rules.push((id, value)),
            }
        }
    }
    Ok(vec![DefinedField {
        field: SMART_TAG_FIELD.to_owned(),
        column: Some(SMART_TAG_COLUMN.to_owned()),
        noun: "smart tag".to_owned(),
        next: "List the smart tags and their ids with opportunities.smart-tags.list.".to_owned(),
        rules: rules.into_iter().collect(),
        gone: Some(gone),
    }])
}

pub async fn smart_tags_of(db: &Db, place: &Place, env: &FilterEnv, visibility: &RecordVisibility, ids: &[String], trash: bool) -> Result<HashMap<String, Vec<Value>>, Error> {
    let mut out: HashMap<String, Vec<Value>> = ids.iter().map(|id| (id.clone(), Vec::new())).collect();
    let readable = env.defined.as_ref().and_then(|d| d.iter().find(|d| d.field.field == SMART_TAG_FIELD)).map(|d| d.usable.len());
    if ids.is_empty() || readable.is_none_or(|n| n == 0) {
        return Ok(out);
    }
    let matched = defined_matches(db, env, visibility, SMART_TAG_FIELD, ids, trash).await?;
    for tag in load_smart_tags(db, place).await? {
        for id in ids {
            if matched.get(id).is_some_and(|m| m.contains(&tag.id)) {
                if let Some(list) = out.get_mut(id) {
                    list.push(json!({ "id": tag.id, "name": tag.state.name, "color": tag.state.color }));
                }
            }
        }
    }
    Ok(out)
}

fn is_state(value: &Value) -> bool {
    value.get("name").is_some_and(Value::is_string) && value.get("color").is_some_and(Value::is_string) && value.get("filter").is_some_and(|f| f.is_object() || f.is_array())
}

pub struct SmartTagUndo;

#[async_trait]
impl RecordUndoTarget for SmartTagUndo {
    fn right(&self) -> Option<(String, RoleAction)> {
        Some((MODULE.to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_smart_tag(db, place, record_id, true).await?.map(|t| t.version))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let Some(current) = load_smart_tag(db, place, record_id, true).await? else {
            return Err(Error::other(format!("the smart tag {record_id} is gone")));
        };
        if state.is_null() {
            let deleted_at = match &current.state.deleted_at {
                Some(at) => at.clone(),
                None => iso_ms(database_now(db).await?),
            };
            let next = SmartTagState { deleted_at: Some(deleted_at), ..current.state.clone() };
            return Ok(Restored { version: write_smart_tag(db, place, record_id, &next).await?, ..Restored::default() });
        }
        if !is_state(state) {
            return Err(Error::other(format!("a smart tag line of {record_id} holds no smart tag")));
        }
        let next = SmartTagState {
            name: state.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
            description: state.get("description").and_then(Value::as_str).unwrap_or("").to_owned(),
            color: state.get("color").and_then(Value::as_str).unwrap_or("").to_owned(),
            pipeline_id: state.get("pipelineId").and_then(Value::as_str).map(str::to_owned),
            filter: state.get("filter").cloned().unwrap_or(Value::Null),
            deleted_at: state.get("deletedAt").and_then(Value::as_str).map(str::to_owned),
        };
        Ok(Restored { version: write_smart_tag(db, place, record_id, &next).await?, ..Restored::default() })
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let tag = load_smart_tag(db, place, record_id, false).await?;
        Ok(Some(match tag {
            Some(tag) => format!("it is now \"{}\"{}", tag.state.name, if tag.state.deleted_at.is_none() { "" } else { ", deleted" }),
            None => "it is gone".to_owned(),
        }))
    }
}
