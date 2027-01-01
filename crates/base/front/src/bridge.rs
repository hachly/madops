// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::permission::{AgentGrant, Covered, ImportJob, LiveAgent, MemberAccess, OperatorAccess, OperatorSource, Source};
use madops_base_core::tenant::TenantContext;
use madops_base_identity::authenticate::{GrantQuery, MemberQuery, PortalMember};
use madops_base_identity::jwt::{JwkSet, KeyError, VerifyKey};
use madops_base_identity::provider::JsonObject;
use madops_base_identity::{Grant, GrantLookup, MemberLookup, OidcProvider};
use madops_base_runtime::{InboundArchive, KeptInboundEvent};
use serde_json::{Value, json};

#[derive(Clone)]
pub struct Bridge {
    url: String,
    client: reqwest::Client,
}

impl Bridge {
    pub fn new(url: &str) -> Self {
        Self { url: url.trim_end_matches('/').to_owned(), client: reqwest::Client::new() }
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Value, Error> {
        let answered = self.client.post(format!("{}/{path}", self.url)).json(body).send().await.map_err(|e| Error::other(format!("the harness bridge did not answer {path}: {e}")))?;
        let status = answered.status();
        let text = answered.text().await.map_err(|e| Error::other(format!("the harness bridge answer to {path} broke off: {e}")))?;
        if !status.is_success() {
            return Err(Error::other(format!("the harness bridge refused {path} ({status}): {text}")));
        }
        serde_json::from_str(&text).map_err(|e| Error::other(format!("the harness bridge answered {path} with no JSON: {e}")))
    }
}

#[async_trait]
impl madops_base_core::harness::HarnessBridge for Bridge {
    async fn post(&self, path: &str, body: &Value) -> Result<Value, Error> {
        Bridge::post(self, path, body).await
    }
}

#[async_trait]
impl InboundArchive for Bridge {
    async fn keep(&self, event: &KeptInboundEvent) -> Result<(), Error> {
        self.post("inbound/keep", &json!({ "event": event })).await?;
        Ok(())
    }

    fn open(&self, message: &Value) -> Option<KeptInboundEvent> {
        let body = json!({ "message": message });
        let answer = tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(self.post("inbound/open", &body))).ok()?;
        serde_json::from_value(answer).ok()
    }
}

fn ms_of(value: &Value) -> Option<i64> {
    match value {
        Value::String(text) => chrono::DateTime::parse_from_rfc3339(text).ok().map(|at| at.timestamp_millis()),
        Value::Number(n) => n.as_f64().map(|n| n as i64),
        _ => None,
    }
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

fn covered(value: &Value) -> Covered {
    if value.as_str() == Some("all") { Covered::All } else { Covered::Only(strings(value)) }
}

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn int(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_f64).map_or(0, |n| n as i64)
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub trait FromBridge: Sized {
    const KIND: &'static str;
    fn from_bridge(value: &Value) -> Self;
}

impl FromBridge for AgentGrant {
    const KIND: &'static str = "grants";
    fn from_bridge(v: &Value) -> Self {
        Self {
            id: text(v, "id"),
            sponsor_id: text(v, "sponsorId"),
            sub_accounts: covered(&v["subAccounts"]),
            tools: covered(&v["tools"]),
            expires_at: ms_of(&v["expiresAt"]),
            revoked: flag(v, "revoked"),
            spending_left_micros: v.get("spendingLeftMicros").and_then(Value::as_f64).map(|n| n as i64),
            acts_at_once: flag(v, "actsAtOnce"),
        }
    }
}

impl FromBridge for OperatorAccess {
    const KIND: &'static str = "operators";
    fn from_bridge(v: &Value) -> Self {
        Self {
            sub_account_ids: strings(&v["subAccountIds"]),
            covers_account: flag(v, "coversAccount"),
            mode: text(v, "mode"),
            expires_at: ms_of(&v["expiresAt"]).unwrap_or(0),
            revoked: flag(v, "revoked"),
            permission_version: int(v, "permissionVersion"),
        }
    }
}

impl FromBridge for LiveAgent {
    const KIND: &'static str = "liveAgents";
    fn from_bridge(v: &Value) -> Self {
        Self { id: text(v, "id"), sub_account_id: text(v, "subAccountId"), tools: strings(&v["tools"]), permission_version: int(v, "permissionVersion") }
    }
}

impl FromBridge for ImportJob {
    const KIND: &'static str = "imports";
    fn from_bridge(v: &Value) -> Self {
        Self { sub_account_id: text(v, "subAccountId"), running: flag(v, "running"), permission_version: int(v, "permissionVersion") }
    }
}

impl FromBridge for MemberAccess {
    const KIND: &'static str = "members";
    fn from_bridge(v: &Value) -> Self {
        Self { sub_account_id: text(v, "subAccountId"), active: flag(v, "active"), permission_version: int(v, "permissionVersion") }
    }
}

pub struct StandIn<T> {
    bridge: Bridge,
    kind: std::marker::PhantomData<fn() -> T>,
}

impl<T> StandIn<T> {
    pub fn new(bridge: &Bridge) -> Self {
        Self { bridge: bridge.clone(), kind: std::marker::PhantomData }
    }
}

#[async_trait]
impl<T: FromBridge + Send + Sync + 'static> Source<T> for StandIn<T> {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<T>, Error> {
        let found = self.bridge.post(&format!("sources/{}", T::KIND), &json!({ "tenant": tenant })).await?;
        Ok(if found.is_null() { None } else { Some(T::from_bridge(&found)) })
    }
}

#[async_trait]
impl OperatorSource for StandIn<OperatorAccess> {}

#[async_trait]
impl GrantLookup for StandIn<AgentGrant> {
    async fn find(&self, query: &GrantQuery) -> Result<Option<Grant>, Error> {
        let body = json!({ "accountId": query.account_id, "brandId": query.brand_id, "userId": query.user_id, "clientId": query.client_id });
        let found = self.bridge.post("grants/find", &body).await?;
        Ok(if found.is_null() { None } else { Some(Grant { id: text(&found, "id"), sub_account_id: found.get("subAccountId").and_then(Value::as_str).map(str::to_owned) }) })
    }
}

#[async_trait]
impl MemberLookup for StandIn<MemberAccess> {
    async fn find(&self, query: &MemberQuery) -> Result<Option<PortalMember>, Error> {
        let body = json!({ "accountId": query.account_id, "brandId": query.brand_id, "host": query.host, "subject": query.subject });
        let found = self.bridge.post("members/subjects", &body).await?;
        Ok(if found.is_null() {
            None
        } else {
            Some(PortalMember {
                sub_account_id: text(&found, "subAccountId"),
                contact_id: text(&found, "contactId"),
                permission_version: int(&found, "permissionVersion"),
                sessions_from: found.get("sessionsFrom").and_then(Value::as_f64).map(|n| n as i64),
            })
        })
    }
}

pub struct BridgeKeys(pub Bridge);

#[async_trait]
impl OidcProvider for BridgeKeys {
    async fn key(&self, issuer: &str, header: &JsonObject) -> Result<VerifyKey, KeyError> {
        let keys = self.0.post("jwks", &json!({ "issuer": issuer })).await.map_err(KeyError::Failed)?;
        if keys.is_null() {
            return Err(KeyError::NoMatchingKey);
        }
        JwkSet::parse(&keys).map_err(KeyError::Failed)?.select(header)
    }
}

pub fn stand_ins(bridge: &Bridge) -> StandIns {
    StandIns {
        grants: Arc::new(StandIn::new(bridge)),
        operators: Arc::new(StandIn::new(bridge)),
        live_agents: Arc::new(StandIn::new(bridge)),
        imports: Arc::new(StandIn::new(bridge)),
        members: Arc::new(StandIn::new(bridge)),
    }
}

pub struct StandIns {
    pub grants: Arc<StandIn<AgentGrant>>,
    pub operators: Arc<StandIn<OperatorAccess>>,
    pub live_agents: Arc<StandIn<LiveAgent>>,
    pub imports: Arc<StandIn<ImportJob>>,
    pub members: Arc<StandIn<MemberAccess>>,
}

pub struct BridgeTurnstile {
    pub bridge: Bridge,
    pub site_key: String,
}

#[async_trait]
impl madops_base_kit::Turnstile for BridgeTurnstile {
    fn site_key(&self) -> String {
        self.site_key.clone()
    }

    async fn verify(&self, response: &str, hostname: &str, prompt: &madops_base_kit::TurnstilePrompt) -> Result<bool, Error> {
        let answered = self.bridge.post("turnstile/verify", &json!({ "args": [response, hostname, prompt.to_json()] })).await?;
        if let Some(thrown) = answered.get("thrown") {
            let message = thrown.get("message").and_then(Value::as_str).unwrap_or_default().to_owned();
            let code = thrown.pointer("/body/code").cloned().and_then(|code| serde_json::from_value::<madops_base_core::error::ErrorCode>(code).ok());
            return Err(match code {
                Some(code) => madops_base_core::error::ToolError::new(code, message).into(),
                None => Error::other(message),
            });
        }
        Ok(answered.get("value") == Some(&Value::Bool(true)))
    }
}
