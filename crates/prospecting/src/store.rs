// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{
    Place, RecordUndoTarget, Restored, SharedState, StateChange, db_of, default_owner, find_records, json_object, load_fields, lock_key, lock_records,
    not_found, one, place_of, require_staff, restore_state, row_snapshot, save_states, state_of, tags_by_ids, visible_record,
};
use madops_base::shared::js::{to_lower, trim};
use serde_json::{Value, json};

pub const KIND: &str = "prospect";
pub const DRAFT: &str = "prospect-draft";

pub fn event(ctx: &Ctx, name: &str, kind: &str, id: &str, data: Value) {
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(kind.into()),
        record_id: Some(id.into()),
        ..BusinessEventInput::new(name, json_object(&data))
    });
}

pub async fn with_ref(db: &Db, place: &Place, provider: &str, reference: &str) -> Result<Option<Row>, Error> {
    lock_key(db, &["prospects.ref", &place.sub_account_id, provider, reference]).await?;
    one(
        db,
        "SELECT p.id, p.name FROM prospects p JOIN records r ON r.sub_account_id = p.sub_account_id AND r.account_id = p.account_id AND r.id = p.id
        WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.source_provider = $3 AND p.source_ref = $4 AND r.deleted_at IS NULL LIMIT 1",
        params![&place.sub_account_id, &place.account_id, provider, reference],
    )
    .await
}

pub async fn named(db: &Db, place: &Place, name: &str, city: Option<&str>) -> Result<Option<Row>, Error> {
    let name = trim(name);
    let city = city.map(trim);
    lock_key(
        db,
        &["prospects.name", &place.sub_account_id, &to_lower(name), &to_lower(city.unwrap_or_default())],
    )
    .await?;
    one(db, "SELECT p.id, p.name FROM prospects p JOIN records r ON r.sub_account_id = p.sub_account_id AND r.account_id = p.account_id AND r.id = p.id
        WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.name_folded = lower($3) AND coalesce(p.city_folded, '') = lower(coalesce($4, '')) AND r.deleted_at IS NULL LIMIT 1",
        params![&place.sub_account_id, &place.account_id, name, city]).await
}

fn columns(place: &Place, id: &str, typed: &Value) -> Vec<Param> {
    let mut values = vec![Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(id)];
    for key in ["name", "category", "address", "city", "phone", "email", "website", "rating", "reviewCount"] {
        values.push(Param::from(&typed[key]));
    }
    for key in ["kind", "provider", "ref"] {
        values.push(Param::from(&typed["source"][key]));
    }
    values
}

pub async fn add(ctx: &Ctx, db: &Db, place: &Place, typed: Value, owner_id: Option<&str>) -> Result<String, Error> {
    if let Some(owner) = owner_id {
        require_staff(db, place, owner, "ownerId").await?;
    }
    let id = new_id();
    db.query(
        "INSERT INTO records (sub_account_id, account_id, kind, id) VALUES ($1, $2, 'prospect', $3)",
        params![&place.sub_account_id, &place.account_id, &id],
    )
    .await?;
    db.query("INSERT INTO prospects (sub_account_id, account_id, id, name, category, address, city, phone, email, website, rating, review_count, source_kind, source_provider, source_ref)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)", &columns(place, &id, &typed)).await?;
    db.query(
        "INSERT INTO record_state (sub_account_id, account_id, record_id, kind) VALUES ($1, $2, $3, 'prospect')",
        params![&place.sub_account_id, &place.account_id, &id],
    )
    .await?;
    let shared = SharedState {
        owner_id: owner_id.map(str::to_owned).or_else(|| default_owner(ctx)),
        ..Default::default()
    };
    let mut version = 1;
    if shared.owner_id.is_some() {
        let record = find_records(db, place, std::slice::from_ref(&id), true)
            .await?
            .shift_remove(&id)
            .ok_or_else(|| Error::other("a new prospect has no identity row"))?;
        let defs = load_fields(db, place, Some(KIND), Default::default()).await?;
        let changes = [StateChange { record, next: shared.clone() }];
        let lines = save_states(db, place, &changes, &|_| Box::pin(std::future::ready(Ok(defs.clone()))), Default::default()).await?;
        if let Some(line) = lines.first() {
            version = line.version_after;
        }
    }
    let mut snapshot = json_object(&typed);
    snapshot.extend(json_object(&state_of(&shared).to_json()));
    ctx.activity.change(ChangeLine::new(
        KIND,
        &id,
        None,
        Some(row_snapshot("public.prospects", &snapshot)),
        None,
        version,
    ));
    event(ctx, "prospects.created", KIND, &id, json!({"prospectId":id, "source":typed["source"]["kind"]}));
    Ok(id)
}

pub async fn read(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<Value>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let records = find_records(db, place, ids, false).await?;
    let found = db.query("SELECT id, name, category, address, city, phone, email, website, rating::text AS rating, review_count, source_kind, source_provider, source_ref, created_at
        FROM prospects WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
        params![&place.sub_account_id, &place.account_id, ids]).await?;
    let typed: HashMap<_, _> = found.into_iter().map(|r| (r.string("id"), r)).collect();
    let tag_ids = records
        .values()
        .flat_map(|r| r.tag_ids.iter().cloned())
        .collect::<madops_base::indexmap::IndexSet<_>>();
    let tags: HashMap<_, _> = tags_by_ids(db, place, &tag_ids.into_iter().collect::<Vec<_>>(), false)
        .await?
        .into_iter()
        .filter(|tag| tag.deleted_at.is_none())
        .map(|tag| (tag.id, tag.name))
        .collect();
    Ok(ids
        .iter()
        .filter_map(|id| {
            let record = records.get(id).filter(|r| r.kind == KIND)?;
            let row = typed.get(id)?;
            let names: Vec<_> = record.tag_ids.iter().filter_map(|tag| tags.get(tag)).collect();
            Some(json!({
                "id":id,"name":row.value("name"),"category":row.value("category"),"address":row.value("address"),
                "city":row.value("city"),"phone":row.value("phone"),"email":row.value("email"),"website":row.value("website"),
                "rating":row.f64("rating"),"reviewCount":row.value("review_count"),
                "source":{"kind":row.value("source_kind"),"provider":row.value("source_provider"),"ref":row.value("source_ref")},
                "ownerId":record.owner_id,"tags":names,"version":record.version,"createdAt":row.value("created_at")
            }))
        })
        .collect())
}

pub async fn visible(ctx: &Ctx, id: &str) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    if visible_record(ctx, &place, id, Default::default()).await?.kind != KIND {
        return Err(not_found().into());
    }
    read(db_of(ctx)?, &place, &[id.into()]).await?.pop().ok_or_else(|| not_found().into())
}

pub struct ProspectUndo;

#[async_trait]
impl RecordUndoTarget for ProspectUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(lock_records(db, place, &[id.into()]).await?.get(id).copied())
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _: Option<&Value>, _: Option<&Ctx>) -> Result<Restored, Error> {
        let record = find_records(db, place, &[id.into()], true)
            .await?
            .shift_remove(id)
            .ok_or_else(|| Error::other(format!("the prospect {id} is gone")))?;
        let next = if state.is_null() {
            let mut next = state_of(&record.shared());
            if next.deleted_at.is_none() {
                next.deleted_at = Some(iso_ms(database_now(db).await?));
            }
            next
        } else {
            if !state["name"].is_string() || state.get("source").is_none() {
                return Err(Error::other(format!("a prospect line of {id} holds no prospect")));
            }
            db.query("UPDATE prospects SET name = $4, category = $5, address = $6, city = $7, phone = $8, email = $9, website = $10, rating = $11, review_count = $12,
                source_kind = $13, source_provider = $14, source_ref = $15, updated_at = now()
                WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &columns(place, id, state)).await?;
            let mut next = SharedState::from_json(state);
            if state.get("ownerId").is_none() {
                next.owner_id = record.owner_id.clone();
            }
            if state["followerIds"].is_null() {
                next.follower_ids = record.follower_ids.clone();
            }
            if state["tagIds"].is_null() {
                next.tag_ids = record.tag_ids.clone();
            }
            if state["fields"].is_null() {
                next.fields = record.fields.clone();
            }
            next
        };
        Ok(Restored {
            version: restore_state(db, place, &record, &next).await?,
            ..Default::default()
        })
    }
}

pub struct DraftUndo;

#[async_trait]
impl RecordUndoTarget for DraftUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(
            db,
            "SELECT deleted_at IS NOT NULL AS deleted FROM prospect_drafts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
            params![&place.sub_account_id, &place.account_id, id],
        )
        .await?;
        Ok(row.map(|r| if r.bool("deleted") == Some(true) { 2 } else { 1 }))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _: Option<&Value>, _: Option<&Ctx>) -> Result<Restored, Error> {
        let deleted = state.is_null() || ((state.is_object() || state.is_array()) && state.get("deletedAt") != Some(&Value::Null));
        db.query("UPDATE prospect_drafts SET deleted_at = CASE WHEN $4 THEN coalesce(deleted_at, now()) ELSE NULL END WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![&place.sub_account_id, &place.account_id, id, deleted]).await?;
        Ok(Restored {
            version: if deleted { 2 } else { 1 },
            ..Default::default()
        })
    }
}
