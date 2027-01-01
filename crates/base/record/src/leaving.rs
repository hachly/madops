// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base_core::context::Ctx;
use madops_base_core::db::Db;
use madops_base_core::error::Error;
use madops_base_core::tool::BoxFuture;

use crate::fields::{FieldDef, LoadFields, load_fields};
use crate::hooks::{Given, GiveTo};
use crate::state::{SaveOptions, StateChange, find_records, lock_owner_change, record_lines, save_states};
use crate::util::Place;

const AT_ONCE: usize = 500;

#[derive(Clone, Copy, PartialEq)]
pub enum GiveAs {
    Owner,
    Follower,
}

pub async fn give_records(ctx: &Ctx, db: &Db, place: &Place, kind: &str, ids: &[String], to: &GiveTo, first: &HashMap<String, String>, give: GiveAs) -> Result<Given, Error> {
    let mut given = Given::default();
    let mut turn = 0;
    let defs = load_fields(db, place, Some(kind), LoadFields::default()).await?;
    let defs_of = move |_: String| {
        let defs = defs.clone();
        Box::pin(async move { Ok(defs) }) as BoxFuture<Result<Vec<FieldDef>, Error>>
    };
    for some in ids.chunks(AT_ONCE) {
        lock_owner_change(db, place, some).await?;
        let found = find_records(db, place, some, true).await?;
        let mut changes = Vec::new();
        for id in some {
            let Some(record) = found.get(id).filter(|r| r.owner_id.as_ref() == Some(&to.from) && r.deleted_at.is_none()) else { continue };
            let new = first.get(id).filter(|user| to.to.contains(user)).cloned().or_else(|| to.next(&mut turn));
            let mut next = record.shared();
            if give == GiveAs::Owner {
                next.owner_id = new.clone();
                given.add(new.as_deref(), kind);
            } else if let Some(new) = new.filter(|new| !next.follower_ids.contains(new)) {
                next.follower_ids.push(new);
            }
            changes.push(StateChange { record: record.clone(), next });
        }
        let lines = save_states(db, place, &changes, &defs_of, SaveOptions { owners: Some(false), ..SaveOptions::default() }).await?;
        record_lines(ctx, &lines, None);
    }
    Ok(given)
}
