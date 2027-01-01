// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::Error;
use madops_base::indexmap::IndexMap;
use madops_base::json::{JsonObject, iso_ms, same_value};
use madops_base::record::{
    FieldDef, KindHooks, LoadFields, MergeCheck, Owned, Place, RecordInfo, RecordMerge,
    RecordTable, RecordUndoTarget, Restored, SaveOptions, SharedState, Sight, StateChange, acting_user,
    TrashFollower, TrashMove, UndoItem, Where, bump_versions, db_of, find_records, forbidden,
    hidden_keys,
    invalid, is_admin, is_state_snapshot, json_object, load_fields, lock_records, not_found,
    row_snapshot, rows, save_states, state_of, tag_out, tags_by_ids, text, values_by_key,
};
use madops_base::tool::BoxFuture;
use madops_base::visibility::{RecordAssignment, RecordVisibility, is_record_visible};
use serde_json::{Map, Value, json};

use crate::objects::{SERIES, load_objects, save_object, state_of_object};
pub use madops_base::ids::unique_of as unique;

pub const TASK: &str = "task";
pub const PROJECT: &str = "project";

pub struct Column {
    pub key: &'static str,
    pub column: &'static str,
    pub json: bool,
    pub date: bool,
}

const fn col(key: &'static str, column: &'static str) -> Column {
    Column {
        key,
        column,
        json: false,
        date: false,
    }
}

pub struct KindSpec {
    pub kind: &'static str,
    pub table: &'static str,
    pub columns: &'static [Column],
}

pub static TASK_SPEC: KindSpec = KindSpec {
    kind: TASK,
    table: "tasks",
    columns: &[
        col("title", "title"),
        col("description", "description"),
        col("assigneeIds", "assignee_ids"),
        col("dueAt", "due_at"),
        col("priority", "priority"),
        col("statusId", "status_id"),
        col("done", "done"),
        col("completedAt", "completed_at"),
        col("completedBy", "completed_by"),
        col("projectId", "project_id"),
        col("parentId", "parent_id"),
        col("recordIds", "record_ids"),
        Column {
            json: true,
            ..col("reminders", "reminders")
        },
        col("seriesId", "series_id"),
        col("waitsOn", "waits_on"),
    ],
};

pub static PROJECT_SPEC: KindSpec = KindSpec {
    kind: PROJECT,
    table: "projects",
    columns: &[
        col("name", "name"),
        col("description", "description"),
        col("memberIds", "member_ids"),
        Column {
            date: true,
            ..col("startOn", "start_on")
        },
        Column {
            date: true,
            ..col("dueOn", "due_on")
        },
        col("recordId", "record_id"),
        col("private", "private"),
        col("folderId", "folder_id"),
    ],
};

pub fn spec_of(kind: &str) -> &'static KindSpec {
    if kind == TASK {
        &TASK_SPEC
    } else {
        &PROJECT_SPEC
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypedRow {
    pub id: String,
    pub typed: JsonObject,
}

pub fn get<'a>(o: &'a JsonObject, key: &str) -> &'a Value {
    o.get(key).unwrap_or(&Value::Null)
}

pub fn s(o: &JsonObject, key: &str) -> String {
    get(o, key).as_str().unwrap_or("").to_owned()
}

pub fn opt(o: &JsonObject, key: &str) -> Option<String> {
    get(o, key).as_str().map(str::to_owned)
}

pub fn strs(o: &JsonObject, key: &str) -> Vec<String> {
    get(o, key)
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub fn flag(o: &JsonObject, key: &str) -> bool {
    get(o, key).as_bool().unwrap_or(false)
}

fn columns_sql(spec: &KindSpec) -> String {
    let cols: Vec<String> = spec
        .columns
        .iter()
        .map(|f| {
            if f.date {
                format!("to_char({}, 'YYYY-MM-DD') AS \"{}\"", f.column, f.key)
            } else {
                format!("{} AS \"{}\"", f.column, f.key)
            }
        })
        .collect();
    format!("id, {}", cols.join(", "))
}

fn convert(spec: &KindSpec, row: &Value) -> TypedRow {
    let mut typed = Map::new();
    for f in spec.columns {
        if let Some(v) = row.get(f.key) {
            typed.insert(f.key.into(), v.clone());
        }
    }
    TypedRow {
        id: row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        typed,
    }
}

fn task_columns() -> String {
    columns_sql(&TASK_SPEC)
}

fn project_columns() -> String {
    columns_sql(&PROJECT_SPEC)
}

fn task_convert(row: &Value) -> TypedRow {
    convert(&TASK_SPEC, row)
}

fn project_convert(row: &Value) -> TypedRow {
    convert(&PROJECT_SPEC, row)
}

pub static TASK_TABLE: RecordTable<TypedRow> = RecordTable {
    table: "tasks",
    columns: task_columns,
    convert: task_convert,
};
pub static PROJECT_TABLE: RecordTable<TypedRow> = RecordTable {
    table: "projects",
    columns: project_columns,
    convert: project_convert,
};

pub fn table_of(kind: &str) -> &'static RecordTable<TypedRow> {
    if kind == TASK {
        &TASK_TABLE
    } else {
        &PROJECT_TABLE
    }
}

fn values(spec: &KindSpec, t: &JsonObject) -> Vec<Param> {
    spec.columns
        .iter()
        .map(|f| match t.get(f.key) {
            None => Param::Null,
            Some(v) if f.json => Param::json(v),
            Some(v) => Param::from_value(v),
        })
        .collect()
}

pub fn pick(spec: &KindSpec, row: &JsonObject) -> JsonObject {
    let mut out = Map::new();
    for f in spec.columns {
        if let Some(v) = row.get(f.key) {
            out.insert(f.key.into(), v.clone());
        }
    }
    out
}

pub async fn insert_typed(
    db: &Db,
    place: &Place,
    kind: &str,
    id: &str,
    t: &JsonObject,
) -> Result<RecordInfo, Error> {
    let spec = spec_of(kind);
    let cols: Vec<&str> = spec.columns.iter().map(|f| f.column).collect();
    let marks: Vec<String> = (0..spec.columns.len())
        .map(|i| format!("${}", i + 4))
        .collect();
    let mut params = vec![
        text(&place.sub_account_id),
        text(&place.account_id),
        text(id),
    ];
    params.extend(values(spec, t));
    let made = table_of(kind)
        .insert(
            db,
            &format!(
                "(sub_account_id, account_id, id, {}) VALUES ($1, $2, $3, {})",
                cols.join(", "),
                marks.join(", ")
            ),
            &params,
        )
        .await?;
    made.into_iter()
        .next()
        .ok_or_else(|| Error::other(format!("a new {} has no identity row", spec.kind)))
}

pub async fn write_typed_row(
    db: &Db,
    place: &Place,
    kind: &str,
    id: &str,
    t: &JsonObject,
) -> Result<(), Error> {
    let spec = spec_of(kind);
    let sets: Vec<String> = spec
        .columns
        .iter()
        .enumerate()
        .map(|(i, f)| format!("{} = ${}", f.column, i + 4))
        .collect();
    let mut params = vec![
        text(&place.sub_account_id),
        text(&place.account_id),
        text(id),
    ];
    params.extend(values(spec, t));
    rows(
        db,
        &format!(
            "UPDATE {} SET {} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            spec.table,
            sets.join(", ")
        ),
        &params,
    )
    .await?;
    Ok(())
}

pub async fn load_typed(
    db: &Db,
    place: &Place,
    kind: &str,
    ids: &[String],
    lock: bool,
) -> Result<IndexMap<String, TypedRow>, Error> {
    table_of(kind).load(db, place, ids, lock).await
}

pub struct RecordState<'a> {
    pub typed: &'a JsonObject,
    pub shared: &'a SharedState,
    pub version: i64,
}

pub fn snapshot_of(kind: &str, typed: &JsonObject, shared: &SharedState) -> JsonObject {
    let mut out = typed.clone();
    for (k, v) in json_object(&state_of(shared).to_json()) {
        out.insert(k, v);
    }
    row_snapshot(
        if kind == PROJECT {
            "public.projects"
        } else {
            "public.tasks"
        },
        &out,
    )
}

pub fn log_record(
    ctx: &Ctx,
    kind: &str,
    id: &str,
    before: Option<RecordState<'_>>,
    after: RecordState<'_>,
) {
    ctx.activity.change(ChangeLine::new(
        kind,
        id,
        before
            .as_ref()
            .map(|b| snapshot_of(kind, b.typed, b.shared)),
        Some(snapshot_of(kind, after.typed, after.shared)),
        before.as_ref().map(|b| b.version),
        after.version,
    ));
}

fn replace_merged(ids: &[String], merge: &RecordMerge) -> Vec<String> {
    unique(
        &ids.iter()
            .map(|r| {
                if *r == merge.merged_id {
                    merge.kept_id.clone()
                } else {
                    r.clone()
                }
            })
            .collect::<Vec<_>>(),
    )
}

pub async fn follow_task_merge(ctx: Ctx, place: Place, merge: RecordMerge) -> Result<(), Error> {
    let db = db_of(&ctx)?;
    let place = &place;
    let tasks: Vec<String> = rows(
        db,
        "SELECT id FROM tasks WHERE sub_account_id = $1 AND account_id = $2 AND $3::uuid = ANY (record_ids) ORDER BY id",
        &[text(&place.sub_account_id), text(&place.account_id), text(&merge.merged_id)],
    )
    .await?
    .iter()
    .map(|r| r.string("id"))
    .collect();
    let projects: Vec<String> = rows(
        db,
        "SELECT id FROM projects WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 ORDER BY id",
        &[text(&place.sub_account_id), text(&place.account_id), text(&merge.merged_id)],
    )
    .await?
    .iter()
    .map(|r| r.string("id"))
    .collect();
    let all: Vec<String> = tasks.iter().chain(projects.iter()).cloned().collect();
    let records = find_records(db, place, &all, true).await?;
    let typed = load_typed(db, place, TASK, &tasks, true).await?;
    let bumped = bump_versions(db, place, &tasks).await?;
    for id in &tasks {
        let (Some(record), Some(row)) = (records.get(id), typed.get(id)) else {
            continue;
        };
        let before = pick(&TASK_SPEC, &row.typed);
        let mut next = before.clone();
        next.insert(
            "recordIds".into(),
            json!(replace_merged(&strs(&before, "recordIds"), &merge)),
        );
        write_typed_row(db, place, TASK, id, &next).await?;
        let shared = state_of(&record.shared());
        log_record(
            &ctx,
            TASK,
            id,
            Some(RecordState {
                typed: &before,
                shared: &shared,
                version: record.version,
            }),
            RecordState {
                typed: &next,
                shared: &shared,
                version: bumped.get(id).copied().unwrap_or(record.version + 1),
            },
        );
    }
    let project_rows = load_typed(db, place, PROJECT, &projects, true).await?;
    for id in &projects {
        let (Some(record), Some(row)) = (records.get(id), project_rows.get(id)) else {
            continue;
        };
        if opt(&row.typed, "recordId").as_deref() != Some(merge.merged_id.as_str()) {
            continue;
        }
        let mut next = pick(&PROJECT_SPEC, &row.typed);
        next.insert("recordId".into(), Value::String(merge.kept_id.clone()));
        save_record(
            &ctx,
            db,
            place,
            PROJECT,
            (record, &row.typed),
            &next,
            state_of(&record.shared()),
        )
        .await?;
    }
    let series = load_objects(
        db,
        place,
        &SERIES,
        "$3::uuid = ANY (record_ids)",
        vec![text(&merge.merged_id)],
        true,
    )
    .await?;
    for row in &series {
        let ids: Vec<String> = row
            .get("recordIds")
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let mut next = state_of_object(&SERIES, &row.state);
        next.insert("recordIds".into(), json!(replace_merged(&ids, &merge)));
        save_object(&ctx, db, place, &SERIES, row, &next).await?;
    }
    Ok(())
}

pub async fn check_task_merge(
    ctx: Ctx,
    place: Place,
    merge: RecordMerge,
) -> Result<MergeCheck, Error> {
    let found = rows(
        db_of(&ctx)?,
        "SELECT count(*) AS n FROM tasks WHERE sub_account_id = $1 AND account_id = $2 AND $3::uuid = ANY (record_ids)",
        &[text(&place.sub_account_id), text(&place.account_id), text(&merge.merged_id)],
    )
    .await?;
    let n = found
        .first()
        .and_then(|r| r.str("n").and_then(|n| n.parse().ok()))
        .unwrap_or(0);
    let mut moves = IndexMap::new();
    moves.insert("tasks".to_owned(), n);
    Ok(MergeCheck {
        moves,
        blockers: Vec::new(),
    })
}

pub fn empty_state() -> SharedState {
    SharedState {
        owner_id: None,
        follower_ids: Vec::new(),
        tag_ids: Vec::new(),
        fields: Map::new(),
        deleted_at: None,
    }
}

pub fn fixed_defs(
    defs: Vec<FieldDef>,
) -> impl Fn(String) -> BoxFuture<Result<Vec<FieldDef>, Error>> + Send + Sync {
    move |_kind: String| {
        let defs = defs.clone();
        Box::pin(async move { Ok(defs) }) as BoxFuture<Result<Vec<FieldDef>, Error>>
    }
}

async fn put_shared(
    db: &Db,
    place: &Place,
    kind: &str,
    record: &RecordInfo,
    next: SharedState,
) -> Result<i64, Error> {
    let defs = load_fields(db, place, Some(kind), LoadFields::default()).await?;
    let defs_of = fixed_defs(defs);
    let lines = save_states(
        db,
        place,
        &[StateChange {
            record: record.clone(),
            next,
        }],
        &defs_of,
        SaveOptions {
            follow: Some(false),
            owners: None,
        },
    )
    .await?;
    if let Some(line) = lines.first() {
        return Ok(line.version_after);
    }
    Ok(bump_versions(db, place, std::slice::from_ref(&record.id))
        .await?
        .get(&record.id)
        .copied()
        .unwrap_or(record.version + 1))
}

fn string_list(v: Option<&Value>) -> Option<Vec<String>> {
    match v {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        ),
    }
}

pub async fn restore_record(
    db: &Db,
    place: &Place,
    kind: &str,
    record_id: &str,
    state: &Value,
) -> Result<Restored, Error> {
    let Some(record) = find_records(db, place, &[record_id.to_owned()], true)
        .await?
        .get(record_id)
        .cloned()
    else {
        return Err(Error::other(format!("the {kind} {record_id} is gone")));
    };
    if state.is_null() {
        let deleted_at = match &record.deleted_at {
            Some(at) => at.clone(),
            None => iso_ms(database_now(db).await?),
        };
        let next = SharedState {
            deleted_at: Some(deleted_at),
            ..state_of(&record.shared())
        };
        return Ok(Restored {
            version: put_shared(db, place, kind, &record, next).await?,
            ..Restored::default()
        });
    }
    if is_state_snapshot(state) || !state.is_object() {
        return Err(Error::other(format!(
            "a {kind} line of {record_id} holds no {kind}"
        )));
    }
    let s = json_object(state);
    write_typed_row(db, place, kind, record_id, &pick(spec_of(kind), &s)).await?;
    let shared = SharedState {
        owner_id: match s.get("ownerId") {
            None => record.owner_id.clone(),
            Some(v) => v.as_str().map(str::to_owned),
        },
        follower_ids: string_list(s.get("followerIds"))
            .unwrap_or_else(|| record.follower_ids.clone()),
        tag_ids: string_list(s.get("tagIds")).unwrap_or_else(|| record.tag_ids.clone()),
        fields: match s.get("fields") {
            None | Some(Value::Null) => record.fields.clone(),
            Some(v) => json_object(v),
        },
        deleted_at: s
            .get("deletedAt")
            .and_then(Value::as_str)
            .map(str::to_owned),
    };
    Ok(Restored {
        version: put_shared(db, place, kind, &record, shared).await?,
        ..Restored::default()
    })
}

pub async fn describe_record(
    db: &Db,
    place: &Place,
    kind: &str,
    record_id: &str,
) -> Result<Option<String>, Error> {
    let row = load_typed(db, place, kind, &[record_id.to_owned()], false)
        .await?
        .swap_remove(record_id);
    Ok(Some(match row {
        Some(row) => format!(
            "it is now {}",
            if kind == TASK {
                describe_task(&row.typed)
            } else {
                describe_project(&row.typed)
            }
        ),
        None => "it is gone".to_owned(),
    }))
}

pub fn describe_task(t: &JsonObject) -> String {
    let due = match opt(t, "dueAt").filter(|d| !d.is_empty()) {
        Some(d) => format!("due {d}"),
        None => "with no due date".to_owned(),
    };
    [
        format!("\"{}\"", s(t, "title")),
        due,
        format!("priority {}", s(t, "priority")),
        if flag(t, "done") { "done" } else { "open" }.to_owned(),
    ]
    .join(", ")
}

pub fn describe_project(p: &JsonObject) -> String {
    let mut parts = vec![format!("\"{}\"", s(p, "name"))];
    if let Some(start) = opt(p, "startOn").filter(|d| !d.is_empty()) {
        parts.push(format!("starting {start}"));
    }
    if let Some(due) = opt(p, "dueOn").filter(|d| !d.is_empty()) {
        parts.push(format!("due {due}"));
    }
    if flag(p, "private") {
        parts.push("private".to_owned());
    }
    parts.join(", ")
}

pub async fn after_task_undo(ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
    let ids = unique(
        &items
            .iter()
            .map(|i| i.record_id.clone())
            .collect::<Vec<_>>(),
    );
    let stranded = rows(
        db_of(ctx)?,
        "SELECT t.title, coalesce(hp.name, ht.title) AS holder FROM tasks t
     JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
     JOIN records h ON h.sub_account_id = t.sub_account_id AND h.account_id = t.account_id AND (h.id = t.project_id OR h.id = t.parent_id)
     LEFT JOIN projects hp ON hp.sub_account_id = h.sub_account_id AND hp.account_id = h.account_id AND hp.id = h.id
     LEFT JOIN tasks ht ON ht.sub_account_id = h.sub_account_id AND ht.account_id = h.account_id AND ht.id = h.id
     WHERE t.sub_account_id = $1 AND t.account_id = $2 AND r.deleted_at IS NULL AND h.deleted_at IS NOT NULL
       AND (t.id = ANY ($3::uuid[]) OR t.project_id = ANY ($3::uuid[]) OR t.parent_id = ANY ($3::uuid[]))
     LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    if let Some(first) = stranded.first() {
        return Err(invalid(
            "entryId",
            format!("Undoing this would leave \"{}\" live in \"{}\", which would be in the trash. Move or delete it first.", first.string("title"), first.str("holder").unwrap_or_else(|| "null".to_owned())),
        )
        .into());
    }
    Ok(())
}

pub async fn require_may_hide(ctx: &Ctx, place: &Place, owner_id: Option<&str>) -> Result<(), Error> {
    let me = acting_user(&ctx.tenant);
    if (me.is_none() || me.as_deref() != owner_id) && !tasks_admin(ctx, place).await? {
        return Err(forbidden(
            "Only the Project's owner or an Admin may make it private or public.",
            None,
        )
        .into());
    }
    Ok(())
}

pub struct ProjectUndo;

#[async_trait]
impl RecordUndoTarget for ProjectUndo {
    async fn lock_version(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
    ) -> Result<Option<i64>, Error> {
        Ok(lock_records(db, place, &[record_id.to_owned()])
            .await?
            .get(record_id)
            .copied())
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
        restore_record(db, place, PROJECT, record_id, state).await
    }

    async fn describe(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        _visibility: &RecordVisibility,
    ) -> Result<Option<String>, Error> {
        describe_record(db, place, PROJECT, record_id).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let ids: Vec<String> = items.iter().map(|i| i.record_id.clone()).collect();
        let now = project_access(db_of(ctx)?, place, &ids).await?;
        for item in items {
            let (Some(was), Some(project)) = (&item.was, now.get(&item.record_id)) else {
                continue;
            };
            let switched = was["private"].as_bool().is_some_and(|private| private != project.private);
            if switched {
                require_may_hide(ctx, place, was["ownerId"].as_str()).await?;
            }
        }
        after_task_undo(ctx, place, items).await
    }
}

pub async fn save_record(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    kind: &str,
    current: (&RecordInfo, &JsonObject),
    typed_in: &JsonObject,
    shared: SharedState,
) -> Result<Option<i64>, Error> {
    let spec = spec_of(kind);
    let (record, row) = current;
    let before = pick(spec, row);
    let after = pick(spec, typed_in);
    let typed_changed = !same_value(
        &Value::Object(before.clone()),
        &Value::Object(after.clone()),
    );
    let defs = load_fields(db, place, Some(kind), LoadFields::default()).await?;
    let defs_of = fixed_defs(defs);
    let lines = save_states(
        db,
        place,
        &[StateChange {
            record: record.clone(),
            next: shared.clone(),
        }],
        &defs_of,
        SaveOptions::default(),
    )
    .await?;
    if !typed_changed && lines.is_empty() {
        return Ok(None);
    }
    let version = match lines.first() {
        Some(line) => line.version_after,
        None => bump_versions(db, place, std::slice::from_ref(&record.id))
            .await?
            .get(&record.id)
            .copied()
            .unwrap_or(record.version + 1),
    };
    if typed_changed {
        write_typed_row(db, place, kind, &record.id, &after).await?;
        let was = state_of(&record.shared());
        log_record(
            ctx,
            kind,
            &record.id,
            Some(RecordState {
                typed: &before,
                shared: &was,
                version: record.version,
            }),
            RecordState {
                typed: &after,
                shared: &shared,
                version,
            },
        );
    } else {
        for line in lines {
            ctx.activity.change(line);
        }
    }
    Ok(Some(version))
}

pub async fn tasks_admin(ctx: &Ctx, place: &Place) -> Result<bool, Error> {
    let manages = is_admin(ctx, place, Some("projects")).await?;
    admin_for_tasks(ctx, place, manages).await
}

async fn admin_for_tasks(ctx: &Ctx, place: &Place, manages_projects: bool) -> Result<bool, Error> {
    if manages_projects {
        return Ok(true);
    }
    is_admin(ctx, place, Some("tasks")).await
}

pub fn in_project(owner_id: Option<&str>, member_ids: &[String], viewer_id: Option<&str>) -> bool {
    viewer_id.is_some_and(|v| owner_id == Some(v) || member_ids.iter().any(|m| m == v))
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectAccess {
    pub owner_id: Option<String>,
    pub member_ids: Vec<String>,
    pub follower_ids: Vec<String>,
    pub private: bool,
    pub name: String,
    pub deleted_at: Option<String>,
}

pub async fn folders_holding_projects(db: &Db, place: &Place) -> Result<Vec<String>, Error> {
    Ok(rows(
        db,
        "SELECT DISTINCT p.folder_id FROM projects p
     JOIN records r ON r.sub_account_id = p.sub_account_id AND r.account_id = p.account_id AND r.id = p.id
     WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.folder_id IS NOT NULL AND r.deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?
    .iter()
    .map(|r| r.string("folder_id"))
    .collect())
}

fn row_strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub async fn project_access(
    db: &Db,
    place: &Place,
    ids: &[String],
) -> Result<IndexMap<String, ProjectAccess>, Error> {
    let mut out = IndexMap::new();
    let ids = unique(ids);
    if ids.is_empty() {
        return Ok(out);
    }
    let found = rows(
        db,
        "SELECT p.id, s.owner_id, p.member_ids, p.private, p.name, r.deleted_at,
       ARRAY(SELECT f.user_id::text FROM record_followers f WHERE f.sub_account_id = p.sub_account_id AND f.account_id = p.account_id AND f.record_id = p.id) AS follower_ids
     FROM projects p
     JOIN records r ON r.sub_account_id = p.sub_account_id AND r.account_id = p.account_id AND r.id = p.id
     LEFT JOIN record_state s ON s.sub_account_id = p.sub_account_id AND s.account_id = p.account_id AND s.record_id = p.id
     WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = ANY ($3::uuid[])",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    for p in &found {
        out.insert(
            p.string("id"),
            ProjectAccess {
                owner_id: p.str("owner_id"),
                member_ids: row_strings(Some(&p.value("member_ids"))),
                follower_ids: row_strings(Some(&p.value("follower_ids"))),
                private: p.bool("private").unwrap_or(false),
                name: p.string("name"),
                deleted_at: p.str("deleted_at"),
            },
        );
    }
    Ok(out)
}

fn visible(visibility: &RecordVisibility, owner_ids: Vec<String>, follower_ids: &[String]) -> bool {
    is_record_visible(
        visibility,
        &RecordAssignment {
            id: None,
            owner_ids,
            follower_ids: follower_ids.to_vec(),
        },
    )
}

pub fn task_visible(
    visibility: &RecordVisibility,
    record: &RecordInfo,
    task: &JsonObject,
    project: Option<&ProjectAccess>,
) -> bool {
    let mut owners: Vec<String> = record.owner_id.iter().cloned().collect();
    owners.extend(strs(task, "assigneeIds"));
    if visible(visibility, owners, &record.follower_ids) {
        return true;
    }
    project.is_some_and(|p| {
        visible(
            visibility,
            p.owner_id.iter().cloned().collect(),
            &p.follower_ids,
        )
    })
}

pub fn project_visible(
    visibility: &RecordVisibility,
    record: &RecordInfo,
    project: &JsonObject,
) -> bool {
    let mut owners: Vec<String> = record.owner_id.iter().cloned().collect();
    owners.extend(strs(project, "memberIds"));
    visible(visibility, owners, &record.follower_ids)
}

pub struct Visible {
    pub record: RecordInfo,
    pub row: TypedRow,
}

#[derive(Clone, Copy, Default)]
pub struct VisibleOptions {
    pub lock: bool,
    pub trash: bool,
}

async fn load_visible(
    ctx: &Ctx,
    place: &Place,
    kind: &str,
    id: &str,
    options: VisibleOptions,
) -> Result<(RecordInfo, TypedRow), Error> {
    let db = db_of(ctx)?;
    let ids = [id.to_owned()];
    let (records, typed) = if options.lock {
        let records = find_records(db, place, &ids, true).await?;
        (records, None)
    } else {
        let loaded = table_of(kind).read(db, place, &ids).await?;
        (loaded.records, Some(loaded.rows))
    };
    let Some(record) = records.get(id).cloned() else {
        return Err(not_found().into());
    };
    if record.kind != kind || (record.deleted_at.is_some() && !options.trash) {
        return Err(not_found().into());
    }
    let row = match typed {
        Some(rows) => rows.get(id).cloned(),
        None => load_typed(db, place, kind, &ids, true)
            .await?
            .get(id)
            .cloned(),
    };
    let Some(row) = row else {
        return Err(not_found().into());
    };
    Ok((record, row))
}

pub async fn visible_task(
    ctx: &Ctx,
    place: &Place,
    id: &str,
    options: VisibleOptions,
) -> Result<Visible, Error> {
    let (record, row) = load_visible(ctx, place, TASK, id, options).await?;
    let p = match opt(&row.typed, "projectId") {
        None => None,
        Some(pid) => project_access(db_of(ctx)?, place, std::slice::from_ref(&pid))
            .await?
            .swap_remove(&pid),
    };
    if !task_visible(&ctx.visibility, &record, &row.typed, p.as_ref()) {
        return Err(not_found().into());
    }
    if let Some(p) = &p
        && p.private
        && !in_project(
            p.owner_id.as_deref(),
            &p.member_ids,
            ctx.visibility.viewer_id.as_deref(),
        )
        && !tasks_admin(ctx, place).await?
    {
        return Err(not_found().into());
    }
    Ok(Visible { record, row })
}

pub async fn visible_project(
    ctx: &Ctx,
    place: &Place,
    id: &str,
    options: VisibleOptions,
) -> Result<Visible, Error> {
    let (record, row) = load_visible(ctx, place, PROJECT, id, options).await?;
    if !project_visible(&ctx.visibility, &record, &row.typed) {
        return Err(not_found().into());
    }
    if flag(&row.typed, "private")
        && !in_project(
            record.owner_id.as_deref(),
            &strs(&row.typed, "memberIds"),
            ctx.visibility.viewer_id.as_deref(),
        )
        && !tasks_admin(ctx, place).await?
    {
        return Err(not_found().into());
    }
    Ok(Visible { record, row })
}

pub static TASK_OWNED: LazyLock<Owned> = LazyLock::new(|| {
    Arc::new(|viewer: &str| {
        format!(
            "EXISTS (SELECT 1 FROM tasks t WHERE t.sub_account_id = r.sub_account_id AND t.account_id = r.account_id AND t.id = r.id AND {viewer} = ANY (t.assignee_ids))
   OR EXISTS (SELECT 1 FROM record_state s WHERE s.sub_account_id = r.sub_account_id AND s.account_id = r.account_id AND s.record_id = r.id AND s.owner_id = {viewer})
   OR EXISTS (SELECT 1 FROM tasks t JOIN projects p ON p.sub_account_id = t.sub_account_id AND p.account_id = t.account_id AND p.id = t.project_id
              WHERE t.sub_account_id = r.sub_account_id AND t.account_id = r.account_id AND t.id = r.id
                AND (EXISTS (SELECT 1 FROM record_state ps WHERE ps.sub_account_id = p.sub_account_id AND ps.account_id = p.account_id AND ps.record_id = p.id AND ps.owner_id = {viewer})
                  OR EXISTS (SELECT 1 FROM record_followers pf WHERE pf.sub_account_id = p.sub_account_id AND pf.account_id = p.account_id AND pf.record_id = p.id AND pf.user_id = {viewer})))"
        )
    })
});

pub static PROJECT_OWNED: LazyLock<Owned> = LazyLock::new(|| {
    Arc::new(|viewer: &str| {
        format!(
            "EXISTS (SELECT 1 FROM projects p WHERE p.sub_account_id = r.sub_account_id AND p.account_id = r.account_id AND p.id = r.id AND {viewer} = ANY (p.member_ids))
   OR EXISTS (SELECT 1 FROM record_state s WHERE s.sub_account_id = r.sub_account_id AND s.account_id = r.account_id AND s.record_id = r.id AND s.owner_id = {viewer})"
        )
    })
});

fn member_of(alias: &str, viewer: &str) -> String {
    format!(
        "(coalesce({viewer}::uuid = ANY ({alias}.member_ids), false) OR EXISTS (SELECT 1 FROM record_state ps WHERE ps.sub_account_id = {alias}.sub_account_id
          AND ps.account_id = {alias}.account_id AND ps.record_id = {alias}.id AND ps.owner_id = {viewer}::uuid))"
    )
}

pub fn task_privacy(viewer_id: Option<String>) -> Where {
    Arc::new(move |param: &mut dyn FnMut(Value) -> String| {
        let viewer = param(json!(viewer_id));
        format!(
            "NOT EXISTS (SELECT 1 FROM tasks t JOIN projects p ON p.sub_account_id = t.sub_account_id AND p.account_id = t.account_id AND p.id = t.project_id
                        WHERE t.sub_account_id = r.sub_account_id AND t.account_id = r.account_id AND t.id = r.id AND p.private AND NOT {})",
            member_of("p", &viewer)
        )
    })
}

pub fn project_privacy(viewer_id: Option<String>) -> Where {
    Arc::new(move |param: &mut dyn FnMut(Value) -> String| {
        let viewer = param(json!(viewer_id));
        format!(
            "NOT EXISTS (SELECT 1 FROM projects p WHERE p.sub_account_id = r.sub_account_id AND p.account_id = r.account_id AND p.id = r.id AND p.private AND NOT {})",
            member_of("p", &viewer)
        )
    })
}

async fn seen_of(
    ctx: Ctx,
    place: Place,
    records: Vec<RecordInfo>,
    kind: &'static str,
) -> Result<HashSet<String>, Error> {
    let db = db_of(&ctx)?;
    let ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
    let viewer = ctx.visibility.viewer_id.clone();
    let mut shown: Vec<(&RecordInfo, Option<String>)> = Vec::new();
    if kind == TASK {
        let typed = load_typed(db, &place, TASK, &ids, false).await?;
        let project_ids: Vec<String> = typed
            .values()
            .filter_map(|t| opt(&t.typed, "projectId"))
            .collect();
        let projects = project_access(db, &place, &project_ids).await?;
        for r in &records {
            if let Some(t) = typed.get(&r.id) {
                let pid = opt(&t.typed, "projectId");
                if task_visible(
                    &ctx.visibility,
                    r,
                    &t.typed,
                    pid.as_ref().and_then(|p| projects.get(p)),
                ) {
                    shown.push((r, pid));
                }
            }
        }
    } else {
        let typed = load_typed(db, &place, PROJECT, &ids, false).await?;
        for r in &records {
            if let Some(p) = typed.get(&r.id)
                && project_visible(&ctx.visibility, r, &p.typed)
            {
                shown.push((r, Some(r.id.clone())));
            }
        }
    }
    let access = project_access(
        db,
        &place,
        &shown
            .iter()
            .filter_map(|(_, p)| p.clone())
            .collect::<Vec<_>>(),
    )
    .await?;
    let mut out = HashSet::new();
    let mut admin: Option<bool> = None;
    for (record, pid) in &shown {
        if let Some(p) = pid.as_ref().and_then(|p| access.get(p))
            && p.private
            && !in_project(p.owner_id.as_deref(), &p.member_ids, viewer.as_deref())
        {
            if admin.is_none() {
                admin = Some(tasks_admin(&ctx, &place).await?);
            }
            if admin != Some(true) {
                continue;
            }
        }
        out.insert(record.id.clone());
    }
    Ok(out)
}

async fn followers_of(
    db: Db,
    place: Place,
    moved: Vec<TrashMove>,
) -> Result<Vec<TrashFollower>, Error> {
    let mut out = Vec::new();
    for (column, kind) in [("parent_id", TASK), ("project_id", PROJECT)] {
        let trashed: Vec<Value> = moved
            .iter()
            .filter(|m| m.kind == kind && m.was.is_none() && m.deleted_at.is_some())
            .map(|m| json!({ "id": m.id, "at": m.deleted_at }))
            .collect();
        if !trashed.is_empty() {
            let found = rows(
                &db,
                &format!(
                    "SELECT t.id, x.at FROM tasks t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
         JOIN jsonb_to_recordset($3::jsonb) AS x(id uuid, at text) ON t.{column} = x.id
         WHERE t.sub_account_id = $1 AND t.account_id = $2 AND r.deleted_at IS NULL"
                ),
                &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(trashed))],
            )
            .await?;
            for f in &found {
                out.push(TrashFollower {
                    id: f.string("id"),
                    deleted_at: f.str("at"),
                });
            }
        }
        let back: Vec<Value> = moved
            .iter()
            .filter(|m| m.kind == kind && m.was.is_some() && m.deleted_at.is_none())
            .map(|m| json!({ "id": m.id, "was": m.was }))
            .collect();
        if !back.is_empty() {
            let found = rows(
                &db,
                &format!(
                    "SELECT t.id FROM tasks t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
         JOIN jsonb_to_recordset($3::jsonb) AS x(id uuid, was timestamptz) ON t.{column} = x.id
         WHERE t.sub_account_id = $1 AND t.account_id = $2 AND r.deleted_at = x.was"
                ),
                &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(back))],
            )
            .await?;
            for f in &found {
                out.push(TrashFollower {
                    id: f.string("id"),
                    deleted_at: None,
                });
            }
        }
    }
    Ok(out)
}

async fn sight_for(
    ctx: Ctx,
    place: Place,
    kind: &'static str,
    manages_projects: bool,
) -> Result<Sight, Error> {
    let owned = if kind == TASK {
        TASK_OWNED.clone()
    } else {
        PROJECT_OWNED.clone()
    };
    if admin_for_tasks(&ctx, &place, manages_projects).await? {
        return Ok(Sight {
            where_: None,
            owned: Some(owned),
        });
    }
    let viewer = ctx.visibility.viewer_id.clone();
    Ok(Sight {
        where_: Some(if kind == TASK {
            task_privacy(viewer)
        } else {
            project_privacy(viewer)
        }),
        owned: Some(owned),
    })
}

pub fn task_hooks() -> KindHooks {
    KindHooks {
        sees: Some(Arc::new(|ctx, place, records| {
            Box::pin(seen_of(ctx, place, records, TASK))
        })),
        query_admin: Some("projects".to_owned()),
        query: Some(Arc::new(|ctx, place, manages| {
            Box::pin(sight_for(ctx, place, TASK, manages))
        })),
        followers: Some(Arc::new(|db, place, moved| {
            Box::pin(followers_of(db, place, moved))
        })),
        ..KindHooks::default()
    }
}

pub fn project_hooks() -> KindHooks {
    KindHooks {
        sees: Some(Arc::new(|ctx, place, records| {
            Box::pin(seen_of(ctx, place, records, PROJECT))
        })),
        query_admin: Some("projects".to_owned()),
        query: Some(Arc::new(|ctx, place, manages| {
            Box::pin(sight_for(ctx, place, PROJECT, manages))
        })),
        ..KindHooks::default()
    }
}

pub async fn tags_for(
    db: &Db,
    place: &Place,
    records: &[&RecordInfo],
) -> Result<HashMap<String, Value>, Error> {
    let ids = unique(
        &records
            .iter()
            .flat_map(|r| r.tag_ids.iter().cloned())
            .collect::<Vec<_>>(),
    );
    Ok(tags_by_ids(db, place, &ids, false)
        .await?
        .iter()
        .filter(|t| t.deleted_at.is_none())
        .map(|t| (t.id.clone(), tag_out(t)))
        .collect())
}

pub struct FieldsOut {
    pub defs: Vec<FieldDef>,
    pub hidden: BTreeSet<String>,
}

impl FieldsOut {
    pub fn of(&self, record: &RecordInfo) -> JsonObject {
        values_by_key(&self.defs, &record.fields, &self.hidden)
    }
}

pub async fn fields_out(
    db: &Db,
    place: &Place,
    kind: &str,
    visibility: &RecordVisibility,
    fields: Option<&[FieldDef]>,
) -> Result<FieldsOut, Error> {
    let defs = match fields {
        Some(f) => f
            .iter()
            .filter(|d| d.deleted_at.is_none())
            .cloned()
            .collect(),
        None => load_fields(db, place, Some(kind), LoadFields::default()).await?,
    };
    let hidden = hidden_keys(&defs, visibility);
    Ok(FieldsOut { defs, hidden })
}
