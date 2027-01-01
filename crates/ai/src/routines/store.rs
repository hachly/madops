// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::{Db, Row};
use madops_base::error::{Error, ToolError};
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{db_of, one, rows};
use madops_base::secrets::secrets;
use madops_base::seams::engine::{
    ListenerTrigger, RECORDS_CHANGED, ScheduledEventInput, SeenAs, TriggerListener, cancel_events, drop_trigger_listeners, schedule_event, set_trigger_listener,
};
use madops_base::shared::recurrence::{RecurrenceBeside, RecurrenceRule, RecurrenceStart, next_recurrence, parse_recurrence};
use madops_base::shared::wall_clock::{is_local_date, is_time_zone};
use madops_base::tenant::{Principal, PrincipalKind};
use serde_json::{Map, Value, json};

use crate::items::{AiPlace, in_place};

pub const ROUTINE_KIND: &str = "ai-routine";
pub const RUN_KIND: &str = "ai-routine-run";
pub const DUE_TOOL: &str = "routines.due";
pub const ACCOUNT_DUE_TOOL: &str = "routines.account.due";
pub fn due_tool_in(sub_account_id: Option<&str>) -> &'static str {
    if sub_account_id.is_none() { ACCOUNT_DUE_TOOL } else { DUE_TOOL }
}
pub const DUE_EVENT: &str = "ai.routine-due";
pub const STEP_TOOL: &str = "routines.runs.step";
pub const HOOK_PROVIDER: &str = "ai-routine-hook";
pub const HOOK_SECRET_PURPOSE: &str = "ai.routine-hook";
pub const SIGNATURE_HEADER: &str = "x-routine-signature";
pub const MAX_MODEL_CALLS: i64 = 100;
const DEFAULT_START: &str = "09:00";

pub fn due_key(routine_id: &str) -> String {
    format!("ai.routine:{routine_id}")
}
pub fn queued_key(run_id: &str) -> String {
    format!("ai.routine-run:{run_id}")
}
pub fn unanswered_key(routine_id: &str) -> String {
    format!("ai-routine-unanswered:{routine_id}")
}
pub fn takeover_key(routine_id: &str) -> String {
    format!("ai-routine-takeover:{routine_id}")
}

#[derive(Clone, Debug, PartialEq)]
pub struct RoutineRow {
    pub sub_account_id: Option<String>,
    pub account_id: String,
    pub id: String,
    pub name: String,
    pub task: String,
    pub schedule: Value,
    pub triggers: Value,
    pub sponsor_id: String,
    pub grant_id: String,
    pub status: String,
    pub paused_reason: Option<String>,
    pub paused_for: Option<String>,
    pub hook_id: Option<String>,
    pub hook_connection_id: Option<String>,
    pub hook_secret_id: Option<String>,
    pub next_run_at: Option<String>,
    pub version: String,
    pub deleted_at: Option<String>,
    pub trashed: bool,
}

impl RoutineRow {
    pub fn of(row: &Row) -> Self {
        Self {
            sub_account_id: row.str("sub_account_id"),
            account_id: row.string("account_id"),
            id: row.string("id"),
            name: row.string("name"),
            task: row.string("task"),
            schedule: row.value("schedule"),
            triggers: row.value("triggers"),
            sponsor_id: row.string("sponsor_id"),
            grant_id: row.string("grant_id"),
            status: row.string("status"),
            paused_reason: row.str("paused_reason"),
            paused_for: row.str("paused_for"),
            hook_id: row.str("hook_id"),
            hook_connection_id: row.str("hook_connection_id"),
            hook_secret_id: row.str("hook_secret_id"),
            next_run_at: row.str("next_run_at"),
            version: row.string("version"),
            deleted_at: row.str("deleted_at"),
            trashed: row.bool("trashed").unwrap_or(false),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunRow {
    pub id: String,
    pub routine_id: String,
    pub grant_id: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub status: String,
    pub cause: Value,
    pub reason: Option<String>,
    pub summary: String,
    pub tool_calls: Value,
    pub cost_micros: String,
    pub currency: String,
    pub resume: Value,
}

impl RunRow {
    pub fn of(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            routine_id: row.string("routine_id"),
            grant_id: row.string("grant_id"),
            started_at: row.string("started_at"),
            ended_at: row.str("ended_at"),
            status: row.string("status"),
            cause: row.value("cause"),
            reason: row.str("reason"),
            summary: row.string("summary"),
            tool_calls: row.value("tool_calls"),
            cost_micros: row.string("cost_micros"),
            currency: row.string("currency"),
            resume: row.value("resume"),
        }
    }
}

const ROUTINE_COLUMNS: &str = "sub_account_id, account_id, id, name, task, schedule, triggers, sponsor_id::text, grant_id::text, status, paused_reason, paused_for,
  hook_id, hook_connection_id::text, hook_secret_id::text, next_run_at, version::text, deleted_at, trashed";
const RUN_COLUMNS: &str = "id, routine_id, grant_id::text, started_at, ended_at, status, cause, reason, summary, tool_calls, cost_micros::text, currency, resume";

pub async fn routine_row(db: &Db, place: &AiPlace, id: &str, lock: bool, deleted: bool) -> Result<Option<RoutineRow>, Error> {
    let row = one(
        db,
        &format!(
            "SELECT {ROUTINE_COLUMNS} FROM ai_routines WHERE {} AND account_id = $2 AND id = $3 {} {}",
            in_place(1),
            if deleted { "" } else { "AND deleted_at IS NULL" },
            if lock { "FOR UPDATE" } else { "" }
        ),
        params![place.sub_account_id.clone(), &place.account_id, id],
    )
    .await?;
    Ok(row.as_ref().map(RoutineRow::of))
}

pub async fn routine_by_hook(db: &Db, place: &AiPlace, hook_id: &str) -> Result<Option<RoutineRow>, Error> {
    let row = one(
        db,
        &format!("SELECT {ROUTINE_COLUMNS} FROM ai_routines WHERE {} AND account_id = $2 AND hook_id = $3 AND deleted_at IS NULL", in_place(1)),
        params![place.sub_account_id.clone(), &place.account_id, hook_id],
    )
    .await?;
    Ok(row.as_ref().map(RoutineRow::of))
}

pub async fn routine_rows(db: &Db, place: &AiPlace, sponsor_id: Option<&str>, trash: bool) -> Result<Vec<RoutineRow>, Error> {
    let found = rows(
        db,
        &format!(
            "SELECT {ROUTINE_COLUMNS} FROM ai_routines WHERE {} AND account_id = $2 AND {} AND ($3::uuid IS NULL OR sponsor_id = $3::uuid) ORDER BY created_at, id",
            in_place(1),
            if trash { "deleted_at IS NOT NULL AND trashed" } else { "deleted_at IS NULL" }
        ),
        params![place.sub_account_id.clone(), &place.account_id, sponsor_id],
    )
    .await?;
    Ok(found.iter().map(RoutineRow::of).collect())
}

pub async fn run_rows(db: &Db, place: &AiPlace, routine_id: &str) -> Result<Vec<RunRow>, Error> {
    let found = rows(
        db,
        &format!("SELECT {RUN_COLUMNS} FROM ai_routine_runs WHERE {} AND account_id = $2 AND routine_id = $3 ORDER BY started_at DESC, id DESC", in_place(1)),
        params![place.sub_account_id.clone(), &place.account_id, routine_id],
    )
    .await?;
    Ok(found.iter().map(RunRow::of).collect())
}

pub async fn run_row(db: &Db, place: &AiPlace, id: &str, lock: bool) -> Result<Option<RunRow>, Error> {
    let row = one(
        db,
        &format!("SELECT {RUN_COLUMNS} FROM ai_routine_runs WHERE {} AND account_id = $2 AND id = $3 {}", in_place(1), if lock { "FOR UPDATE" } else { "" }),
        params![place.sub_account_id.clone(), &place.account_id, id],
    )
    .await?;
    Ok(row.as_ref().map(RunRow::of))
}

pub async fn spent_on(db: &Db, place: &AiPlace, grant_id: &str) -> Result<f64, Error> {
    let r = in_place(1).replace("sub_account_id", "r.sub_account_id");
    let c = in_place(1).replace("sub_account_id", "c.sub_account_id");
    let row = one(
        db,
        &format!(
            "SELECT ((SELECT coalesce(sum(r.cost_micros), 0) FROM ai_routine_runs r
               WHERE {r} AND r.account_id = $2 AND r.grant_id = $3 AND r.status <> 'running')
           + (SELECT coalesce(sum(c.account_cost_micros), 0) FROM ai_calls c
               WHERE {c} AND c.account_id = $2 AND c.principal_kind = 'routine' AND c.principal_id = $4 AND c.turn_id IS NOT NULL
                 AND NOT EXISTS (SELECT 1 FROM ai_routine_runs r
                                  WHERE r.sub_account_id IS NOT DISTINCT FROM c.sub_account_id AND r.account_id = c.account_id AND r.id::text = c.turn_id AND r.status <> 'running')))::text AS spent"
        ),
        params![place.sub_account_id.clone(), &place.account_id, grant_id, grant_id],
    )
    .await?;
    Ok(row.and_then(|r| r.str("spent")).map_or(0.0, |s| madops_base::shared::js::number(&s)))
}

pub async fn model_calls(db: &Db, place: &AiPlace, run_id: &str) -> Result<(f64, Option<i64>), Error> {
    let row = one(
        db,
        &format!("SELECT sum(account_cost_micros)::text AS spent, max(at) AS last_at FROM ai_calls WHERE {} AND account_id = $2 AND turn_id = $3", in_place(1)),
        params![place.sub_account_id.clone(), &place.account_id, run_id],
    )
    .await?;
    Ok(row.map_or((0.0, None), |r| (r.str("spent").map_or(0.0, |s| madops_base::shared::js::number(&s)), r.ms("last_at"))))
}

fn iso_or_null(at: &Option<String>) -> Value {
    at.as_ref().map_or(Value::Null, |a| json!(a))
}

pub fn routine_state(row: &RoutineRow) -> Map<String, Value> {
    madops_base::record::util::json_object(&json!({
        "name": row.name,
        "task": row.task,
        "schedule": row.schedule,
        "triggers": row.triggers,
        "sponsorId": row.sponsor_id,
        "grantId": row.grant_id,
        "status": row.status,
        "pausedReason": row.paused_reason,
        "pausedFor": row.paused_for,
        "hookId": row.hook_id,
        "hookSecretId": row.hook_secret_id,
        "deletedAt": iso_or_null(&row.deleted_at),
    }))
}

pub fn run_out(row: &RunRow) -> Value {
    json!({
        "id": row.id,
        "routineId": row.routine_id,
        "startedAt": row.started_at,
        "endedAt": iso_or_null(&row.ended_at),
        "status": row.status,
        "cause": row.cause,
        "reason": row.reason,
        "summary": row.summary,
        "toolCalls": row.tool_calls,
        "cost": { "amountMicros": madops_base::json::num(madops_base::shared::js::number(&row.cost_micros)), "currency": row.currency },
    })
}

fn refuse(at: &str, message: String) -> Error {
    ToolError::invalid(message.clone()).with_field(at, message).into()
}

pub fn read_schedule(schedule: &Value, path: &str) -> Result<RecurrenceRule, Error> {
    let starts_on = schedule["startsOn"].as_str().unwrap_or_default();
    let time_zone = schedule["timeZone"].as_str().unwrap_or_default();
    if !is_local_date(starts_on) {
        return Err(refuse(&format!("{path}.startsOn"), format!("{starts_on} is not a date.")));
    }
    if !is_time_zone(time_zone) {
        return Err(refuse(&format!("{path}.timeZone"), format!("{time_zone} is not a time zone, such as Europe/London.")));
    }
    parse_recurrence(schedule["rule"].as_str().unwrap_or_default(), &RecurrenceBeside::default()).map_err(|problem| refuse(path, problem.message))
}

pub fn next_run_of(schedule: &Value, from: i64) -> Result<Option<i64>, Error> {
    let rule = read_schedule(schedule, "schedule")?;
    let start = RecurrenceStart {
        date: schedule["startsOn"].as_str().unwrap_or_default().to_owned(),
        time: schedule.get("startsAt").and_then(Value::as_str).unwrap_or(DEFAULT_START).to_owned(),
        time_zone: schedule["timeZone"].as_str().unwrap_or_default().to_owned(),
    };
    Ok(next_recurrence(&rule, &start, from).map(|o| o.at))
}

pub async fn keep_schedule(ctx: &Ctx, id: &str, schedule: &Value, status: &str, from: Option<i64>) -> Result<Option<String>, Error> {
    let db = db_of(ctx)?;
    let from = from.unwrap_or_else(|| ctx.now());
    let at = if status == "active" && !schedule.is_null() { next_run_of(schedule, from)? } else { None };
    match at {
        None => {
            cancel_events(db, &due_key(id)).await?;
        }
        Some(at) => {
            let mut data = Map::new();
            data.insert("routineId".into(), json!(id));
            schedule_event(
                db,
                &ScheduledEventInput { now: Some(ctx.now()), tool: Some(due_tool_in(ctx.tenant.sub_account_id.as_deref()).into()), data: Some(data), ..ScheduledEventInput::new(due_key(id), DUE_EVENT, at) },
            )
            .await?;
        }
    }
    db.query(
        "UPDATE ai_routines SET next_run_at = $2 WHERE sub_account_id IS NOT DISTINCT FROM tenancy.sub_account_id() AND account_id = tenancy.account_id() AND id = $1",
        params![id, at.map(iso_ms)],
    )
    .await?;
    Ok(at.map(iso_ms))
}

pub async fn keep_listener(db: &Db, id: &str, triggers: &Value, status: &str, deleted: bool, grant_id: &str, sponsor_id: &str) -> Result<(), Error> {
    let tags: Vec<String> = triggers.as_array().into_iter().flatten().filter(|t| t["kind"] == "tag-added").map(|t| t["tag"].as_str().unwrap_or_default().to_owned()).collect();
    if status != "active" || deleted || tags.is_empty() {
        drop_trigger_listeners(db, &due_key(id)).await?;
        return Ok(());
    }
    let mut data = Map::new();
    data.insert("routineId".into(), json!(id));
    set_trigger_listener(
        db,
        &TriggerListener {
            key: due_key(id),
            tool: DUE_TOOL.into(),
            types: vec![RECORDS_CHANGED.into()],
            triggers: tags.into_iter().map(|tag| ListenerTrigger { kind: "tag.added".into(), options: madops_base::record::util::json_object(&json!({ "tag": tag })) }).collect(),
            data: Some(data),
            seen_as: Some(SeenAs { principal: Principal { kind: PrincipalKind::Routine, id: grant_id.to_owned(), on_behalf_of: Some(sponsor_id.to_owned()) }, tool: STEP_TOOL.into() }),
        },
    )
    .await?;
    Ok(())
}

pub async fn queue_run(ctx: &Ctx, run_id: &str, at: i64, begun: Option<&Value>) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("runId".into(), json!(run_id));
    if let Some(begun) = begun {
        data.insert("begun".into(), begun.clone());
    }
    schedule_event(
        db_of(ctx)?,
        &ScheduledEventInput {
            now: Some(ctx.now()),
            tool: Some(due_tool_in(ctx.tenant.sub_account_id.as_deref()).into()),
            data: Some(data),
            ..ScheduledEventInput::new(queued_key(run_id), DUE_EVENT, at)
        },
    )
    .await?;
    Ok(())
}

pub async fn hook_secret(db: &Db, hook_secret_id: Option<&str>) -> Result<Option<String>, Error> {
    match hook_secret_id {
        None => Ok(None),
        Some(id) => secrets::get(db, id, HOOK_SECRET_PURPOSE).await,
    }
}
