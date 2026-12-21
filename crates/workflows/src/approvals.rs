// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::Row;
use serde_json::{Value, json};

use crate::store::opt_str;

pub const APPROVAL_KIND: &str = "workflow-approval-request";

#[derive(Clone, Debug, PartialEq)]
pub struct ApprovalRow {
    pub id: String,
    pub sub_account_id: String,
    pub workflow_id: String,
    pub enrollment_id: String,
    pub status: String,
    pub approver_ids: Value,
    pub subject: String,
    pub decided_by: Value,
    pub comment: Option<String>,
    pub expires_at: Option<String>,
    pub version: i64,
    pub step_id: String,
}

impl ApprovalRow {
    pub fn from_row(row: &Row) -> Self {
        ApprovalRow {
            id: row.string("id"),
            sub_account_id: row.string("sub_account_id"),
            workflow_id: row.string("workflow_id"),
            enrollment_id: row.string("enrollment_id"),
            status: row.string("status"),
            approver_ids: row.value("approver_ids"),
            subject: row.string("subject"),
            decided_by: row.value("decided_by"),
            comment: opt_str(row, "comment"),
            expires_at: opt_str(row, "expires_at"),
            version: row.i64("version").unwrap_or(0),
            step_id: row.string("step_id"),
        }
    }
}

pub const APPROVAL_COLUMNS: &str = "id, sub_account_id, workflow_id, enrollment_id, step_id, status, approver_ids, subject, decided_by, comment, expires_at, version";

pub fn approval_out(row: &ApprovalRow) -> Value {
    json!({
        "id": row.id,
        "workflowId": row.workflow_id,
        "enrollmentId": row.enrollment_id,
        "status": row.status,
        "approverIds": row.approver_ids,
        "subject": row.subject,
        "decidedBy": row.decided_by,
        "comment": row.comment,
    })
}

pub fn log_approval(ctx: &Ctx, before: Option<&ApprovalRow>, after: &ApprovalRow) {
    let mut line = ChangeLine::new(APPROVAL_KIND, after.id.clone(), before.and_then(|b| approval_out(b).as_object().cloned()), approval_out(after).as_object().cloned(), before.map(|b| b.version), after.version);
    line.sub_account = LinePlace::of(Some(after.sub_account_id.clone()));
    ctx.activity.change(line);
}
