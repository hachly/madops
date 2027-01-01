// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::record::{
    EXAMPLE_ID, ID, Place, configuration, db_of, find_records, invalid, json_object, place_of,
    record_tool, rows, state_of, take_records, text,
};
use madops_base::seams::engine::{DueEvent, due_event, take_due};
use madops_base::shared::wall_clock::offset_at;
use madops_base::shared::{RecurrenceBeside, parse_recurrence};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::{owned, str_of, strings_of};
use crate::due::{
    OCCURRENCE_EVENT, SERIES_TOOL, keep_reminders, keep_series, next_occurrence,
    series_timing_changed,
};
use crate::objects::{
    ObjectRow, SERIES, STATUS, insert_object, live_object, load_object, load_objects, log_object,
    save_object, state_of_object,
};
use madops_base::shared::wall_clock::time_zone;
use crate::schemas::{local_date, recurrence, series, status_list as status_list_schema};
use crate::statuses::{materialize_defaults, status_list, status_out};
use crate::store::{
    TASK, TASK_SPEC, VisibleOptions, load_typed, opt, pick, save_record, strs, visible_project,
    visible_task,
};
use crate::task::{
    NewRecordExtras, add_task, check_records, check_users, first_status, live_records,
};

const MODULE: &str = "tasks";

pub async fn visible_series(ctx: &Ctx, place: &Place, id: &str) -> Result<ObjectRow, Error> {
    let found = live_object(db_of(ctx)?, place, &SERIES, id, true).await?;
    if let Some(project_id) = found.str("projectId") {
        visible_project(
            ctx,
            place,
            &project_id,
            VisibleOptions {
                lock: false,
                trash: true,
            },
        )
        .await?;
    }
    Ok(found)
}

fn series_out(id: &str, s: &JsonObject) -> Value {
    let get = |k: &str| s.get(k).cloned().unwrap_or(Value::Null);
    json!({
        "id": id,
        "title": get("title"),
        "description": get("description"),
        "assigneeIds": get("assigneeIds"),
        "recordIds": get("recordIds"),
        "projectId": get("projectId"),
        "recurrence": get("recurrence"),
        "endsOn": get("endsOn"),
        "active": get("active"),
        "nextAt": get("nextAt"),
        "deletedAt": get("deletedAt"),
    })
}

fn check_end(rule: &Value, ends_on: Option<&str>) -> Result<(), Error> {
    let starts = rule.get("startsOn").and_then(Value::as_str).unwrap_or("");
    if let Some(end) = ends_on
        && end < starts
    {
        return Err(invalid(
            "endsOn",
            format!("The end date {end} is before the start {starts}."),
        )
        .into());
    }
    Ok(())
}

fn check_rule(rule: &Value, path: &str) -> Result<(), Error> {
    if let Err(problem) = parse_recurrence(
        rule.get("rule").and_then(Value::as_str).unwrap_or(""),
        &RecurrenceBeside::default(),
    ) {
        return Err(invalid(
            format!("{path}.rule"),
            format!("{}: {}", problem.part, problem.message),
        )
        .into());
    }
    Ok(())
}

async fn move_tasks(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    ids: &[String],
    to_id: &str,
    to_done: bool,
) -> Result<(), Error> {
    let records = find_records(db, place, ids, true).await?;
    let typed = load_typed(db, place, TASK, ids, true).await?;
    let mut changed_completion: Vec<String> = Vec::new();
    for id in ids {
        let (Some(record), Some(row)) = (records.get(id), typed.get(id)) else {
            continue;
        };
        let mut next = pick(&TASK_SPEC, &row.typed);
        next.insert("statusId".into(), json!(to_id));
        if next.get("done") != Some(&Value::Bool(to_done)) {
            changed_completion.push(id.clone());
            next.insert("done".into(), json!(to_done));
            next.insert(
                "completedAt".into(),
                if to_done {
                    json!(iso_ms(ctx.now()))
                } else {
                    Value::Null
                },
            );
            next.insert("completedBy".into(), Value::Null);
        }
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
    keep_reminders(db, place, &changed_completion, ctx.now()).await
}

async fn statuses_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project_id = owned(&input, "projectId");
    if let Some(pid) = &project_id {
        visible_project(&ctx, &place, pid, VisibleOptions::default()).await?;
    }
    let list = status_list(db, &place, project_id.as_deref(), false).await?;
    Ok(
        json!({ "projectId": project_id, "statuses": list.iter().enumerate().map(|(i, s)| status_out(s, i)).collect::<Vec<_>>() }),
    )
}

struct Move {
    ids: Vec<String>,
    to: Option<String>,
    done: bool,
}

async fn statuses_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project_id = owned(&input, "projectId");
    if let Some(pid) = &project_id {
        visible_project(&ctx, &place, pid, VisibleOptions::default()).await?;
    }
    let asked: Vec<Value> = input
        .get("statuses")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let done_of = |s: &Value| s.get("done") == Some(&Value::Bool(true));
    let any_done = asked.iter().any(done_of);
    if !asked.iter().any(|s| !done_of(s)) || !any_done {
        return Err(invalid("statuses", format!("A list needs at least one open status and one done status; this one has no {} status.", if any_done { "open" } else { "done" })).into());
    }
    if project_id.is_none() {
        materialize_defaults(db, &place).await?;
    }
    let current = status_list(db, &place, project_id.as_deref(), true).await?;
    let current_ids: Vec<String> = current.iter().map(|s| s.id.clone()).collect();
    let rows_by_id: HashMap<String, ObjectRow> = load_objects(
        db,
        &place,
        &STATUS,
        "id = ANY ($3::uuid[])",
        vec![Param::array(&current_ids)],
        true,
    )
    .await?
    .into_iter()
    .map(|r| (r.id.clone(), r))
    .collect();
    let mut kept_ids: Vec<String> = Vec::new();
    for (i, s) in asked.iter().enumerate() {
        let Some(id) = s.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !current.iter().any(|c| c.id == id) {
            return Err(invalid(
                format!("statuses.{i}.id"),
                format!("There is no status {id} in this list; leave the id out to add one."),
            )
            .into());
        }
        if kept_ids.iter().any(|k| k == id) {
            return Err(invalid(
                format!("statuses.{i}.id"),
                format!("The status {id} is given twice."),
            )
            .into());
        }
        kept_ids.push(id.to_owned());
    }
    let removed: Vec<_> = current
        .iter()
        .filter(|s| !kept_ids.contains(&s.id))
        .cloned()
        .collect();
    let scope = if project_id.is_none() {
        "t.project_id IS NULL"
    } else {
        "t.project_id = $4"
    };
    let move_to: Map<String, Value> = input.get("moveTo").map(json_object).unwrap_or_default();
    for (from, to) in &move_to {
        if !removed.iter().any(|s| &s.id == from) {
            return Err(invalid(
                format!("moveTo.{from}"),
                format!("{from} is not a status this change removes."),
            )
            .into());
        }
        let to = to.as_str().unwrap_or("");
        if !kept_ids.iter().any(|k| k == to) {
            return Err(invalid(
                format!("moveTo.{from}"),
                format!("{to} is not a status the list keeps."),
            )
            .into());
        }
    }
    let mut moves: Vec<Move> = Vec::new();
    for status in &removed {
        let mut params = vec![
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&status.id),
        ];
        if let Some(pid) = &project_id {
            params.push(text(pid));
        }
        let held: Vec<String> = rows(db, &format!("SELECT t.id FROM tasks t WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.status_id = $3 AND {scope} ORDER BY t.id"), &params)
            .await?
            .iter()
            .map(|r| r.string("id"))
            .collect();
        if held.is_empty() {
            continue;
        }
        moves.push(Move {
            ids: held,
            to: move_to
                .get(&status.id)
                .and_then(Value::as_str)
                .map(str::to_owned),
            done: status.done,
        });
    }
    let mut changes = 0;
    let mut out_ids: Vec<String> = Vec::new();
    for (i, s) in asked.iter().enumerate() {
        let next = json_object(
            &json!({ "projectId": project_id, "name": s.get("name"), "done": done_of(s), "position": i, "deletedAt": null }),
        );
        match s
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| rows_by_id.get(id))
        {
            Some(row) => {
                if save_object(&ctx, db, &place, &STATUS, row, &next)
                    .await?
                    .is_some()
                {
                    changes += 1;
                }
                out_ids.push(row.id.clone());
            }
            None => {
                let id = new_id();
                let version = insert_object(db, &place, &STATUS, &id, &next).await?;
                log_object(&ctx, &STATUS, &id, None, (&next, version));
                out_ids.push(id);
                changes += 1;
            }
        }
    }
    for status in &removed {
        if let Some(row) = rows_by_id.get(&status.id) {
            let mut next = state_of_object(&STATUS, &row.state);
            next.insert("deletedAt".into(), json!(iso_ms(database_now(db).await?)));
            if save_object(&ctx, db, &place, &STATUS, row, &next)
                .await?
                .is_some()
            {
                changes += 1;
            }
        }
    }
    for m in &moves {
        let index = match &m.to {
            None => asked.iter().position(|s| done_of(s) == m.done).unwrap_or(0),
            Some(to) => match out_ids.iter().position(|id| id == to) {
                Some(i) => i,
                None => return Err(Error::other("a status list kept no status")),
            },
        };
        let (Some(id), Some(to)) = (out_ids.get(index), asked.get(index)) else {
            return Err(Error::other("a status list kept no status"));
        };
        move_tasks(&ctx, db, &place, &m.ids, id, done_of(to)).await?;
    }
    let list = status_list(db, &place, project_id.as_deref(), false).await?;
    let out = json!({ "projectId": project_id, "statuses": list.iter().enumerate().map(|(i, s)| status_out(s, i)).collect::<Vec<_>>() });
    if changes == 0 {
        return Ok(kept(&ctx, out));
    }
    let moved: usize = moves.iter().map(|m| m.ids.len()).sum();
    ctx.activity
        .event(madops_base::context::BusinessEventInput::new(
            "tasks.statuses-changed",
            json_object(&json!({ "projectId": project_id, "moved": moved })),
        ));
    Ok(out)
}

async fn series_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let from = match str_of(&input, "taskId") {
        None => None,
        Some(id) => Some(
            visible_task(&ctx, &place, id, VisibleOptions::default())
                .await?
                .row
                .typed,
        ),
    };
    let Some(title) = str_of(&input, "title").map(str::to_owned).or_else(|| {
        from.as_ref()
            .and_then(|f| f.get("title").and_then(Value::as_str).map(str::to_owned))
    }) else {
        return Err(invalid(
            "title",
            "A repeating Task needs a title, or a taskId to repeat.",
        )
        .into());
    };
    let mut rule = input.get("recurrence").cloned().unwrap_or(Value::Null);
    check_rule(&rule, "recurrence")?;
    if rule.get("startsAt").is_none()
        && let Some(due) = from.as_ref().and_then(|f| opt(f, "dueAt")).and_then(|d| date_parse(&d))
        && let Some(zone) = rule.get("timeZone").and_then(Value::as_str)
    {
        rule["startsAt"] = json!(iso_ms(due + offset_at(due, zone))[11..16]);
    }
    let ends_on = owned(&input, "endsOn");
    check_end(&rule, ends_on.as_deref())?;
    let assignee_ids = match strings_of(&input, "assigneeIds") {
        None => from
            .as_ref()
            .map(|f| strs(f, "assigneeIds"))
            .unwrap_or_default(),
        Some(ids) => check_users(db, &place, &ids, "assigneeIds").await?,
    };
    let records = strings_of(&input, "recordIds")
        .or_else(|| from.as_ref().map(|f| strs(f, "recordIds")))
        .unwrap_or_default();
    let record_ids = check_records(&ctx, &place, &records, &[]).await?;
    let project_id = owned(&input, "projectId").or_else(|| {
        from.as_ref().and_then(|f| {
            f.get("projectId")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
    });
    if let Some(pid) = str_of(&input, "projectId") {
        visible_project(&ctx, &place, pid, VisibleOptions::default()).await?;
    }
    let id = new_id();
    let description = str_of(&input, "description")
        .map(str::to_owned)
        .or_else(|| {
            from.as_ref().and_then(|f| {
                f.get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        })
        .unwrap_or_default();
    let next_at = next_occurrence(&rule, ends_on.as_deref(), ctx.now());
    let state = json_object(&json!({
        "title": title,
        "description": description,
        "assigneeIds": assignee_ids,
        "recordIds": record_ids,
        "projectId": project_id,
        "recurrence": rule,
        "endsOn": ends_on,
        "active": true,
        "nextAt": next_at,
        "deletedAt": null,
    }));
    let version = insert_object(db, &place, &SERIES, &id, &state).await?;
    log_object(&ctx, &SERIES, &id, None, (&state, version));
    keep_series(db, &id, next_at.as_deref(), ctx.now()).await?;
    if let Some(task_id) = str_of(&input, "taskId") {
        let options = VisibleOptions { lock: true, trash: false };
        let task = visible_task(&ctx, &place, task_id, options).await?;
        let mut linked = task.row.typed.clone();
        linked.insert("seriesId".into(), json!(id));
        let shared = state_of(&task.record.shared());
        save_record(&ctx, db, &place, TASK, (&task.record, &task.row.typed), &linked, shared).await?;
    }
    Ok(series_out(&id, &state))
}

async fn series_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let current = visible_series(&ctx, &place, &id).await?;
    let mut next = state_of_object(&SERIES, &current.state);
    if let Some(title) = input.get("title") {
        next.insert("title".into(), title.clone());
    }
    if let Some(description) = input.get("description") {
        next.insert("description".into(), description.clone());
    }
    if let Some(assignees) = strings_of(&input, "assigneeIds") {
        next.insert(
            "assigneeIds".into(),
            json!(check_users(db, &place, &assignees, "assigneeIds").await?),
        );
    }
    if let Some(rule) = input.get("recurrence") {
        check_rule(rule, "recurrence")?;
        next.insert("recurrence".into(), rule.clone());
    }
    if let Some(ends_on) = input.get("endsOn") {
        next.insert("endsOn".into(), ends_on.clone());
    }
    if let Some(active) = input.get("active") {
        next.insert("active".into(), active.clone());
    }
    let rule = next.get("recurrence").cloned().unwrap_or(Value::Null);
    let ends_on = next
        .get("endsOn")
        .and_then(Value::as_str)
        .map(str::to_owned);
    check_end(&rule, ends_on.as_deref())?;
    let reschedule = series_timing_changed(&current.state, &next);
    if reschedule {
        let next_at = if madops_base::js::truthy(next.get("active").unwrap_or(&Value::Null)) {
            next_occurrence(&rule, ends_on.as_deref(), ctx.now())
        } else {
            None
        };
        next.insert("nextAt".into(), json!(next_at));
    }
    if save_object(&ctx, db, &place, &SERIES, &current, &next)
        .await?
        .is_none()
    {
        return Ok(kept(&ctx, series_out(&current.id, &current.state)));
    }
    if reschedule {
        keep_series(
            db,
            &id,
            next.get("nextAt").and_then(Value::as_str),
            ctx.now(),
        )
        .await?;
    }
    let saved = live_object(db, &place, &SERIES, &id, false).await?;
    Ok(series_out(&saved.id, &saved.state))
}

async fn series_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let current = visible_series(&ctx, &place, &id).await?;
    let mut next = state_of_object(&SERIES, &current.state);
    next.insert("active".into(), json!(false));
    next.insert("nextAt".into(), Value::Null);
    next.insert("deletedAt".into(), json!(iso_ms(ctx.now())));
    save_object(&ctx, db, &place, &SERIES, &current, &next).await?;
    keep_series(db, &id, None, ctx.now()).await?;
    let mut merged = current.state.clone();
    for (k, v) in next {
        merged.insert(k, v);
    }
    Ok(series_out(&current.id, &merged))
}

fn linked(row: Option<&ObjectRow>) -> Vec<String> {
    row.and_then(|r| {
        r.get("recordIds").as_array().map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
    })
    .unwrap_or_default()
}

async fn series_fire(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let series_id = event
        .data
        .get("seriesId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let at = event
        .data
        .get("at")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let none = |ctx: &Ctx, next_at: Option<String>| {
        Ok(kept(ctx, json!({ "taskId": null, "nextAt": next_at })))
    };
    if !take_due(db, &event.event_id).await? {
        return none(&ctx, None);
    }
    let (Some(series_id), Some(at)) = (series_id, at) else {
        return none(&ctx, None);
    };
    let Some(at_ms) = date_parse(&at) else {
        return none(&ctx, None);
    };
    let seen = linked(
        load_object(db, &place, &SERIES, &series_id, false)
            .await?
            .as_ref(),
    );
    take_records(db, &place, &seen, &[]).await?;
    let Some(series) = load_object(db, &place, &SERIES, &series_id, true).await? else {
        return none(&ctx, None);
    };
    if series.deleted_at().is_some() || series.get("active") != &Value::Bool(true) {
        return none(&ctx, None);
    }
    let others: Vec<String> = linked(Some(&series))
        .into_iter()
        .filter(|id| !seen.contains(id))
        .collect();
    take_records(db, &place, &others, &[]).await?;
    let rule = series.get("recurrence").clone();
    let ends_on = series.str("endsOn");
    let when = iso_ms(at_ms);
    if next_occurrence(&rule, ends_on.as_deref(), at_ms).as_deref() != Some(when.as_str()) {
        return none(&ctx, None);
    }
    let next_at = next_occurrence(
        &rule,
        ends_on.as_deref(),
        std::cmp::max(at_ms + 1, ctx.now()),
    );
    let made = rows(
        db,
        "SELECT id FROM tasks WHERE sub_account_id = $1 AND account_id = $2 AND series_id = $3 AND due_at = $4 LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(&series_id), text(&when)],
    )
    .await?;
    let mut task_id: Option<String> = None;
    if made.is_empty() {
        let project_id = series.str("projectId");
        let status = first_status(db, &place, project_id.as_deref(), false).await?;
        let typed = json_object(&json!({
            "title": series.get("title"),
            "description": series.str("description").unwrap_or_default(),
            "assigneeIds": if series.get("assigneeIds").is_null() { json!([]) } else { series.get("assigneeIds").clone() },
            "dueAt": when,
            "priority": "normal",
            "statusId": status.id,
            "done": false,
            "completedAt": null,
            "completedBy": null,
            "projectId": project_id,
            "parentId": null,
            "recordIds": live_records(db, &place, &linked(Some(&series))).await?,
            "reminders": [],
            "seriesId": series_id,
            "waitsOn": [],
        }));
        task_id = Some(add_task(&ctx, db, &place, &typed, NewRecordExtras::default(), "").await?);
    }
    let mut next = state_of_object(&SERIES, &series.state);
    next.insert("nextAt".into(), json!(next_at));
    let saved = save_object(&ctx, db, &place, &SERIES, &series, &next).await?;
    keep_series(db, &series_id, next_at.as_deref(), ctx.now()).await?;
    if task_id.is_none() && saved.is_none() {
        return none(&ctx, next_at);
    }
    Ok(json!({ "taskId": task_id, "nextAt": next_at }))
}

fn permission(action: RoleAction) -> Permission {
    Permission {
        module: MODULE,
        action,
    }
}

pub fn tools() -> Vec<Tool> {
    let statuses_get_tool = record_tool(Tool {
        name: "tasks.statuses.get",
        title: "Read Task statuses",
        description: "A Project's list of Task statuses, or the Sub-account's default list (for Tasks outside Projects) without projectId, in order, each counting as open or done.",
        input: z::object([("projectId", ID.clone().optional())]),
        output: status_list_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({})],
        handler: handler(statuses_get),
        ..Tool::default()
    });
    let statuses_update_tool = record_tool(Tool {
        name: "tasks.statuses.update",
        title: "Set Task statuses",
        description: "Replaces a Project's list of Task statuses, or the default list, with this one in order: give an existing status's id to keep it (renaming keeps its Tasks), leave the id out to add one, leave one out to remove it. A list keeps at least one open and one done status. A removed status's Tasks move to the kept status moveTo names for it, or else to the list's first status that is open or done as it was.",
        input: z::object([
            ("projectId", ID.clone().optional()),
            (
                "statuses",
                z::array(z::object([
                    ("id", ID.clone().optional()),
                    ("name", z::string().trim().min(1).max(100)),
                    ("done", z::boolean()),
                ]))
                .max(30),
            ),
            ("moveTo", z::record(z::string(), ID.clone()).optional()),
        ]),
        output: status_list_schema(),
        tables: vec!["task_statuses", "tasks", "records"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::ManageSettings),
        copy: configuration(),
        examples: vec![
            json!({ "statuses": [{ "name": "To do", "done": false }, { "name": "Doing", "done": false }, { "name": "Done", "done": true }] }),
        ],
        handler: handler(statuses_update),
        ..Tool::default()
    });
    let create = record_tool(Tool {
        name: "tasks.recurrences.create",
        title: "Repeat a Task",
        description: "Makes a Task repeat daily, on chosen weekdays, monthly or yearly (an RFC 5545 rule read in a named time zone), with an optional end date. Each occurrence is created at its time as its own Task with the same title, description, assignees and links. Give taskId to repeat an existing Task, at the time of day it is due unless startsAt names another.",
        input: z::object([
            ("taskId", ID.clone().optional()),
            ("title", z::string().trim().min(1).max(500).optional()),
            ("description", z::string().max(100_000).optional()),
            ("assigneeIds", z::array(ID.clone()).max(50).optional()),
            ("recordIds", z::array(ID.clone()).max(100).optional()),
            ("projectId", ID.clone().optional()),
            ("recurrence", recurrence(time_zone())),
            ("endsOn", local_date().optional()),
        ]),
        output: series(),
        tables: vec!["records", "tasks", "task_series"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        examples: vec![
            json!({ "title": "Weekly report", "recurrence": { "rule": "FREQ=WEEKLY;BYDAY=MO", "timeZone": "Europe/London", "startsOn": "2027-01-04" } }),
        ],
        handler: handler(series_create),
        ..Tool::default()
    });
    let update = record_tool(Tool {
        name: "tasks.recurrences.update",
        title: "Change a repeating Task",
        description: "Changes a series for future occurrences only; past ones stay. active: false stops it, and starting it again catches nothing up.",
        input: z::object([
            ("id", ID.clone()),
            ("title", z::string().trim().min(1).max(500).optional()),
            ("description", z::string().max(100_000).optional()),
            ("assigneeIds", z::array(ID.clone()).max(50).optional()),
            ("recurrence", recurrence(time_zone()).optional()),
            ("endsOn", local_date().nullable().optional()),
            ("active", z::boolean().optional()),
        ]),
        output: series(),
        tables: vec!["task_series"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "id": EXAMPLE_ID, "active": false })],
        handler: handler(series_update),
        ..Tool::default()
    });
    let delete = record_tool(Tool {
        name: "tasks.recurrences.delete",
        title: "Stop a Task repeating",
        description: "Deletes a series: no more occurrences are created, and past ones stay.",
        input: z::object([("id", ID.clone())]),
        output: series(),
        tables: vec!["task_series"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Delete),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(series_delete),
        ..Tool::default()
    });
    let fire = record_tool(Tool {
        name: SERIES_TOOL,
        title: "Make a repeating Task's occurrence",
        description: "For the platform's timers only: at a series' next time, makes that occurrence's Task (its title, description, assignees, links and Project, due then), and keeps the time after it. A series stopped, deleted or changed since makes nothing.",
        input: due_event(),
        output: z::object([
            ("taskId", ID.clone().nullable()),
            ("nextAt", z::string().nullable()),
        ]),
        tables: vec!["records", "tasks", "task_series"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::Create),
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": OCCURRENCE_EVENT,
            "recordKind": "task-series",
            "recordId": EXAMPLE_ID,
            "data": { "seriesId": EXAMPLE_ID, "at": "2027-01-04T09:00:00.000Z" },
            "activityId": null,
            "occurredAt": "2027-01-04T09:00:00.000Z",
        })],
        handler: handler(series_fire),
        ..Tool::default()
    });
    vec![
        statuses_get_tool,
        statuses_update_tool,
        create,
        update,
        delete,
        fire,
    ]
}
