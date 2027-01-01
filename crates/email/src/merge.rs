// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::hooks::{EntriesMoved, RecordMerge};
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, db_of, rows};
use madops_base::seams::engine::move_send_contacts;
use madops_base::visibility::RecordVisibility;
use serde_json::Value;

use crate::objects::{EMAIL, load_row, log_change, version_of};

pub async fn follow_email_merge(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<(), Error> {
    if merge.kind != "contact" {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let before = rows(
        db,
        "SELECT * FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 ORDER BY id FOR UPDATE",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(merge.merged_id.as_str())],
    )
    .await?;
    if before.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = before.iter().map(|row| row.string("id")).collect();
    let moved = rows(
        db,
        "UPDATE email_messages SET contact_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) RETURNING *",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&ids), Param::from(merge.kept_id.as_str())],
    )
    .await?;
    let after: HashMap<String, usize> = moved.iter().enumerate().map(|(i, row)| (row.string("id"), i)).collect();
    for row in &before {
        if let Some(&i) = after.get(&row.string("id")) {
            log_change(ctx, &EMAIL, Some(row), &moved[i]);
        }
    }
    let moved_ids: Vec<String> = moved.iter().map(|row| row.string("id")).collect();
    move_send_contacts(db, "email", &moved_ids, &merge.kept_id).await?;
    Ok(())
}

pub async fn follow_moved_emails(ctx: &Ctx, place: &Place, moved: &EntriesMoved) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let ids = rows(
        db,
        "UPDATE email_messages SET contact_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND message_id = ANY ($3::uuid[]) AND contact_id = $5 RETURNING id",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&moved.message_ids), Param::from(moved.to_id.as_str()), Param::from(moved.from_id.as_str())],
    )
    .await?;
    let ids: Vec<String> = ids.iter().map(|row| row.string("id")).collect();
    move_send_contacts(db, "email", &ids, &moved.to_id).await?;
    Ok(())
}

pub struct EmailUndo;

#[async_trait]
impl RecordUndoTarget for EmailUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_row(db, place, &EMAIL, record_id, true).await?.map(|row| version_of(&row.to_json())))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let Some(contact_id) = state.get("contact_id").and_then(Value::as_str) else {
            return Err(Error::other(format!("an email line names no Contact to put back ({record_id})")));
        };
        let updated = rows(
            db,
            "UPDATE email_messages SET contact_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(record_id), Param::from(contact_id)],
        )
        .await?;
        move_send_contacts(db, "email", &[record_id.to_owned()], contact_id).await?;
        Ok(Restored { version: updated.first().map_or(0, |row| version_of(&row.to_json())), ..Restored::default() })
    }

    async fn describe(&self, _db: &Db, _place: &Place, _record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        Ok(Some(String::new()))
    }
}
