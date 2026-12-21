// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::error::Error;
use madops_base::kit::purge_trash;
use madops_base::record::{EXAMPLE_ID, TRASH_PURGE_EVENT, TRASH_PURGE_TOOL, db_of, json_object, record_tool};
use madops_base::seams::engine::due_event;
use madops_base::shared::js::date_utc;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::types::Records;

const BATCH: i64 = 1_000;

async fn purge(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let no_later_than_the_database = date_utc(9999, 0, 1, 0, 0, 0);
    let ids = purge_trash(db_of(&ctx)?, no_later_than_the_database, BATCH).await?;
    if ids.is_empty() {
        return Ok(kept(&ctx, json!({ "purged": 0 })));
    }
    ctx.activity.event(BusinessEventInput::new("records.trash.purged", json_object(&json!({ "recordIds": ids }))));
    Ok(json!({ "purged": ids.len() }))
}

pub fn tools(_records: &Arc<Records>) -> Vec<Tool> {
    let purge = record_tool(Tool {
        name: TRASH_PURGE_TOOL,
        title: "Purge the trash",
        description: "For the platform's timers only: purges, for good, the Records of any kind that went to this Sub-account's trash 30 days ago or more, with their notes, files, links and everything else that belongs to them, 1000 a run. Opt-outs and financial records stay. Nothing purged can be restored.",
        input: due_event(),
        output: z::object([("purged", z::number().int().nonnegative())]),
        tables: vec!["records"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Purged Records are gone for good."),
        principals: vec![PrincipalKind::System],
        purges: true,
        permission: Permission { module: "contacts", action: RoleAction::Delete },
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": TRASH_PURGE_EVENT, "recordKind": null, "recordId": null, "data": {}, "activityId": null, "occurredAt": "2027-02-04T00:00:00.000Z" })],
        handler: handler(purge),
        ..Tool::default()
    });
    vec![purge]
}
