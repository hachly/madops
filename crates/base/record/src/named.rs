// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use indexmap::IndexMap;
use madops_base_core::context::Ctx;
use madops_base_core::db::Param;
use madops_base_core::error::Error;
use madops_base_core::tool::RoleAction;

use crate::access::{contact_sight, may_do_to_record, reads_contacts};
use crate::hooks::{hooks_of, seen_ids};
use crate::kinds::{record_names, resolve_kind};
use crate::state::{RecordInfo, find_records};
use crate::util::{Place, db_of, rows, text};

pub struct NamedRecord {
    pub kind: String,
    pub word: String,
    pub name: Option<String>,
    pub seen: bool,
}

pub async fn names_shown(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<IndexMap<String, String>, Error> {
    let db = db_of(ctx)?;
    let mut names = record_names(db, &place.sub_account_id, ids, Some(&ctx.visibility)).await?;
    if !ids.is_empty() && !reads_contacts(ctx, place).await? {
        let people = rows(db, "SELECT id FROM records WHERE sub_account_id = $1 AND id = ANY ($2::uuid[]) AND kind = 'contact'", &[text(&place.sub_account_id), Param::array(ids)]).await?;
        let people: Vec<String> = people.iter().map(|r| r.string("id")).collect();
        names.extend(record_names(db, &place.sub_account_id, &people, Some(&contact_sight(ctx, place).await?)).await?);
    }
    Ok(names)
}

pub async fn spoken_names(ctx: &Ctx, place: &Place, seen: &[RecordInfo]) -> Result<HashMap<String, String>, Error> {
    let ids: Vec<String> = seen.iter().map(|r| r.id.clone()).collect();
    let mut names = names_shown(ctx, place, &ids).await?;
    let mut by_kind: IndexMap<&str, Vec<String>> = IndexMap::new();
    for record in seen {
        by_kind.entry(&record.kind).or_default().push(record.id.clone());
    }
    let mut out = HashMap::new();
    for (kind, ids) in by_kind {
        let unnamed = format!("this {}", resolve_kind(db_of(ctx)?, place, kind).await?.word);
        if let Some(resolve) = hooks_of(kind).and_then(|h| h.notification_names.clone()) {
            names.extend(resolve(ctx.clone(), place.clone(), ids.clone()).await?);
        }
        for id in ids {
            if let Some(name) = names.get(&id).filter(|name| !name.is_empty() && **name != unnamed) {
                out.insert(id, name.clone());
            }
        }
    }
    Ok(out)
}

pub async fn named_records(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<HashMap<String, NamedRecord>, Error> {
    let found: Vec<RecordInfo> = find_records(db_of(ctx)?, place, ids, false).await?.values().cloned().collect();
    let mut visible = seen_ids(ctx, place, &found).await?;
    let mut words: HashMap<String, String> = HashMap::new();
    for record in &found {
        if words.contains_key(&record.kind) {
            continue;
        }
        let spec = resolve_kind(db_of(ctx)?, place, &record.kind).await?;
        if !may_do_to_record(ctx, place, &spec.module, RoleAction::View).await? {
            visible.retain(|id| !found.iter().any(|r| r.id == *id && r.kind == record.kind));
        }
        words.insert(record.kind.clone(), spec.word.clone());
    }
    let seen: Vec<RecordInfo> = found.iter().filter(|r| visible.contains(&r.id)).cloned().collect();
    let mut names = spoken_names(ctx, place, &seen).await?;
    Ok(found
        .into_iter()
        .map(|r| {
            let named = NamedRecord { word: words.get(&r.kind).cloned().unwrap_or_default(), name: names.remove(&r.id), seen: visible.contains(&r.id), kind: r.kind };
            (r.id, named)
        })
        .collect())
}
