// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms, same_value};
use madops_base::record::{
    BulkApplied, BulkOutcome, KindBulk, Place, bump_versions, db_of, find_records, invalid,
    state_of,
};
use madops_base::z;
use serde_json::{Value, json};

use crate::due::keep_reminders;
use crate::schemas::{PRIORITIES, instant, priority};
use crate::store::{
    TASK, TASK_SPEC, load_typed, opt, pick, project_access, s, snapshot_of, strs, write_typed_row,
};
use crate::task::{assigned_event, check_users, task_event};

fn outcome(outcome: &str, reason: Option<&str>) -> BulkOutcome {
    BulkOutcome {
        outcome: outcome.to_owned(),
        reason: reason.map(str::to_owned),
    }
}

fn with_field(row: &JsonObject, field: &str, value: &Value) -> Result<JsonObject, Error> {
    let mut next = pick(&TASK_SPEC, row);
    if field == "dueAt" {
        let due = instant().nullable().parse(value).map_err(|_| invalid("action.value", "Give the due date and time as an ISO 8601 instant in UTC between the years 1900 and 2999, such as 2027-01-15T10:00:00Z, or null to clear it."))?;
        match due.as_str() {
            None => {
                next.insert("dueAt".into(), Value::Null);
                next.insert("reminders".into(), json!([]));
            }
            Some(text) => {
                next.insert("dueAt".into(), json!(date_parse(text).map(iso_ms)));
            }
        }
    } else if field == "assigneeIds" {
        next.insert("assigneeIds".into(), json!(assignees_of(value)?));
    } else {
        let p = priority().parse(value).map_err(|_| {
            invalid(
                "action.value",
                format!("Give one of the priorities: {}.", PRIORITIES.join(", ")),
            )
        })?;
        next.insert("priority".into(), p);
    }
    Ok(next)
}

fn assignees_of(value: &Value) -> Result<Vec<String>, Error> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let ids = z::array(z::uuid()).max(50).parse(value).map_err(|_| {
        invalid(
            "action.value",
            "Give the ids of up to 50 Users to assign, or null for nobody.",
        )
    })?;
    Ok(serde_json::from_value(ids)?)
}

async fn check(ctx: Ctx, place: Place, field: String, value: Value) -> Result<(), Error> {
    if field == "assigneeIds" {
        check_users(db_of(&ctx)?, &place, &assignees_of(&value)?, "action.value").await?;
    }
    if field == "dueAt" && z::bounding_dates(|| instant().nullable().parse(&value)).is_err() {
        return Err(invalid(
            "action.value",
            "Give the due date and time as an ISO 8601 instant in UTC between the years 1900 and 2999, such as 2027-01-15T10:00:00Z, or null to clear it.",
        )
        .into());
    }
    if field == "priority" && priority().parse(&value).is_err() {
        return Err(invalid(
            "action.value",
            format!("Give one of the priorities: {}.", PRIORITIES.join(", ")),
        )
        .into());
    }
    Ok(())
}

async fn apply(
    db: Db,
    place: Place,
    ids: Vec<String>,
    field: String,
    value: Value,
    now: i64,
) -> Result<BulkApplied, Error> {
    let (db, place) = (&db, &place);
    let mut applied = BulkApplied::default();
    let records = find_records(db, place, &ids, true).await?;
    let typed = load_typed(db, place, TASK, &ids, true).await?;
    let given = if field == "assigneeIds" {
        check_users(db, place, &assignees_of(&value)?, "action.value").await?
    } else {
        Vec::new()
    };
    let project_ids: Vec<String> = typed
        .values()
        .filter_map(|row| opt(&row.typed, "projectId"))
        .collect();
    let projects = if given.is_empty() {
        Default::default()
    } else {
        project_access(db, place, &project_ids).await?
    };
    let mut changes: Vec<(String, JsonObject, JsonObject)> = Vec::new();
    for id in &ids {
        let (Some(record), Some(row)) = (records.get(id).filter(|r| r.kind == TASK), typed.get(id))
        else {
            applied
                .outcomes
                .insert(id.clone(), outcome("failed", Some("The Task is gone.")));
            continue;
        };
        if record.deleted_at.is_some() {
            applied.outcomes.insert(
                id.clone(),
                outcome("skipped", Some("The Task is in the trash.")),
            );
            continue;
        }
        let before = pick(&TASK_SPEC, &row.typed);
        let after = with_field(&row.typed, &field, &value)?;
        if same_value(
            &Value::Object(before.clone()),
            &Value::Object(after.clone()),
        ) {
            applied
                .outcomes
                .insert(id.clone(), outcome("skipped", Some("Nothing to change.")));
            continue;
        }
        let closed = opt(&row.typed, "projectId")
            .and_then(|p| projects.get(&p))
            .is_some_and(|p| {
                p.private
                    && given
                        .iter()
                        .any(|u| p.owner_id.as_ref() != Some(u) && !p.member_ids.contains(u))
            });
        if closed {
            applied.outcomes.insert(
                id.clone(),
                outcome(
                    "skipped",
                    Some("The Task is in a private Project that not all of them are in."),
                ),
            );
            continue;
        }
        changes.push((id.clone(), before, after));
    }
    let change_ids: Vec<String> = changes.iter().map(|(id, _, _)| id.clone()).collect();
    let versions = bump_versions(db, place, &change_ids).await?;
    for (id, before, after) in &changes {
        let Some(record) = records.get(id) else {
            continue;
        };
        write_typed_row(db, place, TASK, id, after).await?;
        let shared = state_of(&record.shared());
        applied.lines.push(ChangeLine::new(
            TASK,
            id,
            Some(snapshot_of(TASK, before, &shared)),
            Some(snapshot_of(TASK, after, &shared)),
            Some(record.version),
            versions.get(id).copied().unwrap_or(record.version + 1),
        ));
        applied.outcomes.insert(id.clone(), outcome("done", None));
        applied
            .events
            .push(task_event("tasks.updated", id, json!({ "taskId": id })));
        let old = strs(before, "assigneeIds");
        let added: Vec<String> = given.iter().filter(|u| !old.contains(u)).cloned().collect();
        if !added.is_empty() {
            applied
                .events
                .push(assigned_event(id, &added, &s(after, "title")));
        }
    }
    if field == "dueAt" {
        keep_reminders(db, place, &change_ids, now).await?;
    }
    Ok(applied)
}

pub fn task_bulk() -> KindBulk {
    KindBulk {
        fields: vec![
            "dueAt".to_owned(),
            "priority".to_owned(),
            "assigneeIds".to_owned(),
        ],
        check: Arc::new(|ctx, place, field, value| Box::pin(check(ctx, place, field, value))),
        apply: Arc::new(|db, place, ids, field, value, now| {
            Box::pin(apply(db, place, ids, field, value, now))
        }),
    }
}
