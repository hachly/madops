// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::db::{Database, Param, Row};
use madops_base::error::Error;
use madops_base::identity::crypto::{hex, random_bytes, sha256_hex};
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::seams::calendar_providers::*;
use madops_base::seams::mail_sync::{WorkspaceAccess, WorkspacePlace, mail_sync};
use madops_base::seams::networks::{Trouble, TroubleKind, pause};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use tokio::sync::OnceCell;

use crate::http::refused;
use crate::{Access, Driver, Granted, Result, Service};

const PURPOSE: &str = "calendar-providers.token";
pub const CODE_MS: i64 = 600_000;

pub fn new_ref() -> String {
    format!("cal_{}", hex(&random_bytes(16)))
}

fn place_of(row: &Row) -> Place {
    Place { account_id: row.string("account_id"), sub_account_id: row.string("sub_account_id") }
}

fn tenant(place: &Place) -> TenantContext {
    TenantContext::new(&place.account_id, Some(place.sub_account_id.clone()), Principal::new(PrincipalKind::System, "calendar-providers"), 1)
}

type Refresh = Arc<OnceCell<Result<Access>>>;

#[derive(Default)]
pub struct Tokens {
    held: HashMap<String, Access>,
    refreshing: HashMap<String, Refresh>,
}

impl Service {
    pub async fn query(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>> {
        let db = Database::borrow(&self.p.database.migrator).await.map_err(Error::from)?;
        Ok(db.query(sql, params).await.map_err(Error::from)?)
    }

    pub async fn first(&self, sql: &str, params: &[Param]) -> Result<Option<Row>> {
        Ok(self.query(sql, params).await?.into_iter().next())
    }

    async fn load(&self, account: &str) -> Result<Option<Row>> {
        self.first("SELECT * FROM calendar_providers.sign_ins WHERE ref = $1", params![account]).await
    }

    pub async fn put_secret(&self, place: &Place, value: &str) -> Result<String> {
        let input = PutSecret { purpose: PURPOSE.into(), value: value.into(), sub_account_id: None };
        Ok(self.p.database.with_side_tenant(&tenant(place), |db| async move { secrets::put(&db, input).await }).await?)
    }

    pub async fn drop_secret(&self, place: &Place, id: Option<&str>) -> Result<()> {
        if let Some(id) = id {
            self.p.database.with_side_tenant(&tenant(place), |db| async move { secrets::delete(&db, id).await }).await?;
        }
        Ok(())
    }

    pub fn forget(&self, account: &str) {
        self.tokens.lock().unwrap().held.remove(account);
    }
}

impl Driver {
    async fn live(&self, account: &str) -> Result<Row> {
        let Some(row) = self.load(account).await?.filter(|r| r.string("provider") == self.name && r.string("status") != "pending") else {
            return Err(Trouble::new(TroubleKind::Gone, format!("{}: no such sign-in", self.name)).into());
        };
        if row.string("status") == "revoked" {
            return Err(self.revoked());
        }
        Ok(row)
    }

    fn revoked(&self) -> OutsideError {
        Trouble::new(TroubleKind::Revoked, format!("{}: access was taken back; sign in again", self.name)).into()
    }

    async fn mark_revoked(&self, row: &Row) -> Result<()> {
        let account = row.string("ref");
        self.query("UPDATE calendar_providers.sign_ins SET status = 'revoked', watch_due = NULL WHERE ref = $1 AND status = 'live'", params![&account]).await?;
        self.query("DELETE FROM calendar_providers.watches WHERE sign_in = $1", params![&account]).await?;
        self.forget(&account);
        self.service.notify(row, None, true);
        Ok(())
    }

    async fn refresh_claimed(&self, row: &Row) -> Result<Access> {
        let place = place_of(row);
        let token_id = row.str("token_id");
        let sealed = match token_id.as_deref() {
            Some(id) => self.p.database.with_side_tenant(&tenant(&place), |db| async move { secrets::get(&db, id, PURPOSE).await }).await?,
            None => None,
        };
        let Some(sealed) = sealed else {
            self.mark_revoked(row).await?;
            return Err(Trouble::new(TroubleKind::Revoked, format!("{}: the sign-in keeps no credential", self.name)).into());
        };
        let answer = match self.name {
            "google" | "google-meet" => self.google_access(&sealed).await,
            "outlook" | "teams" => self.microsoft_access(&sealed).await,
            "zoom" => self.zoom_access(&sealed).await,
            _ => self.icloud_access(&sealed),
        };
        if answer.as_ref().is_err_and(OutsideError::is_unauthorized) {
            self.mark_revoked(row).await?
        }
        let access = answer?;
        if let Some(rotated) = &access.rotated {
            let fresh = self.put_secret(&place, rotated).await?;
            self.query("UPDATE calendar_providers.sign_ins SET token_id = $2 WHERE ref = $1", params![row.string("ref"), fresh]).await?;
            self.drop_secret(&place, token_id.as_deref()).await?;
        }
        self.tokens.lock().unwrap().held.insert(row.string("ref"), access.clone());
        Ok(access)
    }

    async fn refresh(&self, account: &str) -> Result<Access> {
        for _ in 0..40 {
            let claimed = self.first(
                "UPDATE calendar_providers.sign_ins SET refresh_until = now() + interval '30 seconds' WHERE ref = $1 AND status = 'live' AND (refresh_until IS NULL OR refresh_until < now()) RETURNING *",
                params![account],
            ).await?;
            if let Some(row) = claimed {
                let result = self.refresh_claimed(&row).await;
                let _ = self.query("UPDATE calendar_providers.sign_ins SET refresh_until = NULL WHERE ref = $1", params![account]).await;
                return result;
            }
            if self.load(account).await?.is_none_or(|r| r.string("status") != "live") {
                return Err(self.revoked());
            }
            pause(500, None).await?;
        }
        Err(Trouble::new(TroubleKind::Unavailable, format!("{}: another refresh of this sign-in is taking long", self.name)).into())
    }

    pub async fn access_of(&self, account: &str, force: bool) -> Result<Access> {
        let running = {
            let mut tokens = self.tokens.lock().unwrap();
            if !force
                && let Some(held) = tokens.held.get(account)
                && held.until - 60_000 > self.p.now()
            {
                return Ok(held.clone());
            }
            tokens.refreshing.entry(account.into()).or_default().clone()
        };
        let result = running
            .get_or_init(|| async {
                let result = self.refresh(account).await;
                self.tokens.lock().unwrap().refreshing.remove(account);
                result
            })
            .await;
        match result {
            Ok(access) => Ok(access.clone()),
            Err(OutsideError::Trouble(t)) => Err(t.clone().into()),
            Err(OutsideError::Unreached(u)) => Err(u.clone().into()),
            Err(other) => Err(Error::other(other.to_string()).into()),
        }
    }

    fn mailbox(&self) -> bool {
        matches!(self.name, "google" | "google-meet") && self.apps.get().is_some_and(|a| a.workspace)
    }

    async fn workspace_access(&self, mailbox_id: &str, user_id: &str, place: Place, force: bool) -> Result<Option<WorkspaceAccess>> {
        if !self.mailbox() {
            return Ok(None);
        }
        let record = self
            .first(
                "SELECT credential_ref FROM email_mailboxes WHERE account_id = $1 AND sub_account_id = $2 AND owner_id = $3
             AND id = $4 AND provider = 'gmail' AND status = 'connected' AND credential_ref IS NOT NULL",
                params![&place.account_id, &place.sub_account_id, user_id, mailbox_id],
            )
            .await?;
        let Some(reference) = record.and_then(|r| r.str("credential_ref")).filter(|s| !s.is_empty()) else { return Ok(None) };
        let scopes = self.google_scopes().iter().filter(|&&s| s != "openid").map(|s| s.to_string()).collect::<Vec<_>>();
        let workspace = WorkspacePlace { account_id: place.account_id, sub_account_id: place.sub_account_id, user_id: user_id.into() };
        Ok(mail_sync(&self.p.seams)?.google_workspace_access(&reference, &workspace, &scopes, force).await?)
    }

    async fn header(&self, row: &Row, force: bool) -> Result<String> {
        let Some(mailbox) = row.str("google_mailbox_id") else { return Ok(self.access_of(&row.string("ref"), force).await?.header) };
        let grant = self.workspace_access(&mailbox, &row.string("user_id"), place_of(row), force).await?;
        if let Some(grant) = grant.filter(|g| g.user_id == row.string("provider_user_id")) {
            return Ok(format!("Bearer {}", grant.token));
        }
        self.mark_revoked(row).await?;
        Err(Trouble::new(TroubleKind::Revoked, "The Google mailbox was disconnected or its permission changed.").into())
    }

    pub async fn with_access<T, F, Fut>(&self, row: &Row, work: F) -> Result<T>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        for force in [false, true] {
            let answer = match self.header(row, force).await {
                Ok(auth) => work(auth).await,
                Err(error) => Err(error),
            };
            if !answer.as_ref().is_err_and(OutsideError::is_unauthorized) {
                return answer;
            }
            if force {
                self.mark_revoked(row).await?;
                return answer;
            }
            self.forget(&row.string("ref"));
        }
        unreachable!()
    }

    async fn keep(&self, place: &Place, user_id: &str, provider_user_id: &str, token: Option<&str>, mailbox: Option<&str>) -> Result<Row> {
        for attempt in 0..2 {
            let kept = self.p.database.system(|db| async move {
                let existing = db.query_opt(
                    "SELECT * FROM calendar_providers.sign_ins WHERE provider = $1 AND sub_account_id = $2 AND user_id = $3 AND provider_user_id = $4 AND status <> 'pending' FOR UPDATE",
                    params![self.name, &place.sub_account_id, user_id, provider_user_id],
                ).await?;
                let due = self.watches().then(|| iso_ms(self.p.now()));
                let old = existing.as_ref().and_then(|r| r.str("token_id"));
                let row = match existing {
                    Some(existing) => db.query_opt(
                        "UPDATE calendar_providers.sign_ins SET token_id = $2, google_mailbox_id = $4, status = 'live', tags = CASE WHEN provider = 'google-meet' THEN tags ELSE '{}'::jsonb END, checked_at = NULL, watch_due = $3 WHERE ref = $1 RETURNING *",
                        params![existing.string("ref"), token, due, mailbox],
                    ).await?,
                    None => db.query_opt(
                        "INSERT INTO calendar_providers.sign_ins (ref, sub_account_id, account_id, user_id, provider, provider_user_id, token_id, status, watch_due, google_mailbox_id)
                         VALUES ($1, $2, $3, $4, $5, $6, $7, 'live', $8, $9) RETURNING *",
                        params![new_ref(), &place.sub_account_id, &place.account_id, user_id, self.name, provider_user_id, token, due, mailbox],
                    ).await?,
                };
                Ok((row, old))
            }).await;
            if attempt == 0 && kept.as_ref().is_err_and(|e| e.pg_code() == Some("23505")) {
                continue;
            }
            let (row, old) = kept?;
            let row = row.ok_or_else(|| Error::other("the sign-in was not kept"))?;
            if old.as_deref() != token {
                self.drop_secret(&place_of(&row), old.as_deref()).await?
            }
            self.forget(&row.string("ref"));
            return Ok(row);
        }
        unreachable!()
    }

    async fn keep_grant(&self, place: &Place, user_id: &str, grant: &Granted) -> Result<Row> {
        let token = self.put_secret(place, &grant.sealed).await?;
        match self.keep(place, user_id, &grant.provider_user_id, Some(&token), None).await {
            Ok(row) => {
                self.tokens.lock().unwrap().held.insert(row.string("ref"), grant.access.clone());
                Ok(row)
            }
            Err(error) => {
                self.drop_secret(place, Some(&token)).await?;
                Err(error)
            }
        }
    }

    async fn take_code(&self, code: &str, user_id: &str, place: &Place) -> Result<Row> {
        let pending = self.first(
            "UPDATE calendar_providers.sign_ins SET code_sha256 = NULL, code_until = NULL
             WHERE code_sha256 = $1 AND status = 'pending' AND provider = $2 AND user_id = $3 AND sub_account_id = $4 AND account_id = $5 AND code_until > $6 RETURNING *",
            params![sha256_hex(code), self.name, user_id, &place.sub_account_id, &place.account_id, iso_ms(self.p.now())],
        ).await?;
        let Some(row) = pending.filter(|r| r.str("token_id").is_some()) else {
            return Err(refused(format!("{}: the code is not valid or has expired", self.name)));
        };
        let token = row.string("token_id");
        self.query("UPDATE calendar_providers.sign_ins SET token_id = NULL WHERE ref = $1", params![row.string("ref")]).await?;
        self.query("DELETE FROM calendar_providers.sign_ins WHERE ref = $1", params![row.string("ref")]).await?;
        let kept = self.keep(place, user_id, &row.string("provider_user_id"), Some(&token), None).await;
        if kept.is_err() {
            self.drop_secret(&place_of(&row), Some(&token)).await?
        }
        kept
    }

    pub async fn calendars(&self, auth: String) -> Result<Vec<OutsideCalendar>> {
        match self.name {
            "google" => self.google_calendars(&auth).await,
            "outlook" => self.outlook_calendars(&auth).await,
            "icloud" => self.icloud_calendars(&auth).await,
            _ => Ok(Vec::new()),
        }
    }

    async fn finish_connection(&self, row: Row) -> Result<MailboxConnected> {
        let calendars = if self.reads() { self.with_access(&row, |auth| self.calendars(auth)).await? } else { vec![] };
        let account = row.string("ref");
        self.after_connect(row);
        Ok(MailboxConnected { account, calendars })
    }

    async fn connect_mail(&self, mailbox_id: &str, user_id: &str, place: &Place) -> Result<MailboxConnected> {
        let grant = self
            .workspace_access(mailbox_id, user_id, place.clone(), false)
            .await?
            .ok_or_else(|| refused("This mailbox has not granted access to this Google service."))?;
        let row = self.keep(place, user_id, &grant.user_id, None, Some(mailbox_id)).await?;
        self.finish_connection(row).await
    }

    async fn release_account(&self, account: &str) -> Result<()> {
        let Some(row) = self.load(account).await?.filter(|r| r.string("provider") == self.name) else { return Ok(()) };
        if row.string("status") == "live" && self.watches() {
            for held in self.held_watches(account).await? {
                self.stop_watch(&row, &held).await
            }
        }
        self.query("DELETE FROM calendar_providers.sign_ins WHERE ref = $1", params![account]).await?;
        self.forget(account);
        Ok(())
    }
}

async fn backing_off<T, F, Fut>(work: F) -> Result<T>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    for delay in [1000, 2000, 4000] {
        let result = work().await;
        let asked = match &result {
            Err(OutsideError::Trouble(t) | OutsideError::WriteRefused(t)) if matches!(t.kind, TroubleKind::Throttled | TroubleKind::Unavailable) => {
                t.retry_after_seconds.unwrap_or(0)
            }
            Err(OutsideError::Unreached(u)) if !u.before => 0,
            _ => return result,
        };
        if asked > 10 {
            return result;
        }
        pause(delay.max(asked.max(0) as u64 * 1000), None).await?;
    }
    work().await
}

#[async_trait]
impl OutsideProvider for Driver {
    fn kind(&self) -> OutsideKind {
        if self.reads() { OutsideKind::Calendar } else { OutsideKind::Video }
    }

    fn includes_google_meet(&self) -> Option<bool> {
        (self.name == "google").then_some(true)
    }

    fn offers(&self, method: OutsideMethod) -> bool {
        use OutsideMethod::*;
        match method {
            ApprovalUrl | OnNotice | Release => true,
            ConnectMailbox => self.mailbox(),
            Busy | Push | Remove => self.reads(),
            Meeting | EndMeeting => !self.reads(),
            MoveMeeting => matches!(self.name, "teams" | "zoom"),
            Spend | ForSubAccount => false,
        }
    }

    async fn approval_url(&self, state: &str, redirect: &str, _: &str, _: Option<&Place>) -> Option<Result<String>> {
        Some(self.sign_in().and_then(|sign| {
            let challenge = sign.challenge(state);
            Ok(match self.name {
                "google" | "google-meet" => self.google_url(state, redirect, &challenge),
                "outlook" | "teams" => self.microsoft_url(state, redirect, &challenge),
                "zoom" => self.zoom_url(state, redirect, &challenge),
                _ => format!("{}?{}", self.hook(crate::routes::ICLOUD_SIGN_IN)?, crate::http::query(&[("state", state)])),
            })
        }))
    }

    async fn connect(&self, code: &str, user_id: &str, sign: Option<&ConnectSign>) -> Result<Connected> {
        let sign = sign.ok_or_else(|| refused(format!("{}: connecting needs the sign-in's state", self.name)))?;
        let mut meet = None;
        let row = if self.name == "icloud" {
            self.take_code(code, user_id, &sign.place).await?
        } else {
            let verifier = self.sign_in()?.verifier(&sign.state);
            let granted = match self.name {
                "google" | "google-meet" => self.google_grant(code, &sign.redirect_uri, &verifier).await?,
                "outlook" | "teams" => self.microsoft_grant(code, &sign.redirect_uri, &verifier).await?,
                _ => self.zoom_grant(code, &sign.redirect_uri, &verifier).await?,
            };
            let row = self.keep_grant(&sign.place, user_id, &granted).await?;
            if granted.meet && self.name == "google" {
                meet = Some(granted)
            }
            row
        };
        let main = self.finish_connection(row).await?;
        let meet_account = if let (Some(grant), Some(video)) = (meet, self.service.driver("google-meet")) {
            Some(video.keep_grant(&sign.place, user_id, &grant).await?.string("ref"))
        } else {
            None
        };
        Ok(Connected { account: main.account, calendars: main.calendars, meet_account, direction: None })
    }

    async fn connect_mailbox(&self, mailbox_id: &str, user_id: &str, place: &Place) -> Option<Result<MailboxConnected>> {
        if !self.mailbox() {
            return None;
        }
        Some(self.connect_mail(mailbox_id, user_id, place).await)
    }

    fn on_notice(&self, listener: NoticeListener) -> Option<StopListening> {
        Some(self.hubs[self.name].listen(listener))
    }

    async fn release(&self, account: &str) -> Option<Result<()>> {
        Some(self.release_account(account).await)
    }

    async fn busy(&self, account: &str, ids: &[String], from: &str, to: &str) -> Option<Result<Vec<OutsideEvent>>> {
        if !self.reads() {
            return None;
        }
        let row = match self.live(account).await {
            Ok(row) => row,
            Err(e) => return Some(Err(e)),
        };
        Some(
            backing_off(|| {
                self.with_access(&row, |auth| async move {
                    match self.name {
                        "google" => self.google_read(&auth, ids, from, to).await,
                        "outlook" => self.outlook_read(&auth, ids, from, to).await,
                        _ => self.icloud_read(&auth, ids, from, to).await,
                    }
                })
            })
            .await,
        )
    }

    async fn push(&self, account: &str, id: &str, event: &OurEvent, options: Option<Again>) -> Option<Result<Pushed>> {
        if !self.reads() {
            return None;
        }
        let again = options.and_then(|o| o.again).unwrap_or(false);
        Some(
            backing_off(|| async {
                self.with_access(&self.live(account).await?, |auth| async move {
                    match self.name {
                        "google" => self.google_push(&auth, id, event).await,
                        "outlook" => self.outlook_push(&auth, id, event, again).await,
                        _ => self.icloud_push(&auth, id, event).await,
                    }
                })
                .await
            })
            .await,
        )
    }

    async fn remove(&self, account: &str, id: &str, our_id: &str) -> Option<Result<()>> {
        if !self.reads() {
            return None;
        }
        Some(
            backing_off(|| async {
                self.with_access(&self.live(account).await?, |auth| async move {
                    match self.name {
                        "google" => self.google_remove(&auth, id, our_id).await,
                        "outlook" => self.outlook_remove(&auth, id, our_id).await,
                        _ => self.icloud_remove(&auth, id, our_id).await,
                    }
                })
                .await
            })
            .await,
        )
    }

    async fn meeting(&self, account: &str, booking: &MeetingBooking, options: Option<Again>) -> Option<Result<Meeting>> {
        if self.reads() {
            return None;
        }
        let row = match self.live(account).await {
            Ok(row) => row,
            Err(e) => return Some(Err(e)),
        };
        if self.name == "google-meet" {
            return Some(self.meet_for_booking(&row, &booking.booking_id).await);
        }
        let again = options.and_then(|o| o.again).unwrap_or(false);
        Some(
            self.with_access(&row, |auth| async move {
                match self.name {
                    "teams" => self.teams_meeting(&auth, booking).await,
                    _ => self.zoom_meeting(&auth, booking, again).await,
                }
            })
            .await,
        )
    }

    async fn move_meeting(&self, account: &str, meeting: &MovedMeeting) -> Option<Result<()>> {
        if !self.offers(OutsideMethod::MoveMeeting) {
            return None;
        }
        Some(
            backing_off(|| async {
                self.with_access(&self.live(account).await?, |auth| async move {
                    if self.name == "teams" {
                        self.teams_change(&auth, &meeting.url, Some(meeting)).await
                    } else {
                        self.zoom_change(&auth, &meeting.url, Some(meeting)).await
                    }
                })
                .await
            })
            .await,
        )
    }

    async fn end_meeting(&self, account: &str, meeting: &BookedMeeting) -> Option<Result<()>> {
        if self.reads() {
            return None;
        }
        Some(
            backing_off(|| async {
                self.with_access(&self.live(account).await?, |auth| async move {
                    match self.name {
                        "google-meet" => self.google_end(&auth, &meeting.url).await,
                        "teams" => self.teams_change(&auth, &meeting.url, None).await,
                        _ => self.zoom_change(&auth, &meeting.url, None).await,
                    }
                })
                .await
            })
            .await,
        )
    }
}
