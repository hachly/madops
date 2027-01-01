// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::json::{JsonObject, same_value};
use madops_base::params;
use madops_base::record::{KindHooks, LoadFields, Place, Put, RecordUndoTarget, Restored, Sight, UndoItem, find_records, hidden_keys, load_fields, tag_out, tags_by_ids, values_by_key};
use madops_base::visibility::RecordVisibility;
use serde_json::Value;

use crate::common::{RowUndo, invalid};
use crate::tools::catalogue::{PLAN_AT, plan_misfit, price_at, price_used};
use crate::util::{ids, num, unique};

pub const PRODUCT_KIND: &str = "product";

pub async fn add_product_record(db: &Db, place: &Place, id: &str) -> Result<(), Error> {
    db.query(
        &format!("INSERT INTO records (sub_account_id, account_id, kind, id) VALUES ($1, $2, '{PRODUCT_KIND}', $3)"),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    db.query(
        &format!("INSERT INTO record_state (sub_account_id, account_id, record_id, kind) VALUES ($1, $2, $3, '{PRODUCT_KIND}')"),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    Ok(())
}

pub async fn mirror_product_trash(db: &Db, place: &Place, product_ids: &[String]) -> Result<(), Error> {
    if product_ids.is_empty() {
        return Ok(());
    }
    db.query(
        &format!(
            "UPDATE records r SET deleted_at = coalesce(p.trashed_at, p.deleted_at), version = r.version + 1
       FROM payments.products p
      WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = ANY ($3::uuid[]) AND r.kind = '{PRODUCT_KIND}'
        AND p.sub_account_id = r.sub_account_id AND p.account_id = r.account_id AND p.id = r.id
        AND r.deleted_at IS DISTINCT FROM coalesce(p.trashed_at, p.deleted_at)"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&unique(product_ids.iter().cloned()))],
    )
    .await?;
    Ok(())
}

pub struct ProductUndo(RowUndo);

#[async_trait]
impl RecordUndoTarget for ProductUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.0.lock_version_of(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        self.0.restore_row(db, place, record_id, state).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = crate::common::db_of(ctx)?;
        let list: Vec<String> = items.iter().map(|i| i.record_id.clone()).collect();
        mirror_product_trash(db, place, &list).await
    }
}

pub fn product_undo_target() -> Arc<dyn RecordUndoTarget> {
    Arc::new(ProductUndo(RowUndo { kind: "product" }))
}

async fn made_with_standing_product(db: &Db, place: &Place, kind: &str, id: &str) -> Result<bool, Error> {
    let table = if kind == "price" { "prices" } else { "variants" };
    let found = db
        .query(
            &format!(
                "SELECT true AS made FROM payments.{table} x
       JOIN payments.products p ON p.sub_account_id = x.sub_account_id AND p.account_id = x.account_id AND p.id = x.product_id AND p.deleted_at IS NULL
       JOIN activity_log_lines l ON l.account_id = x.account_id AND l.sub_account_id = x.sub_account_id AND l.record_kind = $4 AND l.record_id = x.id AND (l.before IS NULL OR l.before = 'null'::jsonb)
      WHERE x.sub_account_id = $1 AND x.account_id = $2 AND x.id = $3
        AND EXISTS (SELECT 1 FROM activity_log_lines m WHERE m.account_id = l.account_id AND m.sub_account_id = l.sub_account_id AND m.entry_id = l.entry_id
                     AND m.record_kind = $5 AND m.record_id = x.product_id AND (m.before IS NULL OR m.before = 'null'::jsonb))
        AND EXISTS (SELECT 1 FROM pg_catalog.pg_locks k
                     WHERE k.locktype = 'advisory' AND k.pid = pg_catalog.pg_backend_pid() AND k.granted AND k.objsubid = 1
                       AND ((k.classid::bigint << 32) | k.objid::bigint) = hashtextextended('activity-log.undo:' || $2::text || ':' || l.entry_id::text, 0))
      LIMIT 1"
            ),
            params![place.sub_account_id.as_str(), place.account_id.as_str(), id, kind, PRODUCT_KIND],
        )
        .await?;
    Ok(found.first().and_then(|r| r.bool("made")) == Some(true))
}

pub struct ProductPartUndo {
    kind: &'static str,
    row: RowUndo,
}

#[async_trait]
impl RecordUndoTarget for ProductPartUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.row.lock_version_of(db, place, record_id).await
    }

    fn after(&self) -> Vec<String> {
        vec![PRODUCT_KIND.to_owned()]
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() && made_with_standing_product(db, place, self.kind, record_id).await? {
            let table = if self.kind == "price" { "prices" } else { "variants" };
            let now = db
                .query(
                    &format!("SELECT version FROM payments.{table} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"),
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), record_id],
                )
                .await?;
            let stays = was.and_then(Value::as_object).cloned();
            return Ok(Restored { version: now.first().map_or(0, |r| num(&r.value("version"))), put: Some(Put { before: stays.clone(), after: stays }), ..Restored::default() });
        }
        let other = |key: &str| was.is_some_and(|was| !was.is_null() && !same_value(&was[key], &state[key]));
        if self.kind == "price" && !state.is_null() && ["amount_micros", "currency", "interval", "every", "payments"].into_iter().any(other) && price_used(db, place, record_id).await? {
            return Err(invalid("entryId", "Nothing could be undone: It was edited since.").into());
        }
        self.row.restore_row(db, place, record_id, state).await
    }

    fn includes(&self) -> Vec<String> {
        if self.kind == "price" { vec![PLAN_AT.to_owned()] } else { Vec::new() }
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        if self.kind != "price" {
            return Ok(());
        }
        let list: Vec<String> = items.iter().map(|i| i.record_id.clone()).collect();
        let prices = crate::common::db_of(ctx)?
            .query("SELECT * FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY id", params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&list)])
            .await?;
        for price in prices.iter().map(|row| row.to_json()) {
            if let Some(offer) = plan_misfit(ctx, price_at(&price)).await? {
                return Err(invalid("entryId", format!("Nothing could be undone: the Offer \"{offer}\" was edited since, and one of its plans sells at this price. Change it in the Offer.")).into());
            }
        }
        Ok(())
    }
}

pub fn product_part_undo_target(kind: &'static str) -> Arc<dyn RecordUndoTarget> {
    Arc::new(ProductPartUndo { kind, row: RowUndo { kind } })
}

pub fn product_hooks() -> KindHooks {
    KindHooks {
        sees: Some(Arc::new(|_ctx, _place, records| Box::pin(async move { Ok(records.into_iter().map(|r| r.id).collect::<HashSet<String>>()) }))),
        query: Some(Arc::new(|_ctx, _place, _all| Box::pin(async move { Ok(Sight { where_: None, owned: Some(Arc::new(|_: &str| "TRUE".to_owned())) }) }))),
        ..KindHooks::default()
    }
}

pub struct Shared {
    pub tags: Vec<Value>,
    pub fields: JsonObject,
}

pub async fn product_shared(db: &Db, place: &Place, product_ids: &[String], visibility: Option<&RecordVisibility>) -> Result<Vec<(String, Shared)>, Error> {
    let mut out = Vec::new();
    if product_ids.is_empty() {
        return Ok(out);
    }
    let records: Vec<_> = find_records(db, place, product_ids, false).await?.into_values().filter(|r| r.kind == PRODUCT_KIND).collect();
    let tag_ids = unique(records.iter().flat_map(|r| r.tag_ids.iter().cloned()));
    let tags: HashMap<String, Value> = tags_by_ids(db, place, &tag_ids, false).await?.iter().filter(|t| t.deleted_at.is_none()).map(|t| (t.id.clone(), tag_out(t))).collect();
    let defs = load_fields(db, place, Some(PRODUCT_KIND), LoadFields::default()).await?;
    let hidden = visibility.map_or_else(BTreeSet::new, |v| hidden_keys(&defs, v));
    for r in records {
        let fields = values_by_key(&defs, &r.fields, &hidden);
        out.push((r.id.clone(), Shared { tags: r.tag_ids.iter().filter_map(|id| tags.get(id).cloned()).collect(), fields }));
    }
    Ok(out)
}

pub async fn product_rows_of(db: &Db, place: &Place, product_ids: &[String]) -> Result<Vec<Value>, Error> {
    if product_ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = db
        .query("SELECT * FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(product_ids)])
        .await?;
    let by_id: HashMap<String, Value> = found.iter().map(|r| (r.string("id"), r.to_json())).collect();
    Ok(product_ids.iter().filter_map(|id| by_id.get(id).cloned()).collect())
}
