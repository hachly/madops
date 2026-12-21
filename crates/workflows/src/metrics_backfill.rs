// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use madops_base::Platform;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Database, Param};
use madops_base::error::Error;
use madops_base::runtime::CallOptions;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, Permission, RoleAction, Surface, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::enrollments::{enrollment_events, find_enrollments};
use crate::store::{db_of, saved_event, scope_of};
use crate::tools::common::workflow_tool;

pub const METRICS_BACKFILL: &str = "workflows.metrics.backfill";

pub const BACKFILL_BEFORE: &str = "2026-11-23T00:00:00Z";

pub const BACKFILL_EVERY_MS: u64 = 60_000;

const ENROLLMENT_DAYS: i64 = 90;

static DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "For the platform's start-up job only: raises, once per Sub-account, the events Reporting counts workflows from for what was there before Workflows raised them: a workflow saved for each workflow here, and an Enrollment started (with its step errors) for each Enrollment started in the last {ENROLLMENT_DAYS} days. Test runs are left out. A second run does nothing."
    )
});

async fn backfill(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let account = Param::from(&scope.account_id);
    let sub = Param::from(scope.sub_account_id.clone());
    let done = db.query("SELECT 1 FROM activity_log WHERE account_id = $1 AND sub_account_id = $2 AND action = $3 LIMIT 1", &[account.clone(), sub.clone(), Param::from(METRICS_BACKFILL)]).await?;
    if !done.is_empty() {
        ctx.activity.keep();
        return Ok(json!({ "workflows": 0, "enrollments": 0 }));
    }
    let workflows = db.query("SELECT id, sub_account_id, status, created_at, deleted_at FROM workflows WHERE account_id = $1 AND sub_account_id = $2 ORDER BY created_at, id", &[account.clone(), sub.clone()]).await?;
    for row in &workflows {
        let sub_account_id = crate::store::opt_str(row, "sub_account_id");
        saved_event(&ctx, &row.string("id"), sub_account_id.as_deref(), &row.string("status"), &row.string("created_at"), crate::store::opt_str(row, "deleted_at").is_some());
    }
    let enrollments = find_enrollments(
        db,
        "e.account_id = $1 AND e.sub_account_id = $2 AND NOT e.test AND e.started_at >= now() - make_interval(days => $3) ORDER BY e.started_at, e.id",
        &[account, sub, Param::from(ENROLLMENT_DAYS.to_string())],
        false,
    )
    .await?;
    for row in &enrollments {
        enrollment_events(&ctx, None, row);
    }
    if workflows.is_empty() && enrollments.is_empty() {
        ctx.activity.keep();
    }
    Ok(json!({ "workflows": workflows.len(), "enrollments": enrollments.len() }))
}

pub fn tools() -> Vec<Tool> {
    let backfill_tool = workflow_tool(Tool {
        name: METRICS_BACKFILL,
        title: "Count existing workflows in Reporting",
        description: DESCRIPTION.as_str(),
        input: z::object([]),
        output: z::object([("workflows", z::number().int()), ("enrollments", z::number().int())]),
        tables: vec!["workflows", "workflow_enrollments"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("It only tells Reporting what is there; nothing changes."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: "workflows", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(backfill),
        ..Tool::default()
    });
    vec![backfill_tool]
}

static PASSED: AtomicBool = AtomicBool::new(false);

pub async fn backfill_once(platform: Platform) -> Result<(), Error> {
    if PASSED.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    backfill_pass(&platform).await
}

pub async fn backfill_pass(platform: &Platform) -> Result<(), Error> {
    let db = Database::borrow(&platform.database.migrator).await?;
    let places = db
        .query(
            "SELECT DISTINCT w.account_id, w.sub_account_id FROM workflows w
        WHERE w.sub_account_id IS NOT NULL AND w.created_at < $1::timestamptz
          AND tenancy.sub_account_live(w.account_id, w.sub_account_id)
          AND EXISTS (SELECT 1 FROM sub_accounts s WHERE s.account_id = w.account_id AND s.id = w.sub_account_id AND s.paused_at IS NULL)
          AND EXISTS (SELECT 1 FROM accounts c WHERE c.id = w.account_id AND c.closed_at IS NULL AND c.purged_at IS NULL)
          AND NOT EXISTS (SELECT 1 FROM activity_log a WHERE a.account_id = w.account_id AND a.sub_account_id = w.sub_account_id AND a.action = $2)",
            &[Param::from(BACKFILL_BEFORE), Param::from(METRICS_BACKFILL)],
        )
        .await?;
    drop(db);
    let mut failed: Vec<String> = Vec::new();
    for place in places {
        let account_id = place.string("account_id");
        let sub_account_id = place.string("sub_account_id");
        let tenant = TenantContext::new(account_id, Some(sub_account_id.clone()), Principal::new(PrincipalKind::System, "workflows.metrics-backfill"), 1);
        let mut call = CallOptions::new(tenant, Surface::Workflow);
        call.operation_id = Some(json!(format!("workflows-metrics-backfill-{sub_account_id}")));
        if let CallResult::Err(error) = platform.runtime().run(METRICS_BACKFILL, json!({}), call).await {
            failed.push(format!("{METRICS_BACKFILL} in {sub_account_id}: {}: {}", error.code.as_str(), error.message));
        }
    }
    if failed.is_empty() { Ok(()) } else { Err(Error::other(failed.join("\n"))) }
}
