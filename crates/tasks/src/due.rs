// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms, same_value};
use madops_base::record::{Place, json_object, rows, text};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, cancel_events, schedule_event};
use madops_base::shared::{RecurrenceBeside, RecurrenceStart, next_recurrence, parse_recurrence};
use serde_json::{Value, json};

pub const REMINDER_TOOL: &str = "tasks.reminders.fire";
pub const SERIES_TOOL: &str = "tasks.recurrences.fire";
pub const REMINDER_EVENT: &str = "tasks.reminder-due";
pub const OCCURRENCE_EVENT: &str = "tasks.occurrence-due";

const MINUTE: i64 = 60_000;

fn reminder_key(task_id: &str, minutes_before: Option<i64>) -> String {
    format!(
        "task-reminder:{task_id}:{}",
        minutes_before.map_or_else(|| "%".to_owned(), |m| m.to_string())
    )
}

fn series_key(series_id: &str) -> String {
    format!("task-series:{series_id}")
}

pub fn reminder_timing_changed(before: Option<&Value>, after: Option<&Value>) -> bool {
    let (Some(before), Some(after)) = (
        before.filter(|v| !v.is_null()),
        after.filter(|v| !v.is_null()),
    ) else {
        return true;
    };
    let get = |v: &Value, k: &str| v.get(k).cloned();
    get(before, "dueAt") != get(after, "dueAt")
        || get(before, "done") != get(after, "done")
        || get(before, "deletedAt") != get(after, "deletedAt")
        || !same_value(
            before.get("reminders").unwrap_or(&Value::Null),
            after.get("reminders").unwrap_or(&Value::Null),
        )
}

pub fn reminder_at(due_at: &str, minutes_before: i64) -> i64 {
    date_parse(due_at)
        .unwrap_or(0)
        .saturating_sub(minutes_before.saturating_mul(MINUTE))
}

pub async fn keep_reminders(db: &Db, place: &Place, ids: &[String], now: i64) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut unique: Vec<String> = Vec::new();
    for id in ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    let found = rows(
        db,
        "SELECT t.id, t.due_at, t.done, t.reminders, r.deleted_at FROM tasks t
       JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
      WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = ANY ($3::uuid[])",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&unique)],
    )
    .await?;
    for t in &found {
        let id = t.string("id");
        cancel_events(db, &reminder_key(&id, None)).await?;
        let due_at = t.str("due_at");
        if t.bool("done") == Some(true) || t.str("deleted_at").is_some() {
            continue;
        }
        let Some(due_at) = due_at else { continue };
        let reminders = t.value("reminders");
        for r in reminders.as_array().map(Vec::as_slice).unwrap_or_default() {
            let minutes = r.get("minutesBefore").and_then(Value::as_i64).unwrap_or(0);
            let when = reminder_at(&due_at, minutes);
            if when <= now {
                continue;
            }
            schedule_event(
                db,
                &ScheduledEventInput {
                    record_kind: Some("task".into()),
                    record_id: Some(id.clone()),
                    data: Some(json_object(
                        &json!({ "taskId": id, "dueAt": due_at, "minutesBefore": minutes }),
                    )),
                    now: Some(now),
                    tool: Some(REMINDER_TOOL.into()),
                    ..ScheduledEventInput::new(
                        reminder_key(&id, Some(minutes)),
                        REMINDER_EVENT,
                        EventAt::Ms(when),
                    )
                },
            )
            .await?;
        }
    }
    Ok(())
}

pub fn rule_parses(rule: &Value) -> bool {
    parse_recurrence(
        rule.get("rule").and_then(Value::as_str).unwrap_or(""),
        &RecurrenceBeside::default(),
    )
    .is_ok()
}

pub fn next_occurrence(rule: &Value, ends_on: Option<&str>, from: i64) -> Option<String> {
    let parsed = parse_recurrence(
        rule.get("rule").and_then(Value::as_str).unwrap_or(""),
        &RecurrenceBeside::default(),
    )
    .ok()?;
    let start = RecurrenceStart {
        date: rule
            .get("startsOn")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        time: rule
            .get("startsAt")
            .and_then(Value::as_str)
            .unwrap_or("09:00")
            .to_owned(),
        time_zone: rule
            .get("timeZone")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    };
    let next = next_recurrence(&parsed, &start, from)?;
    if ends_on.is_some_and(|end| next.date.as_str() > end) {
        return None;
    }
    Some(iso_ms(next.at))
}

pub fn series_timing_changed(current: &JsonObject, next: &JsonObject) -> bool {
    let get = |o: &JsonObject, k: &str| o.get(k).cloned().unwrap_or(Value::Null);
    get(current, "deletedAt") != get(next, "deletedAt")
        || get(current, "active") != get(next, "active")
        || get(current, "endsOn") != get(next, "endsOn")
        || !same_value(&get(current, "recurrence"), &get(next, "recurrence"))
}

pub async fn keep_series(
    db: &Db,
    series_id: &str,
    next_at: Option<&str>,
    now: i64,
) -> Result<(), Error> {
    let Some(next_at) = next_at else {
        cancel_events(db, &series_key(series_id)).await?;
        return Ok(());
    };
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some("task-series".into()),
            record_id: Some(series_id.to_owned()),
            data: Some(json_object(
                &json!({ "seriesId": series_id, "at": next_at }),
            )),
            now: Some(now),
            tool: Some(SERIES_TOOL.into()),
            ..ScheduledEventInput::new(
                series_key(series_id),
                OCCURRENCE_EVENT,
                EventAt::Text(next_at.to_owned()),
            )
        },
    )
    .await
}
