// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::{
    db::{Database, Db, Row},
    error::Error,
    params,
    seams::engine::LookupResult,
};

use super::{Meta, digits};

pub struct Number {
    pub id: String,
    pub waba: String,
}

impl From<&Row> for Number {
    fn from(r: &Row) -> Self {
        Self {
            id: r.string("phone_number_id"),
            waba: r.string("waba_id"),
        }
    }
}

impl Meta {
    async fn store(&self) -> Result<Db, Error> {
        Ok(Database::borrow(&self.platform.database.migrator).await?)
    }

    pub async fn asked(&self, reference: &str, channel: &str, account: &str, multipart: bool) -> Result<(), Error> {
        self.store()
            .await?
            .query(
                "INSERT INTO meta_messaging.sends (ref, channel, account, seen_at)
                 VALUES ($1, $2, $3, CASE WHEN $4 THEN 'infinity'::timestamptz END)
                 ON CONFLICT (ref) DO UPDATE SET asked_at = now(), seen_at = excluded.seen_at WHERE meta_messaging.sends.provider_id IS NULL",
                params![reference, channel, account, multipart],
            )
            .await?;
        Ok(())
    }
    pub async fn complete(&self, reference: &str, account: &str) -> Result<(), Error> {
        self.store()
            .await?
            .query(
                "UPDATE meta_messaging.sends SET seen_at = now() WHERE ref = $1 AND account = $2 AND seen_at = 'infinity'",
                params![reference, account],
            )
            .await?;
        Ok(())
    }
    pub async fn named(&self, reference: &str, account: &str, provider_id: &str) -> Result<(), Error> {
        self.store().await?.query("UPDATE meta_messaging.sends SET provider_id = coalesce(provider_id, $3), seen_at = coalesce(seen_at, now()) WHERE ref = $1 AND account = $2",params![reference,account,provider_id]).await?;
        Ok(())
    }
    pub async fn lookup_send(&self, reference: &str, attempt_at: i64) -> Result<LookupResult, Error> {
        let rows = self.store()
            .await?
            .query(
                "SELECT provider_id, seen_at = 'infinity' AS incomplete,
                        greatest(asked_at, to_timestamp($3::float8 / 1000)) < now() - make_interval(secs => $2) AS waited
                 FROM meta_messaging.sends WHERE ref = $1",
                params![reference, 600, attempt_at],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(LookupResult::Bool(false));
        };
        if row.bool("incomplete") == Some(true) {
            return Ok(LookupResult::Unknown);
        }
        if let Some(id) = row.str("provider_id") {
            return Ok(LookupResult::ProviderId(id));
        }
        Ok(if row.bool("waited") == Some(true) {
            LookupResult::Bool(false)
        } else {
            LookupResult::Null
        })
    }
    pub async fn part(&self, account: &str, id: &str, reference: &str) -> Result<(), Error> {
        self.store()
            .await?
            .query(
                "INSERT INTO meta_messaging.sent_parts (account, provider_id, ref) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
                params![account, id, reference],
            )
            .await?;
        Ok(())
    }
    pub async fn inbox_id(&self, account: &str, id: &str) -> Result<String, Error> {
        let rows=self.store().await?.query("SELECT s.provider_id AS first FROM meta_messaging.sent_parts p JOIN meta_messaging.sends s ON s.ref = p.ref AND s.account = p.account
          WHERE p.account = $1 AND p.provider_id = $2 AND s.provider_id IS NOT NULL AND s.provider_id <> p.provider_id",params![account,id]).await?;
        Ok(rows.first().map(|r| r.string("first")).unwrap_or_else(|| id.into()))
    }
    pub async fn ours(&self, account: &str, id: &str) -> Result<bool, Error> {
        Ok(!self
            .store()
            .await?
            .query(
                "SELECT 1 FROM meta_messaging.sent_parts WHERE account = $1 AND provider_id = $2",
                params![account, id],
            )
            .await?
            .is_empty())
    }
    pub async fn sweep(&self) -> Result<(), Error> {
        self.store()
            .await?
            .query(
                "DELETE FROM meta_messaging.sends WHERE asked_at < now() - make_interval(days => $1)",
                params![7],
            )
            .await?;
        self.store()
            .await?
            .query(
                "DELETE FROM meta_messaging.sent_parts WHERE sent_at < now() - make_interval(days => $1)",
                params![7],
            )
            .await?;
        Ok(())
    }
    pub async fn brings_leads(&self, page: &str) -> Result<bool, Error> {
        let rows = self
            .store()
            .await?
            .query(
                "SELECT 1 FROM ad_accounts WHERE network = 'meta-ads' AND status <> 'disconnected' AND pages @> jsonb_build_array(jsonb_build_object('ref', $1::text)) LIMIT 1",
                params![page],
            )
            .await?;
        Ok(!rows.is_empty())
    }
    pub async fn tells_of_leads(&self, page: &str, channel: &str, account: &str) -> Result<bool, Error> {
        let rows = self
            .store()
            .await?
            .query(
                "SELECT 1 FROM channel_accounts c JOIN ad_accounts a ON a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id
                 WHERE c.channel = $2 AND c.external_id = $3 AND c.deleted_at IS NULL AND c.status <> 'disconnected'
                   AND a.network = 'meta-ads' AND a.status <> 'disconnected' AND a.pages @> jsonb_build_array(jsonb_build_object('ref', $1::text))
                   AND (c.channel = 'facebook' OR NOT EXISTS (SELECT 1 FROM channel_accounts f WHERE f.sub_account_id = c.sub_account_id AND f.account_id = c.account_id
                     AND f.channel = 'facebook' AND f.external_id = $1 AND f.deleted_at IS NULL AND f.status <> 'disconnected'))
                 LIMIT 1",
                params![page, channel, account],
            )
            .await?;
        Ok(!rows.is_empty())
    }
    pub async fn keep(&self, id: &str, waba: &str, display: &str) -> Result<(), Error> {
        self.store()
            .await?
            .query(
                "INSERT INTO meta_messaging.whatsapp_numbers (phone_number_id, waba_id, display_number) VALUES ($1, $2, $3)
           ON CONFLICT (phone_number_id) DO UPDATE SET waba_id = EXCLUDED.waba_id, display_number = EXCLUDED.display_number, updated_at = now()",
                params![id, waba, digits(display)],
            )
            .await?;
        Ok(())
    }
    pub async fn of_account(&self, waba: &str) -> Result<Vec<String>, Error> {
        Ok(self
            .store()
            .await?
            .query(
                "SELECT phone_number_id, waba_id, display_number FROM meta_messaging.whatsapp_numbers WHERE waba_id = $1 ORDER BY phone_number_id",
                params![waba],
            )
            .await?
            .iter()
            .map(|r| r.string("phone_number_id"))
            .collect())
    }
    pub async fn by_display(&self, display: &str) -> Result<Option<Number>, Error> {
        Ok(self.store().await?.query("SELECT phone_number_id, waba_id, display_number FROM meta_messaging.whatsapp_numbers WHERE display_number = $1 ORDER BY updated_at DESC LIMIT 1",params![digits(display)]).await?.first().map(Number::from))
    }
    pub async fn by_id(&self, id: &str) -> Result<Option<Number>, Error> {
        Ok(self
            .store()
            .await?
            .query(
                "SELECT phone_number_id, waba_id, display_number FROM meta_messaging.whatsapp_numbers WHERE phone_number_id = $1",
                params![id],
            )
            .await?
            .first()
            .map(Number::from))
    }
}
