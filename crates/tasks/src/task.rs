// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::JsonObject;
use madops_base::record::{
    FieldDef, LoadFields, Place, ReadRecords, RecordInfo, SaveOptions, StateChange, TagRow,
    apply_values, can_see, check_required, default_owner, ensure_tags, fills_in, find_records, hidden_keys,
    invalid, json_object, load_fields, named_records, not_found, require_staff, rows, save_states,
    tag_names, take_records, text,
};
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value, json};

use crate::due::keep_reminders;
use crate::statuses::{StatusRow, status_list, statuses_by_id};
use crate::store::{
    PROJECT, PROJECT_TABLE, RecordState, TASK, TASK_TABLE, TypedRow, empty_state, fields_out,
    fixed_defs, flag, get, insert_typed, load_typed, log_record, opt, project_access, save_record,
    strs, tags_for, unique,
};

pub fn log_new_tag(ctx: &Ctx, tag: &TagRow) {
    ctx.activity.change(ChangeLine::new(
        "tag",
        &tag.id,
        None,
        Some(json_object(&json!({ "id": tag.id, "name": tag.name, "color": tag.color, "category": tag.category, "deletedAt": tag.deleted_at }))),
        None,
        tag.version,
    ));
}

const OWN: [&str; 18] = [
    "title",
    "description",
    "assigneeIds",
    "dueAt",
    "priority",
    "statusId",
    "done",
    "completedAt",
    "completedBy",
    "overdue",
    "projectId",
    "parentId",
    "subtasks",
    "waitsOn",
    "blocks",
    "recordIds",
    "reminders",
    "seriesId",
];

pub fn hidden_own(visibility: &RecordVisibility) -> BTreeSet<String> {
    let mut hidden: BTreeSet<String> = OWN
        .iter()
        .filter(|k| visibility.hidden_fields.iter().any(|h| h == *k))
        .map(|k| (*k).to_owned())
        .collect();
    if visibility.hidden_fields.iter().any(|h| h == "status") {
        hidden.insert("statusId".into());
    }
    if hidden.contains("dueAt") || hidden.contains("done") {
        hidden.insert("overdue".into());
    }
    if hidden.contains("done") {
        hidden.insert("completedAt".into());
        hidden.insert("completedBy".into());
    }
    hidden
}

fn without_hidden(hidden: &BTreeSet<String>, mut task: JsonObject) -> JsonObject {
    if hidden.is_empty() {
        return task;
    }
    for key in OWN {
        if hidden.contains(key) {
            task.shift_remove(key);
        }
    }
    if hidden.contains("done")
        && let Some(sub) = task.get("subtasks").cloned()
    {
        task.insert(
            "subtasks".into(),
            json!({ "total": sub.get("total").cloned().unwrap_or(Value::Null) }),
        );
    }
    task
}

pub enum Source<'a> {
    Ids(&'a [String]),
    Loaded(RecordInfo, TypedRow),
}

async fn read_source(
    db: &Db,
    place: &Place,
    kind: &str,
    source: Source<'_>,
) -> Result<ReadRecords<TypedRow>, Error> {
    let table = if kind == TASK {
        &TASK_TABLE
    } else {
        &PROJECT_TABLE
    };
    match source {
        Source::Ids(ids) => table.read(db, place, ids).await,
        Source::Loaded(record, row) => {
            let id = row.id.clone();
            table.read_loaded(record, &id, row)
        }
    }
}

fn count_of(v: Option<String>) -> i64 {
    v.and_then(|n| n.parse().ok()).unwrap_or(0)
}

pub async fn read_tasks(
    db: &Db,
    place: &Place,
    source: Source<'_>,
    visibility: &RecordVisibility,
    now: i64,
    defs: Option<&[FieldDef]>,
) -> Result<Vec<Value>, Error> {
    let ReadRecords {
        ids,
        records,
        rows: typed,
    } = read_source(db, place, TASK, source).await?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let tags = tags_for(db, place, &records.values().collect::<Vec<_>>()).await?;
    let fields = fields_out(db, place, TASK, visibility, defs).await?;
    let counts = rows(
        db,
        "SELECT t.parent_id, count(*) AS total, count(*) FILTER (WHERE t.done) AS done FROM tasks t
     JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
     WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.parent_id = ANY ($3::uuid[]) AND r.deleted_at IS NULL GROUP BY t.parent_id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    let blocks = rows(
        db,
        "SELECT t.id, w AS waits FROM (SELECT id, waits_on FROM tasks WHERE sub_account_id = $1 AND account_id = $2 AND waits_on && $3::uuid[] OFFSET 0) t
     CROSS JOIN LATERAL (SELECT 1 FROM records r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = t.id AND r.deleted_at IS NULL OFFSET 0) r, unnest(t.waits_on) AS w
     ORDER BY t.id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    let hidden = hidden_own(visibility);
    let mut out = Vec::new();
    for id in &ids {
        let (Some(record), Some(t)) = (records.get(id), typed.get(id)) else {
            continue;
        };
        if record.kind != TASK {
            continue;
        }
        let t = &t.typed;
        let c = counts
            .iter()
            .find(|x| x.str("parent_id").as_deref() == Some(id.as_str()));
        let done = flag(t, "done");
        let due_at = opt(t, "dueAt");
        let overdue = !done
            && due_at
                .as_deref()
                .is_some_and(|d| date_parse(d).is_some_and(|ms| ms < now));
        let task = json!({
            "id": id,
            "version": record.version,
            "title": get(t, "title"),
            "description": get(t, "description"),
            "assigneeIds": get(t, "assigneeIds"),
            "dueAt": get(t, "dueAt"),
            "priority": get(t, "priority"),
            "statusId": get(t, "statusId"),
            "done": get(t, "done"),
            "completedAt": get(t, "completedAt"),
            "completedBy": get(t, "completedBy"),
            "overdue": overdue,
            "projectId": get(t, "projectId"),
            "parentId": get(t, "parentId"),
            "subtasks": { "total": count_of(c.and_then(|c| c.str("total"))), "done": count_of(c.and_then(|c| c.str("done"))) },
            "waitsOn": get(t, "waitsOn"),
            "blocks": blocks.iter().filter(|b| b.str("waits").as_deref() == Some(id.as_str())).map(|b| b.string("id")).collect::<Vec<_>>(),
            "recordIds": get(t, "recordIds"),
            "reminders": get(t, "reminders"),
            "seriesId": get(t, "seriesId"),
            "followerIds": record.follower_ids,
            "tags": record.tag_ids.iter().filter_map(|tag| tags.get(tag).cloned()).collect::<Vec<_>>(),
            "fields": fields.of(record),
            "createdAt": record.created_at,
            "deletedAt": record.deleted_at,
        });
        out.push(Value::Object(without_hidden(&hidden, json_object(&task))));
    }
    Ok(out)
}

pub async fn read_task(
    db: &Db,
    place: &Place,
    source: Source<'_>,
    visibility: &RecordVisibility,
    now: i64,
) -> Result<Value, Error> {
    let name = match &source {
        Source::Ids(ids) => ids.first().cloned().unwrap_or_default(),
        Source::Loaded(record, _) => record.id.clone(),
    };
    read_tasks(db, place, source, visibility, now, None)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::other(format!("the Task {name} has no row")))
}

pub async fn name_linked(ctx: &Ctx, place: &Place, tasks: &mut [Value]) -> Result<(), Error> {
    let linked = |task: &Value| strs(&json_object(task), "recordIds");
    let ids = unique(&tasks.iter().flat_map(linked).collect::<Vec<_>>());
    let named = named_records(ctx, place, &ids).await?;
    for task in tasks {
        let about: Vec<Value> = linked(task)
            .into_iter()
            .filter_map(|id| {
                let record = named.get(&id).filter(|r| r.seen)?;
                Some(json!({ "id": id, "kind": record.kind, "name": record.name.clone().unwrap_or_default() }))
            })
            .collect();
        task["about"] = json!(about);
    }
    Ok(())
}

pub async fn read_projects(
    db: &Db,
    place: &Place,
    source: Source<'_>,
    visibility: &RecordVisibility,
    defs: Option<&[FieldDef]>,
) -> Result<Vec<Value>, Error> {
    let ReadRecords {
        ids,
        records,
        rows: typed,
    } = read_source(db, place, PROJECT, source).await?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let tags = tags_for(db, place, &records.values().collect::<Vec<_>>()).await?;
    let fields = fields_out(db, place, PROJECT, visibility, defs).await?;
    let progress = rows(
        db,
        "SELECT t.project_id, count(*) AS total, count(*) FILTER (WHERE t.done) AS done FROM tasks t
     JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
     WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.project_id = ANY ($3::uuid[]) AND r.deleted_at IS NULL GROUP BY t.project_id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    let mut out = Vec::new();
    for id in &ids {
        let (Some(record), Some(p)) = (records.get(id), typed.get(id)) else {
            continue;
        };
        if record.kind != PROJECT {
            continue;
        }
        let p = &p.typed;
        let c = progress
            .iter()
            .find(|x| x.str("project_id").as_deref() == Some(id.as_str()));
        out.push(json!({
            "id": id,
            "version": record.version,
            "name": get(p, "name"),
            "description": get(p, "description"),
            "ownerId": record.owner_id,
            "memberIds": get(p, "memberIds"),
            "startOn": get(p, "startOn"),
            "dueOn": get(p, "dueOn"),
            "recordId": get(p, "recordId"),
            "private": get(p, "private"),
            "folderId": get(p, "folderId"),
            "progress": { "total": count_of(c.and_then(|c| c.str("total"))), "done": count_of(c.and_then(|c| c.str("done"))) },
            "followerIds": record.follower_ids,
            "tags": record.tag_ids.iter().filter_map(|tag| tags.get(tag).cloned()).collect::<Vec<_>>(),
            "fields": fields.of(record),
            "createdAt": record.created_at,
            "deletedAt": record.deleted_at,
        }));
    }
    Ok(out)
}

pub async fn read_project(
    db: &Db,
    place: &Place,
    source: Source<'_>,
    visibility: &RecordVisibility,
) -> Result<Value, Error> {
    let name = match &source {
        Source::Ids(ids) => ids.first().cloned().unwrap_or_default(),
        Source::Loaded(record, _) => record.id.clone(),
    };
    read_projects(db, place, source, visibility, None)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::other(format!("the Project {name} has no row")))
}

pub async fn check_users(
    db: &Db,
    place: &Place,
    ids: &[String],
    path: &str,
) -> Result<Vec<String>, Error> {
    let out = unique(ids);
    for (i, id) in ids.iter().enumerate() {
        require_staff(db, place, id, &format!("{path}.{i}")).await?;
    }
    Ok(out)
}

pub async fn check_records(
    ctx: &Ctx,
    place: &Place,
    ids: &[String],
    changes: &[String],
) -> Result<Vec<String>, Error> {
    take_records(madops_base::record::db_of(ctx)?, place, ids, changes).await?;
    check_taken(ctx, place, ids).await
}

pub async fn check_taken(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<Vec<String>, Error> {
    let ids = unique(ids);
    let found = find_records(madops_base::record::db_of(ctx)?, place, &ids, false).await?;
    for id in &ids {
        match found.get(id) {
            Some(record)
                if record.deleted_at.is_none()
                    && can_see(
                        ctx,
                        Some(&record.id),
                        record.owner_id.as_deref(),
                        &record.follower_ids,
                    ) => {}
            _ => return Err(not_found().into()),
        }
    }
    Ok(ids)
}

pub async fn live_records(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<String>, Error> {
    let ids = unique(ids);
    let found = find_records(db, place, &ids, false).await?;
    Ok(ids
        .into_iter()
        .filter(|id| found.get(id).is_some_and(|r| r.deleted_at.is_none()))
        .collect())
}

pub async fn check_status(
    db: &Db,
    place: &Place,
    project_id: Option<&str>,
    status_id: &str,
    path: &str,
) -> Result<StatusRow, Error> {
    let list = status_list(db, place, project_id, false).await?;
    if let Some(found) = list.iter().find(|s| s.id == status_id) {
        return Ok(found.clone());
    }
    let other = statuses_by_id(db, place, &[status_id.to_owned()])
        .await?
        .swap_remove(status_id);
    let scope = if project_id.is_none() {
        "the default list"
    } else {
        "this Project's list"
    };
    let names: Vec<&str> = list.iter().map(|s| s.name.as_str()).collect();
    Err(invalid(
        path,
        match other {
            Some(other) => format!(
                "\"{}\" is not a status of {scope}; choose one of {}.",
                other.name,
                names.join(", ")
            ),
            None => format!("There is no status {status_id} in {scope}."),
        },
    )
    .into())
}

pub async fn first_status(
    db: &Db,
    place: &Place,
    project_id: Option<&str>,
    done: bool,
) -> Result<StatusRow, Error> {
    let list = status_list(db, place, project_id, false).await?;
    list.iter()
        .find(|s| s.done == done)
        .or_else(|| list.first())
        .cloned()
        .ok_or_else(|| Error::other("a status list is empty"))
}

pub async fn join_private_project(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    project_id: Option<&str>,
    assignee_ids: &[String],
) -> Result<(), Error> {
    let Some(project_id) = project_id else {
        return Ok(());
    };
    if assignee_ids.is_empty() {
        return Ok(());
    }
    let pid = [project_id.to_owned()];
    let Some(access) = project_access(db, place, &pid)
        .await?
        .swap_remove(project_id)
    else {
        return Ok(());
    };
    if !access.private {
        return Ok(());
    }
    let missing: Vec<String> = assignee_ids
        .iter()
        .filter(|id| {
            access.owner_id.as_deref() != Some(id.as_str()) && !access.member_ids.contains(id)
        })
        .cloned()
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let record = find_records(db, place, &pid, true)
        .await?
        .swap_remove(project_id);
    let row = load_typed(db, place, PROJECT, &pid, true)
        .await?
        .swap_remove(project_id);
    let (Some(record), Some(row)) = (record, row) else {
        return Ok(());
    };
    let mut next = row.typed.clone();
    let mut members = strs(&row.typed, "memberIds");
    members.extend(missing);
    next.insert("memberIds".into(), json!(members));
    save_record(
        ctx,
        db,
        place,
        PROJECT,
        (&record, &row.typed),
        &next,
        record.shared(),
    )
    .await?;
    Ok(())
}

#[derive(Default)]
pub struct NewRecordExtras {
    pub id: Option<String>,
    pub owner_id: Option<String>,
    pub tags: Vec<String>,
    pub fields: JsonObject,
}

async fn add_record(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    kind: &str,
    typed: &JsonObject,
    extras: NewRecordExtras,
    path: &str,
) -> Result<String, Error> {
    let defs = load_fields(db, place, Some(kind), LoadFields::default()).await?;
    let fields = apply_values(
        &defs,
        &Map::new(),
        &extras.fields,
        &hidden_keys(&defs, &ctx.visibility),
        &format!("{path}fields"),
    )?;
    if fills_in(ctx) {
        check_required(&defs, &fields, &format!("{path}fields"), None)?;
    }
    let names = tag_names(&extras.tags, &format!("{path}tags"))?;
    let id = extras.id.unwrap_or_else(new_id);
    let record = insert_typed(db, place, kind, &id, typed).await?;
    let mut version = record.version;
    let mut shared = empty_state();
    shared.owner_id = extras.owner_id.or_else(|| default_owner(ctx));
    shared.fields = fields;
    if shared.owner_id.is_some() || !names.is_empty() || !shared.fields.is_empty() {
        let tags = ensure_tags(db, place, &names, &mut |tag| log_new_tag(ctx, tag)).await?;
        let mut ids = unique(&tags.iter().map(|t| t.id.clone()).collect::<Vec<_>>());
        ids.sort();
        shared.tag_ids = ids;
        let defs_of = fixed_defs(defs);
        let lines = save_states(
            db,
            place,
            &[StateChange {
                record,
                next: shared.clone(),
            }],
            &defs_of,
            SaveOptions::default(),
        )
        .await?;
        version = lines.first().map_or(version, |l| l.version_after);
    }
    log_record(
        ctx,
        kind,
        &id,
        None,
        RecordState {
            typed,
            shared: &shared,
            version,
        },
    );
    Ok(id)
}

fn event(type_: &str, kind: &str, id: &str, data: Value) -> BusinessEventInput {
    BusinessEventInput {
        record_kind: Some(kind.to_owned()),
        record_id: Some(id.to_owned()),
        ..BusinessEventInput::new(type_, json_object(&data))
    }
}

pub async fn add_task(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    typed: &JsonObject,
    extras: NewRecordExtras,
    path: &str,
) -> Result<String, Error> {
    let id = add_record(ctx, db, place, TASK, typed, extras, path).await?;
    ctx.activity.event(event(
        "tasks.created",
        TASK,
        &id,
        json!({ "taskId": id, "projectId": get(typed, "projectId"), "parentId": get(typed, "parentId"), "recordIds": get(typed, "recordIds") }),
    ));
    notify_assigned(
        ctx,
        &id,
        &strs(typed, "assigneeIds"),
        &crate::store::s(typed, "title"),
    );
    keep_reminders(db, place, std::slice::from_ref(&id), ctx.now()).await?;
    Ok(id)
}

pub async fn add_project(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    typed: &JsonObject,
    extras: NewRecordExtras,
) -> Result<String, Error> {
    let id = add_record(ctx, db, place, PROJECT, typed, extras, "").await?;
    ctx.activity.event(event(
        "projects.created",
        PROJECT,
        &id,
        json!({ "projectId": id, "recordId": get(typed, "recordId") }),
    ));
    Ok(id)
}

pub fn notify_assigned(ctx: &Ctx, task_id: &str, user_ids: &[String], title: &str) {
    if user_ids.is_empty() {
        return;
    }
    ctx.activity.event(assigned_event(task_id, user_ids, title));
}

pub fn assigned_event(task_id: &str, user_ids: &[String], title: &str) -> BusinessEventInput {
    task_event(
        "tasks.assigned",
        task_id,
        json!({ "taskId": task_id, "userIds": user_ids, "title": title }),
    )
}

pub fn task_event(type_: &str, id: &str, data: Value) -> BusinessEventInput {
    event(type_, TASK, id, data)
}

pub fn project_event(type_: &str, id: &str, data: Value) -> BusinessEventInput {
    event(type_, PROJECT, id, data)
}
