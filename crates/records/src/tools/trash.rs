// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::kit::purge_trash;
use madops_base::record::{EXAMPLE_ID, TRASH_PURGE_EVENT, TRASH_PURGE_TOOL, db_of, json_object, place_of, record_tool};
use madops_base::seams::engine::due_event;
use madops_base::shared::js::date_utc;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::types::Records;

const BATCH: i64 = 1_000;

const GOES: &str = "(SELECT id FROM records WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at < now() - tenancy.trash_time())";

async fn keep_for_others(db: &Db, here: &[Param]) -> Result<(), Error> {
    db.execute(
        &format!(
            "WITH kept AS (
               SELECT DISTINCT ON (f.id) f.id, o.id AS record_id FROM record_files f
                 JOIN record_note_records n ON n.sub_account_id = f.sub_account_id AND n.account_id = f.account_id AND n.note_id = f.note_id
                 JOIN records o ON o.sub_account_id = n.sub_account_id AND o.account_id = n.account_id AND o.id = n.record_id
                WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.record_id IN {GOES} AND o.id NOT IN {GOES}
                ORDER BY f.id, o.deleted_at DESC NULLS FIRST, o.id)
             UPDATE record_files f SET record_id = kept.record_id FROM kept WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = kept.id"
        ),
        here,
    )
    .await?;
    db.execute(
        &format!(
            "WITH RECURSIVE held AS (
               SELECT x.record_id, x.folder_id FROM (
                 SELECT record_id, folder_id FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND folder_id IS NOT NULL
                 UNION SELECT record_id, parent_id FROM record_file_folders WHERE sub_account_id = $1 AND account_id = $2 AND parent_id IS NOT NULL) x
                WHERE x.record_id NOT IN {GOES}
               UNION
               SELECT h.record_id, d.parent_id FROM held h
                 JOIN record_file_folders d ON d.sub_account_id = $1 AND d.account_id = $2 AND d.id = h.folder_id
                WHERE d.parent_id IS NOT NULL AND d.record_id IN {GOES}),
             kept AS (SELECT DISTINCT ON (folder_id) folder_id, record_id FROM held ORDER BY folder_id, record_id)
             UPDATE record_file_folders d SET record_id = kept.record_id FROM kept
              WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.id = kept.folder_id AND d.record_id IN {GOES}"
        ),
        here,
    )
    .await?;
    db.execute(
        &format!(
            "SELECT f.id FROM record_files f WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.record_id IN {GOES}
                AND EXISTS (SELECT 1 FROM record_files c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.original_id = f.id) ORDER BY f.id FOR UPDATE OF f"
        ),
        here,
    )
    .await?;
    db.execute(
        &format!(
            "WITH heir AS (
               SELECT DISTINCT ON (f.id) f.id AS gone, c.id FROM record_files f
                 JOIN record_files c ON c.sub_account_id = f.sub_account_id AND c.account_id = f.account_id AND c.original_id = f.id
                WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.record_id IN {GOES} AND c.record_id NOT IN {GOES}
                ORDER BY f.id, c.created_at, c.id)
             UPDATE record_files c SET original_id = nullif(heir.id, c.id) FROM heir WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.original_id = heir.gone"
        ),
        here,
    )
    .await?;
    Ok(())
}

async fn files_that_stay(db: &Db, here: &[Param]) -> Result<i64, Error> {
    let found = db.query_opt(&format!("SELECT count(*) AS n FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND record_id NOT IN {GOES}"), here).await?;
    Ok(found.and_then(|row| row.i64("n")).unwrap_or(0))
}

async fn purge(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let here = [Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())];
    keep_for_others(db, &here).await?;
    let before = files_that_stay(db, &here).await?;
    let no_later_than_the_database = date_utc(9999, 0, 1, 0, 0, 0);
    let ids = purge_trash(db, no_later_than_the_database, BATCH).await?;
    let lost = before - files_that_stay(db, &here).await?;
    if lost > 0 {
        return Err(Error::other(format!("the purge would take {lost} files of Records that stay, so it took nothing")));
    }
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
        description: "For the platform's timers only: purges, for good, the Records of any kind that went to this Sub-account's trash 90 days ago or more, with their notes, files, links and everything else that belongs to them, 1000 a run. Opt-outs and financial records stay. Nothing purged can be restored.",
        input: due_event(),
        output: z::object([("purged", z::number().int().nonnegative())]),
        tables: vec!["records", "record_files", "record_file_folders"],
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
