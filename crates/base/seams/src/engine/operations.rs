// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::ids::new_id;
use madops_base_core::json::iso_ms;
use madops_base_core::params;
use madops_base_shared::{EmailsInText, js, replace_emails};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::control::object_param;

static PHONE_LIKE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\+?[0-9][0-9\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}().-]{6,}[0-9]").unwrap_or_else(|e| panic!("phone pattern: {e}"))
});

pub(crate) fn without_contact(text: &str) -> String {
    let addressless = replace_emails(text, "[address]", &EmailsInText::default());
    PHONE_LIKE.replace_all(&addressless, "[number]").into_owned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendStepNote {
    pub message_id: String,
    pub enrollment_id: String,
    pub step_id: String,
}

pub async fn note_send_step(db: &Db, note: &SendStepNote) -> Result<(), Error> {
    db.query("SELECT engine.dispatch_step_note($1, $2, $3)", params![note.message_id.as_str(), note.enrollment_id.as_str(), note.step_id.as_str()]).await?;
    Ok(())
}

pub async fn report_sender_paused(db: &Db, channel: &str, sender_id: &str, status: &str) -> Result<(), Error> {
    db.query("SELECT engine.sender_paused($1, $2, $3)", params![channel, sender_id, without_contact(status)]).await?;
    Ok(())
}

pub async fn report_sender_resumed(db: &Db, channel: &str, sender_id: &str) -> Result<(), Error> {
    db.query("SELECT engine.sender_resumed($1, $2)", params![channel, sender_id]).await?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct OpenDuty {
    pub tool: String,
    pub object_id: String,
    pub input: Map<String, Value>,
    pub title: String,
    pub opens_at_ms: i64,
}

pub async fn open_duty(db: &Db, duty: &OpenDuty) -> Result<(), Error> {
    db.query(
        "INSERT INTO operator_duties (sub_account_id, account_id, id, tool, object_id, input, title, opens_at)
     VALUES (tenancy.sub_account_id(), tenancy.account_id(), $1, $2, $3, $4::jsonb, $5, $6)
     ON CONFLICT (sub_account_id, account_id, tool, object_id) WHERE done_at IS NULL AND closed_at IS NULL DO NOTHING",
        &[new_id().into(), duty.tool.as_str().into(), duty.object_id.as_str().into(), object_param(&duty.input), duty.title.as_str().into(), iso_ms(duty.opens_at_ms).into()],
    )
    .await?;
    Ok(())
}

pub async fn close_duty(db: &Db, tool: &str, object_id: &str) -> Result<(), Error> {
    db.query(
        "UPDATE operator_duties SET closed_at = now()
      WHERE sub_account_id = tenancy.sub_account_id() AND account_id = tenancy.account_id() AND tool = $1 AND object_id = $2 AND done_at IS NULL AND closed_at IS NULL",
        params![tool, object_id],
    )
    .await?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OperationsKind {
    UnknownOutcome,
    FailedSend,
    PausedSender,
    Job,
    Duty,
    FailedEvent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationsDuty {
    pub tool: String,
    pub object_id: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationsAmount {
    pub amount_micros: f64,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationsItem {
    pub id: String,
    pub kind: OperationsKind,
    pub sub_account_id: Option<String>,
    pub channel: String,
    pub message_id: Option<String>,
    pub step_id: Option<String>,
    pub provider_ref: Option<String>,
    pub provider_status: Option<String>,
    pub amount: Option<OperationsAmount>,
    pub since: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duty: Option<OperationsDuty>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OperationsFilter {
    pub account_id: String,
    pub kind: Option<OperationsKind>,
    pub sub_account_id: Option<String>,
    pub now_ms: Option<i64>,
}

const STUCK: &str = "15 minutes";

fn since_of(row: &Row, column: &str) -> String {
    row.ms(column).map(iso_ms).unwrap_or_default()
}

fn item(id: String, kind: OperationsKind, sub_account_id: Option<String>, channel: String, since: String) -> OperationsItem {
    OperationsItem { id, kind, sub_account_id, channel, message_id: None, step_id: None, provider_ref: None, provider_status: None, amount: None, since, duty: None }
}

pub async fn operations_queue(migrator: &Db, filter: &OperationsFilter) -> Result<Vec<OperationsItem>, Error> {
    let want = |kind: OperationsKind| filter.kind.is_none_or(|k| k == kind);
    let account: Param = filter.account_id.as_str().into();
    let sub_account: Param = filter.sub_account_id.as_deref().into();
    let mut items: Vec<OperationsItem> = Vec::new();
    if want(OperationsKind::Duty) {
        let rows = migrator
            .query(
                "SELECT id, sub_account_id, tool, object_id, title, opens_at FROM operator_duties
        WHERE account_id = $1 AND done_at IS NULL AND closed_at IS NULL AND opens_at <= coalesce($2, now()) AND ($3::uuid IS NULL OR sub_account_id = $3)
        ORDER BY opens_at DESC LIMIT 1000",
                &[account.clone(), filter.now_ms.map(iso_ms).into(), sub_account.clone()],
            )
            .await?;
        for r in &rows {
            let mut duty = item(r.string("id"), OperationsKind::Duty, r.str("sub_account_id"), String::new(), since_of(r, "opens_at"));
            duty.duty = Some(OperationsDuty { tool: r.string("tool"), object_id: r.string("object_id"), title: r.string("title") });
            items.push(duty);
        }
    }
    if want(OperationsKind::UnknownOutcome) || want(OperationsKind::FailedSend) {
        let kind: Param = match filter.kind {
            Some(OperationsKind::UnknownOutcome) => "unknown-outcome".into(),
            Some(OperationsKind::FailedSend) => "failed-send".into(),
            _ => Param::Null,
        };
        let rows = migrator
            .query(
                "SELECT kind, sub_account_id, message_id, channel, step_id, provider_ref, provider_status, since FROM engine.send_issue
        WHERE account_id = $1 AND ($2::text IS NULL OR kind = $2) AND ($3::uuid IS NULL OR sub_account_id = $3)
        ORDER BY since DESC LIMIT 1000",
                &[account.clone(), kind, sub_account.clone()],
            )
            .await?;
        for r in &rows {
            let kind = if r.string("kind") == "failed-send" { OperationsKind::FailedSend } else { OperationsKind::UnknownOutcome };
            let mut issue = item(r.string("message_id"), kind, r.str("sub_account_id"), r.string("channel"), since_of(r, "since"));
            issue.message_id = r.str("message_id");
            issue.step_id = r.str("step_id");
            issue.provider_ref = r.str("provider_ref");
            issue.provider_status = r.str("provider_status");
            items.push(issue);
        }
    }
    if want(OperationsKind::UnknownOutcome) {
        let rows = migrator
            .query(
                "SELECT u.sub_account_id, u.enrollment_id, u.step, u.ref, u.purpose, u.resolution, u.send_started_at,
              (SELECT v.definition -> 'steps' -> u.step ->> 'id' FROM engine.history h JOIN engine.workflow_version v
                  ON v.sub_account_id = h.sub_account_id AND v.account_id = h.account_id AND v.id = h.workflow_version_id
                WHERE h.sub_account_id = u.sub_account_id AND h.account_id = u.account_id AND h.enrollment_id = u.enrollment_id LIMIT 1) AS step_id
         FROM engine.unknown_outcome u
        WHERE u.account_id = $1 AND ($2::uuid IS NULL OR u.sub_account_id = $2)
        ORDER BY u.send_started_at DESC LIMIT 1000",
                &[account.clone(), sub_account.clone()],
            )
            .await?;
        for r in &rows {
            let mut unknown = item(r.string("enrollment_id"), OperationsKind::UnknownOutcome, r.str("sub_account_id"), r.string("purpose"), since_of(r, "send_started_at"));
            unknown.step_id = r.str("step_id");
            unknown.provider_ref = r.str("ref");
            unknown.provider_status = Some(r.str("resolution").unwrap_or_else(|| "The provider has not said whether it went; it is not sent again.".to_owned()));
            items.push(unknown);
        }
    }
    if want(OperationsKind::PausedSender) {
        let rows = migrator
            .query(
                "SELECT sub_account_id, channel, sender_id, status, since FROM engine.paused_sender
        WHERE account_id = $1 AND resumed_at IS NULL AND ($2::uuid IS NULL OR sub_account_id = $2)
        ORDER BY since DESC LIMIT 1000",
                &[account.clone(), sub_account.clone()],
            )
            .await?;
        for r in &rows {
            let mut paused = item(r.string("sender_id"), OperationsKind::PausedSender, r.str("sub_account_id"), r.string("channel"), since_of(r, "since"));
            paused.provider_ref = r.str("sender_id");
            paused.provider_status = r.str("status");
            items.push(paused);
        }
    }
    if want(OperationsKind::Job) && filter.sub_account_id.is_none() {
        let rows = migrator
            .query(
                &format!(
                    "SELECT j.id, j.kind, j.status, j.created_at AS since,
              count(*) FILTER (WHERE i.status = 'failed')::int AS failed, count(*) FILTER (WHERE i.status = 'skipped')::int AS skipped,
              count(*) FILTER (WHERE i.status = 'pending')::int AS waiting,
              (j.status = 'running' AND j.updated_at < now() - interval '{STUCK}') AS stuck
         FROM engine.jobs j JOIN engine.job_items i ON i.account_id = j.account_id AND i.job_id = j.id
        WHERE j.account_id = $1
        GROUP BY j.account_id, j.id
       HAVING j.status = 'stopped' OR count(*) FILTER (WHERE i.status = 'failed') > 0 OR (j.status = 'running' AND j.updated_at < now() - interval '{STUCK}')
        ORDER BY j.created_at DESC LIMIT 1000"
                ),
                std::slice::from_ref(&account),
            )
            .await?;
        for r in &rows {
            let state = if r.bool("stuck") == Some(true) { format!("running, no step for {STUCK}") } else { r.string("status") };
            let count = |column: &str| r.i64(column).unwrap_or(0);
            let mut job = item(r.string("id"), OperationsKind::Job, None, r.string("kind"), since_of(r, "since"));
            job.provider_status = Some(format!("{state}: {} failed, {} skipped, {} waiting", count("failed"), count("skipped"), count("waiting")));
            items.push(job);
        }
    }
    if want(OperationsKind::FailedEvent) {
        let rows = migrator
            .query(
                "SELECT sub_account_id, event_id, type, tool, tries, error, given_up_at FROM engine.failed_event
        WHERE account_id = $1 AND ($2::uuid IS NULL OR sub_account_id = $2)
        ORDER BY given_up_at DESC LIMIT 1000",
                &[account.clone(), sub_account.clone()],
            )
            .await?;
        for r in &rows {
            let error = r.value("error");
            let code = error.get("code").and_then(Value::as_str).unwrap_or("internal");
            let message = error.get("message").and_then(Value::as_str).unwrap_or("");
            let tries = r.value("tries");
            let tries = tries.as_i64().map_or_else(|| tries.to_string(), |n| n.to_string());
            let said = js::slice(&format!("Given up after {tries} tries: {code}: {message}"), 0, Some(500));
            let mut failed = item(r.string("event_id"), OperationsKind::FailedEvent, r.str("sub_account_id"), r.string("type"), since_of(r, "given_up_at"));
            failed.provider_ref = r.str("tool");
            failed.provider_status = Some(without_contact(&said));
            items.push(failed);
        }
    }
    items.sort_by(|a, b| b.since.cmp(&a.since));
    Ok(items)
}
