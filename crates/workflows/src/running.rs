// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::ids::{is_uuid_v7, new_id};
use madops_base::json::iso_ms;
use madops_base::seams::engine::{EnrolEventInput, HandEnrolment, enrol_by_hand, enrol_event};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::definition::steps_of;
use crate::enrollments::{ENROLLMENT_COLUMNS, EnrollmentRow, log_enrollment};
use crate::js::Obj;
use crate::pause_history::PauseCause;
use crate::store::{Change, Scope, db_of, find_workflow, save_workflow};

#[derive(Clone, Debug, PartialEq)]
pub struct RecordOf {
    pub id: String,
    pub kind: String,
}

pub type Skipped = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
pub struct StartInput {
    pub workflow_id: String,
    pub version: i64,
    pub definition: Value,
    pub record: Option<RecordOf>,
    pub started_by: Value,
    pub started: Value,
    pub event_id: Option<String>,
    pub start: Option<String>,
    pub skipped: Option<Skipped>,
}

const LOOP_MOST: i64 = 5;
const LOOP_MINUTES: i64 = 10;
const AUTOMATION: [&str; 2] = ["workflow", "workflow-ai-step"];

pub fn loop_key(workflow_id: &str) -> String {
    format!("workflow-loop:{workflow_id}")
}

pub const LOOP_REASON: &str = "the workflow kept enrolling this Record again from its own steps (more than 5 times in 10 minutes), so it was paused as a loop";

fn by_automation(started_by: &Value) -> bool {
    started_by.get("principal").and_then(|p| p.get("kind")).and_then(Value::as_str).is_some_and(|kind| AUTOMATION.contains(&kind))
}

async fn looping(ctx: &Ctx, workflow_id: &str, record_id: &str) -> Result<bool, Error> {
    let automation: Vec<String> = AUTOMATION.iter().map(|s| (*s).to_owned()).collect();
    let rows = db_of(ctx)?
        .query(
            "SELECT count(*) AS n FROM workflow_enrollments
      WHERE sub_account_id = $1 AND account_id = $2 AND workflow_id = $3 AND record_id = $4 AND NOT test AND started_at > $5
        AND started_by -> 'principal' ->> 'kind' = ANY ($6::text[])",
            &[
                Param::from(ctx.tenant.sub_account_id.clone()),
                Param::from(&ctx.tenant.account_id),
                Param::from(workflow_id),
                Param::from(record_id),
                Param::from(iso_ms(ctx.now() - LOOP_MINUTES * 60_000)),
                Param::array(&automation),
            ],
        )
        .await?;
    Ok(rows.first().and_then(|r| r.i64("n")).unwrap_or(0) >= LOOP_MOST)
}

async fn stop_loop(ctx: &Ctx, workflow_id: &str, record: &RecordOf) -> Result<(), Error> {
    let scope = Scope { account_id: ctx.tenant.account_id.clone(), sub_account_id: ctx.tenant.sub_account_id.clone() };
    let row = find_workflow(db_of(ctx)?, &scope, workflow_id, true, false).await?;
    let name = row.as_ref().map_or_else(|| "A workflow".to_owned(), |r| r.name.clone());
    let paused = row.as_ref().is_some_and(|r| r.status == "published");
    if paused && let Some(row) = &row {
        save_workflow(ctx, row, Change { status: Some("paused".to_owned()), why: Some(PauseCause::Loop), ..Change::default() }).await?;
    }
    let title = format!("{name} {}: it keeps enrolling the same Record again from its own steps", if paused { "was paused" } else { "is stopped" });
    let detail = format!(
        "It enrolled one Record more than {LOOP_MOST} times in {LOOP_MINUTES} minutes. Change the steps or triggers so it does not start itself again, then publish {}.",
        if paused { "and resume it" } else { "it" }
    );
    let data = json!({
        "workflowId": workflow_id,
        "recordId": record.id,
        "paused": paused,
        "attention": {
            "key": loop_key(workflow_id),
            "kind": "workflow-loop",
            "title": title,
            "detail": detail,
            "fix": { "label": format!("Open {name}"), "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("automation/workflows/{workflow_id}")) },
            "about": { "kind": "workflow", "id": workflow_id },
            "right": { "module": "workflows", "action": "edit" },
        },
    });
    let mut event = BusinessEventInput::new("workflows.loop.stopped", data.as_object().cloned().unwrap_or_default());
    event.record_kind = Some(record.kind.clone());
    event.record_id = Some(record.id.clone());
    ctx.activity.event(event);
    Ok(())
}

pub fn replay_key(event_id: &str, record_id: Option<&str>) -> String {
    let Some(record_id) = record_id else { return event_id.to_owned() };
    let hash: String = Sha256::digest(format!("{event_id}:{record_id}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let timed = is_uuid_v7(event_id);
    let head: String = if timed { event_id.replace('-', "").chars().take(12).collect() } else { hash[0..12].to_owned() };
    let nibble = u8::from_str_radix(&hash[16..17], 16).unwrap_or(0);
    let hex = format!("{head}{}{}{:x}{}", if timed { "7" } else { "8" }, &hash[13..16], (nibble & 0x3) | 0x8, &hash[17..32]);
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

pub async fn start_enrollment(ctx: &Ctx, input: &StartInput) -> Result<Option<EnrollmentRow>, Error> {
    let db = db_of(ctx)?;
    if let Some(record) = &input.record
        && by_automation(&input.started_by)
        && looping(ctx, &input.workflow_id, &record.id).await?
    {
        stop_loop(ctx, &input.workflow_id, record).await?;
        if let Some(skipped) = &input.skipped {
            skipped("loop-guard");
        }
        return Ok(None);
    }
    let id = new_id();
    let start = input.start.clone().or_else(|| steps_of(&input.definition).first().and_then(|s| s.get("id")).and_then(Value::as_str).map(str::to_owned));
    let record_id = input.record.as_ref().map(|r| r.id.clone());
    let engine = enrol_event(
        db,
        &EnrolEventInput {
            workflow_id: input.workflow_id.clone(),
            record_id: record_id.clone(),
            enrollment_id: id.clone(),
            event_id: input.event_id.as_ref().map(|e| replay_key(e, record_id.as_deref())),
            start_step_id: start.clone(),
            outputs: None,
            caused_at: ctx.tenant.caused_at.clone(),
        },
    )
    .await?;
    if engine.is_none() && input.event_id.is_some() {
        if let Some(skipped) = &input.skipped {
            skipped("replayed");
        }
        return Ok(None);
    }
    let starts = vec![Start { id, record: input.record.clone(), started: input.started.clone() }];
    let rows = record_starts(ctx, &input.workflow_id, input.version, &input.started_by, start.as_deref(), &starts).await?;
    Ok(rows.into_iter().next())
}

#[derive(Clone)]
pub struct ManualStart {
    pub workflow_id: String,
    pub version: i64,
    pub definition: Value,
    pub started_by: Value,
    pub start: Option<String>,
}

#[derive(Clone)]
pub struct ChosenRecord {
    pub record: RecordOf,
    pub started: Value,
}

pub async fn start_by_hand(ctx: &Ctx, input: &ManualStart, chosen: &[ChosenRecord]) -> Result<Vec<EnrollmentRow>, Error> {
    if chosen.is_empty() {
        return Ok(Vec::new());
    }
    if by_automation(&input.started_by) {
        let mut rows: Vec<EnrollmentRow> = Vec::new();
        for item in chosen {
            let start = StartInput {
                workflow_id: input.workflow_id.clone(),
                version: input.version,
                definition: input.definition.clone(),
                record: Some(item.record.clone()),
                started_by: input.started_by.clone(),
                started: item.started.clone(),
                event_id: None,
                start: input.start.clone(),
                skipped: None,
            };
            if let Some(row) = start_enrollment(ctx, &start).await? {
                rows.push(row);
            }
        }
        return Ok(rows);
    }
    let starts: Vec<Start> = chosen.iter().map(|item| Start { id: new_id(), record: Some(item.record.clone()), started: item.started.clone() }).collect();
    let hand: Vec<HandEnrolment> = starts.iter().map(|s| HandEnrolment { record_id: s.record.as_ref().map(|r| r.id.clone()).unwrap_or_default(), enrollment_id: s.id.clone() }).collect();
    enrol_by_hand(db_of(ctx)?, &input.workflow_id, input.start.as_deref(), &hand).await?;
    record_starts(ctx, &input.workflow_id, input.version, &input.started_by, input.start.as_deref(), &starts).await
}

struct Start {
    id: String,
    record: Option<RecordOf>,
    started: Value,
}

async fn record_starts(ctx: &Ctx, workflow_id: &str, version: i64, started_by: &Value, start: Option<&str>, starts: &[Start]) -> Result<Vec<EnrollmentRow>, Error> {
    let items: Vec<Value> = starts
        .iter()
        .map(|s| json!({ "id": s.id, "kind": s.record.as_ref().map(|r| r.kind.clone()), "record": s.record.as_ref().map(|r| r.id.clone()), "log": [s.started] }))
        .collect();
    let rows = db_of(ctx)?
        .query(
            &format!(
                "WITH inserted AS (
       INSERT INTO workflow_enrollments (sub_account_id, account_id, id, workflow_id, version, record_kind, record_id, status, current_step_id, started_by, log, started_at)
       SELECT $1, $2, r.id, $3, $4, r.kind, r.record, $5, $6, $7, r.log, $8
         FROM jsonb_to_recordset($9) AS r(id uuid, kind text, record uuid, log jsonb)
       RETURNING *
     ) SELECT {ENROLLMENT_COLUMNS} FROM inserted e LEFT JOIN workflows w ON w.account_id = e.account_id AND w.id = e.workflow_id"
            ),
            &[
                Param::from(ctx.tenant.sub_account_id.clone()),
                Param::from(&ctx.tenant.account_id),
                Param::from(workflow_id),
                Param::from(version),
                Param::from(if start.is_none() { "finished" } else { "active" }),
                Param::from(start.map(str::to_owned)),
                Param::json(started_by),
                Param::from(iso_ms(ctx.now())),
                Param::json(&Value::Array(items)),
            ],
        )
        .await?;
    let by_id: HashMap<String, EnrollmentRow> = rows.iter().map(EnrollmentRow::from_row).map(|r| (r.id.clone(), r)).collect();
    let mut out: Vec<EnrollmentRow> = Vec::new();
    for s in starts {
        let Some(row) = by_id.get(&s.id) else { continue };
        log_enrollment(ctx, None, row);
        out.push(row.clone());
    }
    Ok(out)
}

pub fn facts_of(log: &[Value]) -> Obj {
    match log.iter().find(|entry| entry.get("stepId").is_some_and(Value::is_null)).and_then(|entry| entry.get("input")) {
        Some(Value::Object(input)) => input.clone(),
        _ => Obj::new(),
    }
}
