// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::kit::event_job_input;
use madops_base::record::util::EXAMPLE_ID;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, WhenPaused, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::enrollments::{step_errors, take_enrollment};
use crate::store::db_of;
use crate::tools::common::{MODULE, workflow_tool};
use crate::tools::failures::tell_owner;

pub const GROUP_TOOL: &str = "records.bulk.start";
const JOB_READ: &str = "records.bulk.get";
const ENDED: &str = "records.bulk.ended";

async fn job_of(ctx: &Ctx, id: &str, results: bool) -> Result<Option<Value>, Error> {
    match ctx.tools().call(JOB_READ, json!({ "id": id, "results": results })).await? {
        CallResult::Ok { data, .. } => Ok(Some(data)),
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        CallResult::Err(error) => Err(Error::Tool(error)),
    }
}

async fn failure_of(ctx: &Ctx, id: &str, job: &Value) -> Result<Option<String>, Error> {
    if job["status"] != "finished" {
        return Ok(None);
    }
    if job["waitingFor"]["kind"] == "ended" {
        return Ok(job["waitingFor"]["detail"].as_str().map(str::to_owned));
    }
    if job["done"].as_f64() != Some(0.0) || job["failed"].as_f64().is_none_or(|n| n == 0.0) {
        return Ok(None);
    }
    let read = job_of(ctx, id, true).await?.unwrap_or_default();
    let failed = read["results"].as_array().and_then(|all| all.iter().find(|one| one["outcome"] == "failed").and_then(|one| one["reason"].as_str()));
    Ok(Some(failed.unwrap_or("It worked for none of the Records chosen.").to_owned()))
}

async fn follow(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let nothing = || Ok(kept(&ctx, json!({ "failed": false })));
    let Some(job_id) = input["recordId"].as_str() else { return nothing() };
    let Some(job) = job_of(&ctx, job_id, false).await? else { return nothing() };
    let (true, Some(run)) = (job["source"]["module"] == MODULE, job["source"]["id"].as_str()) else { return nothing() };
    let Some(reason) = failure_of(&ctx, job_id, &job).await? else { return nothing() };
    let db = db_of(&ctx)?;
    let Some(row) = take_enrollment(db, &ctx.tenant.account_id, run, |_| async { Ok(false) }, None).await? else { return nothing() };
    let Some(at) = row.log.iter().rposition(|entry| entry["output"]["id"] == job_id && entry["outcome"] == "done") else { return nothing() };
    let mut log = row.log.clone();
    log[at]["outcome"] = json!("failed");
    log[at]["reason"] = json!(reason);
    db.query(
        "UPDATE workflow_enrollments SET log = $4, row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id), Param::json(&Value::Array(log.clone()))],
    )
    .await?;
    step_errors(&ctx, &row, &row.log, &log);
    tell_owner(&ctx, &row, &row.log, &log).await?;
    let out = json!({ "failed": true });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

pub fn tools() -> Vec<Tool> {
    vec![workflow_tool(Tool {
        name: "workflows.enrollments.group-actions.follow",
        title: "Follow a workflow's group action to its end",
        description: "The platform's own job, once a bulk job a workflow's step started has ended: when it stopped before its end, or worked for none of the Records chosen, the step's entry in the Enrollment's log becomes failed with the reason, is counted so, and Needs attention says so. It reads the job as it stands, so told twice it changes nothing more.",
        input: event_job_input(),
        output: z::object([("failed", z::boolean())]),
        tables: vec!["workflow_enrollments", "workflow_attention"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("It only writes down how the group action ended; there is nothing to take back."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        on_events: vec![ENDED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![JOB_READ],
        copy: CopyRule::not_applicable("It acts on Enrollments, which are never copied."),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ENDED, "recordKind": "bulk-job", "recordId": EXAMPLE_ID })],
        handler: handler(follow),
        ..Tool::default()
    })]
}
