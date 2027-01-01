// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::record::Place;
use madops_base::record::asked::unseen_ids;
use madops_base::record::util::EXAMPLE_ID;
use madops_base::seams::engine::move_enrollments_by_hand;
use madops_base::shared::hidden_addresses::hidden_addresses;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::approvals::{APPROVAL_COLUMNS, ApprovalRow, log_approval};
use crate::definition::steps_of;
use crate::enrollments::{enrollments_here, log_enrollment, log_entry, reasons_as_seen, step_runs_here, to_enrollment, withdraw_waits, without_kept_answer};
use crate::js::Obj;
use crate::schemas::{enrollment, id, key};
use crate::store::{db_of, invalid, not_found};
use crate::tools::common::{MODULE, workflow_tool};
use crate::tools::running::pinned_of;
use crate::tools::steps::waiting_at;

const NOT_COPIED: &str = "It acts on Enrollments, which are never copied.";

async fn move_enrollment(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let account = ctx.tenant.account_id.clone();
    let input_id = input.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let step_id = input.get("stepId").and_then(Value::as_str).unwrap_or("").to_owned();
    let found = enrollments_here(db, "e.account_id = $1 AND e.id = $2 AND NOT e.test FOR UPDATE OF e", &[Param::from(&account), Param::from(&input_id)], false, None).await?;
    let Some(row) = found.into_iter().next() else { return Err(not_found().into()) };
    let place = Place { sub_account_id: row.sub_account_id.clone(), account_id: row.account_id.clone() };
    if let Some(record_id) = &row.record_id
        && unseen_ids(&ctx, &place, std::slice::from_ref(record_id)).await?.contains(record_id)
    {
        return Err(not_found().into());
    }
    if row.status != "active" {
        return Err(invalid("id", "This Enrollment has ended, so it cannot be moved; enrol the Record in the workflow again to start it from the beginning.").into());
    }
    let pinned = pinned_of(db, &row).await?;
    let Some(target) = steps_of(&pinned.definition).into_iter().find(|s| s.get("id").and_then(Value::as_str) == Some(step_id.as_str())) else {
        return Err(invalid(
            "stepId",
            format!("Version {} of the workflow, which this Enrollment runs, has no step {step_id}; an Enrollment moves only to a step of the version it runs.", row.version),
        )
        .into());
    };
    let target_id = target.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let current = row.current_step_id.clone();
    if current.as_deref() == Some(target_id.as_str()) {
        return Ok(kept(&ctx, reasons_as_seen(to_enrollment(&row), &hidden_addresses(&ctx.visibility.hidden_fields))));
    }
    withdraw_waits(db, std::slice::from_ref(&row.id), "moved to another step").await?;
    let asked = db
        .query(
            &format!("SELECT {APPROVAL_COLUMNS} FROM workflow_approval_requests WHERE sub_account_id = $1 AND account_id = $2 AND enrollment_id = $3 AND status = 'waiting' FOR UPDATE"),
            &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id)],
        )
        .await?;
    for request in asked.iter().map(ApprovalRow::from_row) {
        let closed = db
            .query(
                &format!("UPDATE workflow_approval_requests SET status = 'expired', version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {APPROVAL_COLUMNS}"),
                &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&request.id)],
            )
            .await?;
        if let Some(closed) = closed.first().map(ApprovalRow::from_row) {
            log_approval(&ctx, Some(&request), &closed);
        }
    }
    let own = step_runs_here(db, &row.id);
    let moved = if own { vec![row.id.clone()] } else { move_enrollments_by_hand(db, std::slice::from_ref(&row.id), &target_id).await? };
    if moved.is_empty() {
        let mut error = ToolError::new(ErrorCode::OperationInProgress, "A step of this Enrollment is running right now, so it cannot be moved this moment. Try again in a few seconds.");
        error.retry_after_seconds = Some(5);
        return Err(error.into());
    }
    let mut log = row.log.clone();
    let name = match target.get("name") {
        None => target_id.clone(),
        Some(Value::String(n)) if n.is_empty() => target_id.clone(),
        Some(other) => crate::js::string(Some(other)),
    };
    let at = current.as_deref().and_then(|c| waiting_at(&log, c));
    match at {
        Some(at) => {
            let entry = log[at].clone();
            let going = if entry.get("messageId").is_some_and(|m| !m.is_null()) { " Its message had already been handed on and still goes; it is not sent again." } else { "" };
            let mut left = without_kept_answer(&entry).as_object().cloned().unwrap_or_default();
            left.insert("outcome".into(), json!("skipped"));
            left.insert("reason".into(), json!(format!("Left by hand: the Enrollment was moved to the step {name}.{going}")));
            log[at] = Value::Object(left);
        }
        None => log.push(log_entry(ctx.now(), current.as_deref(), "skipped", Some(&format!("Moved by hand: the Enrollment was moved to the step {name}.")), Obj::new())),
    }
    db.query(
        "UPDATE workflow_enrollments SET current_step_id = $4, waiting_on = NULL, log = $5, row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id), Param::from(&target_id), Param::json(&Value::Array(log))],
    )
    .await?;
    let Some(after) = enrollments_here(db, "e.account_id = $1 AND e.id = $2", &[Param::from(&account), Param::from(&row.id)], false, None).await?.into_iter().next() else {
        return Err(not_found().into());
    };
    log_enrollment(&ctx, Some(&row), &after);
    let shown = enrollments_here(db, "e.account_id = $1 AND e.id = $2", &[Param::from(&account), Param::from(&row.id)], true, None).await?.into_iter().next().unwrap_or(after);
    Ok(reasons_as_seen(to_enrollment(&shown), &hidden_addresses(&ctx.visibility.hidden_fields)))
}

pub fn tools() -> Vec<Tool> {
    let move_tool = workflow_tool(Tool {
        name: "workflows.enrollments.move",
        title: "Move an Enrollment to a step",
        description: "Use this to move one active Enrollment (id from workflows.enrollments.list) to a step of the workflow version it runs: it leaves the step it is at or waits at, and runs the step named at once (after a pause ends, when its workflow is paused). A message the step it left already handed on still goes; nothing is sent twice. Refused for an ended Enrollment, a step the version does not have, and while a step of it is running (try again in a moment); one already at the step named is kept as it is.",
        input: z::object([("id", id()), ("stepId", key())]),
        output: enrollment(),
        tables: vec!["workflow_enrollments", "workflow_approval_requests"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "id": EXAMPLE_ID, "stepId": "s2" })],
        handler: handler(move_enrollment),
        ..Tool::default()
    });
    vec![move_tool]
}
