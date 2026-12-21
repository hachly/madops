// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::context::Ctx;
use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::ids::new_id;
use madops_base_core::json::iso_ms;
use madops_base_core::params;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::control::object_param;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
    Running,
    Paused,
    Stopped,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobItemStatus {
    Pending,
    Done,
    Failed,
    Skipped,
}

impl JobItemStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobItem {
    pub sub_account_id: String,
    pub position: i64,
    pub status: JobItemStatus,
    pub reason: Option<String>,
    pub result: Value,
    pub finished_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub kind: String,
    pub status: JobStatus,
    pub attempt: i64,
    pub retry_of: Option<String>,
    pub entry_id: String,
    pub data: Value,
    pub created_at: String,
    pub finished_at: Option<String>,
    pub items: Vec<JobItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobPermission {
    pub module: String,
    pub action: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StartJob {
    pub kind: String,
    pub started_by: String,
    pub permission: JobPermission,
    pub step_tool: String,
    pub sub_account_ids: Vec<String>,
    pub data: Option<Map<String, Value>>,
    pub retry_of: Option<String>,
    pub id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartedJob {
    pub id: String,
    pub attempt: i64,
}

const NOT_RUNNING: &str = "PJ001";

fn db_of(ctx: &Ctx) -> Result<&Db, Error> {
    ctx.db.as_ref().ok_or_else(|| Error::other("a job is started and stepped in a tool call with a database"))
}

pub async fn start_job(ctx: &Ctx, job: &StartJob) -> Result<StartedJob, Error> {
    let db = db_of(ctx)?;
    let id = job.id.clone().unwrap_or_else(new_id);
    let rows = db
        .query(
            "SELECT engine.job_start($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::uuid[], $12) AS attempt",
            &[
                id.as_str().into(),
                job.kind.as_str().into(),
                job.step_tool.as_str().into(),
                job.started_by.as_str().into(),
                ctx.activity.entry_id().into(),
                ctx.surface.as_str().into(),
                ctx.tenant.permission_version.into(),
                job.permission.module.as_str().into(),
                job.permission.action.as_str().into(),
                job.data.as_ref().map_or_else(|| Param::Text("{}".into()), object_param),
                Param::array(&job.sub_account_ids),
                job.retry_of.as_deref().into(),
            ],
        )
        .await?;
    if let (true, Some(approval_id)) = (ctx.approved, &ctx.approval_id) {
        db.query("SELECT engine.job_approved($1, $2)", params![id.as_str(), approval_id.as_str()]).await?;
    }
    let attempt = rows.first().and_then(|row| row.i64("attempt")).unwrap_or(1);
    Ok(StartedJob { id, attempt })
}

const JOB_COLUMNS: &str = "id, kind, status, attempt, retry_of, entry_id, data, created_at, finished_at";

fn job_status(text: &str) -> JobStatus {
    match text {
        "paused" => JobStatus::Paused,
        "stopped" => JobStatus::Stopped,
        "finished" => JobStatus::Finished,
        _ => JobStatus::Running,
    }
}

fn item_status(text: &str) -> JobItemStatus {
    match text {
        "done" => JobItemStatus::Done,
        "failed" => JobItemStatus::Failed,
        "skipped" => JobItemStatus::Skipped,
        _ => JobItemStatus::Pending,
    }
}

fn job_of(row: &Row, items: &[Row]) -> Job {
    let mut mine: Vec<&Row> = items.iter().filter(|i| i.string("job_id") == row.string("id")).collect();
    mine.sort_by(|a, b| a.f64("position").unwrap_or(0.0).total_cmp(&b.f64("position").unwrap_or(0.0)));
    Job {
        id: row.string("id"),
        kind: row.string("kind"),
        status: job_status(&row.string("status")),
        attempt: row.i64("attempt").unwrap_or(0),
        retry_of: row.str("retry_of"),
        entry_id: row.string("entry_id"),
        data: row.value("data"),
        created_at: row.ms("created_at").map(iso_ms).unwrap_or_default(),
        finished_at: row.ms("finished_at").map(iso_ms),
        items: mine
            .into_iter()
            .map(|i| JobItem {
                sub_account_id: i.string("sub_account_id"),
                position: i.i64("position").unwrap_or(0),
                status: item_status(&i.string("status")),
                reason: i.str("reason"),
                result: i.value("result"),
                finished_at: i.ms("finished_at").map(iso_ms),
            })
            .collect(),
    }
}

pub async fn read_jobs(db: &Db, ids: &[String]) -> Result<Vec<Job>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let jobs = db.query(&format!("SELECT {JOB_COLUMNS} FROM engine.jobs WHERE id = ANY ($1::uuid[])"), params![ids]).await?;
    let found: Vec<String> = jobs.iter().map(|j| j.string("id")).collect();
    let items = db.query("SELECT job_id, sub_account_id, position, status, reason, result, finished_at FROM engine.job_items WHERE job_id = ANY ($1::uuid[])", params![found]).await?;
    Ok(ids.iter().filter_map(|id| jobs.iter().rev().find(|j| &j.string("id") == id).map(|j| job_of(j, &items))).collect())
}

pub async fn read_job(db: &Db, id: &str) -> Result<Option<Job>, Error> {
    Ok(read_jobs(db, &[id.to_owned()]).await?.into_iter().next())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobStepInput {
    pub job_id: String,
    pub sub_account_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobStep {
    pub job: Job,
    pub item: JobItem,
}

pub async fn job_step(ctx: &Ctx, input: &JobStepInput) -> Result<Option<JobStep>, Error> {
    let Some(job) = read_job(db_of(ctx)?, &input.job_id).await? else { return Ok(None) };
    let Some(item) = job.items.iter().find(|i| i.sub_account_id == input.sub_account_id).cloned() else { return Ok(None) };
    if item.status != JobItemStatus::Pending || job.status != JobStatus::Running {
        return Ok(None);
    }
    Ok(Some(JobStep { job, item }))
}

#[derive(Clone, Debug, PartialEq)]
pub struct JobItemOutcome {
    pub job_id: String,
    pub sub_account_id: String,
    pub status: JobItemStatus,
    pub reason: Option<String>,
    pub result: Option<Map<String, Value>>,
}

pub async fn finish_job_item(ctx: &Ctx, outcome: &JobItemOutcome) -> Result<(), Error> {
    let db = db_of(ctx)?;
    db.query("SAVEPOINT job_item_finish", &[]).await?;
    let finished = db
        .query(
            "SELECT engine.job_item_finish($1, $2, $3, $4, $5)",
            &[
                outcome.job_id.as_str().into(),
                outcome.sub_account_id.as_str().into(),
                outcome.status.as_str().into(),
                outcome.reason.as_deref().into(),
                outcome.result.as_ref().map_or_else(|| Param::Text("{}".into()), object_param),
            ],
        )
        .await;
    match finished {
        Ok(_) => {
            db.query("RELEASE SAVEPOINT job_item_finish", &[]).await?;
            Ok(())
        }
        Err(error) => {
            db.query("ROLLBACK TO SAVEPOINT job_item_finish", &[]).await?;
            if error.code() == Some(NOT_RUNNING) {
                return Err(ToolError::new(ErrorCode::InvalidInput, "This job was paused or stopped before this Sub-account was done, so it waits.").into());
            }
            Err(error.into())
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobAction {
    Pause,
    Resume,
    Stop,
}

impl JobAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Stop => "stop",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobControlled {
    pub was: JobStatus,
    pub became: JobStatus,
}

pub async fn control_job(ctx: &Ctx, id: &str, action: JobAction) -> Result<Option<JobControlled>, Error> {
    let db = db_of(ctx)?;
    db.query("SAVEPOINT job_control", &[]).await?;
    match db.query("SELECT was, became FROM engine.job_control($1, $2)", params![id, action.as_str()]).await {
        Ok(rows) => {
            db.query("RELEASE SAVEPOINT job_control", &[]).await?;
            Ok(rows.first().map(|row| JobControlled { was: job_status(&row.string("was")), became: job_status(&row.string("became")) }))
        }
        Err(error) => {
            db.query("ROLLBACK TO SAVEPOINT job_control", &[]).await?;
            if matches!(error.code(), Some("P0002" | "42501")) {
                return Ok(None);
            }
            Err(error.into())
        }
    }
}
