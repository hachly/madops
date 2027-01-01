// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use madops_base::error::Error;
use madops_base::harness::HarnessBridge;
use madops_base::seams::code_runtime::{Network, NetworkRequest, NetworkResponse, ReachError};
use madops_base::seams::networks::bridge::{Thrown, call};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::ports::{GroundedSearchPort, GroundingUsage, ModelPort, ModelReply, ModelRequest, PortError, PortInfo, RoomsError, RoomsPort, failure_of};

fn thrown_error(thrown: Thrown) -> Error {
    Error::other(thrown.message)
}

fn port_error(thrown: Thrown) -> PortError {
    let code = thrown.fields.get("code").and_then(Value::as_str).map(str::to_owned);
    let ours = thrown.is("ModelError") && thrown.fields.get("ours") == Some(&Value::Bool(true));
    failure_of(code.as_deref(), thrown.message, ours)
}

async fn ask(bridge: &Arc<dyn HarnessBridge>, path: &str, args: Vec<Value>) -> Result<Value, Thrown> {
    call(bridge.as_ref(), path, args).await
}

pub struct BridgedModel {
    bridge: Arc<dyn HarnessBridge>,
    prefix: String,
    info: OnceCell<PortInfo>,
}

impl BridgedModel {
    pub fn new(bridge: Arc<dyn HarnessBridge>, prefix: impl Into<String>) -> Self {
        Self { bridge, prefix: prefix.into(), info: OnceCell::new() }
    }
}

#[async_trait]
impl ModelPort for BridgedModel {
    async fn info(&self) -> Result<PortInfo, Error> {
        self.info
            .get_or_try_init(|| async {
                let said = ask(&self.bridge, &format!("{}/info", self.prefix), vec![]).await.map_err(thrown_error)?;
                Ok(PortInfo {
                    provider: said.get("provider").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    regions: said.get("regions").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default(),
                })
            })
            .await
            .cloned()
    }

    async fn generate(&self, request: ModelRequest) -> Result<ModelReply, PortError> {
        let body = serde_json::to_value(&request).map_err(|e| PortError::Other(Error::other(e.to_string())))?;
        ask(&self.bridge, &format!("{}/generate", self.prefix), vec![body]).await.map(ModelReply).map_err(port_error)
    }

    async fn check_key(&self, api_key: &str) -> Result<Option<String>, Error> {
        let said = ask(&self.bridge, &format!("{}/checkKey", self.prefix), vec![json!(api_key)]).await.map_err(thrown_error)?;
        Ok(if said.get("ok") == Some(&Value::Bool(true)) { None } else { Some(said.get("reason").and_then(Value::as_str).unwrap_or_default().to_owned()) })
    }

    async fn list_models(&self, api_key: &str) -> Result<Result<Value, String>, Error> {
        let said = ask(&self.bridge, &format!("{}/listModels", self.prefix), vec![json!(api_key)]).await.map_err(thrown_error)?;
        Ok(if said.get("ok") == Some(&Value::Bool(true)) { Ok(said["models"].clone()) } else { Err(said.get("reason").and_then(Value::as_str).unwrap_or_default().to_owned()) })
    }
}

pub struct BridgedSearch {
    pub bridge: Arc<dyn HarnessBridge>,
}

#[async_trait]
impl GroundedSearchPort for BridgedSearch {
    fn provider(&self) -> String {
        "vertex".into()
    }

    async fn answer(&self, query: &str, timeout: std::time::Duration) -> Result<(Value, Option<GroundingUsage>), Error> {
        let said = ask(&self.bridge, "fakes/ai/search/answer", vec![json!(query), json!(timeout.as_millis())]).await.map_err(thrown_error)?;
        serde_json::from_value(said).map_err(|e| Error::other(format!("fakes/ai/search/answer: {e}")))
    }
}

pub struct BridgedNetwork {
    bridge: Arc<dyn HarnessBridge>,
}

impl BridgedNetwork {
    pub fn new(bridge: Arc<dyn HarnessBridge>) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl Network for BridgedNetwork {
    async fn lookup(&self, host: &str) -> Result<Vec<String>, ReachError> {
        let said = ask(&self.bridge, "fakes/ai/http/lookup", vec![json!(host)]).await.map_err(|t| ReachError::Failed(thrown_error(t)))?;
        Ok(said.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default())
    }

    async fn send(&self, address: &str, request: NetworkRequest) -> Result<NetworkResponse, ReachError> {
        let b64 = base64::engine::general_purpose::STANDARD;
        let body = request.body.as_ref().map_or(Value::Null, |b| json!(b64.encode(b)));
        let said = ask(&self.bridge, "fakes/ai/http/send", vec![json!(address), json!({ "url": request.url, "method": request.method, "headers": request.headers, "bodyBase64": body })])
            .await
            .map_err(|t| ReachError::Failed(thrown_error(t)))?;
        let status = said.get("status").and_then(Value::as_u64).unwrap_or(0) as u16;
        let status_text = said.get("statusText").and_then(Value::as_str).unwrap_or_default().to_owned();
        let headers: Vec<(String, String)> = said
            .get("headers")
            .and_then(Value::as_array)
            .map(|h| h.iter().filter_map(|pair| Some((pair.get(0)?.as_str()?.to_owned(), pair.get(1)?.as_str()?.to_owned()))).collect())
            .unwrap_or_default();
        let bytes = said.get("bodyBase64").and_then(Value::as_str).map(|s| b64.decode(s).unwrap_or_default()).unwrap_or_default();
        Ok(NetworkResponse::from_bytes(status, status_text, headers, bytes))
    }
}

pub struct BridgedRooms {
    bridge: Arc<dyn HarnessBridge>,
    relay: Option<crate::voice::relay::RelayRooms>,
}

impl BridgedRooms {
    pub fn new(platform: &madops_base::Platform, bridge: Arc<dyn HarnessBridge>) -> Self {
        let relay = crate::voice::relay::rooms_secret(platform).ok().map(|secret| crate::voice::relay::RelayRooms::new(platform.clone(), secret));
        Self { bridge, relay }
    }

    async fn at_relay(&self) -> Result<Option<&crate::voice::relay::RelayRooms>, Error> {
        let said = ask(&self.bridge, "fakes/ai/rooms/info", vec![]).await.map_err(thrown_error)?;
        Ok(self.relay.as_ref().filter(|_| said["relayed"] == true))
    }
}

#[async_trait]
impl RoomsPort for BridgedRooms {
    async fn provider(&self) -> Result<String, Error> {
        if let Some(relay) = self.at_relay().await? {
            return relay.provider().await;
        }
        let said = ask(&self.bridge, "fakes/ai/rooms/info", vec![]).await.map_err(thrown_error)?;
        Ok(said.get("provider").and_then(Value::as_str).unwrap_or_default().to_owned())
    }

    async fn url(&self) -> Result<Option<String>, Error> {
        if let Some(relay) = self.at_relay().await? {
            return relay.url().await;
        }
        let said = ask(&self.bridge, "fakes/ai/rooms/info", vec![]).await.map_err(thrown_error)?;
        Ok(said.get("url").and_then(Value::as_str).map(str::to_owned))
    }

    async fn has(&self, method: &str) -> Result<bool, Error> {
        if let Some(relay) = self.at_relay().await? {
            return relay.has(method).await;
        }
        let said = ask(&self.bridge, "fakes/ai/rooms/has", vec![json!(method)]).await.map_err(thrown_error)?;
        Ok(said == Value::Bool(true))
    }

    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, RoomsError> {
        if let Some(relay) = self.at_relay().await.map_err(RoomsError::Other)? {
            return relay.call(method, args).await;
        }
        ask(&self.bridge, &format!("fakes/ai/rooms/{method}"), args).await.map_err(|thrown| {
            if thrown.is("RoomsUnavailable") {
                let for_now = thrown.fields.get("forNow") == Some(&Value::Bool(true));
                RoomsError::Unavailable { message: thrown.message, for_now }
            } else {
                RoomsError::Other(thrown_error(thrown))
            }
        })
    }
}
