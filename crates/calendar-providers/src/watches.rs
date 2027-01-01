// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use madops_base::db::{Param, Row};
use madops_base::front::log::{Severity, log};
use madops_base::indexmap::IndexSet;
use madops_base::json::{iso_ms, stringify};
use madops_base::params;
use madops_base::seams::calendar_providers::{Notice, OutsideError};
use madops_base::seams::networks::TroubleKind;
use serde_json::json;
use tokio::time::sleep;

use crate::service::CODE_MS;
use crate::{Driver, Result, Service, Watch};

const LEASE: i64 = 300_000;
const RENEW_AHEAD: i64 = 43_200_000;
const JITTER: i64 = 7_200_000;

pub struct Pending {
    notice: Notice,
    events: IndexSet<String>,
}

fn notice(row: &Row, revoked: bool) -> Notice {
    Notice { account: row.string("ref"), user_id: row.string("user_id"), event_id: None, revoked }
}

fn watch_of(row: &Row) -> Watch {
    Watch { id: row.string("watch_id"), resource_id: row.str("resource_id"), expires_at: row.ms("expires_at").unwrap_or_default() }
}

impl Service {
    pub fn on_error(&self, error: OutsideError) {
        #[cfg(feature = "harness")]
        if madops_base::harness::bridge(&self.p.seams).is_some() {
            madops_base::front::harness::unexpected(&error.to_string(), "calendar-providers (worker)");
            return;
        }
        log(Severity::Error, "calendars.providers", json!({"error": error.to_string()}));
    }

    fn report(&self, error: OutsideError) {
        if !matches!(error.kind(), Some(TroubleKind::Revoked | TroubleKind::Gone)) {
            self.on_error(error);
        }
    }

    pub fn notify(self: &Arc<Self>, row: &Row, event_id: Option<&str>, revoked: bool) {
        let account = row.string("ref");
        let mut waiting = self.waiting.lock().unwrap();
        if let Some(entry) = waiting.get_mut(&account) {
            if let Some(id) = event_id {
                entry.events.insert(id.into());
            }
            entry.notice.revoked |= revoked;
            return;
        }
        let events = event_id.into_iter().map(String::from).collect();
        waiting.insert(account.clone(), Pending { notice: notice(row, revoked), events });
        let service = self.clone();
        let provider = row.string("provider");
        tokio::spawn(async move {
            sleep(Duration::from_millis(service.notice_delay)).await;
            let pending = service.waiting.lock().unwrap().remove(&account);
            let (Some(mut entry), Some(hub)) = (pending, service.hubs.get(provider.as_str())) else { return };
            if entry.events.is_empty() {
                hub.deliver(entry.notice).await
            } else {
                for event in entry.events {
                    entry.notice.event_id = Some(event);
                    hub.deliver(entry.notice.clone()).await;
                }
            }
        });
    }

    fn providers(self: &Arc<Self>, filter: impl Fn(&Driver) -> bool) -> Vec<&str> {
        self.names.iter().copied().filter(|name| self.driver(name).is_some_and(|d| filter(&d))).collect()
    }

    #[cfg(feature = "harness")]
    pub async fn reconcile(self: &Arc<Self>) -> Result<()> {
        let reading = self.providers(Driver::reads);
        let rows = self.query("SELECT * FROM calendar_providers.sign_ins WHERE status = 'live' AND provider = ANY ($1) AND tenancy.sub_account_live(account_id, sub_account_id)", params![Param::array(&reading)]).await?;
        for row in rows {
            if let Some(hub) = self.hubs.get(row.string("provider").as_str()) {
                hub.deliver(notice(&row, false)).await;
            }
        }
        Ok(())
    }

    pub async fn tick(self: &Arc<Self>) -> Result<()> {
        let now = self.p.now();
        self.query("DELETE FROM calendar_providers.sign_ins WHERE status = 'pending' AND code_until < $1", params![iso_ms(now - CODE_MS)]).await?;
        let watching = self.providers(Driver::watches);
        if !watching.is_empty() {
            let rows = self
                .query(
                    "UPDATE calendar_providers.sign_ins SET watch_due = $2
                 WHERE ref IN (SELECT ref FROM calendar_providers.sign_ins WHERE status = 'live' AND provider = ANY ($3) AND watch_due <= $1
                               AND tenancy.sub_account_live(account_id, sub_account_id) ORDER BY watch_due LIMIT 50 FOR UPDATE SKIP LOCKED)
                 RETURNING *",
                    params![iso_ms(now), iso_ms(now + LEASE), Param::array(&watching)],
                )
                .await?;
            for row in rows {
                if let Some(driver) = self.driver(&row.string("provider")) {
                    driver.watch_one(&row).await.unwrap_or_else(|e| self.report(e))
                }
            }
        }
        let reading = self.providers(Driver::reads);
        if !reading.is_empty() {
            let rows = self
                .query(
                    "UPDATE calendar_providers.sign_ins SET checked_at = $1
                 WHERE ref IN (SELECT ref FROM calendar_providers.sign_ins WHERE status = 'live' AND provider = ANY ($4)
                               AND (checked_at IS NULL OR checked_at <= CASE WHEN provider = 'icloud' THEN $2 ELSE $3 END::timestamptz)
                               AND tenancy.sub_account_live(account_id, sub_account_id)
                               ORDER BY checked_at NULLS FIRST LIMIT 50 FOR UPDATE SKIP LOCKED)
                 RETURNING *",
                    params![iso_ms(now), iso_ms(now - self.poll_every), iso_ms(now - 1_800_000), Param::array(&reading)],
                )
                .await?;
            for row in rows {
                if let Some(driver) = self.driver(&row.string("provider")) {
                    driver.poll(&row).await.unwrap_or_else(|e| self.report(e))
                }
            }
        }
        let idle = self.providers(|d| !d.reads() && !d.watches());
        if !idle.is_empty() {
            let rows = self
                .query(
                    "UPDATE calendar_providers.sign_ins SET checked_at = $1
                 WHERE ref IN (SELECT ref FROM calendar_providers.sign_ins WHERE status = 'live' AND provider = ANY ($3) AND google_mailbox_id IS NULL
                               AND (checked_at IS NULL OR checked_at <= $2) AND tenancy.sub_account_live(account_id, sub_account_id)
                               ORDER BY checked_at NULLS FIRST LIMIT 50 FOR UPDATE SKIP LOCKED)
                 RETURNING *",
                    params![iso_ms(now), iso_ms(now - 604_800_000), Param::array(&idle)],
                )
                .await?;
            for row in rows {
                if let Some(driver) = self.driver(&row.string("provider"))
                    && let Err(e) = driver.access_of(&row.string("ref"), true).await
                {
                    self.report(e)
                }
            }
        }
        Ok(())
    }
}

impl Driver {
    async fn poll(&self, row: &Row) -> Result<()> {
        if self.name == "icloud" {
            let mut tags = self.with_access(row, |auth| async move { self.icloud_tags(&auth).await }).await?;
            tags["read"] = json!(self.p.now() / 1_800_000);
            if tags == row.value("tags") {
                return Ok(());
            }
            self.query("UPDATE calendar_providers.sign_ins SET tags = $2::jsonb WHERE ref = $1", params![row.string("ref"), stringify(&tags)]).await?;
        }
        self.service.notify(row, None, false);
        Ok(())
    }

    pub fn after_connect(&self, row: Row) {
        if !self.reads() {
            return;
        }
        let driver = self.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(driver.notice_delay * 3)).await;
            if driver.watches() {
                let claim = driver
                    .first(
                        "UPDATE calendar_providers.sign_ins SET watch_due = $3 WHERE ref = $1 AND status = 'live' AND watch_due <= $2 RETURNING *",
                        params![row.string("ref"), iso_ms(driver.p.now()), iso_ms(driver.p.now() + LEASE)],
                    )
                    .await;
                match claim {
                    Err(e) => return driver.report(e),
                    Ok(Some(mine)) => driver.watch_one(&mine).await.unwrap_or_else(|e| driver.report(e)),
                    Ok(None) => (),
                }
            }
            driver.service.notify(&row, None, false);
        });
    }

    pub async fn held_watches(&self, account: &str) -> Result<Vec<Row>> {
        self.query("SELECT * FROM calendar_providers.watches WHERE sign_in = $1", params![account]).await
    }

    pub async fn stop_watch(&self, row: &Row, held: &Row) {
        let watch = &watch_of(held);
        self.with_access(row, |auth| async move {
            if self.name == "google" { self.google_unwatch(&auth, watch).await } else { self.outlook_unwatch(&auth, watch).await }
        })
        .await
        .unwrap_or_else(|e| self.report(e))
    }

    async fn watch_one(&self, row: &Row) -> Result<()> {
        let account = row.string("ref");
        let held = self.held_watches(&account).await?;
        let wanted = if self.name == "outlook" {
            vec![String::from("*")]
        } else {
            self.with_access(row, |auth| self.calendars(auth)).await?.into_iter().take(25).map(|c| c.id).collect()
        };
        let mut next = i64::MAX;
        for cal in &wanted {
            let old = held.iter().find(|w| w.string("calendar_id") == *cal);
            let watch = old.map(watch_of);
            if let Some(w) = &watch
                && w.expires_at - RENEW_AHEAD > self.p.now()
            {
                next = next.min(w.expires_at);
                continue;
            }
            let before = watch.as_ref();
            let reference = account.as_str();
            let made = self
                .with_access(row, |auth| async move {
                    if self.name == "google" { self.google_watch(&auth, cal).await } else { self.outlook_watch(&auth, reference, before).await }
                })
                .await?;
            let Some(made) = made else { continue };
            self.query(
                "INSERT INTO calendar_providers.watches (sign_in, calendar_id, watch_id, resource_id, expires_at) VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (sign_in, calendar_id) DO UPDATE SET watch_id = EXCLUDED.watch_id, resource_id = EXCLUDED.resource_id, expires_at = EXCLUDED.expires_at",
                params![&account, cal, &made.id, made.resource_id, iso_ms(made.expires_at)],
            ).await?;
            if let Some(old) = old
                && old.string("watch_id") != made.id
            {
                self.stop_watch(row, old).await
            }
            next = next.min(made.expires_at);
        }
        for gone in held.iter().filter(|w| !wanted.contains(&w.string("calendar_id"))) {
            self.query("DELETE FROM calendar_providers.watches WHERE sign_in = $1 AND calendar_id = $2", params![&account, gone.string("calendar_id")]).await?;
            self.stop_watch(row, gone).await;
        }
        let due = if next == i64::MAX { self.p.now() + RENEW_AHEAD } else { next - RENEW_AHEAD - rand::random_range(0..JITTER) };
        self.query(
            "UPDATE calendar_providers.sign_ins SET watch_due = $2 WHERE ref = $1 AND status = 'live'",
            params![&account, iso_ms(due.max(self.p.now() + 60_000))],
        )
        .await?;
        Ok(())
    }
}
