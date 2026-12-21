// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::{db_of, invalid, json_object, kept, one, place_of, record_tool, rows};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::schemas::instant;

const BATCH: i64 = 5_000;

async fn purge(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let kind = input.get("kind").and_then(Value::as_str).unwrap_or_default();
    let before = input.get("before").and_then(Value::as_str).unwrap_or_default();
    let removed: i64 = if kind == "message-bodies" {
        rows(
            db,
            &format!(
                "UPDATE email_messages m SET html = NULL, text = NULL, send_html = NULL, send_text = NULL, version = m.version + 1
            WHERE (m.sub_account_id, m.account_id, m.id) IN (
              SELECT sub_account_id, account_id, id FROM email_messages
               WHERE sub_account_id = $1 AND account_id = $2 AND coalesce(sent_at, created_at) < $3::timestamptz
                 AND (html IS NOT NULL OR text IS NOT NULL OR send_html IS NOT NULL OR send_text IS NOT NULL)
               LIMIT {BATCH} FOR UPDATE SKIP LOCKED)
            RETURNING m.id"
            ),
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(before)],
        )
        .await?
        .len() as i64
    } else {
        let Some(keep_days) = input.get("keepDays").and_then(Value::as_i64) else {
            return Err(invalid("keepDays", "Events are removed by the days they are kept, which the retention run gives.").into());
        };
        one(db, "SELECT public.email_events_purge($1, $2) AS n", &[Param::from(keep_days), Param::from(BATCH)]).await?.and_then(|r| r.value("n").as_i64()).unwrap_or(0)
    };
    if removed == 0 {
        return Ok(kept(&ctx, json!({ "removed": 0 })));
    }
    ctx.activity.event(BusinessEventInput::new("email.retention.purged", json_object(&json!({ "kind": kind, "before": before, "count": removed }))));
    Ok(json!({ "removed": removed }))
}

pub fn retention_tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "email.retention.purge",
        title: "Remove email bodies or events past their retention",
        description: "For the platform's nightly retention run (retention.run) only: removes from this Sub-account's email older than the time given its bodies, or its delivery, open and click events, 5000 a run. Bounces, complaints and unsubscribes stay. What is removed cannot be restored.",
        input: z::object([
            ("kind", z::enumeration(&["message-bodies", "message-events"])),
            ("before", instant()),
            ("keepDays", z::number().int().min(90).max(3650).optional()),
        ]),
        output: z::object([("removed", z::number().int().nonnegative())]),
        tables: vec!["email_messages", "email_events"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Removed email bodies and events are gone for good."),
        principals: vec![PrincipalKind::System],
        purges: true,
        permission: Permission { module: "conversations", action: RoleAction::Delete },
        examples: vec![json!({ "kind": "message-bodies", "before": "2026-01-01T00:00:00.000Z" })],
        handler: handler(purge),
        ..Tool::default()
    })]
}
