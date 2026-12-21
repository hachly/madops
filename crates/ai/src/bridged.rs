// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use base64::Engine;
use madops_base::error::Error;
use madops_base::harness::HarnessBridge;
use madops_base::seams::code_runtime::{Network, NetworkRequest, NetworkResponse, ReachError};
use madops_base::seams::networks::bridge::{Thrown, call};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::ports::{BrowserPort, BrowserProxy, BrowserSession, BrowserView, GroundedSearchPort, GroundingUsage, McpPort, McpServerSpec, McpToolInfo, ModelPort, ModelReply, ModelRequest, PortError, PortInfo, ProxyRequest, RoomsError, RoomsPort, SearchPage, SearchPort, SearchProvider, SearchRequest, failure_of};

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
}

struct BridgedSearch {
    bridge: Arc<dyn HarnessBridge>,
    provider: String,
}

pub async fn search_provider(bridge: Arc<dyn HarnessBridge>) -> Result<SearchProvider, Error> {
    let info = ask(&bridge, "fakes/ai/search/info", vec![]).await.map_err(thrown_error)?;
    let port = Arc::new(BridgedSearch { bridge, provider: info["provider"].as_str().unwrap_or_default().to_owned() });
    Ok(if info["grounded"] == true { SearchProvider::Grounded(port) } else { SearchProvider::Plain(port) })
}

#[async_trait]
impl GroundedSearchPort for BridgedSearch {
    fn provider(&self) -> String {
        self.provider.clone()
    }

    async fn answer(&self, query: &str, timeout: std::time::Duration) -> Result<(Value, Option<GroundingUsage>), Error> {
        let said = ask(&self.bridge, "fakes/ai/search/answer", vec![json!(query), json!(timeout.as_millis())]).await.map_err(thrown_error)?;
        serde_json::from_value(said).map_err(|e| Error::other(format!("fakes/ai/search/answer: {e}")))
    }
}

#[async_trait]
impl SearchPort for BridgedSearch {
    async fn provider(&self) -> Result<String, Error> {
        Ok(self.provider.clone())
    }

    async fn search(&self, request: SearchRequest) -> Result<Vec<SearchPage>, PortError> {
        let body = serde_json::to_value(&request).map_err(|e| PortError::Other(Error::other(e.to_string())))?;
        let said = ask(&self.bridge, "fakes/ai/search/search", vec![body]).await.map_err(port_error)?;
        serde_json::from_value(said.get("pages").cloned().unwrap_or(Value::Array(vec![]))).map_err(|e| PortError::Other(Error::other(format!("fakes/ai/search/search: {e}"))))
    }
}

pub struct BridgedMcp {
    bridge: Arc<dyn HarnessBridge>,
}

impl BridgedMcp {
    pub fn new(bridge: Arc<dyn HarnessBridge>) -> Self {
        Self { bridge }
    }
}

fn key_arg(api_key: Option<&str>) -> Value {
    api_key.map_or(Value::Null, |k| json!(k))
}

#[async_trait]
impl McpPort for BridgedMcp {
    async fn list_tools(&self, url: &str, api_key: Option<&str>) -> Result<Vec<McpToolInfo>, Error> {
        let mut args = vec![json!(url)];
        if api_key.is_some() {
            args.push(key_arg(api_key));
        }
        let said = ask(&self.bridge, "fakes/ai/mcp/listTools", args).await.map_err(thrown_error)?;
        serde_json::from_value(said).map_err(|e| Error::other(format!("fakes/ai/mcp/listTools: {e}")))
    }

    async fn call(&self, url: &str, tool: &str, input: &Value, api_key: Option<&str>) -> Result<String, Error> {
        let mut args = vec![json!(url), json!(tool), input.clone()];
        if api_key.is_some() {
            args.push(key_arg(api_key));
        }
        let said = ask(&self.bridge, "fakes/ai/mcp/call", args).await.map_err(thrown_error)?;
        Ok(said.get("text").and_then(Value::as_str).unwrap_or_default().to_owned())
    }

    async fn check_key(&self, url: &str, api_key: &str) -> Result<Option<String>, Error> {
        let said = ask(&self.bridge, "fakes/ai/mcp/checkKey", vec![json!(url), json!(api_key)]).await.map_err(thrown_error)?;
        Ok(if said.get("ok") == Some(&Value::Bool(true)) { None } else { Some(said.get("reason").and_then(Value::as_str).unwrap_or_default().to_owned()) })
    }
}

pub async fn bridged_servers(bridge: Arc<dyn HarnessBridge>) -> Result<Vec<McpServerSpec>, Error> {
    let said = ask(&bridge, "fakes/ai/mcp/servers", vec![]).await.map_err(thrown_error)?;
    serde_json::from_value(said).map_err(|e| Error::other(format!("fakes/ai/mcp/servers: {e}")))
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
}

impl BridgedRooms {
    pub fn new(bridge: Arc<dyn HarnessBridge>) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl RoomsPort for BridgedRooms {
    async fn provider(&self) -> Result<String, Error> {
        let said = ask(&self.bridge, "fakes/ai/rooms/info", vec![]).await.map_err(thrown_error)?;
        Ok(said.get("provider").and_then(Value::as_str).unwrap_or_default().to_owned())
    }

    async fn url(&self) -> Result<Option<String>, Error> {
        let said = ask(&self.bridge, "fakes/ai/rooms/info", vec![]).await.map_err(thrown_error)?;
        Ok(said.get("url").and_then(Value::as_str).map(str::to_owned))
    }

    async fn has(&self, method: &str) -> Result<bool, Error> {
        let said = ask(&self.bridge, "fakes/ai/rooms/has", vec![json!(method)]).await.map_err(thrown_error)?;
        Ok(said == Value::Bool(true))
    }

    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, RoomsError> {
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

static PROXIES: LazyLock<Mutex<HashMap<String, BrowserProxy>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub struct ComputerTasks(pub tokio::sync::watch::Sender<()>);

pub async fn track_computer_tasks(platform: &madops_base::Platform, bridge: &Arc<dyn HarnessBridge>) -> Result<(), Error> {
    let options = ask(bridge, "fakes/engine/describe", vec![]).await.map_err(thrown_error)?;
    if options["dispatch"] == false {
        platform.seams.put(Arc::new(ComputerTasks(tokio::sync::watch::Sender::new(()))));
    }
    Ok(())
}

pub struct BridgedBrowsers {
    bridge: Arc<dyn HarnessBridge>,
}

impl BridgedBrowsers {
    pub fn new(bridge: Arc<dyn HarnessBridge>) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl BrowserPort for BridgedBrowsers {
    async fn open(&self, task_id: &str, proxy: BrowserProxy) -> Result<Arc<dyn BrowserSession>, Error> {
        let proxy_id = madops_base::ids::random_uuid();
        if let Ok(mut proxies) = PROXIES.lock() {
            proxies.insert(proxy_id.clone(), proxy);
        }
        let said = ask(&self.bridge, "fakes/ai/browsers/open", vec![json!(task_id), json!(proxy_id)]).await.map_err(thrown_error)?;
        let id = said.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        Ok(Arc::new(BridgedBrowserSession { bridge: self.bridge.clone(), id }))
    }
}

struct BridgedBrowserSession {
    bridge: Arc<dyn HarnessBridge>,
    id: String,
}

#[async_trait]
impl BrowserSession for BridgedBrowserSession {
    fn id(&self) -> String {
        self.id.clone()
    }

    async fn act(&self, action: &Value) -> Result<BrowserView, Error> {
        let said = ask(&self.bridge, "fakes/ai/browsers/act", vec![json!(self.id), action.clone()]).await.map_err(thrown_error)?;
        serde_json::from_value(said).map_err(|error| Error::other(error.to_string()))
    }

    async fn close(&self) -> Result<(), Error> {
        ask(&self.bridge, "fakes/ai/browsers/close", vec![json!(self.id)]).await.map_err(thrown_error)?;
        Ok(())
    }
}

/// Runs a browser's request through the proxy its task opened it with.
pub async fn browser_proxy(input: Value) -> Result<Value, Error> {
    let proxy_id = input.get("proxyId").and_then(Value::as_str).unwrap_or_default();
    let Some(proxy) = PROXIES.lock().ok().and_then(|proxies| proxies.get(proxy_id).cloned()) else {
        return Err(Error::other(format!("no browser proxy {proxy_id}")));
    };
    let b64 = base64::engine::general_purpose::STANDARD;
    let headers: Vec<(String, String)> = input
        .get("headers")
        .and_then(Value::as_array)
        .map(|h| h.iter().filter_map(|pair| Some((pair.get(0)?.as_str()?.to_owned(), pair.get(1)?.as_str()?.to_owned()))).collect())
        .unwrap_or_default();
    let body = input.get("bodyBase64").and_then(Value::as_str).map(|s| b64.decode(s).unwrap_or_default());
    let request = ProxyRequest {
        url: input.get("url").and_then(Value::as_str).unwrap_or_default().to_owned(),
        method: input.get("method").and_then(Value::as_str).unwrap_or("GET").to_owned(),
        headers,
        body,
    };
    Ok(match proxy(request).await? {
        None => Value::Null,
        Some(answer) => json!({ "status": answer.status, "statusText": answer.status_text, "headers": answer.headers, "bodyBase64": b64.encode(&answer.body) }),
    })
}
