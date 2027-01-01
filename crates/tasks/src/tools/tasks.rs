// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use madops_base::collate::locale_compare;
use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, NeedsPerson};
use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms, same_value};
use madops_base::record::{
    EXAMPLE_ID, FILTER, ID, LIST_COUNT, ListFields, LoadFields, Place, QueryOptions, SORT,
    SaveOptions, SharedState, Sort, StateChange, acting_user, apply_values, check_fields,
    check_operators, check_required, db_of, filter_fields, find_records, forbidden, hidden_keys,
    hold_records, invalid, json_object, json_param, list_counting, list_filter_env, list_key,
    list_param, list_viewer, load_fields, lock_records, may_do, not_found, one, place_of,
    place_zone, read_position, record_lines, record_tool, resolve_smart_list, rows, save_states, state_of,
    take_records, text, write_position,
};
use madops_base::seams::engine::{DueEvent, due_event, take_due};
use madops_base::shared::wall_clock::{Clock, date_of, day_in_words, time_in_words};
use madops_base::tenant::{INTERNAL_AGENTS, PrincipalKind, acting_user_of};
use madops_base::tool::{
    ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolNeed, UndoRule,
    handler,
};
use madops_base::z;
use serde_json::{Value, json};

use super::{given, instant_text, owned, str_of, strings_of};
use crate::due::{REMINDER_EVENT, REMINDER_TOOL, keep_reminders, reminder_timing_changed};
use crate::objects::{SERIES, load_object};
use crate::schemas::{PRIORITIES, instant, priority, reminder, task};
use crate::statuses::{status_list, statuses_by_id};
use crate::store::{
    PROJECT, PROJECT_SPEC, TASK, TASK_OWNED, TASK_SPEC, VisibleOptions, describe_task, fixed_defs,
    flag, get, load_typed, opt, pick, s, save_record, strs, unique, visible_project, visible_task,
};
use crate::task::{
    NewRecordExtras, Source, add_task, check_records, check_status, check_taken, check_users,
    first_status, hidden_own, join_private_project, name_linked, notify_assigned, read_task,
    read_tasks, task_event,
};

const MODULE: &str = "tasks";
const AGENT_DELETE_LIMIT: i64 = 100;
const DEFAULT_LIMIT: i64 = 50;

pub async fn live_tasks(
    db: &Db,
    place: &Place,
    where_: &str,
    values: Vec<Param>,
) -> Result<Vec<String>, Error> {
    let mut params = vec![text(&place.sub_account_id), text(&place.account_id)];
    params.extend(values);
    Ok(rows(
        db,
        &format!(
            "SELECT t.id FROM tasks t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
       WHERE t.sub_account_id = $1 AND t.account_id = $2 AND r.deleted_at IS NULL AND ({where_}) ORDER BY r.created_at, t.id"
        ),
        &params,
    )
    .await?
    .iter()
    .map(|r| r.string("id"))
    .collect())
}

fn done_fields(t: JsonObject, done: bool, by: Option<&str>, now: i64) -> JsonObject {
    if flag(&t, "done") == done && t.get("done").is_some_and(Value::is_boolean) {
        return t;
    }
    let mut out = t;
    out.insert("done".into(), json!(done));
    out.insert(
        "completedAt".into(),
        if done {
            json!(iso_ms(now))
        } else {
            Value::Null
        },
    );
    out.insert(
        "completedBy".into(),
        if done { json!(by) } else { Value::Null },
    );
    out
}

pub async fn update_many(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    ids: &[String],
    change: impl Fn(JsonObject) -> JsonObject,
) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let records = find_records(db, place, ids, true).await?;
    let typed = load_typed(db, place, TASK, ids, true).await?;
    for id in ids {
        let (Some(record), Some(row)) = (records.get(id), typed.get(id)) else {
            continue;
        };
        let next = change(pick(&TASK_SPEC, &row.typed));
        save_record(
            ctx,
            db,
            place,
            TASK,
            (record, &row.typed),
            &next,
            state_of(&record.shared()),
        )
        .await?;
    }
    Ok(())
}

pub async fn notify_unblocked(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    done_id: &str,
) -> Result<(), Error> {
    let waiting = live_tasks(
        db,
        place,
        "t.waits_on @> ARRAY[$3]::uuid[] AND NOT t.done",
        vec![text(done_id)],
    )
    .await?;
    if waiting.is_empty() {
        return Ok(());
    }
    let typed = load_typed(db, place, TASK, &waiting, false).await?;
    for t in typed.values() {
        let open = live_tasks(
            db,
            place,
            "t.id = ANY ($3::uuid[]) AND NOT t.done AND t.id <> $4",
            vec![Param::array(&strs(&t.typed, "waitsOn")), text(done_id)],
        )
        .await?;
        let assignees = strs(&t.typed, "assigneeIds");
        if !open.is_empty() || assignees.is_empty() {
            continue;
        }
        ctx.activity.event(task_event(
            "tasks.can-start",
            &t.id,
            json!({ "taskId": t.id, "userIds": assignees, "title": get(&t.typed, "title") }),
        ));
    }
    Ok(())
}

async fn require_edit_or_assignee(ctx: &Ctx, place: &Place, t: &JsonObject) -> Result<(), Error> {
    let user = acting_user(&ctx.tenant);
    if let Some(user) = &user
        && strs(t, "assigneeIds").contains(user)
    {
        return Ok(());
    }
    if !may_do(ctx, place, MODULE, RoleAction::Edit).await? {
        return Err(forbidden(
            "Only an assignee, or someone who may edit Tasks, may complete or reopen this Task.",
            None,
        )
        .into());
    }
    Ok(())
}

fn with_status_ids(
    filter: Option<&Value>,
    by_name: &HashMap<String, Vec<String>>,
    path: &str,
) -> Result<Option<Value>, Error> {
    let Some(filter) = filter.filter(|f| !f.is_null()) else {
        return Ok(None);
    };
    if let Some(all) = filter.get("all").and_then(Value::as_array) {
        let mut out = Vec::new();
        for (i, f) in all.iter().enumerate() {
            out.push(
                with_status_ids(Some(f), by_name, &format!("{path}.all.{i}"))?
                    .unwrap_or_else(|| json!({ "all": [] })),
            );
        }
        return Ok(Some(json!({ "all": out })));
    }
    if let Some(any) = filter.get("any").and_then(Value::as_array) {
        let mut out = Vec::new();
        for (i, f) in any.iter().enumerate() {
            out.push(
                with_status_ids(Some(f), by_name, &format!("{path}.any.{i}"))?
                    .unwrap_or_else(|| json!({ "any": [] })),
            );
        }
        return Ok(Some(json!({ "any": out })));
    }
    if filter.get("field").and_then(Value::as_str) != Some("status") {
        return Ok(Some(filter.clone()));
    }
    let op = filter.get("op").and_then(Value::as_str).unwrap_or("");
    if op == "empty" || op == "not_empty" {
        let mut out = filter.clone();
        out["field"] = json!("statusId");
        return Ok(Some(out));
    }
    if op != "is" && op != "is_not" {
        return Err(invalid(
            format!("{path}.op"),
            "A status is matched with \"is\" or \"is_not\".",
        )
        .into());
    }
    let value = filter.get("value").cloned().unwrap_or(Value::Null);
    let names: Vec<Value> = match value {
        Value::Array(items) => items,
        other => vec![other],
    };
    let mut ids: Vec<String> = Vec::new();
    for name in &names {
        let text = z::value_string(name);
        let Some(found) = by_name.get(&madops_base::shared::js::to_lower(&text)) else {
            return Err(invalid(
                format!("{path}.value"),
                format!("There is no status \"{text}\" in the list in scope."),
            )
            .into());
        };
        ids.extend(found.iter().cloned());
    }
    Ok(Some(json!({ "field": "statusId", "op": op, "value": ids })))
}

fn need_subtask(input: &Value) -> bool {
    input.get("parentId").is_some()
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut project_id = owned(&input, "projectId");
    if let Some(parent_id) = str_of(&input, "parentId") {
        let parent = visible_task(&ctx, &place, parent_id, VisibleOptions::default()).await?;
        let title = s(&parent.row.typed, "title");
        if opt(&parent.row.typed, "parentId").is_some() {
            return Err(invalid(
                "parentId",
                format!("\"{title}\" is itself a subtask; subtasks go one level deep."),
            )
            .into());
        }
        let parent_project = opt(&parent.row.typed, "projectId");
        if input.get("projectId").is_some() && owned(&input, "projectId") != parent_project {
            return Err(invalid(
                "projectId",
                format!(
                    "A subtask is in its parent's Project; \"{title}\" is {}. Leave projectId out.",
                    if parent_project.is_none() {
                        "in no Project"
                    } else {
                        "in another one"
                    }
                ),
            )
            .into());
        }
        project_id = parent_project;
    }
    if let Some(pid) = &project_id {
        visible_project(&ctx, &place, pid, VisibleOptions::default()).await?;
    }
    let user = acting_user(&ctx.tenant);
    let nobody_named = || if ctx.tenant.principal.kind == PrincipalKind::User { Vec::new() } else { user.iter().cloned().collect() };
    let assignee_ids = check_users(
        db,
        &place,
        &strings_of(&input, "assigneeIds").unwrap_or_else(nobody_named),
        "assigneeIds",
    )
    .await?;
    let changes: Vec<String> = project_id.iter().cloned().collect();
    let record_ids = check_records(
        &ctx,
        &place,
        &strings_of(&input, "recordIds").unwrap_or_default(),
        &changes,
    )
    .await?;
    let status = match str_of(&input, "statusId") {
        None => first_status(db, &place, project_id.as_deref(), false).await?,
        Some(id) => check_status(db, &place, project_id.as_deref(), id, "statusId").await?,
    };
    let typed = json_object(&json!({
        "title": str_of(&input, "title").unwrap_or(""),
        "description": str_of(&input, "description").unwrap_or(""),
        "assigneeIds": assignee_ids,
        "dueAt": str_of(&input, "dueAt").map(instant_text),
        "priority": str_of(&input, "priority").unwrap_or("normal"),
        "statusId": status.id,
        "done": status.done,
        "completedAt": if status.done { Some(iso_ms(ctx.now())) } else { None },
        "completedBy": if status.done { user.clone() } else { None },
        "projectId": project_id,
        "parentId": str_of(&input, "parentId"),
        "recordIds": record_ids,
        "reminders": [],
        "seriesId": null,
        "waitsOn": [],
    }));
    let extras = NewRecordExtras {
        tags: strings_of(&input, "tags").unwrap_or_default(),
        fields: input.get("fields").map(json_object).unwrap_or_default(),
        ..NewRecordExtras::default()
    };
    let id = add_task(&ctx, db, &place, &typed, extras, "").await?;
    join_private_project(&ctx, db, &place, project_id.as_deref(), &assignee_ids).await?;
    read_task(db, &place, Source::Ids(&[id]), &ctx.visibility, ctx.now()).await
}

async fn get_task(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = visible_task(
        &ctx,
        &place,
        str_of(&input, "id").unwrap_or(""),
        VisibleOptions::default(),
    )
    .await?;
    let db = db_of(&ctx)?;
    let mut out = read_task(
        db,
        &place,
        Source::Loaded(found.record, found.row),
        &ctx.visibility,
        ctx.now(),
    )
    .await?;
    name_linked(&ctx, &place, std::slice::from_mut(&mut out)).await?;
    if let Some(series_id) = str_of(&out, "seriesId").map(str::to_owned) {
        let series = load_object(db, &place, &SERIES, &series_id, false).await?;
        out["series"] = series.filter(|s| s.deleted_at().is_none()).map_or(Value::Null, |s| {
            json!({ "id": s.id, "recurrence": s.get("recurrence"), "endsOn": s.get("endsOn"), "active": s.get("active"), "nextAt": s.get("nextAt") })
        });
    }
    Ok(out)
}

fn stale_version(input: &Value, version: i64, row: &JsonObject) -> Result<(), Error> {
    if let Some(asked) = input.get("version").and_then(Value::as_i64)
        && asked != version
    {
        return Err(invalid("version", format!("{} was changed since version {asked}: it is now version {version}. Read it again and save your change on top.", describe_task(row))).into());
    }
    Ok(())
}

struct Linked {
    ids: Vec<String>,
    subtasks: Vec<String>,
    projects: Vec<String>,
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let mut linked: Option<Linked> = None;
    if let Some(record_ids) = strings_of(&input, "recordIds") {
        let seen = visible_task(&ctx, &place, &id, VisibleOptions::default()).await?;
        stale_version(&input, seen.record.version, &seen.row.typed)?;
        let subtasks = live_tasks(db, &place, "t.parent_id = $3", vec![text(&seen.row.id)]).await?;
        let kinds = find_records(db, &place, &record_ids, false).await?;
        let projects: Vec<String> = unique(&record_ids)
            .into_iter()
            .filter(|r| kinds.get(r).is_some_and(|k| k.kind == PROJECT))
            .collect();
        let mut own: Vec<String> = vec![seen.row.id.clone()];
        own.extend(subtasks.iter().cloned());
        own.extend(projects.iter().cloned());
        let others: Vec<String> = record_ids
            .iter()
            .filter(|r| !own.contains(r))
            .cloned()
            .collect();
        take_records(db, &place, &others, &[]).await?;
        linked = Some(Linked {
            ids: record_ids,
            subtasks,
            projects,
        });
    }
    let current = visible_task(
        &ctx,
        &place,
        &id,
        VisibleOptions {
            lock: true,
            trash: false,
        },
    )
    .await?;
    let record = &current.record;
    let row = &current.row.typed;
    stale_version(&input, record.version, row)?;
    let row_project = opt(row, "projectId");
    let input_project: Option<Option<String>> =
        given(&input, "projectId").map(|v| v.as_str().map(str::to_owned));
    let mut record_ids: Option<Vec<String>> = None;
    if let Some(linked) = &linked {
        let project_id = match &input_project {
            None => row_project.clone(),
            Some(p) => p.clone(),
        };
        let moving = project_id != row_project;
        let subtasks: Vec<String> = linked
            .subtasks
            .iter()
            .filter(|s| linked.ids.contains(s))
            .cloned()
            .collect();
        if moving {
            lock_records(db, &place, &subtasks).await?;
        } else {
            hold_records(db, &place, &subtasks).await?;
        }
        let changing = project_id.as_ref().is_some_and(|p| {
            (moving || input.get("assigneeIds").is_some()) && linked.projects.contains(p)
        });
        if changing {
            lock_records(db, &place, &linked.projects).await?;
        } else {
            hold_records(db, &place, &linked.projects).await?;
        }
        record_ids = Some(check_taken(&ctx, &place, &linked.ids).await?);
    }
    let mut next = pick(&TASK_SPEC, row);
    if let Some(title) = str_of(&input, "title") {
        next.insert("title".into(), json!(title));
    }
    if let Some(description) = str_of(&input, "description") {
        next.insert("description".into(), json!(description));
    }
    if let Some(p) = str_of(&input, "priority") {
        next.insert("priority".into(), json!(p));
    }
    match input.get("dueAt") {
        None => {}
        Some(Value::Null) => {
            next.insert("dueAt".into(), Value::Null);
            next.insert("reminders".into(), json!([]));
        }
        Some(v) => {
            next.insert(
                "dueAt".into(),
                json!(instant_text(v.as_str().unwrap_or(""))),
            );
        }
    }
    if let Some(ids) = record_ids {
        next.insert("recordIds".into(), json!(ids));
    }
    let mut added: Vec<String> = Vec::new();
    if let Some(assignees) = strings_of(&input, "assigneeIds") {
        let checked = check_users(db, &place, &assignees, "assigneeIds").await?;
        let before = strs(row, "assigneeIds");
        added = checked
            .iter()
            .filter(|a| !before.contains(a))
            .cloned()
            .collect();
        next.insert("assigneeIds".into(), json!(checked));
    }
    let mut moved_subtasks: Vec<String> = Vec::new();
    if let Some(p) = &input_project
        && *p != row_project
    {
        if opt(row, "parentId").is_some() {
            return Err(invalid(
                "projectId",
                "A subtask stays in its parent's Project; move the parent instead.",
            )
            .into());
        }
        if let Some(pid) = p {
            visible_project(&ctx, &place, pid, VisibleOptions::default()).await?;
        }
        next.insert("projectId".into(), json!(p));
        moved_subtasks =
            live_tasks(db, &place, "t.parent_id = $3", vec![text(&current.row.id)]).await?;
    }
    let user = acting_user(&ctx.tenant);
    let next_project = opt(&next, "projectId");
    if let Some(status_id) = str_of(&input, "statusId") {
        let status =
            check_status(db, &place, next_project.as_deref(), status_id, "statusId").await?;
        next.insert("statusId".into(), json!(status.id));
        next = done_fields(next, status.done, user.as_deref(), ctx.now());
    } else if next_project != row_project {
        let list = status_list(db, &place, next_project.as_deref(), false).await?;
        let status_id = opt(&next, "statusId");
        if !list.iter().any(|s| Some(&s.id) == status_id.as_ref()) {
            let first =
                first_status(db, &place, next_project.as_deref(), flag(&next, "done")).await?;
            next.insert("statusId".into(), json!(first.id));
        }
    }
    let mut shared: SharedState = state_of(&record.shared());
    if let Some(fields) = input.get("fields") {
        let defs = load_fields(db, &place, Some(TASK), LoadFields::default()).await?;
        shared.fields = apply_values(
            &defs,
            &record.fields,
            &json_object(fields),
            &hidden_keys(&defs, &ctx.visibility),
            "fields",
        )?;
        check_required(&defs, &shared.fields, "fields", Some(&record.fields))?;
    }
    let version = save_record(&ctx, db, &place, TASK, (record, row), &next, shared).await?;
    if version.is_none() {
        return Ok(kept(
            &ctx,
            read_task(
                db,
                &place,
                Source::Ids(std::slice::from_ref(&current.row.id)),
                &ctx.visibility,
                ctx.now(),
            )
            .await?,
        ));
    }
    if !moved_subtasks.is_empty() {
        let list = status_list(db, &place, next_project.as_deref(), false).await?;
        let project = next_project.clone();
        update_many(&ctx, db, &place, &moved_subtasks, |mut t| {
            let status_id = opt(&t, "statusId");
            let keep = list.iter().any(|s| Some(&s.id) == status_id.as_ref());
            let chosen = if keep {
                status_id
            } else {
                list.iter()
                    .find(|s| s.done == flag(&t, "done"))
                    .or_else(|| list.first())
                    .map(|s| s.id.clone())
                    .or(status_id)
            };
            t.insert("projectId".into(), json!(project));
            t.insert("statusId".into(), json!(chosen));
            t
        })
        .await?;
    }
    notify_assigned(&ctx, &current.row.id, &added, &s(&next, "title"));
    if reminder_timing_changed(
        Some(&Value::Object(row.clone())),
        Some(&Value::Object(next.clone())),
    ) {
        keep_reminders(db, &place, std::slice::from_ref(&current.row.id), ctx.now()).await?;
    }
    let joining = if next_project != row_project {
        strs(&next, "assigneeIds")
    } else {
        added
    };
    join_private_project(&ctx, db, &place, next_project.as_deref(), &joining).await?;
    if flag(&next, "done") && !flag(row, "done") {
        notify_unblocked(&ctx, db, &place, &current.row.id).await?;
    }
    ctx.activity.event(task_event(
        "tasks.updated",
        &current.row.id,
        json!({ "taskId": current.row.id }),
    ));
    read_task(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&current.row.id)),
        &ctx.visibility,
        ctx.now(),
    )
    .await
}

async fn complete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = visible_task(
        &ctx,
        &place,
        str_of(&input, "id").unwrap_or(""),
        VisibleOptions {
            lock: true,
            trash: false,
        },
    )
    .await?;
    let (record, row) = (&current.record, &current.row.typed);
    let id = current.row.id.clone();
    require_edit_or_assignee(&ctx, &place, row).await?;
    if flag(row, "done") {
        return Ok(kept(
            &ctx,
            read_task(
                db,
                &place,
                Source::Ids(std::slice::from_ref(&id)),
                &ctx.visibility,
                ctx.now(),
            )
            .await?,
        ));
    }
    let subtasks = if input.get("completeSubtasks") == Some(&Value::Bool(true)) {
        live_tasks(
            db,
            &place,
            "t.parent_id = $3 AND NOT t.done",
            vec![text(&id)],
        )
        .await?
    } else {
        Vec::new()
    };
    let user = acting_user(&ctx.tenant);
    let status = first_status(db, &place, opt(row, "projectId").as_deref(), true).await?;
    let mut next = pick(&TASK_SPEC, row);
    next.insert("statusId".into(), json!(status.id));
    let next = done_fields(next, true, user.as_deref(), ctx.now());
    save_record(
        &ctx,
        db,
        &place,
        TASK,
        (record, row),
        &next,
        state_of(&record.shared()),
    )
    .await?;
    let now = ctx.now();
    update_many(&ctx, db, &place, &subtasks, |mut t| {
        t.insert("statusId".into(), json!(status.id));
        done_fields(t, true, user.as_deref(), now)
    })
    .await?;
    let mut all = vec![id.clone()];
    all.extend(subtasks.iter().cloned());
    keep_reminders(db, &place, &all, ctx.now()).await?;
    ctx.activity.event(task_event(
        "tasks.completed",
        &id,
        json!({ "taskId": id, "completedBy": user, "recordIds": get(row, "recordIds") }),
    ));
    notify_unblocked(&ctx, db, &place, &id).await?;
    read_task(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&id)),
        &ctx.visibility,
        ctx.now(),
    )
    .await
}

async fn reopen(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = visible_task(
        &ctx,
        &place,
        str_of(&input, "id").unwrap_or(""),
        VisibleOptions {
            lock: true,
            trash: false,
        },
    )
    .await?;
    let (record, row) = (&current.record, &current.row.typed);
    let id = current.row.id.clone();
    require_edit_or_assignee(&ctx, &place, row).await?;
    if !flag(row, "done") {
        return Ok(kept(
            &ctx,
            read_task(
                db,
                &place,
                Source::Ids(std::slice::from_ref(&id)),
                &ctx.visibility,
                ctx.now(),
            )
            .await?,
        ));
    }
    let status = first_status(db, &place, opt(row, "projectId").as_deref(), false).await?;
    let mut next = pick(&TASK_SPEC, row);
    next.insert("statusId".into(), json!(status.id));
    let next = done_fields(next, false, None, ctx.now());
    save_record(
        &ctx,
        db,
        &place,
        TASK,
        (record, row),
        &next,
        state_of(&record.shared()),
    )
    .await?;
    keep_reminders(db, &place, std::slice::from_ref(&id), ctx.now()).await?;
    ctx.activity
        .event(task_event("tasks.reopened", &id, json!({ "taskId": id })));
    read_task(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&id)),
        &ctx.visibility,
        ctx.now(),
    )
    .await
}

pub async fn agent_delete_limit(
    ctx: &Ctx,
    action: &str,
    account_id: &str,
    words: &str,
    limit: i64,
) -> Result<(), Error> {
    let Some(sponsor) = acting_user_of(&ctx.tenant.principal) else {
        return Ok(());
    };
    if !ctx.not_by_a_person() || ctx.approved {
        return Ok(());
    }
    let kinds: Vec<&str> = INTERNAL_AGENTS.iter().map(|k| k.as_str()).collect();
    let counted = one(
        db_of(ctx)?,
        "SELECT count(*) AS n FROM activity_log
     WHERE account_id = $1 AND action = $2 AND on_behalf_of = $3 AND principal_kind = ANY ($4::text[]) AND at > now() - interval '30 days' AND undo_of IS NULL",
        &[text(account_id), text(action), text(sponsor), Param::array(&kinds)],
    )
    .await?;
    let done = counted.and_then(|r| r.i64("n")).unwrap_or(0);
    if done >= limit {
        return Err(NeedsPerson {
            kind: SensitiveKind::BulkDelete,
            message: format!("Agents acting for this User deleted {done} {words} in the last 30 days, more than {limit}, so a person must approve each further delete."),
            count: None,
            cost: None,
            later: false,
        }
        .into());
    }
    Ok(())
}

async fn delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = visible_task(
        &ctx,
        &place,
        str_of(&input, "id").unwrap_or(""),
        VisibleOptions {
            lock: true,
            trash: true,
        },
    )
    .await?;
    let id = found.row.id.clone();
    if found.record.deleted_at.is_some() {
        return Ok(kept(
            &ctx,
            read_task(
                db,
                &place,
                Source::Ids(std::slice::from_ref(&id)),
                &ctx.visibility,
                ctx.now(),
            )
            .await?,
        ));
    }
    agent_delete_limit(
        &ctx,
        "tasks.delete",
        &place.account_id,
        "Tasks",
        AGENT_DELETE_LIMIT,
    )
    .await?;
    let at = iso_ms(ctx.now());
    let mut ids = vec![id.clone()];
    ids.extend(live_tasks(db, &place, "t.parent_id = $3", vec![text(&id)]).await?);
    let records = find_records(db, &place, &ids, true).await?;
    let changes: Vec<StateChange> = records
        .values()
        .map(|r| StateChange {
            record: r.clone(),
            next: SharedState {
                deleted_at: Some(at.clone()),
                ..state_of(&r.shared())
            },
        })
        .collect();
    let none = fixed_defs(Vec::new());
    let lines = save_states(db, &place, &changes, &none, SaveOptions::default()).await?;
    record_lines(&ctx, &lines, None);
    keep_reminders(db, &place, &ids, ctx.now()).await?;
    ctx.activity.event(task_event(
        "tasks.deleted",
        &id,
        json!({ "taskId": id, "subtasks": ids.len() - 1 }),
    ));
    read_task(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&id)),
        &ctx.visibility,
        ctx.now(),
    )
    .await
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = visible_task(
        &ctx,
        &place,
        str_of(&input, "id").unwrap_or(""),
        VisibleOptions {
            lock: true,
            trash: true,
        },
    )
    .await?;
    let id = found.row.id.clone();
    let row = &found.row.typed;
    let Some(deleted_at) = found.record.deleted_at.clone() else {
        return Err(not_found().into());
    };
    let parent_id = opt(row, "parentId");
    let holder_ids: Vec<String> = [opt(row, "projectId"), parent_id.clone()]
        .into_iter()
        .flatten()
        .collect();
    let holders = find_records(db, &place, &holder_ids, false).await?;
    if holders.values().any(|h| h.deleted_at.is_some()) {
        let parent_trashed = parent_id
            .as_ref()
            .is_some_and(|p| holders.get(p).is_some_and(|h| h.deleted_at.is_some()));
        let what = if parent_trashed {
            "its parent Task"
        } else {
            "its Project"
        };
        return Err(invalid(
            "id",
            format!(
                "\"{}\" is in {what}, which is in the trash; restore that first.",
                s(row, "title")
            ),
        )
        .into());
    }
    let subtasks: Vec<String> = rows(
        db,
        "SELECT t.id FROM tasks t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
           WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.parent_id = $3 AND r.deleted_at = $4",
        &[text(&place.sub_account_id), text(&place.account_id), text(&id), text(&deleted_at)],
    )
    .await?
    .iter()
    .map(|r| r.string("id"))
    .collect();
    let mut all = vec![id.clone()];
    all.extend(subtasks);
    let records = find_records(db, &place, &all, true).await?;
    let changes: Vec<StateChange> = records
        .values()
        .map(|r| StateChange {
            record: r.clone(),
            next: SharedState {
                deleted_at: None,
                ..state_of(&r.shared())
            },
        })
        .collect();
    let none = fixed_defs(Vec::new());
    let lines = save_states(db, &place, &changes, &none, SaveOptions::default()).await?;
    record_lines(&ctx, &lines, None);
    keep_reminders(db, &place, &all, ctx.now()).await?;
    ctx.activity
        .event(task_event("tasks.restored", &id, json!({ "taskId": id })));
    read_task(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&id)),
        &ctx.visibility,
        ctx.now(),
    )
    .await
}

fn grouped_by(by: &str) -> &'static str {
    match by {
        "project" => "projectId",
        "status" => "statusId",
        "assignee" => "assigneeIds",
        _ => "priority",
    }
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let trash = input.get("trash") == Some(&Value::Bool(true));
    let project_id = owned(&input, "projectId");
    if let Some(pid) = &project_id {
        visible_project(&ctx, &place, pid, VisibleOptions::default()).await?;
    }
    let input_filter = input.get("filter").filter(|f| !f.is_null());
    let input_sort: Vec<Value> = input
        .get("sort")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let smart_list_id = owned(&input, "smartListId");
    let env = list_filter_env(
        db,
        &place,
        TASK,
        &ctx,
        ListFields {
            filter: input_filter,
            columns: Vec::new(),
            sort: input_sort.iter().map(Sort::from_value).collect(),
            smart_list_id: smart_list_id.clone(),
        },
    )
    .await?;
    let mut statuses: Vec<(String, String)> = Vec::new();
    if filter_fields(input_filter).iter().any(|f| f == "status") {
        match &project_id {
            Some(pid) => statuses.extend(
                status_list(db, &place, Some(pid), false)
                    .await?
                    .into_iter()
                    .map(|s| (s.id, s.name)),
            ),
            None => {
                statuses.extend(
                    status_list(db, &place, None, false)
                        .await?
                        .into_iter()
                        .map(|s| (s.id, s.name)),
                );
                for r in rows(db, "SELECT id, name FROM task_statuses WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL", &[text(&place.sub_account_id), text(&place.account_id)]).await? {
                    statuses.push((r.string("id"), r.string("name")));
                }
            }
        }
    }
    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
    for (id, name) in statuses {
        let key = madops_base::shared::js::to_lower(&name);
        let list = by_name.entry(key).or_default();
        if !list.contains(&id) {
            list.push(id);
        }
    }
    let mut filter = with_status_ids(input_filter, &by_name, "filter")?;
    let mut sort: Vec<Value> = input_sort;
    check_fields(
        &env,
        filter.as_ref(),
        &[],
        &sort.iter().map(Sort::from_value).collect::<Vec<_>>(),
        "filter",
    )?;
    check_operators(&env, filter.as_ref(), "filter")?;
    let empty = || json!({ "tasks": [], "count": 0, "cursor": null });
    if let Some(list_id) = &smart_list_id {
        let viewer = list_viewer(&ctx.tenant, Some(ctx.visibility.viewer_id.clone()));
        let resolved = resolve_smart_list(db, &place, list_id, &viewer, &ctx.visibility).await?;
        let Some(resolved) = resolved.filter(|r| r.list.kind == TASK) else {
            return Err(not_found().into());
        };
        let resolved = resolved.readable(&env)?;
        if !resolved.broken.is_empty() {
            return Ok(empty());
        }
        if let Some(saved) = resolved.list.filter.clone().filter(|f| !f.is_null()) {
            filter = Some(match filter {
                Some(f) => json!({ "all": [saved, f] }),
                None => saved,
            });
        }
        if sort.is_empty() {
            sort = resolved.list.sort.clone();
        }
    }
    let mut parts: Vec<Value> = Vec::new();
    if let Some(a) = str_of(&input, "assigneeId") {
        parts.push(json!({ "field": "assigneeIds", "op": "is", "value": a }));
    }
    if let Some(pid) = &project_id {
        parts.push(json!({ "field": "projectId", "op": "is", "value": pid }));
    }
    if let Some(f) = filter {
        parts.push(f);
    }
    let whole: Option<Value> = match parts.len() {
        0 => None,
        1 => parts.pop(),
        _ => Some(json!({ "all": parts })),
    };
    if !env
        .sight
        .as_ref()
        .and_then(|s| s.owned.as_ref())
        .is_some_and(|o| Arc::ptr_eq(o, &TASK_OWNED))
    {
        return Err(Error::other("Task visibility rules are missing."));
    }
    let due_from = owned(&input, "dueFrom");
    let due_to = owned(&input, "dueTo");
    let due = due_from.is_some() || due_to.is_some();
    let (from, to) = (due_from.clone(), due_to.clone());
    let where_: madops_base::record::Where = Arc::new(
        move |param: &mut dyn FnMut(Value) -> String| {
            let a = param(json!(from));
            let b = param(json!(to));
            format!(
            "EXISTS (SELECT 1 FROM tasks d WHERE d.sub_account_id = r.sub_account_id AND d.account_id = r.account_id AND d.id = r.id
          AND d.due_at >= coalesce({a}::timestamptz, '-infinity') AND d.due_at < coalesce({b}::timestamptz, 'infinity'))"
        )
        },
    );
    let key = list_key(
        &json!({ "kind": TASK, "filter": whole, "sort": sort, "trash": trash, "due": [due_from, due_to], "smartListId": smart_list_id }),
    );
    let position = read_position(str_of(&input, "cursor"), &key)?;
    let limit = input
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(DEFAULT_LIMIT);
    let options = QueryOptions {
        filter: whole.as_ref(),
        sort: sort.iter().map(Sort::from_value).collect(),
        limit: Some(limit),
        offset: Some(position.offset),
        as_of: position.as_of.clone(),
        trash,
        where_: if due { Some(where_) } else { None },
        uncounted: list_counting(input.get("count").and_then(Value::as_bool)),
        ..QueryOptions::default()
    };
    let result = madops_base::record::query_records(db, &env, &ctx.visibility, &options).await?;
    if !result.broken.is_empty() {
        return Ok(empty());
    }
    let mut tasks = read_tasks(
        db,
        &place,
        Source::Ids(&result.ids),
        &ctx.visibility,
        ctx.now(),
        Some(&env.defs),
    )
    .await?;
    name_linked(&ctx, &place, &mut tasks).await?;
    let cursor = result.next.as_ref().map(|n| {
        write_position(
            n.offset,
            &key,
            &n.as_of.clone().unwrap_or_else(|| iso_ms(ctx.now())),
        )
    });
    let mut out = json!({ "tasks": tasks, "count": result.count, "cursor": cursor });
    if let Some(by) = str_of(&input, "groupBy")
        && !hidden_own(&ctx.visibility).contains(grouped_by(by))
    {
        out["groups"] =
            Value::Array(groups_of(db, &place, &tasks, by, project_id.as_deref()).await?);
    }
    Ok(out)
}

async fn groups_of(
    db: &Db,
    place: &Place,
    tasks: &[Value],
    by: &str,
    project_id: Option<&str>,
) -> Result<Vec<Value>, Error> {
    let mut keys: Vec<Option<String>> = Vec::new();
    let mut groups: HashMap<Option<String>, Vec<String>> = HashMap::new();
    let mut add = |key: Option<String>, id: String| {
        if !keys.contains(&key) {
            keys.push(key.clone());
        }
        groups.entry(key).or_default().push(id);
    };
    for t in tasks {
        let id = t.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        let field = |k: &str| t.get(k).and_then(Value::as_str).map(str::to_owned);
        match by {
            "project" => add(field("projectId"), id),
            "status" => add(field("statusId"), id),
            "priority" => add(field("priority"), id),
            _ => match t
                .get("assigneeIds")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
            {
                None => add(None, id),
                Some(list) => {
                    for a in list {
                        add(a.as_str().map(str::to_owned), id.clone());
                    }
                }
            },
        }
    }
    let ids: Vec<String> = keys.iter().flatten().cloned().collect();
    let mut labels: HashMap<String, String> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    match by {
        "project" => {
            for p in load_typed(db, place, PROJECT, &ids, false).await?.values() {
                labels.insert(p.id.clone(), s(&pick(&PROJECT_SPEC, &p.typed), "name"));
            }
        }
        "status" => {
            for st in statuses_by_id(db, place, &ids).await?.values() {
                labels.insert(st.id.clone(), st.name.clone());
            }
            order = status_list(db, place, project_id, false)
                .await?
                .into_iter()
                .map(|s| s.id)
                .collect();
        }
        "assignee" => {
            for u in rows(
                db,
                "SELECT id, name FROM users WHERE account_id = $1 AND id = ANY ($2::uuid[])",
                &[text(&place.account_id), Param::array(&ids)],
            )
            .await?
            {
                labels.insert(u.string("id"), u.string("name"));
            }
        }
        _ => order = PRIORITIES.iter().rev().map(|p| (*p).to_owned()).collect(),
    }
    let rank = |k: &Option<String>| -> i64 {
        match k {
            None => 9_007_199_254_740_991,
            Some(k) => order
                .iter()
                .position(|o| o == k)
                .map_or(order.len() as i64, |i| i as i64),
        }
    };
    let label_of = |k: &Option<String>| -> String {
        match k {
            None => labels.get("").cloned().unwrap_or_else(|| "null".to_owned()),
            Some(k) => labels.get(k).cloned().unwrap_or_else(|| k.clone()),
        }
    };
    let mut sorted = keys.clone();
    sorted.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| locale_compare(&label_of(a), &label_of(b)))
    });
    Ok(sorted
        .into_iter()
        .map(|key| {
            let label = match &key {
                None => (if by == "project" { "No project" } else { "Unassigned" }).to_owned(),
                Some(k) => labels.get(k).cloned().unwrap_or_else(|| k.clone()),
            };
            json!({ "key": key, "label": label, "taskIds": groups.get(&key).cloned().unwrap_or_default() })
        })
        .collect())
}

async fn add_dependency(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let task_id = str_of(&input, "taskId").unwrap_or("").to_owned();
    let waits_on_id = str_of(&input, "waitsOnId").unwrap_or("").to_owned();
    if task_id == waits_on_id {
        return Err(invalid("waitsOnId", "A Task cannot wait on itself.").into());
    }
    rows(
        db,
        "SELECT pg_advisory_xact_lock(hashtextextended('tasks.waits:' || $1, 0))",
        &[text(&place.sub_account_id)],
    )
    .await?;
    let current = visible_task(
        &ctx,
        &place,
        &task_id,
        VisibleOptions {
            lock: true,
            trash: false,
        },
    )
    .await?;
    let other = visible_task(&ctx, &place, &waits_on_id, VisibleOptions::default()).await?;
    let waits = strs(&current.row.typed, "waitsOn");
    if waits.contains(&waits_on_id) {
        return Ok(kept(
            &ctx,
            read_task(
                db,
                &place,
                Source::Ids(std::slice::from_ref(&task_id)),
                &ctx.visibility,
                ctx.now(),
            )
            .await?,
        ));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut frontier = vec![waits_on_id.clone()];
    while !frontier.is_empty() {
        let typed = load_typed(db, &place, TASK, &frontier, false).await?;
        let mut next_ids: Vec<String> = Vec::new();
        for t in typed.values() {
            for w in strs(&t.typed, "waitsOn") {
                if w == task_id {
                    return Err(invalid(
                        "waitsOnId",
                        format!(
                            "\"{}\" already waits on \"{}\", so this wait would be circular.",
                            s(&other.row.typed, "title"),
                            s(&current.row.typed, "title")
                        ),
                    )
                    .into());
                }
                if !seen.contains(&w) {
                    seen.push(w.clone());
                    next_ids.push(w);
                }
            }
        }
        frontier = next_ids;
    }
    let mut next = pick(&TASK_SPEC, &current.row.typed);
    let mut list = waits;
    list.push(waits_on_id);
    next.insert("waitsOn".into(), json!(list));
    save_record(
        &ctx,
        db,
        &place,
        TASK,
        (&current.record, &current.row.typed),
        &next,
        state_of(&current.record.shared()),
    )
    .await?;
    read_task(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&task_id)),
        &ctx.visibility,
        ctx.now(),
    )
    .await
}

async fn remove_dependency(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let task_id = str_of(&input, "taskId").unwrap_or("").to_owned();
    let waits_on_id = str_of(&input, "waitsOnId").unwrap_or("").to_owned();
    let current = visible_task(
        &ctx,
        &place,
        &task_id,
        VisibleOptions {
            lock: true,
            trash: false,
        },
    )
    .await?;
    let waits = strs(&current.row.typed, "waitsOn");
    if !waits.contains(&waits_on_id) {
        return Ok(kept(
            &ctx,
            read_task(
                db,
                &place,
                Source::Ids(std::slice::from_ref(&task_id)),
                &ctx.visibility,
                ctx.now(),
            )
            .await?,
        ));
    }
    let mut next = pick(&TASK_SPEC, &current.row.typed);
    next.insert(
        "waitsOn".into(),
        json!(
            waits
                .into_iter()
                .filter(|w| *w != waits_on_id)
                .collect::<Vec<_>>()
        ),
    );
    save_record(
        &ctx,
        db,
        &place,
        TASK,
        (&current.record, &current.row.typed),
        &next,
        state_of(&current.record.shared()),
    )
    .await?;
    read_task(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&task_id)),
        &ctx.visibility,
        ctx.now(),
    )
    .await
}

async fn set_reminders(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let current = visible_task(
        &ctx,
        &place,
        &id,
        VisibleOptions {
            lock: true,
            trash: false,
        },
    )
    .await?;
    let asked: Vec<Value> = input
        .get("reminders")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !asked.is_empty() && opt(&current.row.typed, "dueAt").is_none() {
        return Err(invalid(
            "reminders",
            format!(
                "\"{}\" has no due date; a reminder needs a due date to count back from.",
                s(&current.row.typed, "title")
            ),
        )
        .into());
    }
    let mut keys: Vec<f64> = Vec::new();
    let mut by_minutes: HashMap<u64, Value> = HashMap::new();
    for r in asked {
        let m = r
            .get("minutesBefore")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if !keys.contains(&m) {
            keys.push(m);
        }
        by_minutes.insert(m.to_bits(), r);
    }
    let mut next: Vec<(f64, Value)> = keys
        .iter()
        .map(|k| (*k, by_minutes.remove(&k.to_bits()).unwrap_or(Value::Null)))
        .collect();
    next.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let next: Vec<Value> = next.into_iter().map(|(_, v)| v).collect();
    if same_value(
        &Value::Array(next.clone()),
        get(&current.row.typed, "reminders"),
    ) {
        return Ok(kept(
            &ctx,
            read_task(
                db,
                &place,
                Source::Ids(std::slice::from_ref(&id)),
                &ctx.visibility,
                ctx.now(),
            )
            .await?,
        ));
    }
    let mut typed = pick(&TASK_SPEC, &current.row.typed);
    typed.insert("reminders".into(), Value::Array(next));
    save_record(
        &ctx,
        db,
        &place,
        TASK,
        (&current.record, &current.row.typed),
        &typed,
        state_of(&current.record.shared()),
    )
    .await?;
    keep_reminders(db, &place, std::slice::from_ref(&id), ctx.now()).await?;
    read_task(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&id)),
        &ctx.visibility,
        ctx.now(),
    )
    .await
}

async fn fire_reminder(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let task_id = event
        .data
        .get("taskId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let minutes_before = event
        .data
        .get("minutesBefore")
        .cloned()
        .unwrap_or(Value::Null);
    let none = |ctx: &Ctx| Ok(kept(ctx, json!({ "taskId": null, "userIds": [] })));
    if !take_due(db, &event.event_id).await? || event.missed == Some(true) {
        return none(&ctx);
    }
    let Some(task_id) = task_id else {
        return none(&ctx);
    };
    let Some(minutes) = minutes_before.as_f64() else {
        return none(&ctx);
    };
    let ids = [task_id.clone()];
    let found = find_records(db, &place, &ids, false)
        .await?
        .swap_remove(&task_id);
    let t = load_typed(db, &place, TASK, &ids, false)
        .await?
        .swap_remove(&task_id);
    let (Some(found), Some(t)) = (found, t) else {
        return none(&ctx);
    };
    let t = t.typed;
    let assignees = strs(&t, "assigneeIds");
    let Some(due_at) = opt(&t, "dueAt") else {
        return none(&ctx);
    };
    if found.deleted_at.is_some() || flag(&t, "done") || assignees.is_empty() {
        return none(&ctx);
    }
    let asked_due = z::value_string(event.data.get("dueAt").unwrap_or(&Value::Null));
    let same_due = match (date_parse(&due_at), date_parse(&asked_due)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    };
    let has = minutes == 0.0
        || get(&t, "reminders").as_array().is_some_and(|rs| {
            rs.iter()
                .any(|r| r.get("minutesBefore").and_then(Value::as_f64) == Some(minutes))
        });
    if !same_due || !has {
        return none(&ctx);
    }
    let title = s(&t, "title");
    let mut notify = json!({ "userIds": assignees, "kind": "task.due", "title": format!("\"{title}\" is due now"), "recordId": task_id });
    if minutes != 0.0
        && let Some(at) = date_parse(&due_at)
    {
        let zone = place_zone(db, &place).await?;
        let day = date_of(at, &zone);
        let when = if day == date_of(ctx.now(), &zone) { "today".to_owned() } else { format!("on {}", day_in_words(day.as_str())) };
        notify["title"] = json!(format!("\"{title}\" is due {when}"));
        notify["body"] = json!(format!("At {}", time_in_words(at, &zone, Clock::H12)));
        notify["body24h"] = json!(format!("At {}", time_in_words(at, &zone, Clock::H24)));
    }
    ctx.activity.event(task_event(
        "tasks.reminded",
        &task_id,
        json!({
            "taskId": task_id,
            "dueAt": due_at,
            "minutesBefore": minutes_before,
            "notify": notify,
        }),
    ));
    Ok(json!({ "taskId": task_id, "userIds": assignees }))
}

fn tasks_permission(action: RoleAction) -> Permission {
    Permission {
        module: MODULE,
        action,
    }
}

pub fn tools() -> Vec<Tool> {
    let create = record_tool(Tool {
        name: "tasks.create",
        title: "Add a Task",
        asked_as: vec!["remind me", "remind a teammate"],
        description: "Use this to add a Task with a title, a due date, assignees (ids from users.list) and the Records it is about, such as a Contact. Each assignee gets a Notification.",
        input: z::object([
            ("title", z::string().trim().min(1).max(500)),
            ("description", z::string().max(100_000).optional()),
            (
                "recordIds",
                z::array(ID.clone()).max(100).default(json!([])),
            ),
            (
                "assigneeIds",
                z::array(ID.clone())
                    .max(50)
                    .optional()
                    .describe("Who does it: they see it in their Tasks and are reminded of it. Left out by an assistant, the User it works for; [] for nobody."),
            ),
            ("dueAt", instant().optional()),
            ("priority", priority().optional()),
            ("statusId", ID.clone().optional()),
            ("projectId", ID.clone().optional()),
            (
                "parentId",
                ID.clone()
                    .optional()
                    .describe("Makes it a subtask of this Task."),
            ),
            ("tags", z::array(z::string()).optional()),
            ("fields", z::record(z::string(), z::unknown()).optional()),
        ]),
        output: task(),
        tables: vec![
            "records",
            "tasks",
            "record_state",
            "record_tags",
            "tags",
            "custom_field_index",
        ],
        action_class: ActionClass::Reversible,
        permission: tasks_permission(RoleAction::Create),
        needs: vec![ToolNeed {
            action: RoleAction::Edit,
            module: None,
            for_: "adding a subtask",
            when: Some(Arc::new(need_subtask)),
        }],
        examples: vec![
            json!({ "title": "Call back", "dueAt": "2027-01-15T10:00:00.000Z", "priority": "high" }),
        ],
        mcp_core: true,
        handler: handler(create),
        ..Tool::default()
    });
    let get = record_tool(Tool {
        name: "tasks.get",
        title: "Read a Task",
        description: "Use this to read one Task by its id (from tasks.list): its status, assignees, due date, subtasks, links, reminders and how it repeats.",
        input: z::object([("id", ID.clone())]),
        output: task(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: tasks_permission(RoleAction::View),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        mcp_core: true,
        handler: handler(get_task),
        ..Tool::default()
    });
    let update = record_tool(Tool {
        name: "tasks.update",
        title: "Edit a Task",
        description: "Use this to change a Task (id from tasks.list): its title, description, assignees, due date, priority, status, links or Project. assigneeIds replaces the whole list, and new assignees get a Notification.",
        input: z::object([
            ("id", ID.clone()),
            (
                "version",
                z::number()
                    .int()
                    .optional()
                    .describe("The version you saw; a newer stored version refuses the save."),
            ),
            ("title", z::string().trim().min(1).max(500).optional()),
            ("description", z::string().max(100_000).optional()),
            ("assigneeIds", z::array(ID.clone()).max(50).optional()),
            ("dueAt", instant().nullable().optional()),
            ("priority", priority().optional()),
            ("statusId", ID.clone().optional()),
            ("projectId", ID.clone().nullable().optional()),
            ("recordIds", z::array(ID.clone()).max(100).optional()),
            ("fields", z::record(z::string(), z::unknown()).optional()),
        ]),
        output: task(),
        tables: vec![
            "records",
            "tasks",
            "projects",
            "record_state",
            "custom_field_index",
        ],
        action_class: ActionClass::Reversible,
        permission: tasks_permission(RoleAction::Edit),
        examples: vec![
            json!({ "id": EXAMPLE_ID, "priority": "urgent" }),
            json!({ "id": EXAMPLE_ID, "title": "Call back today" }),
        ],
        mcp_core: true,
        handler: handler(update),
        ..Tool::default()
    });
    let complete = record_tool(Tool {
        name: "tasks.complete",
        title: "Complete a Task",
        description: "Use this to mark a Task done (id from tasks.list). Its open subtasks stay open unless completeSubtasks is true.",
        input: z::object([
            ("id", ID.clone()),
            ("completeSubtasks", z::boolean().default(false)),
        ]),
        output: task(),
        tables: vec!["records", "tasks"],
        action_class: ActionClass::Reversible,
        permission: tasks_permission(RoleAction::View),
        examples: vec![
            json!({ "id": EXAMPLE_ID }),
            json!({ "id": EXAMPLE_ID, "completeSubtasks": true }),
        ],
        mcp_core: true,
        handler: handler(complete),
        ..Tool::default()
    });
    let reopen = record_tool(Tool {
        name: "tasks.reopen",
        title: "Reopen a Task",
        description: "Marks a done Task open again, in the first open status of its list.",
        input: z::object([("id", ID.clone())]),
        output: task(),
        tables: vec!["records", "tasks"],
        action_class: ActionClass::Reversible,
        permission: tasks_permission(RoleAction::View),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(reopen),
        ..Tool::default()
    });
    let remove = record_tool(Tool {
        name: "tasks.delete",
        title: "Delete a Task",
        description: "Moves a Task and its subtasks to the trash for 90 days, where they can be restored together.",
        input: z::object([("id", ID.clone())]),
        output: task(),
        tables: vec!["records"],
        action_class: ActionClass::Reversible,
        permission: tasks_permission(RoleAction::Delete),
        sensitive: Some(Sensitivity {
            kind: SensitiveKind::BulkDelete,
            applies_to: Some(Arc::new(|_: &Value| false)),
            agents_only: false,
            agents_at_run_time: false,
        }),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(delete),
        ..Tool::default()
    });
    let restore = record_tool(Tool {
        name: "tasks.restore",
        title: "Restore a Task",
        description: "Brings a Task back from the trash with the subtasks that went there with it.",
        input: z::object([("id", ID.clone())]),
        output: task(),
        tables: vec!["records"],
        action_class: ActionClass::Reversible,
        permission: tasks_permission(RoleAction::Delete),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(restore),
        ..Tool::default()
    });
    let list = record_tool(Tool {
        name: "tasks.list",
        title: "List Tasks",
        description: "Use this to find Tasks: a User's (assigneeId, from users.list), a Project's, or those due between dueFrom and dueTo, filtered and sorted. Returns each Task's id, title, status, assignees and due date, a page at a time.",
        input: z::object([
            ("assigneeId", ID.clone().optional()),
            ("projectId", ID.clone().optional()),
            ("dueFrom", instant().optional()),
            ("dueTo", instant().optional()),
            ("filter", json_param(FILTER.clone()).optional()),
            ("sort", list_param(json_param(SORT.clone())).optional()),
            (
                "groupBy",
                z::enumeration(&["project", "status", "assignee", "priority"]).optional(),
            ),
            ("smartListId", ID.clone().optional()),
            ("trash", z::query_boolean().optional()),
            ("cursor", z::string().optional()),
            ("limit", z::coerce_number().int().min(1).max(500).optional()),
            ("count", LIST_COUNT.clone()),
        ]),
        output: z::object([
            ("tasks", z::array(task())),
            ("count", z::number().int()),
            ("cursor", z::string().nullable()),
            (
                "groups",
                z::array(z::object([
                    ("key", z::string().nullable()),
                    ("label", z::string()),
                    ("taskIds", z::array(ID.clone())),
                ]))
                .optional(),
            ),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: tasks_permission(RoleAction::View),
        examples: vec![
            json!({}),
            json!({ "filter": { "field": "priority", "op": "is", "value": "high" }, "sort": [{ "field": "dueAt", "direction": "asc" }] }),
        ],
        mcp_core: true,
        handler: handler(list),
        ..Tool::default()
    });
    let dep_add = record_tool(Tool {
        name: "tasks.dependencies.add",
        title: "Make a Task wait on another",
        description: "Makes a Task wait on another; its assignees get a Notification when everything it waits on is done. Circular waits are refused. Both Tasks show the link.",
        input: z::object([("taskId", ID.clone()), ("waitsOnId", ID.clone())]),
        output: task(),
        tables: vec!["records", "tasks"],
        action_class: ActionClass::Reversible,
        permission: tasks_permission(RoleAction::Edit),
        examples: vec![json!({ "taskId": EXAMPLE_ID, "waitsOnId": EXAMPLE_ID })],
        handler: handler(add_dependency),
        ..Tool::default()
    });
    let dep_remove = record_tool(Tool {
        name: "tasks.dependencies.remove",
        title: "Remove a wait between Tasks",
        description: "Use this to stop a Task (taskId) waiting on another (waitsOnId), so it is no longer held by it; both Tasks stay as they are.",
        input: z::object([("taskId", ID.clone()), ("waitsOnId", ID.clone())]),
        output: task(),
        tables: vec!["records", "tasks"],
        action_class: ActionClass::Reversible,
        permission: tasks_permission(RoleAction::Edit),
        examples: vec![json!({ "taskId": EXAMPLE_ID, "waitsOnId": EXAMPLE_ID })],
        handler: handler(remove_dependency),
        ..Tool::default()
    });
    let reminders = record_tool(Tool {
        name: "tasks.reminders.set",
        title: "Set a Task's reminders",
        description: "Replaces a Task's reminders, each some minutes before it is due. At each one, and when it is due, its assignees get a Notification unless it is done; reminders move with the due time.",
        input: z::object([
            ("id", ID.clone()),
            ("reminders", z::array(reminder()).max(10)),
        ]),
        output: task(),
        tables: vec!["records", "tasks"],
        action_class: ActionClass::Reversible,
        permission: tasks_permission(RoleAction::Edit),
        examples: vec![json!({ "id": EXAMPLE_ID, "reminders": [{ "minutesBefore": 60 }] })],
        handler: handler(set_reminders),
        ..Tool::default()
    });
    let remind = record_tool(Tool {
        name: REMINDER_TOOL,
        title: "Send a Task's reminder",
        description: "For the platform's timers only: at a reminder's time, and when the Task is due, tells its assignees, unless the Task is done, gone, or its due time or reminders changed since.",
        input: due_event(),
        output: z::object([
            ("taskId", ID.clone().nullable()),
            ("userIds", z::array(ID.clone())),
        ]),
        tables: vec!["outbox_events"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A reminder sent stays sent."),
        principals: vec![PrincipalKind::System],
        permission: tasks_permission(RoleAction::View),
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": REMINDER_EVENT,
            "recordKind": TASK,
            "recordId": EXAMPLE_ID,
            "data": { "taskId": EXAMPLE_ID, "dueAt": "2027-01-15T10:00:00.000Z", "minutesBefore": 60 },
            "activityId": null,
            "occurredAt": "2027-01-15T09:00:00.000Z",
        })],
        handler: handler(fire_reminder),
        ..Tool::default()
    });
    vec![
        create, get, update, complete, reopen, remove, restore, list, dep_add, dep_remove,
        reminders, remind,
    ]
}
