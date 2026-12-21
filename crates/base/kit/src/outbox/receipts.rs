// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;

use deadpool_postgres::Pool;
use madops_base_core::db::{Database, Db, Param};
use madops_base_core::error::Error;
use madops_base_core::json::iso_ms;
use madops_base_core::outbox::transaction_tenant;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

pub const RECEIPT_RETENTION_MS: i64 = 8 * DAY_MS;
pub const OUTBOX_RETENTION_MS: i64 = 7 * DAY_MS;
pub const RETENTION_KEY_OUTBOX: &str = "mados.outbox-prune";
const ALREADY_APPLIED: &str = "\u{0}already applied";

pub const RETENTION_KEY_RECEIPTS: &str = "mados.outbox-receipts-prune";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventRef {
    pub event_id: String,
    pub account_id: String,
    pub sub_account_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    Applied,
    Duplicate,
}

pub async fn in_transaction<T, F, Fut>(pool: &Pool, work: F) -> Result<T, Error>
where
    F: FnOnce(Db) -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    let db = Database::borrow(pool).await?;
    db.begin("BEGIN").await?;
    let out = match work(db.clone()).await {
        Ok(out) => out,
        Err(error) => {
            let broken = db.batch("ROLLBACK").await.is_err();
            db.release(broken).await;
            return Err(error);
        }
    };
    if let Err(error) = db.batch("COMMIT").await {
        db.release(true).await;
        return Err(Error::other(format!("COMMIT failed; the transaction may have committed: {error}")));
    }
    db.release(false).await;
    Ok(out)
}

pub async fn record_receipt(db: &Db, consumer: &str, event: &EventRef) -> Result<bool, Error> {
    if transaction_tenant(db).await?.is_some() {
        let row = db.query_opt("SELECT outbox_record_receipt($1, $2::uuid) AS first", &[Param::from(consumer), Param::from(event.event_id.as_str())]).await?;
        return Ok(row.and_then(|r| r.bool("first")) == Some(true));
    }
    let inserted = db
        .execute(
            "INSERT INTO outbox_receipts (consumer, event_id, account_id, sub_account_id)
     VALUES ($1, $2, $3, $4) ON CONFLICT (consumer, event_id) DO NOTHING",
            &[Param::from(consumer), Param::from(event.event_id.as_str()), Param::from(event.account_id.as_str()), Param::from(event.sub_account_id.clone())],
        )
        .await?;
    Ok(inserted == 1)
}

pub async fn apply_once<F, Fut>(pool: &Pool, consumer: &str, event: &EventRef, effect: F) -> Result<Applied, Error>
where
    F: FnOnce(Db) -> Fut,
    Fut: Future<Output = Result<(), Error>>,
{
    let first = in_transaction(pool, |tx| async move {
        if !record_receipt(&tx, consumer, event).await? {
            return Err(Error::other(ALREADY_APPLIED));
        }
        effect(tx).await
    })
    .await;
    match first {
        Ok(()) => Ok(Applied::Applied),
        Err(Error::Other(message)) if message == ALREADY_APPLIED => Ok(Applied::Duplicate),
        Err(error) => Err(error),
    }
}

async fn prune_under(db: &Db, key: &str, table: &str, column: &str, older_than_ms: i64) -> Result<u64, Error> {
    let sql = format!(
        "WITH lease AS (SELECT pg_try_advisory_xact_lock(hashtextextended($2 || ':' || current_schema(), 0)) AS held)
     DELETE FROM {table} WHERE (SELECT held FROM lease) AND {column} < now() - make_interval(secs => $1::float8 / 1000)"
    );
    Ok(db.execute(&sql, &[Param::from(older_than_ms), Param::from(key)]).await?)
}

pub async fn prune_receipts(db: &Db, older_than_ms: Option<i64>) -> Result<u64, Error> {
    prune_under(db, RETENTION_KEY_RECEIPTS, "outbox_receipts", "applied_at", older_than_ms.unwrap_or(RECEIPT_RETENTION_MS)).await
}

pub async fn prune_outbox(db: &Db, older_than_ms: Option<i64>) -> Result<u64, Error> {
    prune_under(db, RETENTION_KEY_OUTBOX, "outbox_events", "created_at", older_than_ms.unwrap_or(OUTBOX_RETENTION_MS)).await
}

pub async fn within_retention<T: Clone>(db: &Db, events: &[T], created_at: impl Fn(&T) -> i64, retention_ms: Option<i64>) -> Result<Vec<T>, Error> {
    if events.is_empty() {
        return Ok(Vec::new());
    }
    let ats: Vec<String> = events.iter().map(|e| iso_ms(created_at(e))).collect();
    let rows = db
        .query(
            "SELECT t.n::int AS n FROM unnest($1::timestamptz[]) WITH ORDINALITY AS t(at, n) WHERE t.at >= now() - make_interval(secs => $2::float8 / 1000)",
            &[Param::array(&ats), Param::from(retention_ms.unwrap_or(OUTBOX_RETENTION_MS))],
        )
        .await?;
    let kept: Vec<i64> = rows.iter().filter_map(|r| r.i64("n")).map(|n| n - 1).collect();
    Ok(events.iter().enumerate().filter(|(n, _)| kept.contains(&(*n as i64))).map(|(_, e)| e.clone()).collect())
}
