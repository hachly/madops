// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::ids::{is_uuid_v7, uuidv7_time};
use madops_base_core::js::{date_parse, truthy};
use madops_base_core::json::{iso_ms, js_cmp, stringify};
use madops_base_core::params;
use madops_base_core::tenant::{Principal, PrincipalKind};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::triggers::ENGINE_WAKE;

#[async_trait]
pub trait RunsNow: Send + Sync {
    async fn run_now(&self, run: (&str, &str, &str), until: Instant, held: Arc<dyn Send + Sync>) -> Result<bool, Error>;
}

pub(crate) fn json_param(value: &Value) -> Param {
    Param::Text(stringify(value))
}

pub(crate) fn object_param(value: &Map<String, Value>) -> Param {
    Param::Text(stringify(&Value::Object(value.clone())))
}

fn ids_of(rows: &[Row]) -> Vec<String> {
    rows.iter().map(|row| row.string("id")).collect()
}

fn count_of(rows: &[Row], column: &str) -> i64 {
    rows.first().and_then(|row| row.i64(column)).unwrap_or(0)
}

async fn changed(db: &Db, function: &str, ids: &[String], detail: Option<&Map<String, Value>>) -> Result<Vec<String>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = match detail {
        None => db.query(&format!("SELECT engine.{function}($1::uuid[]) AS id"), params![ids]).await?,
        Some(detail) => db.query(&format!("SELECT engine.{function}($1::uuid[], $2::jsonb) AS id"), &[Param::array(ids), object_param(detail)]).await?,
    };
    Ok(ids_of(&rows))
}

pub async fn hold_enrollments(db: &Db, ids: &[String]) -> Result<Vec<String>, Error> {
    changed(db, "hold_enrollments", ids, None).await
}

pub async fn resume_enrollments(db: &Db, ids: &[String]) -> Result<Vec<String>, Error> {
    changed(db, "resume_enrollments", ids, None).await
}

pub async fn retry_enrollments(db: &Db, ids: &[String]) -> Result<Vec<String>, Error> {
    changed(db, "retry_enrollments", ids, None).await
}

pub async fn end_enrollments(db: &Db, ids: &[String], detail: &Map<String, Value>) -> Result<Vec<String>, Error> {
    changed(db, "end_enrollments", ids, Some(detail)).await
}

pub async fn move_enrollment_records(db: &Db, ids: &[String], record_id: &str) -> Result<Vec<String>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = db.query("SELECT engine.move_enrollment_records($1::uuid[], $2::uuid) AS id", params![ids, record_id]).await?;
    Ok(ids_of(&rows))
}

pub async fn move_enrollments(db: &Db, ids: &[String], step_id: &str, caused_at: Option<&str>) -> Result<Vec<String>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = db.query("SELECT engine.move_enrollments($1::uuid[], $2, $3::timestamptz) AS id", params![ids, step_id, caused_at]).await?;
    Ok(ids_of(&rows))
}

pub async fn follow_enrollment(db: &Db, from: &str, ids: &[String], step_id: &str, caused_at: Option<&str>) -> Result<Vec<String>, Error> {
    let rows = db.query("SELECT engine.follow_enrollment($1::uuid, $2::uuid[], $3, $4::timestamptz) AS id", params![from, ids, step_id, caused_at]).await?;
    if !rows.is_empty() {
        db.mark(ENGINE_WAKE);
    }
    Ok(ids_of(&rows))
}

pub async fn move_enrollments_by_hand(db: &Db, ids: &[String], step_id: &str) -> Result<Vec<String>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = db.query("SELECT engine.move_enrollments_by_hand($1::uuid[], $2) AS id", params![ids, step_id]).await?;
    Ok(ids_of(&rows))
}

pub async fn renew_enrollments(db: &Db, workflow_id: &str, moves: &Value) -> Result<Vec<String>, Error> {
    let rows = db.query("SELECT engine.renew_enrollments($1, $2) AS id", &[Param::from(workflow_id), json_param(moves)]).await?;
    Ok(ids_of(&rows))
}

pub async fn mark_grant_revoked(db: &Db, grant_id: &str) -> Result<i64, Error> {
    let rows = db.query("SELECT engine.grant_revoked($1) AS n", params![grant_id]).await?;
    Ok(count_of(&rows, "n"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EnrollmentStatus {
    Waiting,
    Ready,
    Running,
    Stopped,
    Held,
    Finished,
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EnrollmentStepKind {
    Tool,
    Send,
    Wait,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EnrollmentOutcome {
    Done,
    Sent,
    Refused,
    Unknown,
    FoundSent,
    Resent,
    Skipped,
    Ended,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrollmentStep {
    pub step_id: String,
    pub kind: EnrollmentStepKind,
    pub outcome: EnrollmentOutcome,
    pub at: String,
    pub branch: Option<String>,
    pub reason: Option<String>,
    pub output: Value,
    pub detail: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrollmentProblem {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollmentWait {
    pub kind: String,
    pub id: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrollmentState {
    pub id: String,
    pub sub_account_id: String,
    pub workflow_id: String,
    pub version_id: String,
    pub version: i64,
    pub record_id: Option<String>,
    pub event_id: Option<String>,
    pub started_by: Value,
    pub started_at: String,
    pub status: EnrollmentStatus,
    pub step_id: Option<String>,
    pub waiting_until: Option<String>,
    pub wait_step_id: Option<String>,
    pub problem: Option<EnrollmentProblem>,
    pub waiting_for: Option<EnrollmentWait>,
    pub approval_id: Option<String>,
    pub ended_at: Option<String>,
    pub steps: Vec<EnrollmentStep>,
}

fn text_of(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

fn iso_of(value: &Value) -> Result<Option<String>, Error> {
    match value {
        Value::Null | Value::Number(_) => Ok(None),
        Value::String(text) => date_parse(text).map(|ms| Some(iso_ms(ms))).ok_or_else(|| Error::other("Invalid time value")),
        _ => Err(Error::other("Invalid time value")),
    }
}

fn waiting_for_of(error: &Value) -> Option<EnrollmentWait> {
    if let Some(approval_id) = text_of(error.get("approvalId")) {
        return Some(EnrollmentWait { kind: "approval".into(), id: approval_id, message: text_of(error.get("message")).unwrap_or_else(|| "A person must approve the step.".into()) });
    }
    let waits = error.get("waitsFor").filter(|w| w.is_object())?;
    let kind = text_of(waits.get("kind"))?;
    let id = text_of(waits.get("id"))?;
    Some(EnrollmentWait { kind, id, message: text_of(error.get("message")).unwrap_or_else(|| "The step waits for something to be fixed.".into()) })
}

fn problem_of(error: &Value) -> EnrollmentProblem {
    EnrollmentProblem {
        code: text_of(error.get("code")).unwrap_or_else(|| "internal".into()),
        message: text_of(error.get("message")).unwrap_or_else(|| "The step stopped.".into()),
        approval_id: text_of(error.get("approvalId")),
    }
}

fn step_kind(code: Option<i64>) -> EnrollmentStepKind {
    match code {
        Some(2) => EnrollmentStepKind::Send,
        Some(3) => EnrollmentStepKind::Wait,
        Some(4) => EnrollmentStepKind::End,
        _ => EnrollmentStepKind::Tool,
    }
}

fn step_outcome(code: Option<i64>) -> EnrollmentOutcome {
    match code {
        Some(2) => EnrollmentOutcome::Sent,
        Some(3) => EnrollmentOutcome::Refused,
        Some(4) => EnrollmentOutcome::Unknown,
        Some(5) => EnrollmentOutcome::FoundSent,
        Some(6) => EnrollmentOutcome::Resent,
        Some(7) => EnrollmentOutcome::Skipped,
        Some(8) => EnrollmentOutcome::Ended,
        _ => EnrollmentOutcome::Done,
    }
}

fn status_of(text: &str) -> EnrollmentStatus {
    match text {
        "ready" => EnrollmentStatus::Ready,
        "running" => EnrollmentStatus::Running,
        "stopped" => EnrollmentStatus::Stopped,
        "held" => EnrollmentStatus::Held,
        "finished" => EnrollmentStatus::Finished,
        "ended" => EnrollmentStatus::Ended,
        _ => EnrollmentStatus::Waiting,
    }
}

fn step_of(step: &Value) -> Result<EnrollmentStep, Error> {
    let mut rest = step.get("detail").and_then(Value::as_object).cloned().unwrap_or_default();
    let branch = rest.shift_remove("branch");
    let reason = rest.shift_remove("reason");
    let output = rest.shift_remove("output");
    Ok(EnrollmentStep {
        step_id: text_of(step.get("stepId")).unwrap_or_default(),
        kind: step_kind(step.get("kind").and_then(Value::as_i64)),
        outcome: step_outcome(step.get("outcome").and_then(Value::as_i64)),
        at: iso_of(step.get("at").unwrap_or(&Value::Null))?.unwrap_or_default(),
        branch: text_of(branch.as_ref()),
        reason: text_of(reason.as_ref()),
        output: output.unwrap_or(Value::Null),
        detail: if rest.is_empty() { None } else { Some(rest) },
    })
}

fn state_of(row: &Row) -> Result<EnrollmentState, Error> {
    let status_text = row.string("status");
    let status = status_of(&status_text);
    let steps_value = row.value("steps");
    let steps_raw: Vec<Value> = steps_value.as_array().cloned().unwrap_or_default();
    let last = steps_raw.last();
    let at_wait = status == EnrollmentStatus::Waiting && last.and_then(|s| s.get("kind")).and_then(Value::as_f64) == Some(3.0) && row.f64("attempts") == Some(0.0);
    let last_error = row.value("last_error");
    let error = if truthy(&last_error) { Some(&last_error) } else { None };
    let timestamp = |column: &str| row.ms(column).map(iso_ms);
    Ok(EnrollmentState {
        id: row.string("id"),
        sub_account_id: row.string("sub_account_id"),
        workflow_id: row.string("workflow_id"),
        version_id: row.string("workflow_version_id"),
        version: row.i64("version").unwrap_or(0),
        record_id: row.str("record_id"),
        event_id: row.str("event_id"),
        started_by: row.value("started_by"),
        started_at: timestamp("started_at").unwrap_or_default(),
        status,
        step_id: row.str("step_id"),
        waiting_until: if status == EnrollmentStatus::Waiting { timestamp("run_at") } else { None },
        wait_step_id: if at_wait { last.and_then(|s| text_of(s.get("stepId"))) } else { None },
        problem: if status == EnrollmentStatus::Stopped { error.map(problem_of) } else { None },
        waiting_for: if status == EnrollmentStatus::Waiting { error.and_then(waiting_for_of) } else { None },
        approval_id: text_of(last_error.get("approvalId")),
        ended_at: timestamp("ended_at"),
        steps: steps_raw.iter().map(step_of).collect::<Result<_, _>>()?,
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnrollmentFilter {
    pub ids: Option<Vec<String>>,
    pub workflow_id: Option<String>,
    pub record_id: Option<String>,
    pub limit: Option<i64>,
    pub started_before: Option<String>,
}

pub async fn read_enrollments(db: &Db, filter: &EnrollmentFilter) -> Result<Vec<EnrollmentState>, Error> {
    let mut clauses: Vec<String> = Vec::new();
    let mut values: Vec<Param> = Vec::new();
    let mut add = |sql: &str, value: Param| {
        values.push(value);
        clauses.push(sql.replacen('?', &format!("${}", values.len()), 1));
    };
    if let Some(ids) = &filter.ids {
        add("id = ANY(?::uuid[])", Param::array(ids));
    }
    if let Some(workflow_id) = &filter.workflow_id {
        add("workflow_id = ?::uuid", workflow_id.into());
    }
    if let Some(record_id) = &filter.record_id {
        add("record_id = ?::uuid", record_id.into());
    }
    if let Some(started_before) = &filter.started_before {
        add("started_at < ?::timestamptz", started_before.into());
    }
    values.push(filter.limit.unwrap_or(100).clamp(1, 1000).into());
    let where_sql = if clauses.is_empty() { String::new() } else { format!("WHERE {}", clauses.join(" AND ")) };
    let rows = db.query(&format!("SELECT * FROM engine.enrollments {where_sql} ORDER BY started_at DESC, id DESC LIMIT ${}", values.len()), &values).await?;
    rows.iter().map(state_of).collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Enrolled {
    pub enrollment_id: String,
    pub version_id: String,
    pub version: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EnrolEventInput {
    pub workflow_id: String,
    pub record_id: Option<String>,
    pub enrollment_id: String,
    pub event_id: Option<String>,
    pub start_step_id: Option<String>,
    pub outputs: Option<Map<String, Value>>,
    pub caused_at: Option<String>,
}

fn event_day(event_id: &str) -> Option<String> {
    uuidv7_time(event_id).map(|ms| iso_ms(ms).chars().take(10).collect())
}

pub async fn enrol_event(db: &Db, input: &EnrolEventInput) -> Result<Option<Enrolled>, Error> {
    let day: Option<Option<String>> = match &input.event_id {
        None => Some(None),
        Some(event_id) if is_uuid_v7(event_id) => Some(event_day(event_id)),
        Some(_) => None,
    };
    let rows = db
        .query(
            "SELECT * FROM engine.enrol_event($1, $2, $3, $4, CASE WHEN $8::boolean THEN (now() AT TIME ZONE 'UTC')::date ELSE $5::date END, $6, $7::jsonb, $9::timestamptz)",
            &[
                input.workflow_id.as_str().into(),
                input.record_id.as_deref().into(),
                input.enrollment_id.as_str().into(),
                input.event_id.as_deref().into(),
                day.clone().flatten().into(),
                input.start_step_id.as_deref().into(),
                input.outputs.as_ref().map_or(Param::Null, object_param),
                day.is_none().into(),
                input.caused_at.as_deref().into(),
            ],
        )
        .await?;
    let Some(row) = rows.first() else { return Ok(None) };
    db.mark(ENGINE_WAKE);
    Ok(Some(Enrolled { enrollment_id: row.string("enrollment_id"), version_id: row.string("workflow_version_id"), version: row.i64("version").unwrap_or(0) }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandEnrolment {
    pub record_id: String,
    pub enrollment_id: String,
}

pub async fn enrol_by_hand(db: &Db, workflow_id: &str, start: Option<&str>, records: &[HandEnrolment]) -> Result<(), Error> {
    let record_ids: Vec<String> = records.iter().map(|r| r.record_id.clone()).collect();
    let enrollment_ids: Vec<String> = records.iter().map(|r| r.enrollment_id.clone()).collect();
    let rows = db
        .query(
            "SELECT e.enrollment_id FROM unnest($1::uuid[], $2::uuid[]) AS r(record_id, id)
       CROSS JOIN LATERAL engine.enrol_event($3, r.record_id, r.id, NULL, NULL, $4, NULL) e",
            params![record_ids, enrollment_ids, workflow_id, start],
        )
        .await?;
    if !rows.is_empty() {
        db.mark(ENGINE_WAKE);
    }
    Ok(())
}

pub async fn set_trigger_events(db: &Db, workflow_id: &str, types: &[String]) -> Result<bool, Error> {
    let mut unique: Vec<String> = Vec::new();
    for kind in types {
        if !unique.contains(kind) {
            unique.push(kind.clone());
        }
    }
    unique.sort_by(|a, b| js_cmp(a, b));
    let rows = db.query("SELECT engine.set_trigger_events($1, $2::text[]) AS ok", params![workflow_id, unique]).await?;
    Ok(rows.first().and_then(|row| row.bool("ok")) == Some(true))
}

#[derive(Clone, Debug, PartialEq)]
pub enum EventAt {
    Ms(i64),
    Text(String),
}

impl From<i64> for EventAt {
    fn from(ms: i64) -> Self {
        Self::Ms(ms)
    }
}

impl From<&str> for EventAt {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<String> for EventAt {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScheduledEventInput {
    pub key: String,
    pub kind: String,
    pub record_kind: Option<String>,
    pub record_id: Option<String>,
    pub data: Option<Map<String, Value>>,
    pub at: EventAt,
    pub now: Option<i64>,
    pub tool: Option<String>,
}

impl ScheduledEventInput {
    pub fn new(key: impl Into<String>, kind: impl Into<String>, at: impl Into<EventAt>) -> Self {
        Self { key: key.into(), kind: kind.into(), record_kind: None, record_id: None, data: None, at: at.into(), now: None, tool: None }
    }
}

pub async fn schedule_event(db: &Db, input: &ScheduledEventInput) -> Result<(), Error> {
    let at = match &input.at {
        EventAt::Ms(ms) => Some(*ms),
        EventAt::Text(text) => date_parse(text),
    };
    let when = if input.now.is_none() { "to_timestamp($6::double precision / 1000)" } else { "now() + make_interval(secs => $6::double precision / 1000)" };
    let offset = match (at, input.now) {
        (Some(at), None) => Param::from(at),
        (Some(at), Some(now)) => Param::from(at - now),
        (None, _) => Param::Text("NaN".into()),
    };
    db.query(
        &format!("SELECT engine.schedule_event($1, $2, $3, $4, $5::jsonb, {when}, $7)"),
        &[
            input.key.as_str().into(),
            input.kind.as_str().into(),
            input.record_kind.as_deref().into(),
            input.record_id.as_deref().into(),
            input.data.as_ref().map_or_else(|| Param::Text("{}".into()), object_param),
            offset,
            input.tool.as_deref().into(),
        ],
    )
    .await?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ListenerTrigger {
    pub kind: String,
    pub options: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenAs {
    pub principal: Principal,
    pub tool: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerListener {
    pub key: String,
    pub tool: String,
    pub types: Vec<String>,
    pub triggers: Vec<ListenerTrigger>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_as: Option<SeenAs>,
}

const SEEN_AS: &str = "$seenAs";

pub const LISTENER_EVENT: &str = "workflows.trigger.fired";

pub async fn set_trigger_listener(db: &Db, listener: &TriggerListener) -> Result<(), Error> {
    let mut data = listener.data.clone().unwrap_or_default();
    if let Some(seen_as) = &listener.seen_as {
        data.insert(SEEN_AS.to_owned(), serde_json::to_value(seen_as).unwrap_or(Value::Null));
    }
    let triggers = serde_json::to_value(&listener.triggers).unwrap_or(Value::Null);
    db.query(
        "SELECT engine.set_trigger_listener($1, $2, $3::text[], $4::jsonb, $5::jsonb)",
        &[listener.key.as_str().into(), listener.tool.as_str().into(), Param::array(&listener.types), json_param(&triggers), object_param(&data)],
    )
    .await?;
    Ok(())
}

pub async fn drop_trigger_listeners(db: &Db, key: &str) -> Result<i64, Error> {
    let rows = db.query("SELECT engine.drop_trigger_listeners($1) AS n", params![key]).await?;
    Ok(count_of(&rows, "n"))
}

fn seen_as_of(value: Option<&Value>) -> Option<SeenAs> {
    let value = value.filter(|v| v.is_object())?;
    let tool = value.get("tool").and_then(Value::as_str)?;
    let principal = value.get("principal").filter(|p| p.is_object())?;
    let kind = principal.get("kind").and_then(Value::as_str).and_then(PrincipalKind::parse)?;
    let id = principal.get("id").and_then(Value::as_str)?;
    let on_behalf_of = principal.get("onBehalfOf").and_then(Value::as_str).map(str::to_owned);
    Some(SeenAs { tool: tool.to_owned(), principal: Principal { kind, id: id.to_owned(), on_behalf_of } })
}

pub async fn trigger_listeners(db: &Db, kind: &str) -> Result<Vec<TriggerListener>, Error> {
    let rows = db
        .query(
            "SELECT key, tool, types, triggers, data FROM engine.trigger_listener
      WHERE account_id = tenancy.account_id() AND sub_account_id = tenancy.sub_account_id() AND $1 = ANY (types) ORDER BY key",
            params![kind],
        )
        .await?;
    rows.iter()
        .map(|row| {
            let mut data = row.value("data").as_object().cloned().unwrap_or_default();
            let seen = data.shift_remove(SEEN_AS);
            let types = row.value("types").as_array().map(|items| items.iter().filter_map(|t| t.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            let triggers = serde_json::from_value(row.value("triggers")).map_err(|e| Error::other(format!("engine.trigger_listener triggers: {e}")))?;
            Ok(TriggerListener { key: row.string("key"), tool: row.string("tool"), types, triggers, data: Some(data), seen_as: seen_as_of(seen.as_ref()) })
        })
        .collect()
}

pub async fn take_due(db: &Db, event_id: &str) -> Result<bool, Error> {
    let rows = db.query("SELECT engine.due_take($1) AS taken", params![event_id]).await?;
    Ok(rows.first().and_then(|row| row.bool("taken")) == Some(true))
}

pub async fn still_due(db: &Db, event_id: &str) -> Result<bool, Error> {
    let rows = db
        .query(
            "SELECT EXISTS (SELECT 1 FROM engine.scheduled_event s
                     WHERE s.account_id = tenancy.account_id() AND s.sub_account_id IS NOT DISTINCT FROM tenancy.sub_account_id()
                       AND s.event_id = $1 AND s.tool IS NOT NULL AND s.run_at <= now()) AS due",
            params![event_id],
        )
        .await?;
    Ok(rows.first().and_then(|row| row.bool("due")) == Some(true))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DueEntry {
    pub key: String,
    pub data: Map<String, Value>,
}

pub async fn due_events(db: &Db, prefix: &str) -> Result<Vec<DueEntry>, Error> {
    let rows = db
        .query(
            "SELECT s.key, s.data FROM engine.scheduled_event s
      WHERE s.account_id = tenancy.account_id() AND s.sub_account_id IS NOT DISTINCT FROM tenancy.sub_account_id()
        AND left(s.key, length($1)) = $1
      ORDER BY s.key",
            params![prefix],
        )
        .await?;
    Ok(rows.iter().map(|row| DueEntry { key: row.string("key"), data: row.value("data").as_object().cloned().unwrap_or_default() }).collect())
}

pub async fn cancel_events(db: &Db, key: &str) -> Result<i64, Error> {
    let rows = db.query("SELECT engine.cancel_events($1) AS n", params![key]).await?;
    Ok(count_of(&rows, "n"))
}
