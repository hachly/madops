// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::define::record_tool;
use madops_base::record::util::place_of;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::schemas::instant;
use crate::store::db_of;
use crate::tools::appointments::{NO_DATE, WAITS};
use crate::tools::common::MODULE;

const BATCH: i64 = 5_000;

static DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "For the platform's nightly retention run (retention.run) only: clears the step history of this Sub-account's Enrollments that ended before the time given, unless one is to go on once its date is filled in or comes, and the engine's record of steps finished more than the days kept (30 at least), {BATCH} a run, and the saved points of drafts, the Account's own Workflows included, that are past their 30 days. The Enrollments stay, with how they ended. What is removed cannot be restored."
    )
});

async fn purge(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let before = input.get("before").and_then(Value::as_str).unwrap_or("").to_owned();
    let cleared = db
        .query(
            &format!(
                "UPDATE workflow_enrollments e SET log = '[]'::jsonb
          WHERE (e.sub_account_id, e.account_id, e.id) IN (
            SELECT sub_account_id, account_id, id FROM workflow_enrollments
             WHERE sub_account_id = $1 AND account_id = $2 AND ended_at IS NOT NULL AND ended_at < $3::timestamptz AND log <> '[]'::jsonb AND NOT log @> $4::jsonb AND end_reason IS DISTINCT FROM $5
             LIMIT {BATCH} FOR UPDATE SKIP LOCKED)
          RETURNING e.id"
            ),
            &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(&before), Param::json(&json!([{ WAITS: true }])), Param::from(NO_DATE)],
        )
        .await?;
    let keep_days = input.get("keepDays").and_then(Value::as_f64).map(|d| (d as i64).to_string()).unwrap_or_default();
    let steps = db.query("SELECT engine.history_purge($1, $2) AS n", &[Param::from(keep_days), Param::from(BATCH.to_string())]).await?.first().and_then(|r| r.i64("n")).unwrap_or(0);
    let points = db.query("SELECT public.workflow_draft_points_purge() AS n", &[]).await?.first().and_then(|r| r.i64("n")).unwrap_or(0);
    let removed = cleared.len() as i64 + steps + points;
    if removed == 0 {
        return Ok(kept(&ctx, json!({ "removed": 0 })));
    }
    let mut data = Map::new();
    data.insert("before".into(), json!(before));
    data.insert("enrollments".into(), json!(cleared.len()));
    data.insert("steps".into(), json!(steps));
    data.insert("points".into(), json!(points));
    ctx.activity.event(BusinessEventInput::new("workflows.history.purged", data));
    Ok(json!({ "removed": removed }))
}

pub fn tools() -> Vec<Tool> {
    let purge_tool = record_tool(Tool {
        name: "workflows.history.purge",
        title: "Remove workflow history past its retention",
        description: DESCRIPTION.as_str(),
        input: z::object([("kind", z::literal("workflow-history")), ("before", instant()), ("keepDays", z::number().int().min(30).max(3650))]),
        output: z::object([("removed", z::number().int().nonnegative())]),
        tables: vec!["workflow_enrollments", "workflow_draft_points"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Removed workflow history is gone for good."),
        principals: vec![PrincipalKind::System],
        purges: true,
        permission: Permission { module: MODULE, action: RoleAction::Delete },
        examples: vec![json!({ "kind": "workflow-history", "before": "2026-01-01T00:00:00.000Z", "keepDays": 90 })],
        handler: handler(purge),
        ..Tool::default()
    });
    vec![purge_tool]
}
