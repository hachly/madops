// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use madops_base::db::{Database, Db, Row, TxOptions};
use madops_base::error::Error;
use madops_base::kit::find_provider_connection;
use madops_base::params;
use madops_base::secrets::{PutSecret, secrets};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::http::{CallError, Trouble, TroubleKind, pause};
use crate::marketing::ads::common::schedule_ad_sync;

pub const GRANT_SECRET: &str = "marketing.social-grant";
pub const META_OWN: &str = "meta-ads-own";
pub const META_OWN_PENDING: &str = "meta-ads-own-pending";
const SYSTEM_ID: &str = "social-networks";
const PREFIX: &str = "grant:";
const LEASE_SECONDS: i64 = 120;
const LEASE_MARGIN_MS: f64 = 10_000.0;
const WAIT_MS: u64 = 20_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub access: String,
    pub refresh: Option<String>,
    pub expires_at: Option<i64>,
    pub refresh_expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<serde_json::Map<String, Value>>,
}

impl Tokens {
    pub fn extra(&self, key: &str) -> Option<&str> {
        self.extra.as_ref()?.get(key)?.as_str()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantPlace {
    pub account_id: String,
    pub sub_account_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Grant {
    pub id: String,
    pub place: GrantPlace,
    pub network: String,
    pub subject: String,
    pub refs: Vec<String>,
    pub app: String,
}

#[async_trait::async_trait]
pub trait RefreshPolicy: Send + Sync {
    fn label(&self) -> String;
    fn app(&self) -> Option<String>;
    fn due(&self, tokens: &Tokens, now: i64) -> bool;
    async fn refresh(&self, tokens: &Tokens) -> Result<Tokens, CallError>;
}

pub struct KeepInput {
    pub network: String,
    pub subject: String,
    pub refs: Vec<String>,
    pub tokens: Tokens,
    pub app: String,
}

pub enum Opened {
    Ready { grant: Grant, tokens: Tokens },
    Refreshing,
}

pub fn fingerprint(client_id: &str) -> String {
    let digest = Sha256::digest(client_id.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect::<String>()[..16].to_owned()
}

#[derive(Clone, Debug)]
struct GrantRow {
    id: String,
    account_id: String,
    sub_account_id: String,
    network: String,
    subject: String,
    refs: Vec<String>,
    holders: i64,
    secret_id: Option<String>,
    app: String,
    status: String,
    status_reason: Option<String>,
}

fn grant_row(row: &Row) -> GrantRow {
    GrantRow {
        id: row.string("id"),
        account_id: row.string("account_id"),
        sub_account_id: row.string("sub_account_id"),
        network: row.string("network"),
        subject: row.string("subject"),
        refs: row.value("refs").as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
        holders: row.i64("holders").unwrap_or(0),
        secret_id: row.str("secret_id"),
        app: row.string("app"),
        status: row.string("status"),
        status_reason: row.str("status_reason"),
    }
}

type SharedError = Arc<CallError>;
type Running = Shared<BoxFuture<'static, Result<Tokens, SharedError>>>;

fn unshared(error: &SharedError) -> CallError {
    match error.as_ref() {
        CallError::Trouble(trouble) => CallError::Trouble(trouble.clone()),
        CallError::Unreached(unreached) => CallError::Unreached(unreached.clone()),
        CallError::Other(error) => CallError::Other(Error::other(error.to_string())),
    }
}

fn revoked(reason: impl Into<String>) -> CallError {
    CallError::Trouble(Trouble::new(TroubleKind::Revoked, reason))
}

fn unavailable(reason: impl Into<String>) -> CallError {
    CallError::Trouble(Trouble::new(TroubleKind::Unavailable, reason))
}

fn iso_or_null(ms: Option<i64>) -> Option<String> {
    ms.map(madops_base::json::iso_ms)
}

pub type OnError = Arc<dyn Fn(&CallError) + Send + Sync>;

struct Inner {
    database: Database,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    on_error: Option<OnError>,
    opened: Mutex<HashMap<String, Tokens>>,
    running: Mutex<HashMap<String, Running>>,
}

#[derive(Clone)]
pub struct Keeper(Arc<Inner>);

pub struct KeeperOptions {
    pub database: Database,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub on_error: Option<OnError>,
}

pub fn create_keeper(options: KeeperOptions) -> Keeper {
    Keeper(Arc::new(Inner { database: options.database, now: options.now, on_error: options.on_error, opened: Mutex::new(HashMap::new()), running: Mutex::new(HashMap::new()) }))
}

fn as_system(place: &GrantPlace) -> TenantContext {
    TenantContext::new(place.account_id.clone(), Some(place.sub_account_id.clone()), Principal { kind: PrincipalKind::System, id: SYSTEM_ID.into(), on_behalf_of: None }, 1)
}

fn place_of(row: &GrantRow) -> GrantPlace {
    GrantPlace { account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() }
}

fn grant_of(row: &GrantRow) -> Grant {
    Grant { id: row.id.clone(), place: place_of(row), network: row.network.clone(), subject: row.subject.clone(), refs: row.refs.clone(), app: row.app.clone() }
}

fn id_of(reference: &str) -> Option<String> {
    let id = reference.strip_prefix(PREFIX)?;
    let shape = id.len() == 36
        && id.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() });
    shape.then(|| id.to_owned())
}

fn other(error: Error) -> CallError {
    CallError::Other(error)
}

fn parse_tokens(value: &str) -> Result<Tokens, CallError> {
    serde_json::from_str(value).map_err(|e| other(Error::other(e.to_string())))
}

fn stored(tokens: &Tokens) -> String {
    madops_base::json::stringify(&serde_json::to_value(tokens).unwrap_or(Value::Null))
}

impl Keeper {
    fn now(&self) -> i64 {
        (self.0.now)()
    }

    fn report(&self, error: &CallError) {
        if let Some(on_error) = &self.0.on_error {
            on_error(error);
        }
    }

    async fn system_query(&self, sql: &'static str, params: &[madops_base::db::Param]) -> Result<Vec<Row>, CallError> {
        let params = params.to_vec();
        self.0.database.system(|db| async move { Ok(db.query(sql, &params).await?) }).await.map_err(other)
    }

    async fn system_execute(&self, sql: &'static str, params: &[madops_base::db::Param]) -> Result<u64, CallError> {
        let params = params.to_vec();
        self.0.database.system(|db| async move { Ok(db.execute(sql, &params).await?) }).await.map_err(other)
    }

    async fn tenant<T: Send + 'static, F, Fut>(&self, place: &GrantPlace, work: F) -> Result<T, CallError>
    where
        F: FnOnce(Db) -> Fut + Send,
        Fut: std::future::Future<Output = Result<T, Error>> + Send,
    {
        self.0.database.with_tenant(&as_system(place), &TxOptions::default(), work).await.map_err(other)
    }

    async fn load(&self, id: &str) -> Result<Option<GrantRow>, CallError> {
        let rows = self.system_query("SELECT * FROM social_grants WHERE id = $1", &params![id.to_owned()]).await?;
        Ok(rows.first().map(grant_row))
    }

    async fn open(&self, row: &GrantRow) -> Result<Tokens, CallError> {
        let Some(secret_id) = row.secret_id.clone() else { return Err(revoked(row.status_reason.clone().unwrap_or_else(|| "The sign-in was given back.".into()))) };
        if let Some(known) = self.0.opened.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&secret_id) {
            return Ok(known.clone());
        }
        let id = secret_id.clone();
        let value = self.tenant(&place_of(row), |db| async move { secrets::get(&db, &id, GRANT_SECRET).await }).await?;
        let Some(value) = value else { return Err(revoked("The sign-in could not be read; connect the account again.")) };
        let tokens = parse_tokens(&value)?;
        self.0.opened.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(secret_id, tokens.clone());
        Ok(tokens)
    }

    async fn mark_revoked(&self, row: &GrantRow, reason: &str, owner: Option<&str>) -> Result<(), CallError> {
        let (sub, account, id, owner, reason) = (row.sub_account_id.clone(), row.account_id.clone(), row.id.clone(), owner.map(str::to_owned), crate::objects::js_slice(reason, 0, Some(1000)));
        self.tenant(&place_of(row), |db| async move {
            let rows = db
                .query(
                    "SELECT secret_id FROM social_grants WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'live' AND ($4::uuid IS NULL OR lease_owner = $4) FOR UPDATE",
                    &params![sub.clone(), account.clone(), id.clone(), owner],
                )
                .await?;
            let Some(held) = rows.first() else { return Ok(()) };
            db.execute(
                "UPDATE social_grants SET status = 'revoked', status_reason = $4, secret_id = NULL, lease_owner = NULL, lease_until = NULL, version = version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &params![sub, account, id, reason],
            )
            .await?;
            if let Some(secret_id) = held.str("secret_id") {
                secrets::delete(&db, &secret_id).await?;
            }
            Ok(())
        })
        .await
    }

    async fn claim(&self, id: &str) -> Result<Option<String>, CallError> {
        let owner = madops_base::ids::random_uuid();
        let count = self
            .system_execute(
                "UPDATE social_grants SET lease_owner = $2, lease_until = now() + make_interval(secs => $3)
        WHERE id = $1 AND status = 'live' AND (lease_until IS NULL OR lease_until <= now())",
                &params![id.to_owned(), owner.clone(), LEASE_SECONDS],
            )
            .await?;
        Ok((count == 1).then_some(owner))
    }

    async fn release_lease(&self, id: &str, owner: &str) -> Result<(), CallError> {
        self.system_execute("UPDATE social_grants SET lease_owner = NULL, lease_until = NULL WHERE id = $1 AND lease_owner = $2", &params![id.to_owned(), owner.to_owned()]).await?;
        Ok(())
    }

    fn refresh_here(&self, row: GrantRow, policy: Arc<dyn RefreshPolicy>) -> BoxFuture<'static, Result<Tokens, CallError>> {
        let keeper = self.clone();
        async move {
            let Some(owner) = keeper.claim(&row.id).await? else { return keeper.wait_for_other(row, policy).await };
            let result = keeper.refresh_held(&row, policy.as_ref(), &owner).await;
            if let Err(error) = keeper.release_lease(&row.id, &owner).await {
                keeper.report(&error);
            }
            result
        }
        .boxed()
    }

    async fn refresh_held(&self, row: &GrantRow, policy: &dyn RefreshPolicy, owner: &str) -> Result<Tokens, CallError> {
        let fresh = self.load(&row.id).await?;
        let fresh = match fresh {
            Some(fresh) if fresh.status == "live" => fresh,
            other => return Err(revoked(other.and_then(|f| f.status_reason).unwrap_or_else(|| "The sign-in was given back.".into()))),
        };
        let current = self.open(&fresh).await?;
        if !policy.due(&current, self.now()) {
            return Ok(current);
        }
        if let Some(app) = policy.app()
            && fresh.app != app
        {
            return Err(revoked(format!(
                "This server's {} app is not the one that connected this account, so its sign-in cannot be renewed here. Connect the account again.",
                policy.label()
            )));
        }
        let next = match policy.refresh(&current).await {
            Ok(next) => next,
            Err(CallError::Trouble(trouble)) if trouble.code.as_deref() == Some("invalid_client") => {
                let ours = CallError::Trouble(
                    Trouble::new(TroubleKind::Unavailable, format!("{}: this server's app was refused renewing a sign-in (invalid_client); fix its client id and secret.", policy.label()))
                        .with_code(Some("invalid_client".into())),
                );
                self.report(&ours);
                return Err(ours);
            }
            Err(error) => {
                if let CallError::Trouble(trouble) = &error
                    && trouble.kind == TroubleKind::Revoked
                {
                    self.mark_revoked(&fresh, &trouble.message, Some(owner)).await?;
                }
                return Err(error);
            }
        };
        let kept = Tokens {
            refresh: next.refresh.clone().or(current.refresh.clone()),
            refresh_expires_at: if next.refresh.is_none() { current.refresh_expires_at } else { next.refresh_expires_at },
            ..next
        };
        let (id, owner, label, value, expires, refresh_expires) =
            (fresh.id.clone(), owner.to_owned(), policy.label(), stored(&kept), iso_or_null(kept.expires_at), iso_or_null(kept.refresh_expires_at));
        let written = self
            .tenant(&place_of(&fresh), |db| async move {
                let rows = db
                    .query(
                        "SELECT secret_id, extract(epoch FROM (lease_until - now())) * 1000 AS left_ms FROM social_grants WHERE id = $1 AND lease_owner = $2 AND status = 'live' FOR UPDATE",
                        &params![id.clone(), owner.clone()],
                    )
                    .await?;
                let Some(held) = rows.first() else { return Ok(None) };
                let left = crate::objects::number(&held.value("left_ms"));
                if left < LEASE_MARGIN_MS {
                    return Ok(None);
                }
                let secret_id = secrets::put(&db, PutSecret { purpose: GRANT_SECRET.into(), value, sub_account_id: None }).await?;
                db.execute(
                    "UPDATE social_grants SET secret_id = $3, expires_at = $4, refresh_expires_at = $5, refreshed_at = now(), lease_owner = NULL, lease_until = NULL, version = version + 1
            WHERE id = $1 AND lease_owner = $2",
                    &params![id, owner, secret_id.clone(), expires, refresh_expires],
                )
                .await?;
                if let Some(old) = held.str("secret_id") {
                    secrets::delete(&db, &old).await?;
                }
                Ok(Some(secret_id))
            })
            .await?;
        let Some(secret_id) = written else { return Err(unavailable(format!("The {label} sign-in was being renewed elsewhere; try again in a moment."))) };
        self.0.opened.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(secret_id, kept.clone());
        Ok(kept)
    }

    async fn wait_for_other(&self, row: GrantRow, policy: Arc<dyn RefreshPolicy>) -> Result<Tokens, CallError> {
        let mut waited = 0;
        while waited < WAIT_MS {
            pause(500, None).await.map_err(other)?;
            let fresh = self.load(&row.id).await?;
            let fresh = match fresh {
                Some(fresh) if fresh.status == "live" => fresh,
                other => return Err(revoked(other.and_then(|f| f.status_reason).unwrap_or_else(|| "The sign-in was given back.".into()))),
            };
            let tokens = self.open(&fresh).await?;
            if !policy.due(&tokens, self.now()) {
                return Ok(tokens);
            }
            let rows = self.system_query("SELECT lease_until IS NULL OR lease_until <= now() AS free FROM social_grants WHERE id = $1", &params![row.id.clone()]).await?;
            if rows.first().and_then(|r| r.value("free").as_bool()) == Some(true) {
                return self.refresh_here(fresh, policy).await;
            }
            waited += 500;
        }
        Err(unavailable(format!("The {} sign-in is being renewed; try again in a moment.", policy.label())))
    }

    fn refresh_once(&self, row: GrantRow, policy: Arc<dyn RefreshPolicy>) -> BoxFuture<'static, Result<Tokens, CallError>> {
        let mut running = self.0.running.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let work = match running.get(&row.id) {
            Some(known) => known.clone(),
            None => {
                let keeper = self.clone();
                let id = row.id.clone();
                let key = id.clone();
                let work: Running = async move {
                    let result = keeper.refresh_here(row, policy).await.map_err(Arc::new);
                    keeper.0.running.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&id);
                    result
                }
                .boxed()
                .shared();
                running.insert(key, work.clone());
                work
            }
        };
        drop(running);
        async move { work.await.map_err(|e| unshared(&e)) }.boxed()
    }

    pub async fn keep(&self, place: &GrantPlace, input: KeepInput) -> Result<String, CallError> {
        if input.refs.is_empty() {
            return Err(other(Error::other("a grant connects at least one account")));
        }
        let id = madops_base::ids::random_uuid();
        let (sub, account, grant_id) = (place.sub_account_id.clone(), place.account_id.clone(), id.clone());
        let value = stored(&input.tokens);
        let (expires, refresh_expires) = (iso_or_null(input.tokens.expires_at), iso_or_null(input.tokens.refresh_expires_at));
        let KeepInput { network, subject, refs, tokens, app } = input;
        let secret_id = self
            .tenant(place, |db| async move {
                let secret_id = secrets::put(&db, PutSecret { purpose: GRANT_SECRET.into(), value, sub_account_id: None }).await?;
                let older = db
                    .query(
                        "SELECT * FROM social_grants WHERE sub_account_id = $1 AND account_id = $2 AND status = 'live'
                           AND ((network = $3 AND subject = $4) OR (network <> $3 AND $3 IN ('meta-ads', 'meta-ads-own') AND network IN ('meta-ads', 'meta-ads-own')) OR (network = $3 AND $3 = 'meta-ads-own')) FOR UPDATE",
                        &params![sub.clone(), account.clone(), network.clone(), subject.clone()],
                    )
                    .await?;
                for old in older.iter().map(grant_row) {
                    let overlap: Vec<&String> = old.refs.iter().filter(|r| refs.contains(r)).collect();
                    if overlap.is_empty() {
                        continue;
                    }
                    let left: Vec<String> = old.refs.iter().filter(|r| !overlap.contains(r)).cloned().collect();
                    let holders = old.holders.min(left.len() as i64);
                    if left.is_empty() || holders == 0 {
                        db.execute(
                            "UPDATE social_grants SET status = 'revoked', status_reason = 'A newer sign-in replaced it.', secret_id = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                            &params![sub.clone(), account.clone(), old.id.clone()],
                        )
                        .await?;
                        if let Some(old_secret) = &old.secret_id {
                            secrets::delete(&db, old_secret).await?;
                        }
                    } else {
                        db.execute(
                            "UPDATE social_grants SET refs = $4, holders = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                            &params![sub.clone(), account.clone(), old.id.clone(), madops_base::db::Param::array(&left), holders],
                        )
                        .await?;
                    }
                }
                db.execute(
                    "INSERT INTO social_grants (sub_account_id, account_id, id, network, subject, refs, holders, secret_id, expires_at, refresh_expires_at, app, status)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'live')",
                    &params![sub, account, grant_id, network, subject, madops_base::db::Param::array(&refs), refs.len() as i64, secret_id.clone(), expires, refresh_expires, app],
                )
                .await?;
                Ok(secret_id)
            })
            .await?;
        self.0.opened.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(secret_id, tokens);
        Ok(format!("{PREFIX}{id}"))
    }

    pub async fn tokens(&self, reference: &str, policy: Arc<dyn RefreshPolicy>, wait: bool) -> Result<Opened, CallError> {
        let row = match id_of(reference) {
            Some(id) => self.load(&id).await?,
            None => None,
        };
        let Some(row) = row else { return Err(revoked("The account was connected another way; connect it again.")) };
        if row.status != "live" {
            return Err(revoked(row.status_reason.clone().unwrap_or_else(|| "The sign-in was given back.".into())));
        }
        let tokens = self.open(&row).await?;
        if !policy.due(&tokens, self.now()) {
            return Ok(Opened::Ready { grant: grant_of(&row), tokens });
        }
        if !wait {
            let work = self.refresh_once(row.clone(), policy);
            let keeper = self.clone();
            tokio::spawn(async move {
                if let Err(error) = work.await
                    && !matches!(error, CallError::Trouble(_))
                {
                    keeper.report(&error);
                }
            });
            if tokens.expires_at.is_some_and(|at| at <= self.now() + 60_000) {
                return Ok(Opened::Refreshing);
            }
            return Ok(Opened::Ready { grant: grant_of(&row), tokens });
        }
        let grant = grant_of(&row);
        Ok(Opened::Ready { grant, tokens: self.refresh_once(row, policy).await? })
    }

    pub async fn release<F, Fut>(&self, reference: &str, revoke: F) -> Result<(), CallError>
    where
        F: FnOnce(Tokens) -> Fut,
        Fut: std::future::Future<Output = Result<(), CallError>>,
    {
        let row = match id_of(reference) {
            Some(id) => self.load(&id).await?,
            None => None,
        };
        let Some(row) = row.filter(|r| r.status == "live") else { return Ok(()) };
        let (sub, account, id) = (row.sub_account_id.clone(), row.account_id.clone(), row.id.clone());
        let last = self
            .tenant(&place_of(&row), |db| async move {
                let rows = db.query("SELECT * FROM social_grants WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &params![sub.clone(), account.clone(), id.clone()]).await?;
                let Some(locked) = rows.first().map(grant_row).filter(|l| l.status == "live") else { return Ok(None) };
                if locked.holders > 1 {
                    db.execute("UPDATE social_grants SET holders = holders - 1, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params![sub, account, id]).await?;
                    return Ok(None);
                }
                let value = match &locked.secret_id {
                    Some(secret_id) => secrets::get(&db, secret_id, GRANT_SECRET).await?,
                    None => None,
                };
                db.execute(
                    "UPDATE social_grants SET holders = 0, status = 'revoked', status_reason = 'Disconnected.', secret_id = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    &params![sub, account, id],
                )
                .await?;
                if let Some(secret_id) = &locked.secret_id {
                    secrets::delete(&db, secret_id).await?;
                }
                Ok(Some((locked.secret_id.clone(), value)))
            })
            .await?;
        let Some((secret_id, value)) = last else { return Ok(()) };
        if let Some(secret_id) = secret_id {
            self.0.opened.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&secret_id);
        }
        let Some(value) = value else { return Ok(()) };
        let last = parse_tokens(&value)?;
        let others = self
            .system_query("SELECT id FROM social_grants WHERE subject = $1 AND app = $2 AND status = 'live' AND id <> $3 LIMIT 1", &params![row.subject.clone(), row.app.clone(), row.id.clone()])
            .await?;
        if !others.is_empty() {
            return Ok(());
        }
        if let Err(error) = revoke(last).await {
            self.report(&error);
        }
        Ok(())
    }

    pub async fn grant(&self, reference: &str) -> Result<Option<Grant>, CallError> {
        let row = match id_of(reference) {
            Some(id) => self.load(&id).await?,
            None => None,
        };
        Ok(row.as_ref().map(grant_of))
    }

    pub async fn page_used(&self, own: &Grant, page: &str, channels: &[String]) -> Result<bool, CallError> {
        let listed = self
            .system_query(
                "SELECT sub_account_id = $3 AND external_ref = ANY($4) AS own FROM ad_accounts WHERE network = $1 AND status <> 'disconnected' AND pages @> jsonb_build_array(jsonb_build_object('ref', $2::text)) LIMIT 2",
                &params![if own.network.starts_with(META_OWN) { "meta-ads".to_owned() } else { own.network.clone() }, page.to_owned(), own.place.sub_account_id.clone(), own.refs.clone()],
            )
            .await?;
        if listed.len() > 1 || listed.iter().any(|row| row.bool("own") != Some(true)) {
            return Ok(true);
        }
        let channels = channels.to_vec();
        self.0
            .database
            .system(|db| async move {
                for channel in &channels {
                    if find_provider_connection(&db, "meta", channel).await?.is_some() {
                        return Ok(true);
                    }
                }
                Ok(false)
            })
            .await
            .map_err(other)
    }

    pub async fn drop_older(&self, place: &GrantPlace, network: &str, ms: i64) -> Result<(), CallError> {
        self.forget(place, network, ms, None).await
    }

    pub async fn drop_one(&self, grant: &Grant) -> Result<(), CallError> {
        self.forget(&grant.place, &grant.network, 0, Some(grant.id.clone())).await
    }

    async fn forget(&self, place: &GrantPlace, network: &str, ms: i64, only: Option<String>) -> Result<(), CallError> {
        let (sub, account, network) = (place.sub_account_id.clone(), place.account_id.clone(), network.to_owned());
        let seconds = madops_base::json::js_number(ms as f64 / 1000.0);
        let dropped = self
            .tenant(place, |db| async move {
                let rows = db
                    .query(
                        "UPDATE social_grants SET holders = 0, status = 'revoked', status_reason = 'Nobody chose from it.', secret_id = NULL, version = version + 1
            FROM (SELECT id, secret_id FROM social_grants WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND status = 'live' AND created_at < now() - make_interval(secs => $4) AND ($5::uuid IS NULL OR id = $5) FOR UPDATE) old
            WHERE social_grants.sub_account_id = $1 AND social_grants.account_id = $2 AND social_grants.id = old.id RETURNING old.id, old.secret_id",
                        &params![sub, account, network, seconds, only],
                    )
                    .await?;
                let mut dropped = Vec::new();
                for row in rows {
                    let Some(secret_id) = row.str("secret_id") else { continue };
                    secrets::delete(&db, &secret_id).await?;
                    dropped.push(secret_id);
                }
                Ok(dropped)
            })
            .await?;
        let mut opened = self.0.opened.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for secret_id in dropped {
            opened.remove(&secret_id);
        }
        Ok(())
    }

    pub async fn waiting(&self, reference: &str, network: &str) -> Result<Option<(Grant, Tokens)>, CallError> {
        let row = match id_of(reference) {
            Some(id) => self.load(&id).await?,
            None => None,
        };
        let Some(row) = row.filter(|r| r.status == "live" && r.network == network) else { return Ok(None) };
        Ok(Some((grant_of(&row), self.open(&row).await?)))
    }

    pub async fn hold(&self, grant: &Grant) -> Result<Option<String>, CallError> {
        self.claim(&grant.id).await
    }

    pub async fn let_go(&self, grant: &Grant, owner: &str) -> Result<(), CallError> {
        self.release_lease(&grant.id, owner).await
    }

    pub async fn meta_held(&self, place: &GrantPlace, refs: &[String]) -> Result<Vec<Tokens>, CallError> {
        let rows = self
            .system_query(
                "SELECT * FROM social_grants WHERE sub_account_id = $1 AND account_id = $2 AND network IN ('meta-ads', 'meta-ads-own') AND status = 'live' AND refs && $3::text[]",
                &params![place.sub_account_id.clone(), place.account_id.clone(), madops_base::db::Param::array(refs)],
            )
            .await?;
        let mut out = Vec::new();
        for row in rows.iter().map(grant_row) {
            out.push(self.open(&row).await?);
        }
        Ok(out)
    }

    pub async fn read_others_now(&self, subject: &str, app: &str) -> Result<(), CallError> {
        let rows = self
            .system_query(
                "SELECT DISTINCT a.account_id, a.sub_account_id, a.id FROM social_grants g JOIN ad_accounts a ON a.sub_account_id = g.sub_account_id AND a.account_id = g.account_id AND a.network = 'meta-ads' AND a.external_ref = ANY (g.refs)
                 WHERE g.network = 'meta-ads-own' AND g.status = 'live' AND g.subject = $1 AND g.app = $2 AND a.status <> 'disconnected'",
                &params![subject.to_owned(), app.to_owned()],
            )
            .await?;
        for row in rows {
            let place = GrantPlace { account_id: row.string("account_id"), sub_account_id: row.string("sub_account_id") };
            let (id, now) = (row.string("id"), self.now());
            if let Err(error) = self.tenant(&place, |db| async move { schedule_ad_sync(&db, &id, now, now).await }).await {
                self.report(&error);
            }
        }
        Ok(())
    }

    pub async fn previous(&self, place: &GrantPlace, network: &str, subject: &str) -> Result<Option<Tokens>, CallError> {
        let rows = self
            .system_query(
                "SELECT * FROM social_grants WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND subject = $4 AND status = 'live' ORDER BY created_at DESC LIMIT 1",
                &params![place.sub_account_id.clone(), place.account_id.clone(), network.to_owned(), subject.to_owned()],
            )
            .await?;
        match rows.first().map(grant_row) {
            Some(row) => Ok(Some(self.open(&row).await?)),
            None => Ok(None),
        }
    }
}
