// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use madops_base::db::{Database, Param, Row};
use madops_base::error::Error;
use madops_base::identity::crypto::{random_b64url, sha256_hex};
use madops_base::params;
use madops_base::seams::declared::twilio::{CarrierMedia, StagedFile};

use crate::Twilio;

pub const SENDS_KEPT_DAYS: i32 = 7;

pub struct Store {
    database: Database,
    writes: AtomicUsize,
}

impl Store {
    pub fn new(database: Database) -> Self {
        Self {
            database,
            writes: AtomicUsize::new(0),
        }
    }

    pub async fn query(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>, Error> {
        Ok(Database::borrow(&self.database.migrator).await?.query(sql, params).await?)
    }

    pub async fn execute(&self, sql: &str, params: &[Param]) -> Result<u64, Error> {
        Ok(Database::borrow(&self.database.migrator).await?.execute(sql, params).await?)
    }

    pub async fn sweep(&self) -> Result<(), Error> {
        if self.writes.fetch_add(1, Ordering::Relaxed) % 50 == 49 {
            self.execute("DELETE FROM twilio.sends WHERE created_at < now() - make_interval(days => $1)", params![SENDS_KEPT_DAYS])
                .await?;
            self.execute("DELETE FROM twilio.media WHERE expires_at < now()", &[]).await?;
            self.execute("DELETE FROM twilio.calls WHERE created_at < now() - interval '36 days'", &[])
                .await?;
        }
        Ok(())
    }
}

#[async_trait]
impl CarrierMedia for Store {
    async fn put_media(&self, content_type: &str, content: &[u8]) -> Result<String, Error> {
        let token = random_b64url(24);
        self.execute(
            "INSERT INTO twilio.media (token_sha256, content_type, content, expires_at) VALUES ($1, $2, $3, now() + make_interval(hours => $4))",
            params![sha256_hex(&token), content_type, Param::bytea(content), 24],
        )
        .await?;
        self.sweep().await?;
        Ok(token)
    }

    async fn media(&self, token: &str) -> Result<Option<StagedFile>, Error> {
        if token.len() != 32 || !token.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')) {
            return Ok(None);
        }
        let rows = self
            .query(
                "SELECT content_type, content FROM twilio.media WHERE token_sha256 = $1 AND expires_at > now()",
                params![sha256_hex(token)],
            )
            .await?;
        let Some(row) = rows.first() else { return Ok(None) };
        Ok(Some(StagedFile {
            content_type: row.string("content_type"),
            content: row.get("content")?,
        }))
    }
}

#[derive(Clone)]
pub struct NumberRow {
    pub number: String,
    pub reference: String,
    pub number_sid: Option<String>,
    pub account_sid: String,
}

pub struct UnheldRow {
    pub number: String,
    pub reference: String,
    pub number_sid: Option<String>,
    pub account_sid: String,
    pub stale: bool,
}

impl Twilio {
    pub async fn query(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>, Error> {
        self.store.query(sql, params).await
    }

    pub async fn execute(&self, sql: &str, params: &[Param]) -> Result<u64, Error> {
        self.store.execute(sql, params).await
    }

    pub async fn sweep(&self) -> Result<(), Error> {
        self.store.sweep().await
    }

    pub async fn keep_account(&self, account_sid: &str, parent_sid: &str) -> Result<(), Error> {
        self.execute(
            "INSERT INTO twilio.accounts (account_sid, parent_sid) VALUES ($1, $2) ON CONFLICT (account_sid) DO NOTHING",
            params![account_sid, parent_sid],
        )
        .await?;
        Ok(())
    }

    pub async fn keep_own_countries(&self, account_sid: &str, parent_sid: &str, own: bool) -> Result<(), Error> {
        self.execute("INSERT INTO twilio.accounts (account_sid, parent_sid, own_countries) VALUES ($1, $2, $3) ON CONFLICT (account_sid) DO UPDATE SET own_countries = EXCLUDED.own_countries",params![account_sid,parent_sid,own]).await?;
        Ok(())
    }

    pub async fn own_countries(&self) -> Result<HashSet<String>, Error> {
        Ok(self
            .query("SELECT account_sid FROM twilio.accounts WHERE own_countries", &[])
            .await?
            .iter()
            .map(|r| r.string("account_sid"))
            .collect())
    }

    pub async fn stored_parent(&self, account_sid: &str) -> Result<Option<String>, Error> {
        Ok(self
            .query("SELECT parent_sid FROM twilio.accounts WHERE account_sid = $1", params![account_sid])
            .await?
            .first()
            .and_then(|r| r.str("parent_sid")))
    }

    pub async fn keep_number(&self, row: &NumberRow, bought: bool) -> Result<(), Error> {
        self.execute(
            "INSERT INTO twilio.numbers (number, ref, number_sid, account_sid, bought_at) VALUES ($1, $2, $3, $4, CASE WHEN $5 THEN now() END)
         ON CONFLICT (number) DO UPDATE SET ref = EXCLUDED.ref, number_sid = EXCLUDED.number_sid, account_sid = EXCLUDED.account_sid, updated_at = now(),
           bought_at = COALESCE(EXCLUDED.bought_at, twilio.numbers.bought_at),
           held_at = CASE WHEN EXCLUDED.bought_at IS NULL THEN twilio.numbers.held_at END",
            params![&row.number, &row.reference, row.number_sid.as_deref(), &row.account_sid, bought],
        )
        .await?;
        Ok(())
    }

    pub async fn maybe_bought(&self, number: &str, account_sid: &str) -> Result<(), Error> {
        self.execute(
            "INSERT INTO twilio.numbers (number, ref, account_sid, bought_at) VALUES ($1, 'PN' || md5(gen_random_uuid()::text), $2, now())
         ON CONFLICT (number) DO UPDATE SET ref = CASE WHEN twilio.numbers.account_sid = EXCLUDED.account_sid THEN twilio.numbers.ref ELSE EXCLUDED.ref END,
           number_sid = NULL, account_sid = EXCLUDED.account_sid, bought_at = now(), held_at = NULL, updated_at = now()
           WHERE twilio.numbers.number_sid IS NULL
              OR (twilio.numbers.account_sid = EXCLUDED.account_sid AND twilio.numbers.updated_at < now() - interval '10 minutes')",
            params![number, account_sid],
        )
        .await?;
        Ok(())
    }

    pub async fn wanted_again(&self, number: &str) -> Result<(), Error> {
        self.execute("UPDATE twilio.numbers SET bought_at = now() WHERE number = $1 AND bought_at IS NOT NULL AND held_at IS NULL", params![number]).await?;
        Ok(())
    }

    pub async fn still_stale(&self, number: &str, stale_hours: i64) -> Result<bool, Error> {
        let sql = "SELECT 1 FROM twilio.numbers WHERE number = $1 AND held_at IS NULL AND bought_at < now() - make_interval(hours => $2)";
        Ok(!self.query(sql, params![number, stale_hours]).await?.is_empty())
    }

    async fn number_for(&self, column: &'static str, value: &str) -> Result<Option<NumberRow>, Error> {
        let sql = format!("SELECT number, ref, number_sid, account_sid FROM twilio.numbers WHERE {column} = $1");
        Ok(self.query(&sql, params![value]).await?.first().map(|r| NumberRow {
            number: r.string("number"),
            reference: r.string("ref"),
            number_sid: r.str("number_sid"),
            account_sid: r.string("account_sid"),
        }))
    }

    pub async fn number(&self, number: &str) -> Result<Option<NumberRow>, Error> {
        self.number_for("number", number).await
    }

    pub async fn number_by_ref(&self, reference: &str) -> Result<Option<NumberRow>, Error> {
        self.number_for("ref", reference).await
    }

    pub async fn number_by_sid(&self, number_sid: &str) -> Result<Option<NumberRow>, Error> {
        self.number_for("number_sid", number_sid).await
    }

    pub async fn unheld_numbers(&self, minutes: i64, stale_hours: i64, limit: i64) -> Result<Vec<UnheldRow>, Error> {
        let rows = self
            .query(
                "SELECT number, ref, number_sid, account_sid, bought_at < now() - make_interval(hours => $2) AS stale FROM twilio.numbers
         WHERE bought_at IS NOT NULL AND held_at IS NULL AND bought_at < now() - make_interval(mins => $1)
         ORDER BY bought_at LIMIT $3",
                params![minutes, stale_hours, limit],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|row| UnheldRow {
                number: row.string("number"),
                reference: row.string("ref"),
                number_sid: row.str("number_sid"),
                account_sid: row.string("account_sid"),
                stale: row.bool("stale") == Some(true),
            })
            .collect())
    }

    pub async fn held_number(&self, number: &str) -> Result<(), Error> {
        self.execute(
            "UPDATE twilio.numbers SET held_at = now() WHERE number = $1 AND held_at IS NULL",
            params![number],
        )
        .await?;
        Ok(())
    }

    pub async fn number_released(&self, number: &str, number_sid: &str) -> Result<(), Error> {
        self.execute(
            "UPDATE twilio.numbers SET number_sid = NULL, held_at = COALESCE(held_at, now()), updated_at = now() WHERE number = $1 AND number_sid = $2",
            params![number, number_sid],
        )
        .await?;
        Ok(())
    }

    pub async fn number_refused(&self, number: &str, account_sid: &str, won: Option<&str>) -> Result<(), Error> {
        self.execute(
            "UPDATE twilio.numbers SET number_sid = $3, held_at = CASE WHEN $3::text IS NULL THEN now() END, updated_at = now()
         WHERE number = $1 AND account_sid = $2 AND number_sid IS NULL AND held_at IS NULL",
            params![number, account_sid, won],
        )
        .await?;
        Ok(())
    }

    pub async fn number_gone(&self, number: &str, account_sid: &str) -> Result<(), Error> {
        self.execute(
            "UPDATE twilio.numbers SET number_sid = NULL, held_at = now(), updated_at = now() WHERE number = $1 AND account_sid = $2 AND held_at IS NULL",
            params![number, account_sid],
        )
        .await?;
        Ok(())
    }
}
