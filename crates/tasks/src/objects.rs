// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param, database_now};
use madops_base::error::Error;
use madops_base::json::{JsonObject, iso_ms, same_value};
use madops_base::record::{Place, RecordUndoTarget, Restored, changed, not_found, one, rows, text};
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value};

pub struct ObjectField {
    pub key: &'static str,
    pub column: &'static str,
    pub json: bool,
    pub date: bool,
    pub time: bool,
}

const fn field(key: &'static str, column: &'static str) -> ObjectField {
    ObjectField {
        key,
        column,
        json: false,
        date: false,
        time: false,
    }
}

pub struct ObjectSpec {
    pub kind: &'static str,
    pub table: &'static str,
    pub fields: &'static [ObjectField],
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObjectRow {
    pub id: String,
    pub version: i64,
    pub state: JsonObject,
}

impl ObjectRow {
    pub fn get(&self, key: &str) -> &Value {
        self.state.get(key).unwrap_or(&Value::Null)
    }

    pub fn str(&self, key: &str) -> Option<String> {
        self.get(key).as_str().map(str::to_owned)
    }

    pub fn deleted_at(&self) -> Option<String> {
        self.str("deletedAt")
    }
}

fn select(spec: &ObjectSpec) -> String {
    let cols: Vec<String> = spec
        .fields
        .iter()
        .map(|f| {
            if f.date {
                format!("to_char({}, 'YYYY-MM-DD') AS \"{}\"", f.column, f.key)
            } else {
                format!("{} AS \"{}\"", f.column, f.key)
            }
        })
        .collect();
    format!(
        "id, version, deleted_at AS \"deletedAt\", {}",
        cols.join(", ")
    )
}

fn to_row(spec: &ObjectSpec, row: &Value) -> ObjectRow {
    let mut state = Map::new();
    state.insert(
        "deletedAt".into(),
        row.get("deletedAt")
            .filter(|v| v.is_string())
            .cloned()
            .unwrap_or(Value::Null),
    );
    for f in spec.fields {
        state.insert(f.key.into(), row.get(f.key).cloned().unwrap_or(Value::Null));
    }
    let version = match row.get("version") {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    };
    ObjectRow {
        id: row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        version,
        state,
    }
}

pub async fn load_objects(
    db: &Db,
    place: &Place,
    spec: &ObjectSpec,
    where_: &str,
    values: Vec<Param>,
    lock: bool,
) -> Result<Vec<ObjectRow>, Error> {
    let positioned = spec.fields.iter().any(|f| f.key == "position");
    let sql = format!(
        "SELECT {} FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND ({where_}) ORDER BY {}id {}",
        select(spec),
        spec.table,
        if positioned { "position, " } else { "" },
        if lock { "FOR UPDATE" } else { "" }
    );
    let mut params = vec![text(&place.sub_account_id), text(&place.account_id)];
    params.extend(values);
    Ok(rows(db, &sql, &params)
        .await?
        .iter()
        .map(|r| to_row(spec, &r.to_json()))
        .collect())
}

pub async fn load_object(
    db: &Db,
    place: &Place,
    spec: &ObjectSpec,
    id: &str,
    lock: bool,
) -> Result<Option<ObjectRow>, Error> {
    Ok(
        load_objects(db, place, spec, "id = $3", vec![text(id)], lock)
            .await?
            .into_iter()
            .next(),
    )
}

pub async fn live_object(
    db: &Db,
    place: &Place,
    spec: &ObjectSpec,
    id: &str,
    lock: bool,
) -> Result<ObjectRow, Error> {
    match load_object(db, place, spec, id, lock).await? {
        Some(found) if found.get("deletedAt").is_null() => Ok(found),
        _ => Err(not_found().into()),
    }
}

fn value(f: &ObjectField, v: Option<&Value>) -> Param {
    let v = v.unwrap_or(&Value::Null);
    if f.json {
        Param::json(v)
    } else {
        Param::from_value(v)
    }
}

pub fn state_of_object(spec: &ObjectSpec, row: &JsonObject) -> JsonObject {
    let mut out = Map::new();
    if let Some(at) = row.get("deletedAt") {
        out.insert("deletedAt".into(), at.clone());
    }
    for f in spec.fields {
        out.insert(f.key.into(), row.get(f.key).cloned().unwrap_or(Value::Null));
    }
    out
}

fn deleted_param(state: &JsonObject) -> Param {
    Param::from_value(state.get("deletedAt").unwrap_or(&Value::Null))
}

pub async fn insert_object(
    db: &Db,
    place: &Place,
    spec: &ObjectSpec,
    id: &str,
    state: &JsonObject,
) -> Result<i64, Error> {
    let columns: Vec<&str> = spec.fields.iter().map(|f| f.column).collect();
    let marks: Vec<String> = (0..spec.fields.len())
        .map(|i| format!("${}", i + 5))
        .collect();
    let sql = format!(
        "INSERT INTO {} (sub_account_id, account_id, id, deleted_at, {})
     VALUES ($1, $2, $3, $4, {}) RETURNING version",
        spec.table,
        columns.join(", "),
        marks.join(", ")
    );
    let mut params = vec![
        text(&place.sub_account_id),
        text(&place.account_id),
        text(id),
        deleted_param(state),
    ];
    params.extend(spec.fields.iter().map(|f| value(f, state.get(f.key))));
    let row = one(db, &sql, &params).await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(1))
}

pub async fn write_object(
    db: &Db,
    place: &Place,
    spec: &ObjectSpec,
    id: &str,
    state: &JsonObject,
) -> Result<i64, Error> {
    let sets: Vec<String> = spec
        .fields
        .iter()
        .enumerate()
        .map(|(i, f)| format!("{} = ${}", f.column, i + 5))
        .collect();
    let sql = format!(
        "UPDATE {} SET deleted_at = $4, {}, version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
        spec.table,
        sets.join(", ")
    );
    let mut params = vec![
        text(&place.sub_account_id),
        text(&place.account_id),
        text(id),
        deleted_param(state),
    ];
    params.extend(spec.fields.iter().map(|f| value(f, state.get(f.key))));
    match one(db, &sql, &params).await? {
        Some(row) => Ok(row.i64("version").unwrap_or(0)),
        None => Err(Error::other(format!("the {} {id} is gone", spec.kind))),
    }
}

pub fn log_object(
    ctx: &Ctx,
    spec: &ObjectSpec,
    id: &str,
    before: Option<(&JsonObject, i64)>,
    after: (&JsonObject, i64),
) {
    let was = before.map(|(state, version)| (Value::Object(state.clone()), version));
    changed(
        ctx,
        spec.kind,
        id,
        was.as_ref().map(|(v, n)| (v, *n)),
        (&Value::Object(after.0.clone()), after.1),
    );
}

pub async fn save_object(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    spec: &ObjectSpec,
    current: &ObjectRow,
    next: &JsonObject,
) -> Result<Option<i64>, Error> {
    let before = state_of_object(spec, &current.state);
    let after = state_of_object(spec, next);
    if same_value(
        &Value::Object(before.clone()),
        &Value::Object(after.clone()),
    ) {
        return Ok(None);
    }
    let version = write_object(db, place, spec, &current.id, &after).await?;
    log_object(
        ctx,
        spec,
        &current.id,
        Some((&before, current.version)),
        (&after, version),
    );
    Ok(Some(version))
}

pub async fn lock_object_version(
    db: &Db,
    place: &Place,
    spec: &ObjectSpec,
    record_id: &str,
) -> Result<Option<i64>, Error> {
    Ok(load_object(db, place, spec, record_id, true)
        .await?
        .map(|r| r.version))
}

pub async fn restore_object(
    db: &Db,
    place: &Place,
    spec: &ObjectSpec,
    record_id: &str,
    state: &Value,
) -> Result<Restored, Error> {
    let Some(current) = load_object(db, place, spec, record_id, true).await? else {
        return Err(Error::other(format!(
            "the {} {record_id} is gone",
            spec.kind
        )));
    };
    let next = if state.is_null() {
        let mut next = state_of_object(spec, &current.state);
        let at = match current.deleted_at() {
            Some(at) => at,
            None => iso_ms(database_now(db).await?),
        };
        next.insert("deletedAt".into(), Value::String(at));
        next
    } else {
        state_of_object(spec, state.as_object().unwrap_or(&Map::new()))
    };
    Ok(Restored {
        version: write_object(db, place, spec, record_id, &next).await?,
        ..Restored::default()
    })
}

pub async fn describe_object(
    db: &Db,
    place: &Place,
    spec: &ObjectSpec,
    record_id: &str,
) -> Result<Option<String>, Error> {
    let current = load_object(db, place, spec, record_id, false).await?;
    Ok(Some(match current {
        None => "it is gone".to_owned(),
        Some(c) => match (c.get("name"), c.get("title")) {
            (Value::String(name), _) => format!("it is now \"{name}\""),
            (_, Value::String(title)) => format!("it is now \"{title}\""),
            _ => "it is now changed".to_owned(),
        },
    }))
}

pub struct ObjectUndo(pub &'static ObjectSpec);

#[async_trait]
impl RecordUndoTarget for ObjectUndo {
    async fn lock_version(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
    ) -> Result<Option<i64>, Error> {
        lock_object_version(db, place, self.0, record_id).await
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        state: &Value,
        _was: Option<&Value>,
        _ctx: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        restore_object(db, place, self.0, record_id, state).await
    }

    async fn describe(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        _visibility: &RecordVisibility,
    ) -> Result<Option<String>, Error> {
        describe_object(db, place, self.0, record_id).await
    }
}

pub static STATUS: ObjectSpec = ObjectSpec {
    kind: "task-status",
    table: "task_statuses",
    fields: &[
        field("projectId", "project_id"),
        field("name", "name"),
        field("done", "done"),
        field("position", "position"),
    ],
};

pub static FOLDER: ObjectSpec = ObjectSpec {
    kind: "project-folder",
    table: "project_folders",
    fields: &[field("name", "name"), field("parentId", "parent_id")],
};

pub static TEMPLATE: ObjectSpec = ObjectSpec {
    kind: "project-template",
    table: "project_templates",
    fields: &[
        field("name", "name"),
        field("roles", "roles"),
        ObjectField {
            json: true,
            ..field("tasks", "tasks")
        },
    ],
};

pub static SERIES: ObjectSpec = ObjectSpec {
    kind: "task-series",
    table: "task_series",
    fields: &[
        field("title", "title"),
        field("description", "description"),
        field("assigneeIds", "assignee_ids"),
        field("recordIds", "record_ids"),
        field("projectId", "project_id"),
        ObjectField {
            json: true,
            ..field("recurrence", "recurrence")
        },
        ObjectField {
            date: true,
            ..field("endsOn", "ends_on")
        },
        field("active", "active"),
        ObjectField {
            time: true,
            ..field("nextAt", "next_at")
        },
    ],
};
