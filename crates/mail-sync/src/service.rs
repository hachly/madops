// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::ops::Deref;
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use axum::extract::Request;
use axum::response::Response;
use futures::future::{BoxFuture, FutureExt, Shared};
use madops_base::Platform;
use madops_base::db::{Database, Db, Row};
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::identity::crypto::{hex, hmac_sha256, random_bytes};
use madops_base::identity::jwt::b64url;
use madops_base::indexmap::IndexSet;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::seams::mail_sync::{
    monostate::{False, True},
    *,
};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::shared::{js::slice, product_name};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use tokio::task::JoinHandle;

use crate::http::{Failure, Kind, Result as Work};
use crate::provider::{App, Apps, DAY, Grant, Provider, Pulled};

pub const TOKEN_PURPOSE: &str = "mail-sync.refresh-token";
pub const LIMIT_WAIT: i64 = 30_000;
const OUTAGE_WAIT: i64 = 5_000;
const SEND_ANSWER: i64 = 120_000;
const FILE_TRIES: u32 = 3;

#[derive(Clone)]
pub struct SignIn {
    pub reference: String,
    pub provider: String,
    pub address: String,
    pub login_id: Option<String>,
    pub tenant: TenantContext,
    refresh_id: Arc<Mutex<Option<String>>>,
    pub status: String,
    pub reason: Option<String>,
    pub watch_id: Option<String>,
    pub watch_until: Option<i64>,
    pub client_state: Option<String>,
    pub cursor: Option<String>,
    pub limited_until: Option<i64>,
    pub created: i64,
}

pub fn tenant(account: String, sub: String) -> TenantContext {
    TenantContext::new(account, Some(sub), Principal::new(PrincipalKind::System, "mail-sync"), 1)
}

impl From<Row> for SignIn {
    fn from(row: Row) -> Self {
        Self {
            reference: row.string("ref"),
            provider: row.string("provider"),
            address: row.string("address"),
            login_id: row.str("login_secret_id"),
            tenant: tenant(row.string("account_id"), row.string("sub_account_id")),
            refresh_id: Arc::new(Mutex::new(row.str("refresh_token_id"))),
            status: row.string("status"),
            reason: row.str("status_reason"),
            watch_id: row.str("watch_id"),
            watch_until: row.ms("watch_until"),
            client_state: row.str("client_state_sha256"),
            cursor: row.str("last_cursor"),
            limited_until: row.ms("limited_until"),
            created: row.ms("created_at").unwrap_or_default(),
        }
    }
}

type Pending<T> = Shared<BoxFuture<'static, Work<T>>>;

#[derive(Default)]
pub struct State {
    tokens: HashMap<String, (String, i64)>,
    refreshing: HashMap<String, Pending<String>>,
    pub creating: HashMap<String, Pending<()>>,
    pub queue: IndexSet<String>,
    pub in_flight: HashSet<String>,
    pub again: HashSet<String>,
    pub watch_retry: HashMap<String, i64>,
    file_tries: HashMap<String, u32>,
    pub sessions: HashMap<String, crate::imap::Running>,
    pub session_retry: HashMap<String, i64>,
    pub pumps: usize,
    pub tasks: Vec<JoinHandle<()>>,
}

#[derive(Clone)]
pub struct Service(Arc<Inner>);

pub struct Inner {
    pub platform: Platform,
    apps: OnceLock<Apps>,
    hook_base: String,
    pub state: Mutex<State>,
    notice_key: String,
    pub gmail_turn: tokio::sync::RwLock<()>,
}

impl Deref for Service {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

pub fn refused(reason: impl Into<String>) -> SignInResult {
    SignInResult::Refused { ok: False, reason: reason.into() }
}

pub fn place_of(place: Option<&SignInPlace>) -> Result<(&str, &str, &str), Error> {
    if let Some(place) = place
        && let Some(sub) = place.sub_account_id.as_deref().filter(|id| !id.is_empty())
        && let Some(user) = place.user_id.as_deref().filter(|id| !id.is_empty())
    {
        return Ok((&place.account_id, sub, user));
    }
    Err(Error::other("a mailbox signs in for a User in a Sub-account"))
}

pub fn pending<T: Send + Sync + Clone + 'static>(work: impl Future<Output = Work<T>> + Send + 'static) -> Pending<T> {
    let started = tokio::spawn(work);
    async move { started.await.map_err(|e| Failure::new(Kind::Other, e.to_string()))? }.boxed().shared()
}

impl Service {
    pub fn new(platform: &Platform) -> Result<Self, Error> {
        Ok(Self(Arc::new(Inner {
            platform: platform.clone(),
            apps: OnceLock::new(),
            hook_base: platform.settings()?.hook_base.clone(),
            state: Mutex::default(),
            notice_key: b64url(&platform.key("mail-sync-notices")?),
            gmail_turn: tokio::sync::RwLock::default(),
        })))
    }

    pub fn apps(&self) -> &Apps {
        self.apps.get_or_init(|| Apps::from_env(&self.platform, &self.hook_base))
    }

    pub fn now(&self) -> i64 {
        self.platform.now()
    }

    pub async fn system(&self) -> Result<Db, Error> {
        Ok(Database::borrow(&self.platform.database.migrator).await?)
    }

    pub async fn load(&self, reference: &str) -> Result<Option<SignIn>, Error> {
        Ok(self.system().await?.query_opt("SELECT * FROM mail_sync.sign_ins WHERE ref = $1", params![reference]).await?.map(SignIn::from))
    }

    pub async fn revoke(&self, reference: &str, reason: &str) -> Result<(), Error> {
        self.system()
            .await?
            .execute("UPDATE mail_sync.sign_ins SET status = 'revoked', status_reason = $2 WHERE ref = $1 AND status = 'live'", params![reference, slice(reason, 0, Some(1000))])
            .await?;
        self.state.lock().unwrap().tokens.remove(reference);
        Ok(())
    }

    pub async fn mark_revoked(&self, reference: &str, reason: &str) -> Result<(), Error> {
        self.revoke(reference, reason).await?;
        self.enqueue(reference);
        Ok(())
    }

    pub async fn limit(&self, reference: &str, delay: i64) -> Result<(), Error> {
        self.system()
            .await?
            .execute("UPDATE mail_sync.sign_ins SET limited_until = $2, owed = true WHERE ref = $1", params![reference, iso_ms(self.now().saturating_add(delay))])
            .await?;
        Ok(())
    }

    async fn keep_refresh(&self, place: &TenantContext, refresh: String) -> Result<String, Error> {
        self.platform
            .database
            .with_side_tenant(place, |db| async move { secrets::put(&db, PutSecret { purpose: TOKEN_PURPOSE.into(), value: refresh, ..Default::default() }).await })
            .await
    }

    fn cache(&self, reference: &str, grant: &Grant) {
        self.state.lock().unwrap().tokens.insert(reference.to_owned(), (grant.access.clone(), self.now().saturating_add(grant.expires)));
    }

    async fn refresh_access(&self, row: &SignIn) -> Work<String> {
        let provider = self.apps().named(&row.provider).ok_or_else(|| Failure::refused(format!("{} is not set up on this server", row.provider)))?;
        let missing = || Failure::new(Kind::Revoked, "The sign-in keeps no refresh token.");
        let kept = row.refresh_id.lock().unwrap().clone().ok_or_else(missing)?;
        let id = kept.as_str();
        let database = &self.platform.database;
        let token = database.with_side_tenant(&row.tenant, |db| async move { secrets::get(&db, id, TOKEN_PURPOSE).await }).await?.ok_or_else(missing)?;
        let grant = provider.grant(&token, true, self.now()).await?;
        self.cache(&row.reference, &grant);
        if let Some(refresh) = grant.refresh.filter(|s| s != &token) {
            let fresh = self.keep_refresh(&row.tenant, refresh).await?;
            let changed = self
                .system()
                .await?
                .execute("UPDATE mail_sync.sign_ins SET refresh_token_id = $2 WHERE ref = $1 AND refresh_token_id IS NOT DISTINCT FROM $3", params![&row.reference, &fresh, id])
                .await?;
            let old = if changed > 0 { id } else { &fresh };
            database.with_side_tenant(&row.tenant, |db| async move { secrets::delete(&db, old).await }).await?;
            if changed > 0 {
                *row.refresh_id.lock().unwrap() = Some(fresh);
            }
        }
        Ok(grant.access)
    }

    async fn access(&self, row: &SignIn, force: bool) -> Work<String> {
        let task = {
            let mut state = self.state.lock().unwrap();
            if !force
                && let Some((token, until)) = state.tokens.get(&row.reference)
                && until.saturating_sub(60_000) > self.now()
            {
                return Ok(token.clone());
            }
            state
                .refreshing
                .entry(row.reference.clone())
                .or_insert_with(|| {
                    let service = self.clone();
                    let row = row.clone();
                    pending(async move {
                        let result = service.refresh_access(&row).await;
                        service.state.lock().unwrap().refreshing.remove(&row.reference);
                        result
                    })
                })
                .clone()
        };
        task.await
    }

    pub async fn with_access<T, F: Future<Output = Work<T>>>(&self, row: &SignIn, work: impl Fn(String) -> F) -> Work<T> {
        let work = &work;
        let run = |force| async move {
            let token = self.access(row, force).await?;
            work(token).await
        };
        match run(false).await {
            Err(e) if e.kind == Kind::Unauthorized => {
                self.state.lock().unwrap().tokens.remove(&row.reference);
                match run(true).await {
                    Err(mut e) if e.kind == Kind::Unauthorized => {
                        e.kind = Kind::Revoked;
                        Err(e)
                    }
                    other => other,
                }
            }
            other => other,
        }
    }

    async fn signed(&self, name: &str, provider: &Provider, code: &str, place: (&str, &str, &str)) -> Work<SignInResult> {
        let (account, sub, user) = place;
        let grant = provider.grant(code, false, self.now()).await?;
        let (read, send) = provider.allows(&grant.scopes);
        if !read || !send {
            if let Some(token) = grant.refresh.as_deref().filter(|s| !s.is_empty())
                && !(name == "gmail" && self.apps().shared_google)
            {
                let _ = provider.revoke(token).await;
            }
            let allowed = if read {
                "reading only"
            } else if send {
                "sending only"
            } else {
                "neither"
            };
            return Ok(refused(format!("the sign-in must allow us to read and send mail, and it allowed {allowed}. Sign in again and allow both.")));
        }
        let Some(refresh) = grant.refresh.clone() else {
            return Ok(refused(format!("{} gave no lasting access. Sign in again.", provider.label())));
        };
        let (address, user_id) = provider.identify(&grant, self.now()).await?;
        let reference = format!("cred_ms_{}", hex(&random_bytes(16)));
        let token_id = self.keep_refresh(&tenant(account.into(), sub.into()), refresh).await?;
        let row = self
            .system()
            .await?
            .query_opt(
                "INSERT INTO mail_sync.sign_ins (ref, sub_account_id, account_id, user_id, provider, address, provider_user_id, refresh_token_id, created_at, granted_scopes)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING *",
                params![&reference, sub, account, user, name, &address, user_id, token_id, iso_ms(self.now()), &grant.scopes],
            )
            .await?;
        self.cache(&reference, &grant);
        if let Some(row) = row.map(SignIn::from)
            && let Err(e) = self.set_watch(&row).await
        {
            self.failed(&row, e).await?;
        }
        Ok(SignInResult::Signed { ok: True, address, credential_ref: reference })
    }

    async fn owed(&self, reference: &str) -> Result<Changes, Error> {
        self.system().await?.execute("UPDATE mail_sync.sign_ins SET owed = true WHERE ref = $1", params![reference]).await?;
        Ok(limited())
    }

    async fn matched(&self, reference: &str, mut pulled: Pulled, t: i64) -> Result<Changes, Error> {
        let mut matches = IndexSet::new();
        for m in &pulled.mail {
            matches.insert(format!("id:{}", m.id));
            if let Some(id) = &m.message_id {
                matches.insert(format!("mid:{id}"));
            }
        }
        let mut ours = HashMap::new();
        if !matches.is_empty() {
            let sends = self
                .system()
                .await?
                .query(
                    "SELECT match, provider_id, ref FROM mail_sync.sends WHERE sign_in = $1 AND (match = ANY ($2::text[]) OR 'id:' || provider_id = ANY ($2::text[]))",
                    params![reference, matches.into_iter().collect::<Vec<_>>()],
                )
                .await?;
            for send in sends {
                ours.insert(send.string("match"), send.string("ref"));
                if let Some(id) = send.str("provider_id") {
                    ours.insert(format!("id:{id}"), send.string("ref"));
                }
            }
        }
        for m in &mut pulled.mail {
            m.ours = ours.get(&format!("id:{}", m.id)).or_else(|| m.message_id.as_ref().and_then(|id| ours.get(&format!("mid:{id}")))).cloned();
        }
        if pulled.mail.iter().any(|m| m.folder == MailFolder::Sent && m.ours.is_none()) {
            let waiting = self
                .system()
                .await?
                .query_opt("SELECT 1 FROM mail_sync.sends WHERE sign_in = $1 AND provider_id IS NULL AND created_at > $2 LIMIT 1", params![reference, iso_ms(t - SEND_ANSWER)])
                .await?;
            if waiting.is_some() {
                return self.owed(reference).await;
            }
        }
        self.system()
            .await?
            .execute(
                "UPDATE mail_sync.sign_ins SET last_cursor = $2, checked_at = $3, synced_at = $3, owed = false, limited_until = NULL WHERE ref = $1",
                params![reference, &pulled.cursor, iso_ms(t)],
            )
            .await?;
        if pulled.more {
            self.state.lock().unwrap().again.insert(reference.into());
        }
        Ok(Changes::Pulled { ok: True, mail: pulled.mail, cursor: pulled.cursor, more: pulled.more, backlog: pulled.backlog })
    }
}

fn limited() -> Changes {
    Changes::Refused { ok: False, reason: ChangesRefusal::RateLimited, detail: None }
}

fn revoked(detail: Option<String>) -> Changes {
    Changes::Refused { ok: False, reason: ChangesRefusal::Revoked, detail }
}

pub struct SendHooks<'a> {
    service: &'a Service,
    sign_in: &'a str,
    reference: &'a str,
    options: &'a MailSendOptions,
}

impl SendHooks<'_> {
    pub fn may_write(&self) -> bool {
        (self.options.may_write)()
    }

    pub async fn left(&self) -> Result<Option<String>, Error> {
        let row = self
            .service
            .system()
            .await?
            .query_opt(
                "SELECT substr(match, 4) AS id FROM mail_sync.sends WHERE sign_in = $1 AND ref = $2 AND match LIKE 'id:%' AND provider_id IS NULL",
                params![self.sign_in, self.reference],
            )
            .await?;
        Ok(row.and_then(|row| row.str("id")))
    }

    pub async fn discard(&self, key: &str) -> Result<(), Error> {
        self.service
            .system()
            .await?
            .execute(
                "DELETE FROM mail_sync.sends WHERE sign_in = $1 AND ref = $2 AND match = $3 AND provider_id IS NULL",
                params![self.sign_in, self.reference, key],
            )
            .await?;
        Ok(())
    }

    pub async fn record(&self, key: &str) -> Result<(), Error> {
        self.service.system().await?.execute(
            "INSERT INTO mail_sync.sends (sign_in, ref, match, created_at) VALUES ($1, $2, $3, $4) ON CONFLICT (sign_in, ref) DO UPDATE SET match = EXCLUDED.match, provider_id = NULL, created_at = EXCLUDED.created_at",
            params![self.sign_in,self.reference,key,iso_ms(self.service.now())]).await?;
        Ok(())
    }
}

#[async_trait]
impl MailSync for Service {
    #[cfg(feature = "harness")]
    fn bind_providers(&self, providers: bridged::Providers) -> Result<(), Error> {
        self.apps.set(Apps::bridged(providers)).map_err(|_| Error::other("Mailbox providers are already configured."))
    }

    fn name(&self) -> String {
        "mailbox".into()
    }

    fn signing_secret(&self, reference: &str) -> String {
        hex(&hmac_sha256(self.notice_key.as_bytes(), format!("mailbox-notice:{reference}").as_bytes()))
    }

    async fn google_workspace_access(&self, reference: &str, place: &WorkspacePlace, scopes: &[String], force: bool) -> Result<Option<WorkspaceAccess>, Error> {
        let row = self
            .system()
            .await?
            .query_opt(
                "SELECT * FROM mail_sync.sign_ins WHERE ref = $1 AND account_id = $2 AND sub_account_id = $3
             AND user_id = $4 AND provider = 'gmail' AND status = 'live' AND granted_scopes @> $5::text[]",
                params![reference, &place.account_id, &place.sub_account_id, &place.user_id, scopes],
            )
            .await?;
        let Some(row) = row else { return Ok(None) };
        Ok(Some(WorkspaceAccess { user_id: row.string("provider_user_id"), token: self.access(&row.into(), force).await? }))
    }

    fn authorize_url(&self, provider: OauthMailbox, input: &AuthorizeInput) -> Option<String> {
        Some(self.apps().oauth(provider)?.authorize_url(input))
    }

    fn oauth_client_id(&self, provider: OauthMailbox) -> Option<String> {
        Some(self.apps().oauth(provider)?.client_id.clone())
    }

    fn oauth_app_name(&self, provider: OauthMailbox) -> Option<String> {
        match provider {
            OauthMailbox::Gmail => Some(product_name(self.apps().google()?.app_name.as_deref())),
            OauthMailbox::Outlook => None,
        }
    }

    async fn sign_in(&self, provider: MailboxProvider, credentials: &MailboxCredentials, place: Option<&SignInPlace>) -> Result<SignInResult, Error> {
        let (name, brand, label) = match provider {
            MailboxProvider::Gmail => ("gmail", "Gmail", "Google"),
            MailboxProvider::Outlook => ("outlook", "Outlook", "Microsoft"),
            MailboxProvider::Imap => return self.imap_sign_in(credentials, place).await,
        };
        let MailboxCredentials::Code { code } = credentials else { return Ok(refused(format!("{brand} signs in with the code its own sign-in gives."))) };
        let Some(app) = self.apps().named(name) else { return Ok(refused(format!("{label} sign-in is not set up on this server."))) };
        let place = place_of(place)?;
        let work = self.signed(name, app, code, place);
        let result = if name == "gmail" { self.gmail_gate(false, work).await } else { work.await };
        match result {
            Ok(signed) => Ok(signed),
            Err(e) if e.kind == Kind::Other => Err(e.into()),
            Err(e) if e.kind == Kind::Refused => Ok(refused(e.message)),
            Err(e) => Ok(refused(format!("{label} could not be reached ({}). Try again.", e.message))),
        }
    }

    async fn changes(&self, reference: &str, cursor: Option<&str>) -> Result<Changes, Error> {
        let Some(row) = self.load(reference).await? else { return Ok(revoked(None)) };
        if row.status != "live" {
            return Ok(revoked(row.reason.filter(|s| !s.is_empty())));
        }
        if row.limited_until.is_some_and(|until| until > self.now()) {
            return self.owed(reference).await;
        }
        let t = self.now();
        let from = row.created - BACKFILL_DAYS * DAY;
        let pulled = match self.apps().named(&row.provider) {
            Some(provider) => self.with_access(&row, |token| async move { provider.pull(&token, cursor, t, from).await }).await,
            None if row.provider == "imap" => match self.imap_session(&row).await {
                Ok(session) => session.pull(cursor, t, from).await,
                Err(e) => Err(e),
            },
            None => Err(Failure::new(Kind::Revoked, format!("{} is not set up on this server", row.provider))),
        };
        match pulled {
            Ok(pulled) => self.matched(reference, pulled, t).await,
            Err(e) if e.kind == Kind::Other => Err(e.into()),
            Err(e) if e.kind == Kind::Revoked => {
                self.revoke(reference, &e.message).await?;
                Ok(revoked(Some(e.message)))
            }
            Err(e) => {
                let limited_by_provider = e.kind == Kind::RateLimited;
                self.limit(reference, e.wait_ms(if limited_by_provider { LIMIT_WAIT } else { OUTAGE_WAIT })).await?;
                if !limited_by_provider {
                    report_error("mail-sync", &e.message)
                }
                Ok(limited())
            }
        }
    }

    async fn files(&self, reference: &str, at: &str) -> Result<Option<Vec<MailFile>>, Error> {
        let Some(row) = self.load(reference).await?.filter(|row| row.status == "live") else { return Ok(None) };
        let found = match self.apps().named(&row.provider) {
            Some(provider) => self.with_access(&row, |token| async move { provider.files(&token, at, self.now()).await }).await,
            None => match self.imap_session(&row).await {
                Ok(session) => session.files(at, self.now()).await,
                Err(e) => Err(e),
            },
        };
        let mail = format!("{reference} {at}");
        let failed = match found {
            Ok(files) => {
                self.state.lock().unwrap().file_tries.remove(&mail);
                return Ok(Some(files));
            }
            Err(e) => e,
        };
        if matches!(failed.kind, Kind::RateLimited | Kind::Unavailable) {
            let tries = {
                let mut state = self.state.lock().unwrap();
                let tries = state.file_tries.entry(mail.clone()).or_default();
                *tries += 1;
                *tries
            };
            if tries < FILE_TRIES {
                self.limit(reference, failed.wait_ms(LIMIT_WAIT)).await?;
                return Err(failed.into());
            }
        }
        self.state.lock().unwrap().file_tries.remove(&mail);
        if failed.kind != Kind::Gone {
            report_error("mail-sync", &failed.message);
        }
        Ok(None)
    }

    async fn release(&self, reference: &str) -> Result<(), Error> {
        if self.load(reference).await?.is_none_or(|r| r.status == "released") {
            return Ok(());
        }
        self.system().await?.execute("UPDATE mail_sync.sign_ins SET status = 'released', released_at = $2 WHERE ref = $1", params![reference, iso_ms(self.now())]).await?;
        {
            let mut state = self.state.lock().unwrap();
            state.queue.shift_remove(reference);
            state.again.remove(reference);
            state.tokens.remove(reference);
        }
        self.cleanups(self.now(), Some(reference)).await
    }

    async fn sync_again(&self, reference: &str) -> Result<(), Error> {
        self.owed(reference).await.map(|_| ())
    }

    fn backlog(&self, reference: &str) -> i64 {
        let state = self.state.lock().unwrap();
        i64::from(state.queue.contains(reference) || state.in_flight.contains(reference) || state.again.contains(reference))
    }

    async fn reconcile(&self) -> Result<(), Error> {
        let t = self.now();
        self.cleanups(t, None).await?;
        self.renewals(t).await?;
        self.imap_sessions(t).await?;
        self.checks(t).await
    }

    async fn receive(&self, request: Request) -> Response {
        match self.handle_push(request).await {
            Ok(answer) => answer,
            Err(e) => {
                report_error("mail-sync", &e.to_string());
                madops_base::front::Reply::default().empty(500)
            }
        }
    }

    async fn send(&self, request: &MailboxSend, options: MailSendOptions) -> Result<SendOutcome, Error> {
        self.send_ordered(&request.clone().into(), options).await
    }

    async fn send_ordered(&self, request: &OrderedMailboxSend, options: MailSendOptions) -> Result<SendOutcome, Error> {
        let row = match &request.account {
            Some(reference) => self.load(reference).await?,
            None => None,
        };
        let Some(row) = row.filter(|s| s.status == "live") else {
            return Ok(SendOutcome::Refused { reason: "The mailbox is not connected: sign in to it again to send through it.".into(), code: None });
        };
        let provider = self.apps().named(&row.provider);
        if provider.is_none() && row.provider != "imap" {
            return Ok(SendOutcome::Refused { reason: format!("{} is not set up on this server.", row.provider), code: None });
        }
        if let Some(until) = row.limited_until.filter(|until| *until > self.now()) {
            return Ok(SendOutcome::Throttled { retry_after_seconds: Some(((until - self.now()) as f64 / 1000.).ceil() as i64) });
        }
        let hooks = SendHooks { service: self, sign_in: &row.reference, reference: &request.ref_, options: &options };
        let hooks = &hooks;
        let address = &row.address;
        let result = if let Some(provider) = provider {
            self.with_access(&row, |token| async move {
                match &provider.app {
                    App::Microsoft(graph) => graph.send(&token, request, hooks, self.now()).await,
                    App::Google(google) => google.send(&token, request, address, hooks, self.now()).await,
                }
            })
            .await
        } else {
            self.imap_send(&row, request, hooks).await
        };
        match result {
            Ok(outcome) => {
                if let SendOutcome::Sent { provider_id } = &outcome {
                    self.system()
                        .await?
                        .execute("UPDATE mail_sync.sends SET provider_id = $3 WHERE sign_in = $1 AND ref = $2", params![&row.reference, &request.ref_, provider_id])
                        .await?;
                }
                Ok(outcome)
            }
            Err(e) if e.kind == Kind::Revoked => {
                self.mark_revoked(&row.reference, &e.message).await?;
                Ok(SendOutcome::Refused { reason: "The provider withdrew our access to the mailbox: sign in to it again to send through it.".into(), code: None })
            }
            Err(e) if e.kind == Kind::Other => Err(e.into()),
            Err(e) if e.kind == Kind::RateLimited => Ok(e.throttled()),
            Err(e) if e.kind == Kind::Ours => {
                report_error("mail-sync", &e.message);
                Ok(SendOutcome::Unavailable { retry_after_seconds: Some(e.wait_ms(LIMIT_WAIT) / 1000), reason: format!("{} did not accept this server", if row.provider == "gmail" { "Google" } else { "Microsoft" }) })
            }
            Err(_) => Ok(SendOutcome::NotWritten),
        }
    }

    async fn lookup(&self, reference: &str, options: Option<LookupOptions>) -> Result<MailboxLookup, Error> {
        let Ok(db) = self.system().await else { return Ok(MailboxLookup::Null) };
        let found = db.query_opt("SELECT provider_id, sign_in, match, created_at FROM mail_sync.sends WHERE ref = $1 ORDER BY created_at DESC LIMIT 1", params![reference]).await;
        drop(db);
        let Ok(found) = found else { return Ok(MailboxLookup::Null) };
        let Some(row) = found else { return Ok(MailboxLookup::Bool(false)) };
        if let Some(id) = row.str("provider_id") {
            return Ok(MailboxLookup::ProviderId(id));
        }
        let sign_in = row.string("sign_in");
        if let Some(login) = self.load(&sign_in).await.ok().flatten()
            && login.status == "live"
            && login.provider == "gmail"
            && !login.limited_until.is_some_and(|until| until > self.now())
            && let Some(google) = self.apps().google()
            && let Some(mid) = row.string("match").strip_prefix("mid:")
            && let Ok(Some(id)) = self.with_access(&login, |token| async move { google.find(&token, mid, self.now()).await }).await
        {
            if let Ok(db) = self.system().await {
                let _ = db.execute("UPDATE mail_sync.sends SET provider_id = $3 WHERE sign_in = $1 AND ref = $2 AND provider_id IS NULL", params![sign_in, reference, &id]).await;
            }
            return Ok(MailboxLookup::ProviderId(id));
        }
        let since = row.ms("created_at").unwrap_or_default().max(options.map_or(0, |o| o.attempt_at));
        Ok(if self.now() - since < MAILBOX_LOOKUP_WAIT_MS { MailboxLookup::Null } else { MailboxLookup::Unknown })
    }

    fn timeout_ms(&self) -> i64 {
        MAILBOX_SEND_TIMEOUT_MS
    }

    async fn stop(&self) -> Result<(), Error> {
        loop {
            let tasks = std::mem::take(&mut self.state.lock().unwrap().tasks);
            if tasks.is_empty() {
                if self.state.lock().unwrap().sessions.is_empty() {
                    break;
                }
                self.close_sessions().await;
            }
            for task in tasks {
                let _ = task.await;
            }
        }
        *self.state.lock().unwrap() = State::default();
        if let Some(google) = self.apps().google() {
            google.push_keys.clear()
        }
        Ok(())
    }
}
