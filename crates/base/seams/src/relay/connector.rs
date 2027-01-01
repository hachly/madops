// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use madops_base_core::clock::{SharedClock, SystemClock};
use madops_base_core::error::Error;
use madops_base_core::ids::random_uuid;
use madops_base_core::json::stringify;
use madops_base_core::seams::Seams;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::fetch::{FetchRequest, RelayFetch};
use super::protocol::{MethodRule, RELAY_CALL_PATH, RelayCall, RelayCost, RelayError, RelayFailure, RelayKey, Seam, sign_relay};

pub type CostHook = Arc<dyn Fn(&RelayCall, &RelayCost) + Send + Sync>;

#[derive(Clone, Default)]
pub struct SeamOptions {
    pub key: Option<MethodRule<Option<String>>>,
    pub sub_account: Option<MethodRule<Option<String>>>,
}

#[async_trait]
pub trait RelayConnector: Send + Sync {
    async fn call(&self, seam: &Seam, method: &str, args: Vec<Value>, options: &SeamOptions) -> Result<Value, RelayError>;
}

pub fn relay_connector_of(seams: &Seams) -> Result<Arc<dyn RelayConnector>, Error> {
    seams.find::<dyn RelayConnector>().ok_or_else(|| Error::other("No relay connector is registered: the relay crate provides it"))
}

#[derive(Clone)]
pub struct SeamCalls {
    pub connector: Arc<dyn RelayConnector>,
    pub seam: Seam,
    pub options: SeamOptions,
}

pub fn relay_seam(connector: &Arc<dyn RelayConnector>, seam: &Seam, options: SeamOptions) -> SeamCalls {
    SeamCalls { connector: connector.clone(), seam: seam.clone(), options }
}

impl SeamCalls {
    pub async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, RelayError> {
        if !self.seam.has(method) {
            return Err(RelayError::Other(format!("{} has no method {method}", self.seam.name)));
        }
        self.connector.call(&self.seam, method, args, &self.options).await
    }

    pub async fn call_as<R: DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Result<R, RelayError> {
        let value = self.call(method, args).await?;
        serde_json::from_value(value).map_err(|e| RelayError::Other(format!("{}.{method} answered in another shape: {e}", self.seam.name)))
    }
}

pub struct ConnectorOptions {
    pub url: String,
    pub key: RelayKey,
    pub fetch: Arc<dyn RelayFetch>,
    pub now: Option<SharedClock>,
    pub on_cost: Option<CostHook>,
}

struct HttpConnector {
    address: String,
    key: RelayKey,
    fetch: Arc<dyn RelayFetch>,
    now: SharedClock,
    on_cost: Option<CostHook>,
}

pub fn relay_connector(options: ConnectorOptions) -> Arc<dyn RelayConnector> {
    Arc::new(HttpConnector {
        address: format!("{}{RELAY_CALL_PATH}", options.url.trim_end_matches('/')),
        key: options.key,
        fetch: options.fetch,
        now: options.now.unwrap_or_else(|| Arc::new(SystemClock)),
        on_cost: options.on_cost,
    })
}

fn failure_of(value: &Value) -> RelayFailure {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    RelayFailure {
        name: text("name").unwrap_or_else(|| "Error".to_owned()),
        message: text("message").unwrap_or_default(),
        code: text("code"),
        kind: text("kind"),
        retry_after_seconds: value.get("retryAfterSeconds").and_then(Value::as_f64),
    }
}

impl HttpConnector {
    async fn post(&self, call: &RelayCall, id: &str, limit: Option<Duration>) -> Result<Map<String, Value>, RelayError> {
        let body = stringify(&serde_json::to_value(call).unwrap_or(Value::Null));
        let mut request = FetchRequest::new("POST", self.address.clone(), sign_relay(&self.key, id, self.now.now(), &body), Some(body.as_bytes()));
        request.limit = limit;
        let response = self.fetch.fetch(request).await.map_err(|e| RelayError::uncertain("The relay did not answer.", e.before))?;
        let fields = match serde_json::from_str::<Value>(&response.body) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        };
        let status = response.status;
        if (400..500).contains(&status)
            && status != 409
            && let Some(reason) = fields.get("reason").and_then(Value::as_str)
        {
            return Err(RelayError::refusal(status, reason, fields.get("code").and_then(Value::as_str).map(str::to_owned)));
        }
        if status != 200 || !fields.get("ok").is_some_and(Value::is_boolean) {
            return Err(RelayError::uncertain(format!("The relay answered {status} with no answer to the call."), false));
        }
        Ok(fields)
    }
}

#[async_trait]
impl RelayConnector for HttpConnector {
    async fn call(&self, seam: &Seam, method: &str, args: Vec<Value>, options: &SeamOptions) -> Result<Value, RelayError> {
        let sub_account_id = options.sub_account.as_ref().and_then(|of| of(method, &args));
        let id = options.key.as_ref().and_then(|of| of(method, &args)).unwrap_or_else(random_uuid);
        let call = RelayCall { seam: seam.name.clone(), method: method.to_owned(), args, sub_account_id };
        let answer = self.post(&call, &id, seam.limit).await?;
        if answer.get("ok") == Some(&Value::Bool(false)) {
            return Err(RelayError::Failed(failure_of(answer.get("error").unwrap_or(&Value::Null))));
        }
        if let (Some(hook), Some(cost)) = (&self.on_cost, answer.get("cost").filter(|c| c.is_object()))
            && let Ok(cost) = serde_json::from_value::<RelayCost>(cost.clone())
        {
            hook(&call, &cost);
        }
        Ok(answer.get("value").cloned().unwrap_or(Value::Null))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayConnection {
    pub url: String,
    pub key: RelayKey,
}

pub type ConnectionOf = Arc<dyn Fn() -> Option<RelayConnection> + Send + Sync>;

pub struct LiveOptions {
    pub connection: ConnectionOf,
    pub fetch: Arc<dyn RelayFetch>,
    pub now: Option<SharedClock>,
    pub on_cost: Option<CostHook>,
}

struct LiveConnector {
    options: LiveOptions,
}

pub fn live_connector(options: LiveOptions) -> Arc<dyn RelayConnector> {
    Arc::new(LiveConnector { options })
}

#[async_trait]
impl RelayConnector for LiveConnector {
    async fn call(&self, seam: &Seam, method: &str, args: Vec<Value>, options: &SeamOptions) -> Result<Value, RelayError> {
        let Some(now) = (self.options.connection)() else {
            return Err(RelayError::refusal(503, "This install is not connected to a relay.", None));
        };
        let connector = relay_connector(ConnectorOptions { url: now.url, key: now.key, fetch: self.options.fetch.clone(), now: self.options.now.clone(), on_cost: self.options.on_cost.clone() });
        connector.call(seam, method, args, options).await
    }
}
