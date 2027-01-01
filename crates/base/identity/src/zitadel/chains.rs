// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use async_trait::async_trait;
use madops_base_core::clock::SharedClock;
use madops_base_core::db::{Database, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::params;
use serde_json::{Map, Value};

use crate::crypto::{hmac_sha256, node_base64, random_b64url, random_bytes, sha256_hex};
use crate::jwt::b64url;

pub const HANDLE_PREFIX: &str = "mrt_";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presented {
    Current,
    Previous,
    Spent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefreshChain {
    pub account_id: String,
    pub id: String,
    pub host: String,
    pub client_id: String,
    pub subject: String,
    pub refresh_token: String,
    pub ended: bool,
    pub handle_sha256: String,
    pub presented: Presented,
}

pub struct ChainStart<'a> {
    pub host: &'a str,
    pub client_id: &'a str,
    pub subject: &'a str,
    pub refresh_token: &'a str,
    pub signed_in_at: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Begun {
    pub at: String,
    pub ended: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Renewed {
    pub handle: Option<String>,
    pub ended: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Replayed {
    Answer(Map<String, Value>),
    Ended,
    Moved,
}

#[async_trait]
pub trait RefreshChains: Send + Sync {
    async fn begun(&self, host: &str, subject: &str, code: Option<&str>) -> Result<Begun, Error>;
    async fn start(&self, start: ChainStart<'_>) -> Result<Option<String>, Error>;
    async fn find(&self, handle: &str) -> Result<Option<RefreshChain>, Error>;
    async fn renew(&self, chain: &RefreshChain, refresh_token: &str, answer: &Map<String, Value>) -> Result<Renewed, Error>;
    async fn replay(&self, chain: &RefreshChain) -> Result<Option<Replayed>, Error>;
    async fn end(&self, account_id: &str, id: &str) -> Result<(), Error>;
    async fn client_kind(&self, account_id: &str, host: &str, client_id: &str) -> Result<String, Error>;
}

const GRACE: &str = "30 seconds";
const SPENT_KEPT: usize = 50;
const UNAUTHENTICATED: &str = "Unsupported state or unable to authenticate data";

const ENDED: &str = "(
      NOT EXISTS (SELECT 1 FROM identity.hosts h WHERE h.account_id = c.account_id AND h.host = c.host AND h.removed_at IS NULL)
      OR EXISTS (
        SELECT 1 FROM identity.hosts h
         WHERE h.account_id = c.account_id AND h.host = c.host AND h.removed_at IS NULL AND h.kind = 'portal'
           AND NOT EXISTS (SELECT 1 FROM public.memberships_member_subject(c.host, c.subject) m WHERE m.sessions_ended_at IS NULL OR m.sessions_ended_at <= c.started_at))
      OR EXISTS (
        SELECT 1 FROM identity.subjects s JOIN public.users u ON u.account_id = s.account_id AND u.id = s.user_id
         WHERE s.account_id = c.account_id AND s.subject = c.subject AND (u.sessions_ended_at > c.started_at OR u.deactivated_at IS NOT NULL)))";

fn new_handle() -> String {
    format!("{HANDLE_PREFIX}{}", random_b64url(32))
}

fn ms_text(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()).unwrap_or_default()
}

pub struct ZitadelRefreshChains {
    database: Database,
    key: Vec<u8>,
    clock: SharedClock,
}

pub fn refresh_chains(database: Database, seal_key: &[u8], clock: SharedClock) -> ZitadelRefreshChains {
    ZitadelRefreshChains { database, key: hmac_sha256(seal_key, b"identity.refresh-chains"), clock }
}

impl ZitadelRefreshChains {
    fn seal(&self, value: &str) -> Result<String, Error> {
        let iv: [u8; 12] = random_bytes(12).try_into().map_err(|_| Error::other("Invalid initialization vector"))?;
        let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| Error::other("Invalid key length"))?;
        let mut body = value.as_bytes().to_vec();
        let tag: [u8; 16] = cipher.encrypt_in_place_detached(&Nonce::from(iv), b"", &mut body).map_err(|_| Error::other(UNAUTHENTICATED))?.into();
        Ok([b64url(&iv), b64url(&tag), b64url(&body)].join("."))
    }

    fn open(&self, sealed: &str) -> Result<String, Error> {
        let mut parts = sealed.split('.');
        let iv = node_base64(parts.next().unwrap_or(""));
        let tag = node_base64(parts.next().unwrap_or(""));
        let mut body = node_base64(parts.next().unwrap_or(""));
        if iv.is_empty() {
            return Err(Error::other("Invalid initialization vector"));
        }
        if tag.len() != 16 {
            return Err(Error::other(format!("Invalid authentication tag length: {}", tag.len())));
        }
        let (Ok(iv), Ok(tag)) = (<[u8; 12]>::try_from(iv.as_slice()), <[u8; 16]>::try_from(tag.as_slice())) else { return Err(Error::other(UNAUTHENTICATED)) };
        let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| Error::other("Invalid key length"))?;
        cipher.decrypt_in_place_detached(&Nonce::from(iv), b"", &mut body, &Tag::from(tag)).map_err(|_| Error::other(UNAUTHENTICATED))?;
        Ok(String::from_utf8_lossy(&body).into_owned())
    }

    async fn query(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>, Error> {
        let db = Database::borrow(&self.database.migrator).await?;
        Ok(db.query(sql, params).await?)
    }

    async fn execute(&self, sql: &str, params: &[Param]) -> Result<u64, Error> {
        let db = Database::borrow(&self.database.migrator).await?;
        Ok(db.execute(sql, params).await?)
    }
}

#[async_trait]
impl RefreshChains for ZitadelRefreshChains {
    async fn begun(&self, host: &str, subject: &str, code: Option<&str>) -> Result<Begun, Error> {
        let rows = self
            .query(
                "SELECT coalesce(c.signed_in_at, 'epoch') AS at, u.deactivated_at IS NOT NULL OR coalesce(u.sessions_ended_at > coalesce(c.signed_in_at, 'epoch'), false) AS ended
                   FROM identity.hosts h
                   JOIN identity.subjects s ON s.account_id = h.account_id AND s.subject = $2
                   JOIN public.users u ON u.account_id = s.account_id AND u.id = s.user_id
                   LEFT JOIN identity.sign_in_codes c ON c.account_id = u.account_id AND c.user_id = u.id AND c.code_sha256 = $3
                  WHERE h.host = $1 AND h.kind = 'app' AND h.removed_at IS NULL",
                params![host, subject, code.map(sha256_hex)],
            )
            .await?;
        let row = rows.first();
        let at = row.and_then(|r| r.ms("at")).unwrap_or_else(|| self.clock.now());
        Ok(Begun { at: ms_text(at), ended: row.is_some_and(|r| r.bool("ended") == Some(true)) })
    }

    async fn start(&self, start: ChainStart<'_>) -> Result<Option<String>, Error> {
        let rows = self.query("SELECT account_id FROM identity.hosts WHERE host = $1 AND removed_at IS NULL", params![start.host]).await?;
        let Some(account_id) = rows.first().and_then(|r| r.str("account_id")) else { return Ok(None) };
        let handle = new_handle();
        let id = uuid::Uuid::new_v4().to_string();
        let sealed = self.seal(start.refresh_token)?;
        self.execute(
            "INSERT INTO identity.refresh_chains (account_id, id, host, client_id, subject, started_at, handle_sha256, sealed)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            params![account_id.as_str(), id.as_str(), start.host, start.client_id, start.subject, start.signed_in_at, sha256_hex(&handle).as_str(), sealed.as_str()],
        )
        .await?;
        Ok(Some(handle))
    }

    async fn find(&self, handle: &str) -> Result<Option<RefreshChain>, Error> {
        if !handle.starts_with(HANDLE_PREFIX) {
            return Ok(None);
        }
        let sha = sha256_hex(handle);
        let sql = format!(
            "SELECT c.account_id, c.id, c.host, c.client_id, c.subject, c.sealed, {ENDED} AS ended,
                CASE WHEN c.handle_sha256 = $1 THEN 'current'
                     WHEN c.previous_handle_sha256 = $1 AND c.renewed_at > now() - interval '{GRACE}' THEN 'previous'
                     ELSE 'spent' END AS presented
           FROM identity.refresh_chains c
          WHERE (c.handle_sha256 = $1 OR c.previous_handle_sha256 = $1 OR c.spent_handles @> ARRAY[$1]) AND c.ended_at IS NULL"
        );
        let rows = self.query(&sql, params![sha.as_str()]).await?;
        let Some(row) = rows.first() else { return Ok(None) };
        let presented = match row.str("presented").as_deref() {
            Some("current") => Presented::Current,
            Some("previous") => Presented::Previous,
            _ => Presented::Spent,
        };
        Ok(Some(RefreshChain {
            account_id: row.string("account_id"),
            id: row.string("id"),
            host: row.string("host"),
            client_id: row.string("client_id"),
            subject: row.string("subject"),
            refresh_token: self.open(&row.string("sealed"))?,
            ended: row.bool("ended") == Some(true),
            handle_sha256: sha,
            presented,
        }))
    }

    async fn renew(&self, chain: &RefreshChain, refresh_token: &str, answer: &Map<String, Value>) -> Result<Renewed, Error> {
        let handle = new_handle();
        if chain.presented == Presented::Spent {
            return Ok(Renewed { handle: None, ended: true });
        }
        let via_previous = chain.presented == Presented::Previous;
        let mut kept = answer.clone();
        kept.insert("refresh_token".into(), Value::String(handle.clone()));
        let sql = format!(
            "UPDATE identity.refresh_chains c
            SET spent_handles = (ARRAY[c.handle_sha256] || c.spent_handles)[1:{SPENT_KEPT}],
                previous_handle_sha256 = {}, handle_sha256 = $3, sealed = $4, answer_sealed = $6, renewed_at = now()
          WHERE c.account_id = $1 AND c.id = $2
            AND {}
            AND c.ended_at IS NULL AND NOT {ENDED}",
            if via_previous { "NULL" } else { "c.handle_sha256" },
            if via_previous { format!("c.previous_handle_sha256 = $5 AND c.renewed_at > now() - interval '{GRACE}'") } else { "c.handle_sha256 = $5".to_owned() },
        );
        let sealed = self.seal(refresh_token)?;
        let answer_sealed = self.seal(&madops_base_core::json::stringify(&Value::Object(kept)))?;
        let count = self
            .execute(
                &sql,
                params![chain.account_id.as_str(), chain.id.as_str(), sha256_hex(&handle).as_str(), sealed.as_str(), chain.handle_sha256.as_str(), answer_sealed.as_str()],
            )
            .await?;
        if count == 1 {
            return Ok(Renewed { handle: Some(handle), ended: false });
        }
        let rows = self
            .query(&format!("SELECT c.ended_at IS NOT NULL OR {ENDED} AS ended FROM identity.refresh_chains c WHERE c.account_id = $1 AND c.id = $2"), params![chain.account_id.as_str(), chain.id.as_str()])
            .await?;
        Ok(Renewed { handle: None, ended: rows.first().and_then(|r| r.bool("ended")) != Some(false) })
    }

    async fn replay(&self, chain: &RefreshChain) -> Result<Option<Replayed>, Error> {
        if chain.presented != Presented::Previous {
            return Ok(Some(Replayed::Moved));
        }
        let sql = format!(
            "SELECT c.answer_sealed, c.ended_at IS NOT NULL OR {ENDED} AS ended,
                c.previous_handle_sha256 = $3 AND c.renewed_at > now() - interval '{GRACE}' AS within
           FROM identity.refresh_chains c WHERE c.account_id = $1 AND c.id = $2"
        );
        let rows = self.query(&sql, params![chain.account_id.as_str(), chain.id.as_str(), chain.handle_sha256.as_str()]).await?;
        let Some(row) = rows.first() else { return Ok(Some(Replayed::Ended)) };
        if row.bool("ended") == Some(true) {
            return Ok(Some(Replayed::Ended));
        }
        if row.bool("within") != Some(true) {
            return Ok(Some(Replayed::Moved));
        }
        let Some(sealed) = row.str("answer_sealed") else { return Ok(None) };
        let opened = self.open(&sealed)?;
        match serde_json::from_str::<Value>(&opened).map_err(|e| Error::other(e.to_string()))? {
            Value::Object(answer) => Ok(Some(Replayed::Answer(answer))),
            _ => Err(Error::other("the kept answer is not a JSON object")),
        }
    }

    async fn end(&self, account_id: &str, id: &str) -> Result<(), Error> {
        self.execute("UPDATE identity.refresh_chains SET ended_at = now() WHERE account_id = $1 AND id = $2 AND ended_at IS NULL", params![account_id, id]).await?;
        Ok(())
    }

    async fn client_kind(&self, account_id: &str, host: &str, client_id: &str) -> Result<String, Error> {
        let rows = self
            .query(
                "SELECT coalesce(
           (SELECT surface FROM identity.clients WHERE account_id = $1 AND client_id = $3 LIMIT 1),
           (SELECT 'app' FROM identity.app_client_links WHERE account_id = $1 AND host = $2 AND (app_client_id = $3 OR service_client_id = $3) LIMIT 1),
           (SELECT 'assistant' FROM identity.mcp_clients WHERE account_id = $1 AND host = $2 AND (client_id = $3 OR service_client_id = $3) LIMIT 1),
           'unknown') AS kind",
                params![account_id, host, client_id],
            )
            .await?;
        Ok(rows.first().and_then(|r| r.str("kind")).unwrap_or_else(|| "unknown".to_owned()))
    }
}
