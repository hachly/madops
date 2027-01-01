// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;

use madops_base::db::{Db, Row};
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::identity::crypto::{sha256, sha256_hex};
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::secrets::{SealedSecret, open_sealed_secret};
use madops_base::shared::js::slice;

use crate::http::{Failure, Kind, Result as Work};
use crate::provider::{DAY, HOUR};
use crate::service::{LIMIT_WAIT, Service, SignIn, TOKEN_PURPOSE, pending};

const CLEANUP_FIRST_WAIT: i64 = 30_000;
const CLEANUP_MAX_WAIT: i64 = 6 * HOUR;
const CLEANUP_LEASE: i64 = 5 * 60_000;
const RENEW_JITTER: i64 = 6 * HOUR;

struct Gate(Option<Db>);

impl Drop for Gate {
    fn drop(&mut self) {
        if let Some(db) = self.0.take() {
            tokio::spawn(async move {
                db.release(true).await;
            });
        }
    }
}

impl Service {
    pub async fn gmail_gate<T>(&self, shared: bool, work: impl Future<Output = Work<T>>) -> Work<T> {
        let (_together, _alone);
        if shared {
            _together = self.gmail_turn.read().await;
        } else {
            _alone = self.gmail_turn.write().await;
        }
        let db = self.system().await?;
        let mut gate = Gate(Some(db.clone()));
        let suffix = if shared { "_shared" } else { "" };
        let key = "hashtext('mail-sync.gmail.sign-in-or-let-go')";
        db.query(&format!("SELECT pg_advisory_lock{suffix}({key})"), &[]).await?;
        let result = work.await;
        let broken = db.query(&format!("SELECT pg_advisory_unlock{suffix}({key})"), &[]).await.is_err();
        db.release(broken).await;
        gate.0 = None;
        result
    }

    async fn keep_google_grant(&self, reference: &str) -> Result<bool, Error> {
        if !self.apps().shared_google {
            return Ok(false);
        }
        let found = self
            .system()
            .await?
            .query_opt(
                "SELECT 1 FROM mail_sync.sign_ins m JOIN calendar_providers.sign_ins c
               ON (c.provider_user_id = m.provider_user_id OR (m.provider_user_id = m.address AND c.account_id = m.account_id AND c.user_id = m.user_id))
             WHERE m.ref = $1 AND c.provider IN ('google', 'google-meet')
             AND c.status = 'live' AND c.token_id IS NOT NULL LIMIT 1",
                params![reference],
            )
            .await?;
        Ok(found.is_some())
    }

    async fn let_go(&self, job: &Row) -> Work<()> {
        let name = job.string("provider");
        if name == "imap" {
            self.close_session(&job.string("ref")).await;
            return Ok(());
        }
        let (Some(sealed), Some(secret_id), Some(data_key_id), Some(wraps), Some(account_id), Some(purpose)) = (
            job.get::<Option<Vec<u8>>>("sealed")?,
            job.str("sealed_id"),
            job.str("key_id"),
            job.value("key_wraps").as_object().cloned(),
            job.str("sealed_account_id"),
            job.str("sealed_purpose"),
        ) else {
            return Ok(());
        };
        let provider = self.apps().named(&name).ok_or_else(|| Failure::new(Kind::Other, format!("{name} is not set up on this server, so its grant cannot be given back")))?;
        let sub_account_id = job.str("sealed_sub_account_id");
        let refresh = open_sealed_secret(
            &SealedSecret { secret_id, account_id, data_key_sub_account_id: sub_account_id.clone(), sub_account_id, purpose, sealed, data_key_id, data_key_wraps: wraps },
            TOKEN_PURPOSE,
        )
        .await?;
        let grant = match provider.grant(&refresh, true, self.now()).await {
            Err(e) if e.kind == Kind::Revoked => return Ok(()),
            result => result?,
        };
        let end = async {
            let reference = job.string("ref");
            let others = self
                .system()
                .await?
                .query(
                    "SELECT ref FROM mail_sync.sign_ins WHERE provider = $1 AND address = $2 AND status = 'live' AND ref <> $3",
                    params![&name, job.string("address"), &reference],
                )
                .await?;
            if name == "gmail" && !others.is_empty() {
                return Ok(());
            }
            provider.unwatch(&grant.access, job.str("watch_id").as_deref(), self.now()).await?;
            if name == "gmail" && self.keep_google_grant(&reference).await? {
                return Ok(());
            }
            provider.revoke(&refresh).await
        };
        if name == "gmail" { self.gmail_gate(true, end).await } else { end.await }
    }

    pub async fn cleanups(&self, t: i64, reference: Option<&str>) -> Result<(), Error> {
        let clause = if reference.is_some() { "AND ref = $3" } else { "" };
        let sql = format!(
            "UPDATE mail_sync.cleanups SET next_try_at = $2, attempts = attempts + 1
            WHERE id IN (SELECT id FROM mail_sync.cleanups WHERE next_try_at <= $1 {clause} ORDER BY next_try_at LIMIT 100 FOR UPDATE SKIP LOCKED)
            RETURNING *"
        );
        let mut args = vec![iso_ms(t).into(), iso_ms(t + CLEANUP_LEASE).into()];
        if let Some(reference) = reference {
            args.push(reference.into());
        }
        let jobs = self.system().await?.query(&sql, &args).await?;
        for job in jobs {
            let id = job.string("id");
            match self.let_go(&job).await {
                Ok(()) => {
                    self.system().await?.execute("DELETE FROM mail_sync.cleanups WHERE id = $1", params![id]).await?;
                }
                Err(e) => {
                    let wait = (CLEANUP_FIRST_WAIT << job.i64("attempts").unwrap_or_default().clamp(0, 16)).min(CLEANUP_MAX_WAIT);
                    let next = self.now().saturating_add(wait.max(e.wait_ms(0)));
                    self.system()
                        .await?
                        .execute("UPDATE mail_sync.cleanups SET next_try_at = $2, last_error = $3 WHERE id = $1", params![id, iso_ms(next), slice(&e.message, 0, Some(1000))])
                        .await?;
                    if e.kind == Kind::Other {
                        report_error("mail-sync", &e.message);
                    }
                }
            }
        }
        Ok(())
    }

    pub async fn set_watch(&self, row: &SignIn) -> Work<()> {
        if row.watch_id.is_some() {
            return self.install_watch(row).await;
        }
        let task = self
            .state
            .lock()
            .unwrap()
            .creating
            .entry(row.reference.clone())
            .or_insert_with(|| {
                let service = self.clone();
                let row = row.clone();
                pending(async move {
                    let result = service.install_watch(&row).await;
                    service.state.lock().unwrap().creating.remove(&row.reference);
                    result
                })
            })
            .clone();
        task.await
    }

    async fn install_watch(&self, row: &SignIn) -> Work<()> {
        let Some(provider) = self.apps().named(&row.provider) else { return Ok(()) };
        let (token, watch) = self
            .with_access(row, |token| async move {
                let watch = provider.watch(&token, row.watch_id.as_deref(), self.now()).await?;
                Ok((token, watch))
            })
            .await?;
        let count = self
            .system()
            .await?
            .execute(
                "UPDATE mail_sync.sign_ins SET watch_id = $2, watch_until = $3, client_state_sha256 = coalesce($4, client_state_sha256)
             WHERE ref = $1 AND status = 'live' AND watch_id IS NOT DISTINCT FROM $5",
                params![&row.reference, watch.id.as_deref(), iso_ms(watch.until), watch.client_state.as_deref().map(sha256_hex), row.watch_id.as_deref()],
            )
            .await?;
        if count == 0 && row.provider == "outlook" && watch.id.is_some() && watch.id != row.watch_id && self.load(&row.reference).await?.and_then(|r| r.watch_id) != watch.id {
            provider.unwatch(&token, watch.id.as_deref(), self.now()).await?;
        }
        self.state.lock().unwrap().watch_retry.remove(&row.reference);
        Ok(())
    }

    pub async fn failed(&self, row: &SignIn, e: Failure) -> Result<(), Error> {
        match e.kind {
            Kind::Revoked => return self.mark_revoked(&row.reference, &e.message).await,
            Kind::RateLimited => return self.limit(&row.reference, e.wait_ms(LIMIT_WAIT)).await,
            Kind::Unavailable => {}
            _ => report_error("mail-sync", &e.message),
        }
        Ok(())
    }

    pub async fn renewals(&self, t: i64) -> Result<(), Error> {
        let rows = self
            .system()
            .await?
            .query(
                "SELECT * FROM mail_sync.sign_ins WHERE status = 'live' AND provider <> 'imap' AND (limited_until IS NULL OR limited_until <= $1)
             AND (watch_until IS NULL OR watch_until < $2) AND tenancy.sub_account_live(account_id, sub_account_id) ORDER BY watch_until NULLS FIRST LIMIT 100",
                params![iso_ms(t), iso_ms(t + DAY + RENEW_JITTER)],
            )
            .await?;
        for row in rows.into_iter().map(SignIn::from) {
            if self.state.lock().unwrap().watch_retry.get(&row.reference).copied().unwrap_or(0) > t {
                continue;
            }
            let hash = sha256(row.reference.as_bytes());
            let jitter = u32::from_be_bytes(hash[..4].try_into().unwrap()) as f64 / u32::MAX as f64 * RENEW_JITTER as f64;
            if row.watch_until.is_some_and(|until| (until - t) as f64 > DAY as f64 + jitter) {
                continue;
            }
            if let Err(e) = self.set_watch(&row).await {
                self.state.lock().unwrap().watch_retry.insert(row.reference.clone(), t + 60_000);
                self.failed(&row, e).await?;
            }
        }
        Ok(())
    }

    pub async fn checks(&self, t: i64) -> Result<(), Error> {
        let owed = self.system().await?.query(
            "SELECT ref FROM mail_sync.sign_ins WHERE status = 'live' AND owed AND (limited_until IS NULL OR limited_until <= $1) AND tenancy.sub_account_live(account_id, sub_account_id) LIMIT 1000",
            params![iso_ms(t)]).await?;
        for row in owed {
            self.enqueue(&row.string("ref"))
        }
        let rows = self
            .system()
            .await?
            .query(
                "SELECT * FROM mail_sync.sign_ins WHERE status = 'live' AND (limited_until IS NULL OR limited_until <= $1)
             AND (checked_at IS NULL OR checked_at < $2) AND tenancy.sub_account_live(account_id, sub_account_id) ORDER BY checked_at NULLS FIRST LIMIT 100",
                params![iso_ms(t), iso_ms(t - self.apps().reconcile_every_ms)],
            )
            .await?;
        for row in rows.into_iter().map(SignIn::from) {
            let reference = &row.reference;
            {
                let state = self.state.lock().unwrap();
                if state.queue.contains(reference) || state.in_flight.contains(reference) {
                    continue;
                }
            }
            let provider = self.apps().named(&row.provider);
            if provider.is_none() && row.provider != "imap" {
                continue;
            }
            self.system().await?.execute("UPDATE mail_sync.sign_ins SET checked_at = $2 WHERE ref = $1", params![reference, iso_ms(t)]).await?;
            let cursor = row.cursor.as_deref();
            let changed = match provider {
                Some(provider) => self.with_access(&row, |token| async move { provider.probe(&token, cursor, self.now()).await }).await,
                None => match self.imap_session(&row).await {
                    Ok(session) => session.probe(cursor).await,
                    Err(e) => Err(e),
                },
            };
            match changed {
                Ok(true) => self.enqueue(reference),
                Ok(false) => {
                    self.system().await?.execute("UPDATE mail_sync.sign_ins SET synced_at = $2 WHERE ref = $1", params![reference, iso_ms(self.now())]).await?;
                }
                Err(e) => self.failed(&row, e).await?,
            }
        }
        Ok(())
    }
}
