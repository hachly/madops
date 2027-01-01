// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::JsonObject;
use madops_base::record::hooks::EntriesMoved;
use madops_base::record::{Place, Put, RecordMerge, RecordUndoTarget, Restored, UndoItem, db_of, find_records, invalid};
use serde_json::{Value, json};

use crate::calls::{CALL, call_facts};
use crate::store::{CallMatch, LoadOptions, Obj, load, lock_contact_calls, where_of};

pub const CALL_CONTACT: &str = "phone-call-contact";

async fn move_calls(db: &Db, place: &Place, calls: &[Obj], contact_id: &str, ctx: Option<&Ctx>) -> Result<(), Error> {
    if calls.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = calls.iter().map(|call| call.id.clone()).collect();
    db.query(
        "UPDATE phone.objects SET data = jsonb_set(data, '{contactId}', to_jsonb($4::text)), version = version + 1\n     WHERE account_id = $1 AND sub_account_id = $2 AND kind = 'call' AND id = ANY ($3::uuid[])",
        &[Param::from(place.account_id.as_str()), Param::from(place.sub_account_id.as_str()), Param::array(&ids), Param::from(contact_id)],
    )
    .await?;
    if let Some(ctx) = ctx {
        for call in calls {
            if call.deleted_at.is_none() {
                let mut moved = call.clone();
                moved.version = call.version + 1;
                moved.data.insert("contactId".into(), json!(contact_id));
                call_facts(ctx, db, Some(call), &moved).await?;
            }
        }
    }
    Ok(())
}

fn contact(id: Option<&Value>) -> JsonObject {
    let mut out = JsonObject::new();
    if let Some(id) = id {
        out.insert("contactId".into(), id.clone());
    }
    out
}

pub async fn follow_call_merge(ctx: Ctx, place: Place, merge: RecordMerge) -> Result<(), Error> {
    if merge.kind != "contact" {
        return Ok(());
    }
    let db = db_of(&ctx)?;
    let calls = lock_contact_calls(db, &place, CallMatch::ContactId(&merge.merged_id)).await?;
    move_calls(db, &place, &calls, &merge.kept_id, Some(&ctx)).await?;
    for call in &calls {
        let mut line = ChangeLine::new(
            CALL_CONTACT,
            call.id.clone(),
            Some(contact(Some(&json!(merge.merged_id)))),
            Some(contact(Some(&json!(merge.kept_id)))),
            Some(call.version),
            call.version + 1,
        );
        line.sub_account = LinePlace::of(Some(place.sub_account_id.clone()));
        ctx.activity.change(line);
    }
    Ok(())
}

pub async fn follow_moved_calls(ctx: Ctx, place: Place, moved: EntriesMoved) -> Result<(), Error> {
    let db = db_of(&ctx)?;
    for id in &moved.call_ids {
        let calls = lock_contact_calls(db, &place, CallMatch::CallId(id)).await?;
        let theirs: Vec<Obj> = calls.into_iter().filter(|call| call.data.get("contactId").and_then(Value::as_str) == Some(&moved.from_id)).collect();
        move_calls(db, &place, &theirs, &moved.to_id, Some(&ctx)).await?;
    }
    Ok(())
}

pub struct CallContactUndo;

#[async_trait]
impl RecordUndoTarget for CallContactUndo {
    fn after(&self) -> Vec<String> {
        vec!["contact".to_owned()]
    }

    fn judges_itself(&self) -> bool {
        true
    }

    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(lock_contact_calls(db, place, CallMatch::CallId(id)).await?.first().map(|call| call.version))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let Some(call) = load(db, &where_of(place), CALL, id, LoadOptions { lock: false, trash: true }).await? else {
            return Err(Error::other("The locked call disappeared while undoing its Contact merge."));
        };
        let contact_id = state.get("contactId");
        let from = was.and_then(|w| w.get("contactId"));
        let current = call.data.get("contactId");
        let before = contact(current);
        let Some(contact_id) = contact_id.and_then(Value::as_str) else {
            return Ok(Restored { version: call.version, also_changed: None, put: Some(Put { before: Some(before.clone()), after: Some(before) }) });
        };
        if current != from {
            return Ok(Restored { version: call.version, also_changed: None, put: Some(Put { before: Some(before.clone()), after: Some(before) }) });
        }
        move_calls(db, place, std::slice::from_ref(&call), contact_id, ctx).await?;
        Ok(Restored { version: call.version + 1, also_changed: None, put: Some(Put { before: Some(before), after: Some(contact(Some(&json!(contact_id)))) }) })
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        let ids: Vec<String> = items.iter().map(|item| item.record_id.clone()).collect();
        let rows = db
            .query(
                "SELECT DISTINCT data ->> 'contactId' AS contact_id FROM phone.objects\n       WHERE account_id = $1 AND sub_account_id = $2 AND kind = 'call' AND id = ANY ($3::uuid[])\n         AND deleted_at IS NULL AND data ->> 'contactId' IS NOT NULL",
                &[Param::from(place.account_id.as_str()), Param::from(place.sub_account_id.as_str()), Param::array(&ids)],
            )
            .await?;
        let contact_ids: Vec<String> = rows.iter().map(|row| row.string("contact_id")).collect();
        let contacts = find_records(db, place, &contact_ids, false).await?;
        if contact_ids.iter().any(|id| contacts.get(id).is_none_or(|found| found.deleted_at.is_some())) {
            return Err(invalid("entryId", "A Contact this merge would put a call back on is still in the trash. Restore the Contact first.").into());
        }
        Ok(())
    }
}
