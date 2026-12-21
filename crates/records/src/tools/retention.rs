// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::{db_of, json_object, one, record_tool};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::types::Records;

const BATCH: i64 = 5_000;

async fn purge(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let keep_days = input.get("keepDays").cloned().unwrap_or(Value::Null);
    let found = one(db_of(&ctx)?, "SELECT public.activity_log_purge($1, $2) AS n", &[Param::from_value(&keep_days), Param::from(BATCH)]).await?;
    let removed = found.map_or(Value::from(0), |row| match row.value("n") {
        Value::Null => Value::from(0),
        n => n,
    });
    if removed.as_f64() == Some(0.0) {
        return Ok(kept(&ctx, json!({ "removed": 0 })));
    }
    ctx.activity.event(BusinessEventInput::new("activity-log.retention.purged", json_object(&json!({ "keepDays": keep_days, "count": removed }))));
    Ok(json!({ "removed": removed }))
}

pub fn tools(_records: &Arc<Records>) -> Vec<Tool> {
    let purge = record_tool(Tool {
        name: "activity-log.purge",
        title: "Remove Activity log entries past their retention",
        description: "For the platform's nightly retention run (retention.run) only: removes this Sub-account's Activity log entries older than the days it keeps them (90 at least), 5000 a run, by the database's clock. Entries about consent and payments stay. What is removed cannot be restored.",
        input: z::object([("kind", z::literal("activity-log")), ("keepDays", z::number().int().min(90).max(3650))]),
        output: z::object([("removed", z::number().int().nonnegative())]),
        tables: vec!["activity_log", "activity_log_lines"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Removed Activity log entries are gone for good."),
        principals: vec![PrincipalKind::System],
        purges: true,
        permission: Permission { module: "settings", action: RoleAction::ManageSettings },
        examples: vec![json!({ "kind": "activity-log", "keepDays": 365 })],
        handler: handler(purge),
        ..Tool::default()
    });
    vec![purge]
}
