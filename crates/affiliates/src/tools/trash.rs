// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::{db_of, place_of, record_tool, rows};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler, WhenPaused};
use madops_base::z;
use serde_json::{Value, json};

use crate::store::{MODULE, place_params, with_place};
use crate::tools::commissions::{commission_saved, load_commissions};

const PURGED: &str = "records.trash.purged";

async fn apply(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let due = rows(
        db,
        "SELECT c.id FROM affiliate_commissions c
          WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.status = 'earned' AND c.payout_id IS NULL
            AND NOT EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = c.sub_account_id AND r.account_id = c.account_id AND r.id = c.affiliate_id)
          ORDER BY c.id FOR UPDATE OF c",
        &place_params(&place),
    )
    .await?;
    if due.is_empty() {
        return Ok(kept(&ctx, json!({ "voided": 0 })));
    }
    let ids: Vec<String> = due.iter().map(|r| r.string("id")).collect();
    let before: HashMap<String, _> = load_commissions(db, &place, &ids).await?.into_iter().map(|c| (c.id.clone(), c)).collect();
    db.query("UPDATE affiliate_commissions SET status = 'void' WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &with_place(&place, vec![Param::array(&ids)])).await?;
    for c in load_commissions(db, &place, &ids).await? {
        commission_saved(&ctx, &c, before.get(&c.id));
    }
    Ok(json!({ "voided": ids.len() }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "affiliates.trash.apply",
        title: "Void what purged affiliates were owed",
        description: "The platform's own job on each purge of the trash: commissions of affiliates whose Record is purged, earned and in no payout, are void (kept, owed to no one), each logged. It reads which affiliates are purged from the database, never from the event.",
        input: madops_base::event_jobs::event_job_input(),
        output: z::object([("voided", z::number().int())]),
        tables: vec!["affiliate_commissions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A purged affiliate never comes back, so what they were owed cannot be paid."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        on_events: vec![PURGED],
        when_paused: Some(WhenPaused::Hold),
        examples: vec![json!({ "eventId": "00000000-0000-7000-8000-000000000000", "type": PURGED, "recordKind": null, "recordId": null })],
        handler: handler(apply),
        ..Tool::default()
    })]
}
