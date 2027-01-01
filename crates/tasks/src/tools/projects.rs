// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use chrono::{Days, NaiveDate};
use madops_base::collate::locale_compare;
use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, database_now};
use madops_base::error::{Error, NeedsPerson};
use madops_base::ids::new_id;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::kit::{COPIES_LIST, linked_objects};
use madops_base::record::{
    EXAMPLE_ID, FILTER, ID, ListFields, Place, QueryOptions, SORT, SaveOptions, SharedState, Sort,
    StateChange, acting_user, check_fields, check_operators, db_of, find_records,
    invalid, json_object, json_param, list_filter_env, list_param, not_found, place_of,
    place_zone, query_records, record_lines, record_tool, require_staff, rows, save_states, state_of, text,
};
use madops_base::shared::js::{to_lower, trim};
use madops_base::shared::own;
use madops_base::shared::templates::{
    TemplateCard, card_matches, template_cards_page, template_list_input, text_preview,
};
use madops_base::shared::wall_clock::{date_of, instant_at};
use madops_base::tool::{
    ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, handler,
};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::tasks::agent_delete_limit;
use super::{given, owned, str_of, strings_of};
use crate::objects::{
    FOLDER, ObjectRow, TEMPLATE, insert_object, live_object, load_objects, log_object, save_object,
    state_of_object,
};
use crate::schemas::{
    local_date, project, project_folder, project_template, task, template_definition,
};
use crate::statuses::{copy_defaults, status_list, statuses_by_id};
use crate::store::{
    PROJECT, PROJECT_OWNED, PROJECT_SPEC, TASK, VisibleOptions, fixed_defs, flag,
    folders_holding_projects, load_typed, opt, pick, require_may_hide, s, save_record, strs,
    visible_project, visible_task,
};
use crate::task::{
    NewRecordExtras, Source, add_project, add_task, check_records, check_users, read_project,
    read_projects, read_tasks,
};

const MODULE: &str = "projects";
const AGENT_PROJECT_LIMIT: usize = 20;
const AGENT_DELETE_LIMIT: i64 = 100;
const MOST_DAYS: i64 = 36_500;

fn folder_out(f: &ObjectRow) -> Value {
    json!({ "id": f.id, "name": f.get("name"), "parentId": f.get("parentId") })
}

async fn project_tasks(
    db: &Db,
    place: &Place,
    project_id: &str,
    deleted_at: Option<&str>,
) -> Result<Vec<String>, Error> {
    let mut params = vec![
        text(&place.sub_account_id),
        text(&place.account_id),
        text(project_id),
    ];
    if let Some(at) = deleted_at {
        params.push(text(at));
    }
    Ok(rows(
        db,
        &format!(
            "SELECT t.id FROM tasks t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
       WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.project_id = $3 AND {} ORDER BY r.created_at, t.id",
            if deleted_at.is_none() { "r.deleted_at IS NULL" } else { "r.deleted_at = $4" }
        ),
        &params,
    )
    .await?
    .iter()
    .map(|r| r.string("id"))
    .collect())
}

fn check_dates(start_on: Option<&str>, due_on: Option<&str>) -> Result<(), Error> {
    if let (Some(start), Some(due)) = (start_on, due_on)
        && due < start
    {
        return Err(invalid(
            "dueOn",
            format!("The due date {due} is before the start date {start}."),
        )
        .into());
    }
    Ok(())
}

async fn check_folder(db: &Db, place: &Place, id: Option<&str>, path: &str) -> Result<(), Error> {
    let Some(id) = id else { return Ok(()) };
    if load_objects(
        db,
        place,
        &FOLDER,
        "id = $3 AND deleted_at IS NULL",
        vec![text(id)],
        false,
    )
    .await?
    .is_empty()
    {
        return Err(invalid(path, format!("There is no folder {id}.")).into());
    }
    Ok(())
}

async fn trash(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    ids: &[String],
    deleted_at: Option<String>,
) -> Result<(), Error> {
    let records = find_records(db, place, ids, true).await?;
    let changes: Vec<StateChange> = records
        .values()
        .map(|r| StateChange {
            record: r.clone(),
            next: SharedState {
                deleted_at: deleted_at.clone(),
                ..state_of(&r.shared())
            },
        })
        .collect();
    let none = fixed_defs(Vec::new());
    let lines = save_states(db, place, &changes, &none, SaveOptions::default()).await?;
    record_lines(ctx, &lines, None);
    Ok(())
}

fn add_days(date: &str, days: i64) -> Option<String> {
    let d = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    let moved = if days >= 0 {
        d.checked_add_days(Days::new(days as u64))
    } else {
        d.checked_sub_days(Days::new(days.unsigned_abs()))
    }?;
    let day = moved.format("%Y-%m-%d").to_string();
    let shaped = day.len() == 10
        && day.as_bytes()[4] == b'-'
        && day.as_bytes()[7] == b'-'
        && day
            .bytes()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit());
    if shaped && day.as_str() >= "0001-01-01" {
        Some(day)
    } else {
        None
    }
}

struct Dates {
    tasks: Vec<Option<String>>,
    due_on: Option<String>,
}

fn template_dates(start_on: &str, specs: &[Value]) -> Result<Dates, Error> {
    let mut tasks = Vec::new();
    for spec in specs {
        let Some(days) = spec.get("dueAfterDays").and_then(Value::as_i64) else {
            tasks.push(None);
            continue;
        };
        let Some(due) = add_days(start_on, days) else {
            return Err(invalid("startOn", format!("Starting on {start_on}, a Task of this template would fall due {days} days from it, outside the dates a due date can hold; choose another start.")).into());
        };
        tasks.push(Some(due));
    }
    let latest = tasks
        .iter()
        .flatten()
        .fold(None::<&String>, |max, due| match max {
            Some(m) if due <= m => Some(m),
            _ => Some(due),
        });
    let due_on = latest.map(|l| {
        if l.as_str() < start_on {
            start_on.to_owned()
        } else {
            l.clone()
        }
    });
    Ok(Dates { tasks, due_on })
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    check_dates(str_of(&input, "startOn"), str_of(&input, "dueOn"))?;
    if let Some(owner) = str_of(&input, "ownerId") {
        require_staff(db, &place, owner, "ownerId").await?;
    }
    let member_ids = check_users(
        db,
        &place,
        &strings_of(&input, "memberIds").unwrap_or_default(),
        "memberIds",
    )
    .await?;
    if let Some(record_id) = owned(&input, "recordId") {
        check_records(&ctx, &place, &[record_id], &[]).await?;
    }
    check_folder(db, &place, str_of(&input, "folderId"), "folderId").await?;
    let typed = json_object(&json!({
        "name": str_of(&input, "name").unwrap_or(""),
        "description": str_of(&input, "description").unwrap_or(""),
        "memberIds": member_ids,
        "startOn": str_of(&input, "startOn"),
        "dueOn": str_of(&input, "dueOn"),
        "recordId": str_of(&input, "recordId"),
        "private": input.get("private") == Some(&Value::Bool(true)),
        "folderId": str_of(&input, "folderId"),
    }));
    let owner_id = owned(&input, "ownerId").or_else(|| acting_user(&ctx.tenant));
    let id = add_project(
        &ctx,
        db,
        &place,
        &typed,
        NewRecordExtras {
            owner_id,
            ..NewRecordExtras::default()
        },
    )
    .await?;
    copy_defaults(db, &place, &id, new_id).await?;
    read_project(db, &place, Source::Ids(&[id]), &ctx.visibility).await
}

fn stale_version(input: &Value, version: i64, row: &JsonObject) -> Result<(), Error> {
    if let Some(asked) = input.get("version").and_then(Value::as_i64)
        && asked != version
    {
        return Err(invalid("version", format!("\"{}\" was changed since version {asked}: it is now version {version}. Read it again and save your change on top.", s(row, "name"))).into());
    }
    Ok(())
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let kind = find_records(db, &place, std::slice::from_ref(&id), false)
        .await?
        .get(&id)
        .map(|r| r.kind.clone());
    if kind.as_deref() == Some(TASK) && input.get("private").is_some() {
        visible_task(&ctx, &place, &id, VisibleOptions::default()).await?;
        return Err(invalid(
            "id",
            "This is a Task, not a Project: only Projects can be private.",
        )
        .into());
    }
    if let Some(record_id) = str_of(&input, "recordId") {
        let seen = visible_project(&ctx, &place, &id, VisibleOptions::default()).await?;
        stale_version(&input, seen.record.version, &seen.row.typed)?;
        check_records(
            &ctx,
            &place,
            &[record_id.to_owned()],
            std::slice::from_ref(&id),
        )
        .await?;
    }
    let current = visible_project(
        &ctx,
        &place,
        &id,
        VisibleOptions {
            lock: true,
            trash: false,
        },
    )
    .await?;
    let (record, row) = (&current.record, &current.row.typed);
    stale_version(&input, record.version, row)?;
    let mut next = pick(&PROJECT_SPEC, row);
    if let Some(name) = input.get("name") {
        next.insert("name".into(), name.clone());
    }
    if let Some(description) = input.get("description") {
        next.insert("description".into(), description.clone());
    }
    if let Some(members) = strings_of(&input, "memberIds") {
        next.insert(
            "memberIds".into(),
            json!(check_users(db, &place, &members, "memberIds").await?),
        );
    }
    if let Some(start) = given(&input, "startOn") {
        next.insert("startOn".into(), start);
    }
    if let Some(due) = given(&input, "dueOn") {
        next.insert("dueOn".into(), due);
    }
    check_dates(
        opt(&next, "startOn").as_deref(),
        opt(&next, "dueOn").as_deref(),
    )?;
    if let Some(record_id) = given(&input, "recordId") {
        next.insert("recordId".into(), record_id);
    }
    if let Some(private) = input.get("private").and_then(Value::as_bool)
        && private != flag(row, "private")
    {
        require_may_hide(&ctx, &place, record.owner_id.as_deref()).await?;
        next.insert("private".into(), json!(private));
    }
    let mut shared = state_of(&record.shared());
    if let Some(owner) = given(&input, "ownerId") {
        let owner = owner.as_str().map(str::to_owned);
        if let Some(o) = &owner {
            require_staff(db, &place, o, "ownerId").await?;
        }
        shared.owner_id = owner;
    }
    let version = save_record(&ctx, db, &place, PROJECT, (record, row), &next, shared).await?;
    if version.is_none() {
        return Ok(kept(
            &ctx,
            read_project(
                db,
                &place,
                Source::Ids(std::slice::from_ref(&record.id)),
                &ctx.visibility,
            )
            .await?,
        ));
    }
    ctx.activity.event(crate::task::project_event(
        "projects.updated",
        &record.id,
        json!({ "projectId": record.id }),
    ));
    read_project(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&record.id)),
        &ctx.visibility,
    )
    .await
}

async fn get_project(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = visible_project(
        &ctx,
        &place,
        str_of(&input, "id").unwrap_or(""),
        VisibleOptions::default(),
    )
    .await?;
    read_project(
        db_of(&ctx)?,
        &place,
        Source::Loaded(found.record, found.row),
        &ctx.visibility,
    )
    .await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let filter = input.get("filter").filter(|f| !f.is_null());
    let sort: Vec<Sort> = input
        .get("sort")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(Sort::from_value).collect())
        .unwrap_or_default();
    let env = list_filter_env(
        db,
        &place,
        PROJECT,
        &ctx,
        ListFields {
            filter,
            columns: Vec::new(),
            sort: sort.clone(),
            smart_list_id: None,
        },
    )
    .await?;
    let Some(sight) = env.sight.as_ref().filter(|s| {
        s.owned
            .as_ref()
            .is_some_and(|o| Arc::ptr_eq(o, &PROJECT_OWNED))
    }) else {
        return Err(Error::other("Project visibility rules are missing."));
    };
    let admin = sight.where_.is_none();
    check_fields(&env, filter, &[], &sort, "filter")?;
    check_operators(&env, filter, "filter")?;
    let trash = input.get("trash") == Some(&Value::Bool(true));
    let result = query_records(
        db,
        &env,
        &ctx.visibility,
        &QueryOptions {
            filter,
            sort,
            trash,
            ..QueryOptions::default()
        },
    )
    .await?;
    let projects = read_projects(
        db,
        &place,
        Source::Ids(&result.ids),
        &ctx.visibility,
        Some(&env.defs),
    )
    .await?;
    let folders: Vec<Value> =
        load_objects(db, &place, &FOLDER, "deleted_at IS NULL", Vec::new(), false)
            .await?
            .iter()
            .map(folder_out)
            .collect();
    if admin {
        return Ok(json!({ "projects": projects, "folders": folders }));
    }
    let parent_of: HashMap<String, Option<String>> = folders
        .iter()
        .map(|f| {
            (
                f["id"].as_str().unwrap_or("").to_owned(),
                f.get("parentId").and_then(Value::as_str).map(str::to_owned),
            )
        })
        .collect();
    let up_from = |from: Option<String>, into: &mut HashSet<String>| {
        let mut at = from;
        let mut depth = 0;
        while let Some(id) = at {
            if depth >= 100 {
                break;
            }
            into.insert(id.clone());
            at = parent_of.get(&id).cloned().flatten();
            depth += 1;
        }
    };
    let mut holding: HashSet<String> = HashSet::new();
    for id in folders_holding_projects(db, &place).await? {
        up_from(Some(id), &mut holding);
    }
    let mut shown: HashSet<String> = HashSet::new();
    let live = if trash {
        let all = query_records(db, &env, &ctx.visibility, &QueryOptions::default()).await?;
        read_projects(
            db,
            &place,
            Source::Ids(&all.ids),
            &ctx.visibility,
            Some(&env.defs),
        )
        .await?
    } else {
        projects.clone()
    };
    for p in &live {
        up_from(
            p.get("folderId").and_then(Value::as_str).map(str::to_owned),
            &mut shown,
        );
    }
    for f in &folders {
        let id = f["id"].as_str().unwrap_or("").to_owned();
        if !holding.contains(&id) {
            up_from(Some(id), &mut shown);
        }
    }
    let folders: Vec<Value> = folders
        .into_iter()
        .filter(|f| f["id"].as_str().is_some_and(|id| shown.contains(id)))
        .collect();
    Ok(json!({ "projects": projects, "folders": folders }))
}

async fn delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = visible_project(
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
            read_project(
                db,
                &place,
                Source::Ids(std::slice::from_ref(&id)),
                &ctx.visibility,
            )
            .await?,
        ));
    }
    let tasks = project_tasks(db, &place, &id, None).await?;
    if tasks.len() > AGENT_PROJECT_LIMIT && ctx.not_by_a_person() && !ctx.approved {
        return Err(NeedsPerson {
            kind: SensitiveKind::BulkDelete,
            message: format!("\"{}\" has {} Tasks, more than {AGENT_PROJECT_LIMIT}, so a person must approve deleting it.", s(&found.row.typed, "name"), tasks.len()),
            count: None,
            cost: None,
            later: false,
        }
        .into());
    }
    agent_delete_limit(
        &ctx,
        "projects.delete",
        &place.account_id,
        "Projects",
        AGENT_DELETE_LIMIT,
    )
    .await?;
    let mut all = vec![id.clone()];
    all.extend(tasks.iter().cloned());
    trash(&ctx, db, &place, &all, Some(iso_ms(ctx.now()))).await?;
    ctx.activity.event(crate::task::project_event(
        "projects.deleted",
        &id,
        json!({ "projectId": id, "tasks": tasks.len() }),
    ));
    read_project(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&id)),
        &ctx.visibility,
    )
    .await
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = visible_project(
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
    let Some(deleted_at) = found.record.deleted_at.clone() else {
        return Err(not_found().into());
    };
    let tasks = project_tasks(db, &place, &id, Some(&deleted_at)).await?;
    let mut all = vec![id.clone()];
    all.extend(tasks.iter().cloned());
    trash(&ctx, db, &place, &all, None).await?;
    ctx.activity.event(crate::task::project_event(
        "projects.restored",
        &id,
        json!({ "projectId": id, "tasks": tasks.len() }),
    ));
    read_project(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&id)),
        &ctx.visibility,
    )
    .await
}

async fn move_project(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let current = visible_project(
        &ctx,
        &place,
        &id,
        VisibleOptions {
            lock: true,
            trash: false,
        },
    )
    .await?;
    let folder_id = str_of(&input, "folderId");
    check_folder(db, &place, folder_id, "folderId").await?;
    let mut next = pick(&PROJECT_SPEC, &current.row.typed);
    next.insert("folderId".into(), json!(folder_id));
    let version = save_record(
        &ctx,
        db,
        &place,
        PROJECT,
        (&current.record, &current.row.typed),
        &next,
        state_of(&current.record.shared()),
    )
    .await?;
    let out = read_project(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&id)),
        &ctx.visibility,
    )
    .await?;
    Ok(if version.is_none() {
        kept(&ctx, out)
    } else {
        out
    })
}

async fn folder_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let parent_id = str_of(&input, "parentId");
    check_folder(db, &place, parent_id, "parentId").await?;
    let id = new_id();
    let state = json_object(
        &json!({ "name": str_of(&input, "name").unwrap_or(""), "parentId": parent_id, "deletedAt": null }),
    );
    let version = insert_object(db, &place, &FOLDER, &id, &state).await?;
    log_object(&ctx, &FOLDER, &id, None, (&state, version));
    Ok(json!({ "id": id, "name": state.get("name"), "parentId": state.get("parentId") }))
}

async fn folder_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let parent = given(&input, "parentId");
    if parent.is_some() {
        rows(
            db,
            "SELECT pg_advisory_xact_lock(hashtextextended('tasks.folders:' || $1, 0))",
            &[text(&place.sub_account_id)],
        )
        .await?;
    }
    let current = live_object(db, &place, &FOLDER, &id, true).await?;
    let mut next = state_of_object(&FOLDER, &current.state);
    if let Some(name) = input.get("name") {
        next.insert("name".into(), name.clone());
    }
    if let Some(parent) = parent {
        if let Some(parent_id) = parent.as_str() {
            let all: Vec<Value> =
                load_objects(db, &place, &FOLDER, "deleted_at IS NULL", Vec::new(), false)
                    .await?
                    .iter()
                    .map(folder_out)
                    .collect();
            if !all.iter().any(|f| f["id"].as_str() == Some(parent_id)) {
                return Err(invalid("parentId", format!("There is no folder {parent_id}.")).into());
            }
            let mut at = Some(parent_id.to_owned());
            let mut depth = 0;
            while let Some(here) = at {
                if depth >= 100 {
                    break;
                }
                if here == id {
                    return Err(invalid(
                        "parentId",
                        "A folder cannot go inside itself or a folder inside it.",
                    )
                    .into());
                }
                at = all
                    .iter()
                    .find(|f| f["id"].as_str() == Some(here.as_str()))
                    .and_then(|f| f.get("parentId").and_then(Value::as_str).map(str::to_owned));
                depth += 1;
            }
        }
        next.insert("parentId".into(), parent);
    }
    let out = json!({ "id": current.id, "name": next.get("name"), "parentId": next.get("parentId").cloned().unwrap_or(Value::Null) });
    if save_object(&ctx, db, &place, &FOLDER, &current, &next)
        .await?
        .is_none()
    {
        return Ok(kept(&ctx, out));
    }
    Ok(out)
}

async fn folder_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let folder = live_object(
        db,
        &place,
        &FOLDER,
        str_of(&input, "id").unwrap_or(""),
        true,
    )
    .await?;
    let up = folder.str("parentId");
    let children = load_objects(
        db,
        &place,
        &FOLDER,
        "parent_id = $3 AND deleted_at IS NULL",
        vec![text(&folder.id)],
        true,
    )
    .await?;
    for child in &children {
        let mut next = state_of_object(&FOLDER, &child.state);
        next.insert("parentId".into(), json!(up));
        save_object(&ctx, db, &place, &FOLDER, child, &next).await?;
    }
    let held: Vec<String> = rows(
        db,
        "SELECT id FROM projects WHERE sub_account_id = $1 AND account_id = $2 AND folder_id = $3 ORDER BY id",
        &[text(&place.sub_account_id), text(&place.account_id), text(&folder.id)],
    )
    .await?
    .iter()
    .map(|r| r.string("id"))
    .collect();
    let records = find_records(db, &place, &held, true).await?;
    let typed = load_typed(db, &place, PROJECT, &held, true).await?;
    for id in &held {
        if let (Some(record), Some(row)) = (records.get(id), typed.get(id)) {
            let mut next = pick(&PROJECT_SPEC, &row.typed);
            next.insert("folderId".into(), json!(up));
            save_record(
                &ctx,
                db,
                &place,
                PROJECT,
                (record, &row.typed),
                &next,
                state_of(&record.shared()),
            )
            .await?;
        }
    }
    let mut next = state_of_object(&FOLDER, &folder.state);
    next.insert("deletedAt".into(), json!(iso_ms(database_now(db).await?)));
    save_object(&ctx, db, &place, &FOLDER, &folder, &next).await?;
    Ok(
        json!({ "id": folder.id, "movedProjectIds": held, "movedFolderIds": children.iter().map(|c| c.id.clone()).collect::<Vec<_>>() }),
    )
}

fn day_ms(date: &str) -> Option<i64> {
    date_parse(&format!("{date}T00:00:00.000Z"))
}

async fn template_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if input.get("projectId").is_none() == input.get("definition").is_none() {
        return Err(invalid("projectId", "Give the Project to save as a template, or a definition of its roles and Tasks, not both.").into());
    }
    let name = str_of(&input, "name").unwrap_or("").to_owned();
    if let Some(definition) = input.get("definition") {
        let (roles, tasks) = checked_template(definition)?;
        let id = new_id();
        let state = json_object(
            &json!({ "name": name, "roles": roles, "tasks": tasks, "deletedAt": null }),
        );
        let version = insert_object(db, &place, &TEMPLATE, &id, &state).await?;
        log_object(&ctx, &TEMPLATE, &id, None, (&state, version));
        return Ok(json!({ "id": id, "name": name, "roles": roles, "tasks": tasks }));
    }
    let found = visible_project(
        &ctx,
        &place,
        str_of(&input, "projectId").unwrap_or(""),
        VisibleOptions::default(),
    )
    .await?;
    let ids = project_tasks(db, &place, &found.row.id, None).await?;
    let typed = load_typed(db, &place, TASK, &ids, false).await?;
    let status_ids: Vec<String> = typed
        .values()
        .filter_map(|t| opt(&t.typed, "statusId"))
        .collect();
    let statuses = statuses_by_id(db, &place, &status_ids).await?;
    let zone = place_zone(db, &place).await?;
    let day = |at: i64| date_of(at, &zone).into_string();
    let start = opt(&found.row.typed, "startOn")
        .or_else(|| date_parse(&found.record.created_at).map(day))
        .unwrap_or_default();
    let ordered: Vec<(String, JsonObject)> = ids
        .iter()
        .filter_map(|id| typed.get(id).map(|t| (id.clone(), t.typed.clone())))
        .collect();
    let roles_in: Map<String, Value> = input.get("roles").map(json_object).unwrap_or_default();
    let days = |due_at: Option<String>| -> Value {
        let due = due_at.as_deref().and_then(date_parse).map(day);
        match (due.as_deref().and_then(day_ms), day_ms(&start)) {
            (Some(a), Some(b)) => json!(((a - b) as f64 / 86_400_000.0).round() as i64),
            _ => Value::Null,
        }
    };
    let index_of = |id: &str| -> i64 {
        ordered
            .iter()
            .position(|(o, _)| o == id)
            .map_or(-1, |i| i as i64)
    };
    let tasks: Vec<Value> = ordered
        .iter()
        .map(|(_, t)| {
            let role = strs(t, "assigneeIds").iter().find_map(|a| roles_in.get(a).cloned()).unwrap_or(Value::Null);
            json!({
                "title": t.get("title"),
                "dueAfterDays": days(opt(t, "dueAt")),
                "role": role,
                "parent": opt(t, "parentId").map(|p| index_of(&p)),
                "waitsOn": strs(t, "waitsOn").iter().map(|w| index_of(w)).filter(|i| *i >= 0).collect::<Vec<_>>(),
                "status": opt(t, "statusId").and_then(|id| statuses.get(&id).map(|s| s.name.clone())).unwrap_or_else(|| "To do".to_owned()),
            })
        })
        .collect();
    check_template_links(&tasks, "projectId")?;
    let roles: IndexSet<_> = roles_in.values().collect();
    let id = new_id();
    let state =
        json_object(&json!({ "name": name, "roles": roles, "tasks": tasks, "deletedAt": null }));
    let version = insert_object(db, &place, &TEMPLATE, &id, &state).await?;
    log_object(&ctx, &TEMPLATE, &id, None, (&state, version));
    Ok(json!({ "id": id, "name": name, "roles": roles, "tasks": tasks }))
}

fn start_of(input: &Value, zone: &str, ctx: &Ctx) -> String {
    str_of(input, "startOn")
        .map(str::to_owned)
        .unwrap_or_else(|| date_of(ctx.now(), zone).into_string())
}

async fn from_template_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let template = live_object(
        db,
        &place,
        &TEMPLATE,
        str_of(&input, "templateId").unwrap_or(""),
        false,
    )
    .await?;
    let start_on = start_of(&input, &place_zone(db, &place).await?, &ctx);
    let specs: Vec<Value> = template
        .get("tasks")
        .as_array()
        .cloned()
        .unwrap_or_default();
    check_template_links(&specs, "templateId")?;
    let dates = template_dates(&start_on, &specs)?;
    let assignees = input.get("assignees").and_then(Value::as_object);
    let tasks: Vec<Value> = specs
        .iter()
        .enumerate()
        .map(|(i, spec)| {
            let assignee = match spec.get("role").and_then(Value::as_str) {
                None => Value::Null,
                Some(role) => own(assignees, role).cloned().unwrap_or(Value::Null),
            };
            json!({ "title": spec.get("title"), "dueOn": dates.tasks.get(i).cloned().flatten(), "assigneeId": assignee, "status": spec.get("status") })
        })
        .collect();
    let name = input
        .get("name")
        .cloned()
        .unwrap_or_else(|| template.get("name").clone());
    Ok(json!({ "name": name, "startOn": start_on, "dueOn": dates.due_on, "tasks": tasks }))
}

async fn from_template(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let template = live_object(
        db,
        &place,
        &TEMPLATE,
        str_of(&input, "templateId").unwrap_or(""),
        false,
    )
    .await?;
    let zone = place_zone(db, &place).await?;
    let start_on = start_of(&input, &zone, &ctx);
    let roles: Vec<String> = template
        .get("roles")
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let assignees = input.get("assignees").and_then(Value::as_object);
    let mut people = IndexMap::new();
    for role in &roles {
        let Some(user_id) = own(assignees, role).and_then(Value::as_str) else {
            continue;
        };
        require_staff(db, &place, user_id, &format!("assignees.{role}")).await?;
        people.insert(role.clone(), user_id.to_owned());
    }
    if let Some(record_id) = owned(&input, "recordId") {
        check_records(&ctx, &place, &[record_id], &[]).await?;
    }
    let specs: Vec<Value> = template
        .get("tasks")
        .as_array()
        .cloned()
        .unwrap_or_default();
    check_template_links(&specs, "templateId")?;
    let dates = template_dates(&start_on, &specs)?;
    let typed = json_object(&json!({
        "name": input.get("name").cloned().unwrap_or_else(|| template.get("name").clone()),
        "description": "",
        "memberIds": people.values().collect::<IndexSet<_>>(),
        "startOn": start_on,
        "dueOn": dates.due_on,
        "recordId": str_of(&input, "recordId"),
        "private": false,
        "folderId": null,
    }));
    let project_id = add_project(
        &ctx,
        db,
        &place,
        &typed,
        NewRecordExtras {
            owner_id: acting_user(&ctx.tenant),
            ..NewRecordExtras::default()
        },
    )
    .await?;
    copy_defaults(db, &place, &project_id, new_id).await?;
    let list = status_list(db, &place, Some(&project_id), false).await?;
    let made: Vec<String> = specs.iter().map(|_| new_id()).collect();
    let user = acting_user(&ctx.tenant);
    for (index, spec) in specs.iter().enumerate() {
        let wanted = to_lower(spec.get("status").and_then(Value::as_str).unwrap_or(""));
        let Some(status) = list
            .iter()
            .find(|s| to_lower(&s.name) == wanted)
            .or_else(|| list.iter().find(|s| !s.done))
            .or_else(|| list.first())
        else {
            return Err(Error::other("a new Project has no statuses"));
        };
        let assignee = spec.get("role").and_then(Value::as_str).and_then(|r| people.get(r).cloned());
        let due = dates.tasks.get(index).cloned().flatten();
        let parent = spec
            .get("parent")
            .and_then(Value::as_i64)
            .and_then(|p| usize::try_from(p).ok())
            .and_then(|p| made.get(p).cloned());
        let waits: Vec<String> = spec
            .get("waitsOn")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_i64)
                    .filter_map(|i| usize::try_from(i).ok())
                    .filter_map(|i| made.get(i).cloned())
                    .collect()
            })
            .unwrap_or_default();
        let task_typed = json_object(&json!({
            "title": spec.get("title"),
            "description": "",
            "assigneeIds": assignee.into_iter().collect::<Vec<_>>(),
            "dueAt": due.map(|d| iso_ms(instant_at(&d, "09:00", &zone))),
            "priority": "normal",
            "statusId": status.id,
            "done": status.done,
            "completedAt": if status.done { Some(iso_ms(ctx.now())) } else { None },
            "completedBy": if status.done { user.clone() } else { None },
            "projectId": project_id,
            "parentId": parent,
            "recordIds": [],
            "reminders": [],
            "seriesId": null,
            "waitsOn": waits,
        }));
        add_task(
            &ctx,
            db,
            &place,
            &task_typed,
            NewRecordExtras {
                id: Some(made[index].clone()),
                ..NewRecordExtras::default()
            },
            "",
        )
        .await?;
    }
    let project = read_project(
        db,
        &place,
        Source::Ids(std::slice::from_ref(&project_id)),
        &ctx.visibility,
    )
    .await?;
    let tasks = read_tasks(
        db,
        &place,
        Source::Ids(&made),
        &ctx.visibility,
        ctx.now(),
        None,
    )
    .await?;
    Ok(json!({ "project": project, "tasks": tasks }))
}

fn template_out(id: &str, state: &JsonObject) -> Value {
    let or_empty = |k: &str| match state.get(k) {
        None | Some(Value::Null) => json!([]),
        Some(v) => v.clone(),
    };
    json!({ "id": id, "name": state.get("name").cloned().unwrap_or(Value::Null), "roles": or_empty("roles"), "tasks": or_empty("tasks") })
}

fn template_card(t: &Value, linked: &BTreeSet<String>) -> TemplateCard {
    let id = t["id"].as_str().unwrap_or("").to_owned();
    let roles: Vec<&str> = t["roles"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let titles: Vec<String> = t["tasks"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|task| z::value_string(task.get("title").unwrap_or(&Value::Null)))
                .collect()
        })
        .unwrap_or_default();
    TemplateCard {
        kind: "project".to_owned(),
        name: t["name"].as_str().unwrap_or("").to_owned(),
        description: if roles.is_empty() {
            None
        } else {
            Some(format!("Roles: {}.", roles.join(", ")))
        },
        category: None,
        tags: Vec::new(),
        source: if linked.contains(&id) {
            "shared-item"
        } else {
            "saved"
        }
        .to_owned(),
        updated_at: None,
        preview: text_preview(Some(&titles.join(", "))),
        saved: None,
        id,
    }
}

async fn template_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = load_objects(
        db_of(&ctx)?,
        &place_of(&ctx.tenant)?,
        &TEMPLATE,
        "deleted_at IS NULL",
        Vec::new(),
        false,
    )
    .await?;
    let linked = linked_objects(
        &ctx,
        &found.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
    )
    .await?;
    let mut templates: Vec<Value> = found
        .iter()
        .map(|r| template_out(&r.id, &r.state))
        .collect();
    templates.sort_by(|a, b| {
        locale_compare(
            a["name"].as_str().unwrap_or(""),
            b["name"].as_str().unwrap_or(""),
        )
        .then_with(|| {
            locale_compare(
                a["id"].as_str().unwrap_or(""),
                b["id"].as_str().unwrap_or(""),
            )
        })
    });
    let (query, category, source) = (
        str_of(&input, "query"),
        str_of(&input, "category"),
        str_of(&input, "source"),
    );
    let templates: Vec<Value> = templates
        .into_iter()
        .filter(|t| card_matches(&template_card(t, &linked), query, category, source))
        .collect();
    let cards: Vec<TemplateCard> = templates
        .iter()
        .map(|t| template_card(t, &linked))
        .collect();
    Ok(json!({ "templates": templates, "cards": cards, "nextCursor": null }))
}

async fn template_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = live_object(
        db_of(&ctx)?,
        &place_of(&ctx.tenant)?,
        &TEMPLATE,
        str_of(&input, "id").unwrap_or(""),
        false,
    )
    .await?;
    Ok(template_out(&row.id, &row.state))
}

async fn template_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = live_object(
        db,
        &place,
        &TEMPLATE,
        str_of(&input, "id").unwrap_or(""),
        true,
    )
    .await?;
    let mut next = state_of_object(&TEMPLATE, &current.state);
    if let Some(name) = input.get("name") {
        next.insert("name".into(), name.clone());
    }
    if let Some(definition) = input.get("definition") {
        let (roles, tasks) = checked_template(definition)?;
        next.insert("roles".into(), json!(roles));
        next.insert("tasks".into(), json!(tasks));
    }
    let version = save_object(&ctx, db, &place, &TEMPLATE, &current, &next).await?;
    let out = template_out(&current.id, &next);
    Ok(if version.is_none() {
        kept(&ctx, out)
    } else {
        out
    })
}

fn check_template_links(tasks: &[Value], source: &str) -> Result<(), Error> {
    let path = |i: usize, field: &str| match source {
        "definition" => format!("definition.tasks.{i}.{field}"),
        _ => source.to_owned(),
    };
    for (i, task) in tasks.iter().enumerate() {
        if let Some(parent) = task["parent"].as_u64().map(|p| p as usize)
            && tasks.get(parent).is_some_and(|t| !t["parent"].is_null())
        {
            return Err(invalid(
                path(i, "parent"),
                format!(
                    "Task {} is itself a subtask. Subtasks go one level deep.",
                    parent + 1
                ),
            )
            .into());
        }
    }

    #[derive(Clone, Copy)]
    enum Visit {
        Unseen,
        Active,
        Done,
    }
    let mut state = vec![Visit::Unseen; tasks.len()];
    let mut stack = Vec::new();
    for root in 0..tasks.len() {
        if matches!(state[root], Visit::Done) {
            continue;
        }
        state[root] = Visit::Active;
        stack.push((root, 0usize));
        while let Some((i, next)) = stack.last_mut() {
            let Some(wait) = tasks[*i]["waitsOn"].get(*next).and_then(Value::as_u64) else {
                state[*i] = Visit::Done;
                stack.pop();
                continue;
            };
            *next += 1;
            let wait = wait as usize;
            match state.get(wait) {
                Some(Visit::Active) => {
                    return Err(invalid(
                        path(*i, "waitsOn"),
                        format!(
                            "Task {} already waits on Task {}, so this wait would be circular.",
                            wait + 1,
                            *i + 1
                        ),
                    )
                    .into());
                }
                Some(Visit::Unseen) => {
                    state[wait] = Visit::Active;
                    stack.push((wait, 0));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn checked_template(definition: &Value) -> Result<(Vec<String>, Vec<Value>), Error> {
    let roles: Vec<String> = definition
        .get("roles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(trim)
        .filter(|r| !r.is_empty())
        .collect::<IndexSet<_>>()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let tasks: Vec<Value> = definition
        .get("tasks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let n = tasks.len() as i64;
    for (i, task) in tasks.iter().enumerate() {
        let at = format!("definition.tasks.{i}");
        let i64i = i as i64;
        if trim(task.get("title").and_then(Value::as_str).unwrap_or("")).is_empty() {
            return Err(invalid(format!("{at}.title"), "A Task needs a title.").into());
        }
        if let Some(days) = task.get("dueAfterDays").and_then(Value::as_i64)
            && days.abs() > MOST_DAYS
        {
            return Err(invalid(format!("{at}.dueAfterDays"), format!("Task {} falls due at most {MOST_DAYS} days (100 years) before or after the start.", i + 1)).into());
        }
        if let Some(parent) = task.get("parent").and_then(Value::as_i64)
            && (parent < 0 || parent >= n || parent == i64i)
        {
            return Err(invalid(
                format!("{at}.parent"),
                format!(
                    "Task {} names a parent that is not another Task of the template.",
                    i + 1
                ),
            )
            .into());
        }
        let waits: Vec<i64> = task
            .get("waitsOn")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        if waits.iter().any(|w| *w < 0 || *w >= n || *w == i64i) {
            return Err(invalid(
                format!("{at}.waitsOn"),
                format!("Task {} waits on a Task the template does not have.", i + 1),
            )
            .into());
        }
        if let Some(role) = task.get("role").and_then(Value::as_str)
            && !roles.iter().any(|r| r == trim(role))
        {
            let listed = if roles.is_empty() {
                "none".to_owned()
            } else {
                roles.join(", ")
            };
            return Err(invalid(
                format!("{at}.role"),
                format!(
                    "Task {} is the {role}'s, a role the template does not list ({listed}).",
                    i + 1
                ),
            )
            .into());
        }
    }
    check_template_links(&tasks, "definition")?;
    let tasks = tasks
        .into_iter()
        .map(|mut t| {
            let title = trim(t.get("title").and_then(Value::as_str).unwrap_or("")).to_owned();
            t["title"] = json!(title);
            let role = t
                .get("role")
                .and_then(Value::as_str)
                .map(|r| trim(r).to_owned());
            t["role"] = json!(role);
            t
        })
        .collect();
    Ok((roles, tasks))
}

fn permission(action: RoleAction) -> Permission {
    Permission {
        module: MODULE,
        action,
    }
}

fn template_input() -> z::Schema {
    z::object([
        ("templateId", ID.clone()),
        ("name", z::string().trim().min(1).max(300).optional()),
        ("startOn", local_date().optional()),
        (
            "assignees",
            z::record(z::string(), ID.clone()).default(json!({})),
        ),
        ("recordId", ID.clone().optional()),
    ])
}

pub fn tools() -> Vec<Tool> {
    let create_tool = record_tool(Tool {
        name: "projects.create",
        title: "Add a Project",
        description: "Adds a Project with a name, description, owner, members, start and due dates, optionally for a Contact, Company or Opportunity, in a folder, and private (only its owner, members and Admins see it and its Tasks). It gets its own copy of the default Task statuses.",
        input: z::object([
            ("name", z::string().trim().min(1).max(300)),
            ("description", z::string().max(100_000).optional()),
            ("ownerId", ID.clone().optional()),
            (
                "memberIds",
                z::array(ID.clone()).max(200).default(json!([])),
            ),
            ("startOn", local_date().optional()),
            ("dueOn", local_date().optional()),
            ("recordId", ID.clone().optional()),
            ("folderId", ID.clone().optional()),
            ("private", z::boolean().default(false)),
        ]),
        output: project(),
        tables: vec!["records", "projects", "record_state", "task_statuses"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        examples: vec![
            json!({ "name": "Website rebuild", "startOn": "2027-01-04", "dueOn": "2027-02-26" }),
        ],
        handler: handler(create),
        ..Tool::default()
    });
    let update_tool = record_tool(Tool {
        name: "projects.update",
        title: "Edit a Project",
        description: "Changes a Project's name, description, owner, members, dates, the Record it is for, or makes it private or public again (only its owner or an Admin may). Give the version you saw to refuse the save when someone saved a newer one.",
        input: z::object([
            ("id", ID.clone()),
            ("version", z::number().int().optional()),
            ("name", z::string().trim().min(1).max(300).optional()),
            ("description", z::string().max(100_000).optional()),
            ("ownerId", ID.clone().nullable().optional()),
            ("memberIds", z::array(ID.clone()).max(200).optional()),
            ("startOn", local_date().nullable().optional()),
            ("dueOn", local_date().nullable().optional()),
            ("recordId", ID.clone().nullable().optional()),
            ("private", z::boolean().optional()),
        ]),
        output: project(),
        tables: vec!["records", "projects", "record_state"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        examples: vec![
            json!({ "id": EXAMPLE_ID, "name": "Website rebuild 2027" }),
            json!({ "id": EXAMPLE_ID, "private": true }),
        ],
        handler: handler(update),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "projects.get",
        title: "Read a Project",
        description: "A Project with its owner, members, dates, folder and progress (its live Tasks and how many are done). A private Project the caller is not in is not found.",
        input: z::object([("id", ID.clone())]),
        output: project(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get_project),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "projects.list",
        title: "List Projects",
        description: "The Projects the caller may see, and the folders holding something they can see (an empty folder included); with trash, the Projects in the trash. filter and sort take the fields every Record list takes (tags, owner, custom fields) and the Project's own.",
        input: z::object([
            ("trash", z::query_boolean().optional()),
            ("filter", json_param(FILTER.clone()).optional()),
            ("sort", list_param(json_param(SORT.clone())).optional()),
        ]),
        output: z::object([
            ("projects", z::array(project())),
            ("folders", z::array(project_folder())),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![
            json!({}),
            json!({ "trash": true }),
            json!({ "filter": { "field": "tags", "op": "is", "value": "retainer" } }),
        ],
        handler: handler(list),
        ..Tool::default()
    });
    let remove_tool = record_tool(Tool {
        name: "projects.delete",
        title: "Delete a Project",
        description: "Moves a Project and all its Tasks to the trash, where they can be restored together for 90 days. For an agent, a Project with more than 20 Tasks needs a person's approval.",
        input: z::object([("id", ID.clone())]),
        output: project(),
        tables: vec!["records"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Delete),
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
    let restore_tool = record_tool(Tool {
        name: "projects.restore",
        title: "Restore a Project",
        description: "Brings a Project back from the trash with the Tasks that went there with it, in their statuses.",
        input: z::object([("id", ID.clone())]),
        output: project(),
        tables: vec!["records"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Delete),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(restore),
        ..Tool::default()
    });
    let move_tool = record_tool(Tool {
        name: "projects.move",
        title: "Move a Project to a folder",
        description: "Moves a Project, with its Tasks, into a folder, or out of every folder with null.",
        input: z::object([("id", ID.clone()), ("folderId", ID.clone().nullable())]),
        output: project(),
        tables: vec!["records", "projects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "id": EXAMPLE_ID, "folderId": null })],
        handler: handler(move_project),
        ..Tool::default()
    });
    let folder_create_tool = record_tool(Tool {
        name: "projects.folders.create",
        title: "Add a Project folder",
        description: "Adds a folder for Projects, at the top or inside another folder.",
        input: z::object([
            ("name", z::string().trim().min(1).max(200)),
            ("parentId", ID.clone().optional()),
        ]),
        output: project_folder(),
        tables: vec!["project_folders"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "name": "Clients" })],
        handler: handler(folder_create),
        ..Tool::default()
    });
    let folder_update_tool = record_tool(Tool {
        name: "projects.folders.update",
        title: "Rename or move a Project folder",
        description: "Renames a folder, or moves it inside another folder (or to the top with null). A folder cannot go inside itself.",
        input: z::object([
            ("id", ID.clone()),
            ("name", z::string().trim().min(1).max(200).optional()),
            ("parentId", ID.clone().nullable().optional()),
        ]),
        output: project_folder(),
        tables: vec!["project_folders"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Retainers" })],
        handler: handler(folder_update),
        ..Tool::default()
    });
    let folder_delete_tool = record_tool(Tool {
        name: "projects.folders.delete",
        title: "Delete a Project folder",
        description: "Deletes a folder. The Projects and folders it held move up one level; no Project is deleted.",
        input: z::object([("id", ID.clone())]),
        output: z::object([
            ("id", ID.clone()),
            ("movedProjectIds", z::array(ID.clone())),
            ("movedFolderIds", z::array(ID.clone())),
        ]),
        tables: vec!["project_folders", "projects", "records"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(folder_delete),
        ..Tool::default()
    });
    let template_create_tool = record_tool(Tool {
        name: "projects.templates.create",
        title: "Save a Project as a template",
        description: "Saves a Project as a template: its Tasks and subtasks, their waits, statuses and due dates as days after the Project's start, and the role each assignee stands for (roles maps a User id to a role). Tasks of an assignee given no role keep no assignee. Or, with definition instead of projectId, makes a template of those roles and Tasks as written (a Shared item's copy).",
        input: z::object([
            ("projectId", ID.clone().optional()),
            ("definition", template_definition().optional()),
            ("name", z::string().trim().min(1).max(300)),
            (
                "roles",
                z::record(z::string(), z::string()).default(json!({})),
            ),
        ]),
        output: project_template(),
        tables: vec!["project_templates"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        examples: vec![
            json!({ "name": "Client onboarding", "definition": { "roles": ["account manager"], "tasks": [{ "title": "Kick-off call", "dueAfterDays": 1, "role": "account manager", "parent": null, "waitsOn": [], "status": "To do" }] } }),
            json!({ "projectId": EXAMPLE_ID, "name": "Client onboarding" }),
        ],
        handler: handler(template_create),
        ..Tool::default()
    });
    let template_list_tool = record_tool(Tool {
        name: "projects.templates.list",
        title: "List Project templates",
        description: "The Sub-account's Project templates, by name, with their roles and Tasks, also as template cards (cards: source shared-item for one linked from the Account's Shared items).",
        input: template_list_input(),
        output: {
            let page = template_cards_page();
            let shape: Vec<(String, z::Schema)> = page
                .shape()
                .map(<[(String, z::Schema)]>::to_vec)
                .unwrap_or_default();
            z::object([("templates", z::array(project_template()))])
                .extend(shape.iter().map(|(k, s)| (k.as_str(), s.clone())))
        },
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        includes: vec![COPIES_LIST],
        examples: vec![json!({})],
        handler: handler(template_list),
        ..Tool::default()
    });
    let template_get_tool = record_tool(Tool {
        name: "projects.templates.get",
        title: "Read a Project template",
        description: "A Project template: its name, roles and Tasks with their due dates as days after the start.",
        input: z::object([("id", ID.clone())]),
        output: project_template(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(template_get),
        ..Tool::default()
    });
    let template_update_tool = record_tool(Tool {
        name: "projects.templates.update",
        title: "Change a Project template",
        description: "Renames a Project template or replaces its roles and Tasks. Projects already made from it never change.",
        input: z::object([
            ("id", ID.clone()),
            ("name", z::string().trim().min(1).max(300).optional()),
            ("definition", template_definition().optional()),
        ]),
        output: project_template(),
        tables: vec!["project_templates"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: CopyRule {
            snapshots: "not-applicable",
            shared_items: "link",
            reason: Some("A Shared item links Project templates; Snapshots do not carry them."),
        },
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Client onboarding" })],
        handler: handler(template_update),
        ..Tool::default()
    });
    let from_template_tool = record_tool(Tool {
        name: "projects.create-from-template",
        title: "Create a Project from a template",
        description: "Creates a Project from a template, starting on startOn (today when left out), with an assignee for each role of the template (a role given none leaves its Tasks unassigned), and every Task with real due dates. The Project and its Tasks are one Activity log entry, undone in one step.",
        input: template_input(),
        output: z::object([("project", project()), ("tasks", z::array(task()))]),
        tables: vec![
            "records",
            "projects",
            "tasks",
            "record_state",
            "task_statuses",
        ],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        examples: vec![json!({ "templateId": EXAMPLE_ID, "startOn": "2027-01-04" })],
        handler: handler(from_template),
        ..Tool::default()
    });
    let preview_tool = record_tool(Tool {
        name: "projects.create-from-template.preview",
        title: "Preview a Project from a template",
        description: "Shows what projects.create-from-template would make with the same input, changing nothing: the Project's name and dates, and each Task with its due date and assignee.",
        input: template_input(),
        output: z::object([
            ("name", z::string()),
            ("startOn", local_date()),
            ("dueOn", local_date().nullable()),
            (
                "tasks",
                z::array(z::object([
                    ("title", z::string()),
                    ("dueOn", local_date().nullable()),
                    ("assigneeId", ID.clone().nullable()),
                    ("status", z::string()),
                ])),
            ),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "templateId": EXAMPLE_ID, "startOn": "2027-01-04" })],
        handler: handler(from_template_preview),
        ..Tool::default()
    });
    vec![
        create_tool,
        update_tool,
        get_tool,
        list_tool,
        remove_tool,
        restore_tool,
        move_tool,
        folder_create_tool,
        folder_update_tool,
        folder_delete_tool,
        template_create_tool,
        template_list_tool,
        template_get_tool,
        template_update_tool,
        from_template_tool,
        preview_tool,
    ]
}
