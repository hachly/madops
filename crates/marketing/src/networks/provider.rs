// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use madops_base::db::{Database, TxOptions};
use madops_base::error::Error;
use madops_base::params;
use madops_base::secrets::secrets;
use madops_base::seams::engine::{LookupOptions, LookupResult, SendOptions, SendProvider, SendRequest, SendResult};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::comments::{CommentInput, Comments};
use super::grants::{GrantPlace, Keeper, OnError, Opened};
use super::http::{CallError, TroubleKind, kind_of, plain};
use super::live::{Access, CommitContext, Found, LiveNetwork, RESTAGE, before_write, json_param, label_of, name_of, system_rows};
use crate::marketing::common::{SOCIAL_TOKEN, content_of, version_for};

const SYSTEM_ID: &str = "social-networks";
const STAGE_LIMIT_MS: u64 = 45 * 60_000;
const STAGE_TRIES: u32 = 5;
const STAGED_KEEP_MS: i64 = 6 * 60 * 60_000;
pub const SOCIAL_SEND_TIMEOUT_MS: i64 = 20_000;

fn as_system(place: &GrantPlace) -> TenantContext {
    TenantContext::new(place.account_id.clone(), Some(place.sub_account_id.clone()), Principal { kind: PrincipalKind::System, id: SYSTEM_ID.into(), on_behalf_of: None }, 1)
}

pub struct Held {
    pub place: GrantPlace,
    pub reference: String,
}

async fn secret_of(database: &Database, place: &GrantPlace, secret_id: String) -> Result<Option<String>, CallError> {
    database
        .with_tenant(&as_system(place), &TxOptions::default(), |db| async move { secrets::get(&db, &secret_id, SOCIAL_TOKEN).await })
        .await
        .map_err(CallError::Other)
}

pub async fn account_reference(database: &Database, sub_account_id: &str, network: &str, reference: &str) -> Result<Option<Held>, CallError> {
    let rows = system_rows(
        database,
        "SELECT account_id, token_secret_id FROM social_accounts WHERE sub_account_id = $1 AND network = $2 AND external_ref = $3 AND status = 'connected'",
        params![sub_account_id.to_owned(), network.to_owned(), reference.to_owned()],
    )
    .await?;
    let Some(row) = rows.first() else { return Ok(None) };
    let Some(secret_id) = row.str("token_secret_id") else { return Ok(None) };
    let place = GrantPlace { account_id: row.string("account_id"), sub_account_id: sub_account_id.to_owned() };
    Ok(secret_of(database, &place, secret_id).await?.map(|reference| Held { place, reference }))
}

pub async fn reference_holders(database: &Database, network: &str, reference: &str) -> Result<usize, CallError> {
    let rows = system_rows(
        database,
        "SELECT account_id, sub_account_id, token_secret_id FROM social_accounts WHERE network = $1 AND status = 'connected' AND token_secret_id IS NOT NULL",
        params![network.to_owned()],
    )
    .await?;
    let mut held = 0;
    for row in rows {
        let place = GrantPlace { account_id: row.string("account_id"), sub_account_id: row.string("sub_account_id") };
        if secret_of(database, &place, row.string("token_secret_id")).await?.as_deref() == Some(reference) {
            held += 1;
        }
    }
    Ok(held)
}

enum State {
    Staging,
    Ready(Value),
    Failed(CallError),
}

struct Staging {
    id: u64,
    hash: String,
    network: String,
    state: State,
    at: i64,
}

pub struct SocialProviderOptions {
    pub system: Database,
    pub keeper: Keeper,
    pub networks: Vec<Arc<dyn LiveNetwork>>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub on_error: Option<OnError>,
    pub comments: Option<Comments>,
}

struct Inner {
    options: SocialProviderOptions,
    by_name: HashMap<String, Arc<dyn LiveNetwork>>,
    staging: Mutex<HashMap<String, Staging>>,
    failures: Mutex<HashMap<String, u32>>,
    ids: AtomicU64,
}

#[derive(Clone)]
pub struct SocialProvider(Arc<Inner>);

pub fn social_provider(options: SocialProviderOptions) -> SocialProvider {
    let mut by_name = HashMap::new();
    for network in &options.networks {
        by_name.insert(name_of(network.as_ref()), network.clone());
    }
    SocialProvider(Arc::new(Inner { options, by_name, staging: Mutex::new(HashMap::new()), failures: Mutex::new(HashMap::new()), ids: AtomicU64::new(0) }))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn refused(reason: impl Into<String>) -> SendResult {
    SendResult::Refused { reason: reason.into(), code: None }
}

fn passing(error: &CallError) -> bool {
    matches!(error, CallError::Unreached(_)) || matches!(kind_of(error), Some(TroubleKind::Unavailable | TroubleKind::Throttled))
}

enum Receipt {
    Processing(String),
    Accepted(Option<String>, Option<String>),
    Drop,
}

impl SocialProvider {
    fn now(&self) -> i64 {
        (self.0.options.now)()
    }

    fn report(&self, error: &CallError) {
        if let Some(on_error) = &self.0.options.on_error {
            on_error(error);
        }
    }

    fn access_of(&self, network: &Arc<dyn LiveNetwork>, reference: &str, grant: super::grants::Grant, tokens: super::grants::Tokens) -> Access {
        let (keeper, policy, reference) = (self.0.options.keeper.clone(), network.policy(), reference.to_owned());
        Access {
            grant,
            tokens,
            renew: Arc::new(move || {
                let (keeper, policy, reference) = (keeper.clone(), policy.clone(), reference.clone());
                Box::pin(async move {
                    match keeper.tokens(&reference, policy, true).await? {
                        Opened::Ready { tokens, .. } => Ok(tokens),
                        Opened::Refreshing => Err(super::http::trouble(TroubleKind::Unavailable, "The sign-in is being renewed.")),
                    }
                })
            }),
        }
    }

    fn sweep(&self) {
        let t = self.now();
        lock(&self.0.staging).retain(|_, entry| t - entry.at <= STAGED_KEEP_MS);
    }

    async fn keep_stage(system: &Database, place: &GrantPlace, reference: &str, network: &str, account_ref: &str, state: &Value) -> Result<(), CallError> {
        system_rows(
            system,
            "INSERT INTO social_stages (sub_account_id, account_id, id, network, account_ref, state, status) VALUES ($1, $2, $3, $4, $5, $6, 'committing')
       ON CONFLICT (sub_account_id, account_id, id) DO UPDATE SET network = EXCLUDED.network, account_ref = EXCLUDED.account_ref,
         state = social_stages.state || EXCLUDED.state, status = 'committing', sent_as = NULL, post_id = NULL, reason = NULL, updated_at = now()",
            &[
                place.sub_account_id.clone().into(),
                place.account_id.clone().into(),
                reference.to_owned().into(),
                network.to_owned().into(),
                account_ref.to_owned().into(),
                json_param(state),
            ],
        )
        .await?;
        Ok(())
    }

    async fn settle_stage(&self, reference: &str, outcome: Receipt) -> Result<(), CallError> {
        let system = &self.0.options.system;
        match outcome {
            Receipt::Drop => {
                system_rows(system, "DELETE FROM social_stages WHERE id = $1", params![reference.to_owned()]).await?;
            }
            Receipt::Processing(sent_as) => {
                system_rows(system, "UPDATE social_stages SET status = 'processing', sent_as = $2, updated_at = now() WHERE id = $1", params![reference.to_owned(), sent_as]).await?;
            }
            Receipt::Accepted(sent_as, url) => {
                let mut state = Map::new();
                state.insert("accepted".into(), json!(true));
                if let Some(url) = url {
                    state.insert("url".into(), json!(url));
                }
                system_rows(
                    system,
                    "UPDATE social_stages SET state = $3, sent_as = $2, updated_at = now() WHERE id = $1 AND status = 'committing'",
                    &[reference.to_owned().into(), sent_as.map_or(madops_base::db::Param::Null, Into::into), json_param(&Value::Object(state))],
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn settle_quietly(&self, reference: &str, outcome: Receipt) {
        if let Err(error) = self.settle_stage(reference, outcome).await {
            self.report(&error);
        }
    }

    fn start_staging(&self, reference: &str, hash: String, network: Arc<dyn LiveNetwork>, access: Access, account_ref: String, payload: Value) {
        let id = self.0.ids.fetch_add(1, Ordering::Relaxed);
        lock(&self.0.staging).insert(reference.to_owned(), Staging { id, hash, network: name_of(network.as_ref()), state: State::Staging, at: self.now() });
        let me = self.clone();
        let reference = reference.to_owned();
        tokio::spawn(async move {
            let staged = match tokio::time::timeout(std::time::Duration::from_millis(STAGE_LIMIT_MS), network.stage(&access, &account_ref, &payload)).await {
                Ok(staged) => staged,
                Err(_) => Err(plain("The operation was aborted due to timeout")),
            };
            let at = me.now();
            let mut staging = lock(&me.0.staging);
            let Some(entry) = staging.get_mut(&reference).filter(|e| e.id == id) else { return };
            entry.at = at;
            match staged {
                Ok(staged) => entry.state = State::Ready(staged),
                Err(error) => {
                    let quiet = matches!(error, CallError::Trouble(_) | CallError::Unreached(_));
                    if !quiet {
                        me.report(&error);
                    }
                    entry.state = State::Failed(error);
                }
            }
        });
    }

    fn staging_failed(&self, reference: &str, error: CallError) -> SendResult {
        lock(&self.0.staging).remove(reference);
        if !passing(&error) {
            lock(&self.0.failures).remove(reference);
            return before_write(&error);
        }
        let tries = {
            let mut failures = lock(&self.0.failures);
            let tries = failures.get(reference).copied().unwrap_or(0) + 1;
            failures.insert(reference.to_owned(), tries);
            tries
        };
        if tries >= STAGE_TRIES {
            lock(&self.0.failures).remove(reference);
            return refused(format!("The network could not take the post's media after {tries} tries: {error}"));
        }
        let hinted = match &error {
            CallError::Trouble(t) => t.retry_after_seconds.unwrap_or(0) as f64,
            _ => 0.0,
        };
        SendResult::Throttled { retry_after_seconds: Some(hinted.max(15.0 * f64::from(2u32.pow(tries)))) }
    }

    async fn sent(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        self.sweep();
        let payload: Value = match serde_json::from_str(&request.body) {
            Ok(payload) => payload,
            Err(_) => return Ok(refused("The post could not be read.")),
        };
        if payload.is_null() {
            return Err(Error::other("Cannot read properties of null (reading 'network')"));
        }
        let given = match payload.get("network") {
            Some(Value::String(name)) => Some(name.clone()),
            _ => None,
        };
        let Some(network) = given.as_ref().and_then(|name| self.0.by_name.get(name)).cloned() else {
            let named = payload.get("network").map_or_else(|| "undefined".to_owned(), madops_base::z::value_string);
            return Ok(refused(format!("{named} cannot be posted to from this server.")));
        };
        let name = name_of(network.as_ref());
        let (Some(sub_account_id), Some(account_ref)) = (&request.sub_account_id, &request.account) else {
            return Ok(refused("The post names no social account."));
        };
        let system = self.0.options.system.clone();
        let Some(account) = account_reference(&system, sub_account_id, &name, account_ref).await.map_err(super::http::into_error)? else {
            return Ok(refused(format!("The {} account is no longer connected here.", label_of(network.as_ref()))));
        };
        let access = match self.0.options.keeper.tokens(&account.reference, network.policy(), false).await {
            Ok(Opened::Refreshing) => return Ok(SendResult::Throttled { retry_after_seconds: Some(5.0) }),
            Ok(Opened::Ready { grant, tokens }) => self.access_of(&network, &account.reference, grant, tokens),
            Err(error) => return Ok(before_write(&error)),
        };
        let hash: String = Sha256::digest(request.body.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        let reference = request.reference.clone();
        let current = {
            let staging = lock(&self.0.staging);
            staging.get(&reference).map(|e| (e.hash == hash && e.network == name, matches!(e.state, State::Staging), matches!(e.state, State::Failed(_))))
        };
        let stage_seconds = network.stage_seconds(&payload);
        match current {
            None | Some((false, _, _)) => {
                self.start_staging(&reference, hash, network, access, account_ref.clone(), payload);
                return Ok(SendResult::Throttled { retry_after_seconds: Some(stage_seconds.max(5.0)) });
            }
            Some((true, true, _)) => return Ok(SendResult::Throttled { retry_after_seconds: Some((stage_seconds / 2.0).ceil().min(60.0).max(5.0)) }),
            Some((true, false, true)) => {
                let entry = lock(&self.0.staging).remove(&reference);
                let Some(Staging { state: State::Failed(error), .. }) = entry else { return Ok(SendResult::Throttled { retry_after_seconds: Some(5.0) }) };
                return Ok(self.staging_failed(&reference, error));
            }
            Some((true, false, false)) => {}
        }
        lock(&self.0.failures).remove(&reference);
        let staged = match lock(&self.0.staging).get(&reference).map(|e| &e.state) {
            Some(State::Ready(staged)) => staged.clone(),
            _ => Value::Null,
        };
        let remember_place = account.place.clone();
        let (remember_system, remember_ref, remember_network, remember_account) = (system.clone(), reference.clone(), name.clone(), account_ref.clone());
        let context = CommitContext {
            may_write: options.may_write.clone(),
            remember: Arc::new(move |state: Map<String, Value>| {
                let (system, place, reference, network, account_ref) = (remember_system.clone(), remember_place.clone(), remember_ref.clone(), remember_network.clone(), remember_account.clone());
                Box::pin(async move { Self::keep_stage(&system, &place, &reference, &network, &account_ref, &Value::Object(state)).await })
            }),
        };
        let committed = async {
            Self::keep_stage(&system, &account.place, &reference, &name, account_ref, &json!({ "sentText": payload["text"] })).await?;
            network.commit(&access, account_ref, &staged, &payload, &context).await
        }
        .await;
        let committed = match committed {
            Ok(committed) => committed,
            Err(error) => {
                lock(&self.0.staging).remove(&reference);
                if matches!(&error, CallError::Trouble(t) if t.code.as_deref() == Some(RESTAGE)) {
                    self.settle_stage(&reference, Receipt::Drop).await.map_err(super::http::into_error)?;
                    return Ok(SendResult::Throttled { retry_after_seconds: Some(5.0) });
                }
                self.settle_quietly(&reference, Receipt::Drop).await;
                return Ok(before_write(&error));
            }
        };
        let result = committed.result;
        match &result {
            SendResult::Uncertain => return Ok(result),
            SendResult::NotWritten => {
                self.settle_quietly(&reference, Receipt::Drop).await;
                return Ok(result);
            }
            _ => {}
        }
        lock(&self.0.staging).remove(&reference);
        let provider_id = match &result {
            SendResult::Sent { provider_id, .. } => Some(provider_id.clone()),
            _ => None,
        };
        match &provider_id {
            Some(id) => {
                let receipt = match (committed.processing, id) {
                    (true, Some(id)) => Receipt::Processing(id.clone()),
                    _ => Receipt::Accepted(id.clone(), committed.url.clone().filter(|u| !u.is_empty())),
                };
                self.settle_quietly(&reference, receipt).await;
            }
            None => self.settle_quietly(&reference, Receipt::Drop).await,
        }
        let comment = payload["firstComment"].as_str().map(crate::objects::js_trim).unwrap_or_default();
        if let (Some(Some(post_id)), false, false, true, Some(comments)) = (&provider_id, committed.processing, comment.is_empty(), network.comments(), &self.0.options.comments) {
            let input = CommentInput { reference: reference.clone(), account_ref: account_ref.clone(), post_id: post_id.clone(), body: comment };
            if let Err(error) = comments.queue(&account.place, network.clone(), access, input).await {
                self.report(&error);
            }
        }
        Ok(result)
    }

    async fn payload_of(&self, sub_account_id: &str, account_id: &str, id: &str, network: &str) -> Result<Option<Value>, CallError> {
        let rows = system_rows(
            &self.0.options.system,
            "SELECT c.content, t.social_account_id, t.campaign_id FROM campaign_targets t JOIN campaigns c ON c.sub_account_id = t.sub_account_id AND c.account_id = t.account_id AND c.id = t.campaign_id
        WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = $3",
            params![sub_account_id.to_owned(), account_id.to_owned(), id.to_owned()],
        )
        .await?;
        let Some(found) = rows.first() else { return Ok(None) };
        let mut row = Map::new();
        row.insert("id".into(), json!(found.string("campaign_id")));
        row.insert("version".into(), json!(1));
        row.insert("content".into(), found.value("content"));
        let takes_comment = self.0.by_name.get(network).is_some_and(|n| n.facts()["rules"]["firstComment"] == Value::Bool(true));
        let v = version_for(&content_of(&row), &found.string("social_account_id"), takes_comment);
        let media: Vec<Value> = v["media"].as_array().into_iter().flatten().map(|m| json!({ "url": m["url"], "kind": m["kind"] })).collect();
        Ok(Some(json!({ "network": network, "text": v["text"], "media": media, "link": v["link"], "firstComment": v["firstComment"] })))
    }

    async fn looked(&self, reference: &str) -> Result<LookupResult, CallError> {
        let rows = system_rows(&self.0.options.system, "SELECT * FROM social_stages WHERE id = $1", params![reference.to_owned()]).await?;
        let Some(row) = rows.first() else { return Ok(LookupResult::Bool(false)) };
        let status = row.string("status");
        let state = match row.value("state") {
            Value::Object(state) => state,
            _ => Map::new(),
        };
        if status == "processing" || status == "published" || state.get("accepted") == Some(&Value::Bool(true)) {
            return Ok(match row.str("sent_as") {
                None => LookupResult::Bool(true),
                Some(sent_as) => LookupResult::ProviderId(sent_as),
            });
        }
        if status == "failed" {
            return Ok(LookupResult::Bool(false));
        }
        let network_name = row.string("network");
        let Some(network) = self.0.by_name.get(&network_name).cloned() else { return Ok(LookupResult::Null) };
        let (sub_account_id, account_ref) = (row.string("sub_account_id"), row.string("account_ref"));
        let Some(account) = account_reference(&self.0.options.system, &sub_account_id, &network_name, &account_ref).await? else { return Ok(LookupResult::Null) };
        let Opened::Ready { grant, tokens } = self.0.options.keeper.tokens(&account.reference, network.policy(), true).await? else { return Ok(LookupResult::Null) };
        let held = self.payload_of(&sub_account_id, &row.string("account_id"), &row.string("id"), &network_name).await?;
        let payload = match (held, state.get("sentText")) {
            (Some(mut held), Some(Value::String(sent))) => {
                held["text"] = json!(sent);
                Some(held)
            }
            (held, _) => held,
        };
        let access = self.access_of(&network, &account.reference, grant, tokens);
        let found = network.find(&access, &account_ref, &state, payload.as_ref(), row.ms("created_at").unwrap_or(0)).await?;
        Ok(match found {
            Found::At { provider_id, url } => {
                self.settle_stage(reference, Receipt::Accepted(Some(provider_id.clone()), Some(url))).await?;
                LookupResult::ProviderId(provider_id)
            }
            Found::Lookup(LookupResult::Bool(true)) => {
                self.settle_stage(reference, Receipt::Accepted(None, None)).await?;
                LookupResult::Bool(true)
            }
            Found::Lookup(LookupResult::ProviderId(id)) => {
                self.settle_stage(reference, Receipt::Accepted(Some(id.clone()), None)).await?;
                LookupResult::ProviderId(id)
            }
            Found::Lookup(LookupResult::Bool(false)) => {
                self.settle_stage(reference, Receipt::Drop).await?;
                LookupResult::Bool(false)
            }
            Found::Lookup(other) => other,
        })
    }
}

#[async_trait]
impl SendProvider for SocialProvider {
    fn timeout_ms(&self) -> Option<i64> {
        Some(SOCIAL_SEND_TIMEOUT_MS)
    }

    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        self.sent(request, options).await
    }

    async fn lookup(&self, reference: &str, _options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        match self.looked(reference).await {
            Ok(found) => Ok(found),
            Err(error) => {
                if matches!(error, CallError::Other(_)) {
                    self.report(&error);
                }
                Ok(LookupResult::Null)
            }
        }
    }
}
