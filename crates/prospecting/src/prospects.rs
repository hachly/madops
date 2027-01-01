// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::context::Ctx;
use madops_base::db::{Db, Row};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::list_query::Page;
use madops_base::params;
use madops_base::record::{Place, changed, db_of, invalid, one, place_of, seen_live_ids, unseen_ids};
use madops_base::shared::js::trim;
use serde_json::{Value, json};

use crate::provider::{SEARCH, lookup, provider, usage};
use crate::store::{self, DRAFT};

fn clean(value: &Value) -> Option<&str> {
    value.as_str().map(trim).filter(|s| !s.is_empty())
}

pub async fn search(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let limit = input["limit"].as_u64().unwrap_or(20) as usize;
    let query = json!({"category":input["category"],"city":input["city"],"limit":limit});
    let answer = lookup(&ctx, "search", query, "category").await?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let mut results: Vec<Value> = answer["results"]
        .as_array()
        .ok_or_else(|| Error::other("The provider returned no search results."))?
        .iter()
        .take(limit)
        .cloned()
        .collect();
    db.query(
        "DELETE FROM prospect_search_results WHERE sub_account_id = $1 AND account_id = $2 AND expires_at <= $3",
        params![&place.sub_account_id, &place.account_id, iso_ms(now)],
    )
    .await?;
    for hit in &results {
        let name = provider(&ctx).await?.name;
        db.query(
            "INSERT INTO prospect_search_results (sub_account_id, account_id, provider, ref, details, found_at, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (sub_account_id, account_id, provider, ref) DO UPDATE SET
                details = EXCLUDED.details, found_at = EXCLUDED.found_at, expires_at = EXCLUDED.expires_at",
            params![
                &place.sub_account_id,
                &place.account_id,
                name,
                &hit["ref"],
                hit,
                iso_ms(now),
                iso_ms(now + 86_400_000)
            ],
        )
        .await?;
    }
    let refs: Vec<_> = results.iter().map(|hit| hit["ref"].clone()).collect();
    let found = db
        .query(
            "SELECT p.id, p.source_ref FROM prospects p JOIN records r ON r.sub_account_id = p.sub_account_id AND r.account_id = p.account_id AND r.id = p.id
        WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.source_provider = $3 AND p.source_ref = ANY ($4::text[]) AND r.deleted_at IS NULL",
            params![&place.sub_account_id, &place.account_id, provider(&ctx).await?.name, Value::Array(refs)],
        )
        .await?;
    let ids: Vec<_> = found.iter().map(|r| r.string("id")).collect();
    let visible: HashSet<_> = seen_live_ids(&ctx, &place, &ids).await?.into_iter().collect();
    let existing: HashMap<_, _> = found
        .iter()
        .zip(ids)
        .filter(|(_, id)| visible.contains(id))
        .map(|(row, id)| (row.string("source_ref"), id))
        .collect();
    usage(&ctx, format!("prospecting:search:{}", new_id()), SEARCH)?;
    for hit in &mut results {
        hit["prospectId"] = json!(hit["ref"].as_str().and_then(|r| existing.get(r)));
    }
    Ok(json!({"provider":provider(&ctx).await?.name,"results":results}))
}

async fn duplicate(ctx: &Ctx, place: &Place, existing: Row, field: &str) -> Result<Value, Error> {
    let id = existing.string("id");
    let hidden = unseen_ids(ctx, place, std::slice::from_ref(&id)).await?;
    let message = if hidden.contains(&id) {
        "This business is a prospect already.".into()
    } else {
        format!("{} is a prospect already ({id}).", existing.string("name"))
    };
    Err(invalid(field, message).into())
}

pub async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let typed = if let Some(reference) = input["ref"].as_str() {
        let data = provider(&ctx).await?;
        let found = one(
            db,
            "SELECT details FROM prospect_search_results WHERE sub_account_id = $1 AND account_id = $2 AND provider = $3 AND ref = $4 AND expires_at > $5",
            params![&place.sub_account_id, &place.account_id, &data.name, reference, iso_ms(ctx.now())],
        )
        .await?
        .ok_or_else(|| invalid("ref", "That search result is unknown or more than a day old: search again, then add it."))?;
        let hit = found.value("details");
        if let Some(row) = store::with_ref(db, &place, &data.name, reference).await? {
            return duplicate(&ctx, &place, row, "ref").await;
        }
        json!({
            "name":hit["name"],"category":hit["category"],"address":hit["address"],"city":hit["city"],
            "phone":hit["phone"],"email":hit["email"],"website":hit["website"],"rating":hit["rating"],
            "reviewCount":hit["reviewCount"],"source":{"kind":"provider","provider":data.name,"ref":reference}
        })
    } else {
        let name = input["name"]
            .as_str()
            .ok_or_else(|| invalid("name", "Name the business, or add a search result by its ref."))?;
        let city = clean(&input["city"]);
        json!({
            "name":name,"category":clean(&input["category"]),"address":clean(&input["address"]),"city":city,
            "phone":clean(&input["phone"]),"email":clean(&input["email"]),"website":clean(&input["website"]),
            "rating":null,"reviewCount":null,"source":{"kind":"manual","provider":null,"ref":null}
        })
    };
    if let Some(row) = store::named(db, &place, typed["name"].as_str().unwrap_or_default(), typed["city"].as_str()).await? {
        let field = if input["ref"].is_string() { "ref" } else { "name" };
        return duplicate(&ctx, &place, row, field).await;
    }
    let id = store::add(&ctx, db, &place, typed, input["ownerId"].as_str()).await?;
    store::read(db, &place, std::slice::from_ref(&id))
        .await?
        .pop()
        .ok_or_else(|| Error::other(format!("prospect {id} vanished as it was made")))
}

pub async fn linked_contact(db: &Db, place: &Place, id: &str) -> Result<Option<String>, Error> {
    let row = one(db, "SELECT CASE WHEN l.from_id = $3 THEN l.to_id ELSE l.from_id END AS other FROM record_links l
        CROSS JOIN LATERAL (SELECT 1 FROM records r WHERE r.sub_account_id = l.sub_account_id AND r.account_id = l.account_id AND r.id = CASE WHEN l.from_id = $3 THEN l.to_id ELSE l.from_id END AND r.kind = 'contact' AND r.deleted_at IS NULL OFFSET 0) o
        WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.deleted_at IS NULL AND (l.from_id = $3 OR l.to_id = $3)
        ORDER BY l.created_at, l.id LIMIT 1", params![&place.sub_account_id,&place.account_id,id]).await?;
    Ok(row.and_then(|r| r.str("other")))
}

pub async fn shown(ctx: &Ctx, place: &Place, id: String) -> Result<Option<String>, Error> {
    let hidden = unseen_ids(ctx, place, std::slice::from_ref(&id)).await?;
    Ok((!hidden.contains(&id)).then_some(id))
}

pub async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input["id"].as_str().unwrap_or_default();
    let mut prospect = store::visible(&ctx, id).await?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact = match linked_contact(db, &place, id).await? {
        Some(contact) => shown(&ctx, &place, contact).await?,
        None => None,
    };
    let drafts = db
        .query(
            "SELECT id, prospect_id, channel, subject, body, created_at FROM prospect_drafts
        WHERE sub_account_id = $1 AND account_id = $2 AND prospect_id = $3 AND deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 100",
            params![&place.sub_account_id, &place.account_id, id],
        )
        .await?;
    prospect["drafts"] = Value::Array(
        drafts
            .iter()
            .map(|r| {
                json!({
                    "id":r.value("id"), "prospectId":r.value("prospect_id"), "channel":r.value("channel"),
                    "subject":r.value("subject"), "body":r.value("body"), "createdAt":r.value("created_at")
                })
            })
            .collect(),
    );
    prospect["contactId"] = json!(contact);
    Ok(prospect)
}

pub async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let visibility = &ctx.visibility;
    let page = Page::of(&input, 200);
    let mut found = db
        .query(
            "SELECT p.id FROM prospects p JOIN records r ON r.sub_account_id = p.sub_account_id AND r.account_id = p.account_id AND r.id = p.id
             WHERE p.sub_account_id = $1 AND p.account_id = $2 AND r.deleted_at IS NULL
               AND ($3::text IS NULL OR p.category_folded = lower($3)) AND ($4::text IS NULL OR p.city_folded = lower($4))
               AND (NOT $5::boolean OR r.id::text = ANY ($6::text[])
                 OR EXISTS (SELECT 1 FROM record_state s WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.record_id = r.id AND s.owner_id = $7::uuid)
                 OR EXISTS (SELECT 1 FROM record_followers f WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.record_id = r.id AND f.user_id = $7::uuid))
             ORDER BY r.created_at DESC, p.id DESC LIMIT $8 OFFSET $9",
            params![
                &place.sub_account_id,
                &place.account_id,
                clean(&input["category"]),
                clean(&input["city"]),
                visibility.only_assigned,
                visibility.record_ids.as_deref().unwrap_or_default(),
                if visibility.only_assigned { visibility.viewer_id.as_deref() } else { None },
                page.limit + 1,
                page.offset
            ],
        )
        .await?;
    let cursor = page.cursor_after(&mut found);
    let ids: Vec<_> = found.iter().map(|r| r.string("id")).collect();
    let ids = seen_live_ids(&ctx, &place, &ids).await?;
    let prospects = store::read(db, &place, &ids).await?;
    Ok(json!({"prospects":prospects, "cursor":cursor, "providerSearchAvailable":provider(&ctx).await?.available}))
}

pub async fn save_draft(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let prospect = input["prospectId"].as_str().unwrap_or_default();
    store::visible(&ctx, prospect).await?;
    let id = new_id();
    let now = iso_ms(ctx.now());
    let subject = if input["channel"] == "email" { clean(&input["subject"]) } else { None };
    let principal = &ctx.tenant.principal;
    db.query("INSERT INTO prospect_drafts (sub_account_id, account_id, id, prospect_id, channel, subject, body, created_by_kind, created_by_id, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        params![&place.sub_account_id,&place.account_id,&id,prospect,&input["channel"],subject,&input["body"],principal.kind.as_str(),&principal.id,&now]).await?;
    let value = json!({"prospectId":prospect,"channel":input["channel"],"subject":subject,"body":input["body"],"deletedAt":null});
    changed(&ctx, DRAFT, &id, None, (&value, 1));
    Ok(json!({"id":id,"prospectId":prospect,"channel":input["channel"],"subject":subject,"body":input["body"],"createdAt":now}))
}
