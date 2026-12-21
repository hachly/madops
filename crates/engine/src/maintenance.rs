// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::time::Instant;

use async_trait::async_trait;
use madops_base::db::{Database, database_now};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::iso_ms;
use madops_base::permission::WriteHolds;
use madops_base::{Platform, params};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::system;

pub struct Holds {
    pub database: Database,
    pub cache: Mutex<Option<(Instant, bool)>>,
    pub read_ms: u128,
}

#[async_trait]
impl WriteHolds for Holds {
    async fn held(&self) -> Result<bool, Error> {
        let mut cache = self.cache.lock().await;
        if let Some((at, held)) = *cache
            && at.elapsed().as_millis() < self.read_ms
        {
            return Ok(held);
        }
        let db = Database::borrow(&self.database.migrator).await?;
        let held = db
            .query_opt("SELECT engine.writes_held() AS held", &[])
            .await?
            .and_then(|r| r.bool("held"))
            == Some(true);
        *cache = Some((Instant::now(), held));
        Ok(held)
    }
}

pub async fn charge_hold_gate(database: &Database) -> Result<(), Error> {
    let db = Database::borrow(&database.migrator).await?;
    if db
        .query_opt("SELECT engine.charging_held() AS held", &[])
        .await?
        .and_then(|r| r.bool("held"))
        == Some(true)
    {
        let mut e = ToolError::new(
            ErrorCode::OperationInProgress,
            "Payments are paused. Nothing was charged, refunded or paid out. Try again later with the same operation_id.",
        );
        e.retry_after_seconds = Some(60);
        return Err(e.into());
    }
    Ok(())
}

pub async fn maintain(p: &Platform, given: Option<i64>) -> Result<Value, Error> {
    const DAY: i64 = 86_400_000;
    let db = system(p).await?;
    let now = match given {
        Some(t) => t,
        None => database_now(&db).await?,
    };
    let date = |offset: i64| iso_ms(now + offset * DAY)[..10].to_string();
    let mut made = 0;
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    let mut oldest_start = None;
    for (parent, keep_days) in [("history", 90), ("enrollment", 90), ("enrollment_key", 8)] {
        let key = parent == "enrollment_key";
        let from = date(if key { -8 } else { -1 });
        let row = db
            .query_opt(
                "SELECT engine.ensure_day_partitions($1, $2::date, $3::date) AS made",
                params![parent, from, date(7)],
            )
            .await?;
        made += row.and_then(|r| r.i64("made")).unwrap_or_default();
        let oldest = date(-keep_days);
        for row in db
            .query(
                r#"SELECT c.relname AS name FROM pg_inherits i
         JOIN pg_class c ON c.oid = i.inhrelid
         JOIN pg_class p ON p.oid = i.inhparent
         JOIN pg_namespace n ON n.oid = p.relnamespace
        WHERE n.nspname = 'engine' AND p.relname = $1
        ORDER BY c.relname"#,
                params![parent],
            )
            .await?
        {
            let name = row.string("name");
            let Some((_, day)) = name.rsplit_once('_') else {
                continue;
            };
            if day.len() != 8 || !day.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let date = format!("{}-{}-{}", &day[..4], &day[4..6], &day[6..]);
            if date >= oldest {
                continue;
            }
            if !key && oldest_start.is_none() {
                oldest_start = Some(
                    db.query_opt("SELECT engine.oldest_pending_start() AS at", &[])
                        .await?
                        .and_then(|r| r.str("at")),
                );
            }
            let start = if key {
                None
            } else {
                oldest_start.clone().flatten()
            };
            let result = db
                .query_opt(
                    "SELECT engine.drop_day($1, $2::date, $3::timestamptz) AS outcome",
                    params![parent, date, start],
                )
                .await?;
            match result.and_then(|r| r.str("outcome")).as_deref() {
                Some("dropped") => dropped.push(name),
                Some("kept") => kept.push(name),
                _ => {}
            }
        }
    }
    Ok(json!({"made":made,"kept":kept,"dropped":dropped}))
}
