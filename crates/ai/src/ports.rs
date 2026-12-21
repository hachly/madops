// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::time::Duration;

use async_trait::async_trait;
use madops_base::error::Error;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TokenUsage {
    pub input: i64,
    pub output: i64,
    pub cached: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelMessage {
    pub role: String,
    pub content: String,
}

impl ModelMessage {
    pub fn new(role: &str, content: impl Into<String>) -> Self {
        Self { role: role.into(), content: content.into() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelToolSpec {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub content_type: String,
    pub content_base64: String,
}

pub const MODEL_KINDS: [&str; 6] = ["text", "image", "transcribe", "speech", "embed", "video"];

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRequest {
    pub request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub model: String,
    pub region: String,
    pub messages: Vec<ModelMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<ModelToolSpec>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<ModelFile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_schema: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub_account_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(skip)]
    pub timeout: Option<Duration>,
}

/// A model's answer, kept as the provider shaped it: `{ kind, ..., usage }`.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelReply(pub Value);

impl ModelReply {
    pub fn kind(&self) -> &str {
        self.0.get("kind").and_then(Value::as_str).unwrap_or("")
    }

    pub fn usage(&self) -> TokenUsage {
        let usage = self.0.get("usage");
        let n = |k: &str| usage.and_then(|u| u.get(k)).and_then(Value::as_f64).map(|f| f as i64);
        TokenUsage { input: n("input").unwrap_or(0), output: n("output").unwrap_or(0), cached: n("cached") }
    }

    pub fn text(&self) -> Option<&str> {
        self.0.get("text").and_then(Value::as_str)
    }

    pub fn seconds(&self) -> f64 {
        self.0.get("seconds").and_then(Value::as_f64).unwrap_or(0.0)
    }

    pub fn calls(&self) -> Vec<Value> {
        self.0.get("calls").and_then(Value::as_array).cloned().unwrap_or_default()
    }

    pub fn file(&self, field: &str) -> Option<ModelFile> {
        self.0.get(field).and_then(|f| serde_json::from_value(f.clone()).ok())
    }

    pub fn vectors(&self) -> Vec<Vec<f64>> {
        self.0.get("vectors").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
    }
}

pub const MODEL_FAILURES: [&str; 5] = ["unavailable", "timeout", "invalid_key", "rejected", "too_long"];

#[derive(Clone, Debug, PartialEq)]
pub struct ModelError {
    pub code: String,
    pub message: String,
    pub ours: bool,
}

impl ModelError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into(), ours: false }
    }

    pub fn ours(code: &str, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into(), ours: true }
    }
}

/// What a port call fails with: a model failure the gateway sorts, or anything else, which passes through.
#[derive(Debug)]
pub enum PortError {
    Model(ModelError),
    Other(Error),
}

impl PortError {
    pub fn failure(&self) -> Option<&str> {
        match self {
            Self::Model(error) => Some(error.code.as_str()),
            Self::Other(_) => None,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Model(error) => error.message.clone(),
            Self::Other(error) => error.to_string(),
        }
    }

    pub fn into_error(self) -> Error {
        match self {
            Self::Model(error) => Error::other(error.message),
            Self::Other(error) => error,
        }
    }
}

impl From<Error> for PortError {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

/// Sorts a thrown value the way failureOf does: a known `code` field makes it a model failure.
pub fn failure_of(code: Option<&str>, message: String, ours: bool) -> PortError {
    match code {
        Some(code) if MODEL_FAILURES.contains(&code) => PortError::Model(ModelError { code: code.into(), message, ours }),
        _ => PortError::Other(Error::other(message)),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortInfo {
    pub provider: String,
    pub regions: Vec<String>,
}

#[async_trait]
pub trait ModelPort: Send + Sync {
    async fn info(&self) -> Result<PortInfo, Error>;
    async fn generate(&self, request: ModelRequest) -> Result<ModelReply, PortError>;
    /// Ok(None) when the key works, Ok(Some(reason)) when the provider refuses it.
    async fn check_key(&self, api_key: &str) -> Result<Option<String>, Error>;
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRequest {
    pub request_id: String,
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_results: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub_account_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchPage {
    pub url: String,
    pub title: String,
    pub snippet: String,
    pub text: String,
}

impl SearchPage {
    pub fn to_value(&self) -> Value {
        json!({ "url": self.url, "title": self.title, "snippet": self.snippet, "text": self.text })
    }
}

#[async_trait]
pub trait SearchPort: Send + Sync {
    async fn provider(&self) -> Result<String, Error>;
    async fn search(&self, request: SearchRequest) -> Result<Vec<SearchPage>, PortError>;
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroundingUsage {
    pub model: Option<String>,
    pub region: Option<String>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_input_tokens: Option<i64>,
}

#[async_trait]
pub trait GroundedSearchPort: Send + Sync {
    fn provider(&self) -> String;
    /// The grounded answer (its JSON shape) and what the provider reported it used.
    async fn answer(&self, query: &str, timeout: Duration) -> Result<(Value, Option<GroundingUsage>), Error>;
}

#[derive(Clone)]
pub enum SearchProvider {
    Plain(std::sync::Arc<dyn SearchPort>),
    Grounded(std::sync::Arc<dyn GroundedSearchPort>),
}

pub const COMPUTER_TOOL: &str = "computer";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BrowserView {
    pub url: String,
    pub status: i64,
    pub text: String,
    pub blocked: bool,
}

pub fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpTerms {
    pub version: String,
    pub url: String,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerSpec {
    pub key: String,
    pub name: String,
    pub url: String,
    pub needs_key: bool,
    pub tools: Vec<McpToolInfo>,
    pub terms: McpTerms,
}

#[async_trait]
pub trait McpPort: Send + Sync {
    async fn list_tools(&self, url: &str, api_key: Option<&str>) -> Result<Vec<McpToolInfo>, Error>;
    async fn call(&self, url: &str, tool: &str, input: &Value, api_key: Option<&str>) -> Result<String, Error>;
    /// Ok(None) when the key works, Ok(Some(reason)) when the server refuses it.
    async fn check_key(&self, url: &str, api_key: &str) -> Result<Option<String>, Error>;
}

/// A rooms provider failure: RoomsUnavailable (for now or for good), or anything else.
#[derive(Debug)]
pub enum RoomsError {
    Unavailable { message: String, for_now: bool },
    Other(Error),
}

impl From<Error> for RoomsError {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

/// The rooms provider, method by method as the TS RoomsPort names them (createRoom, sipAddress, token, say, invite,
/// canDial, remove, recording, close, enginesOff, elevenVoices, voiceSample, signal, agentsIn, rejoin, project).
#[async_trait]
pub trait RoomsPort: Send + Sync {
    async fn provider(&self) -> Result<String, Error>;
    async fn url(&self) -> Result<Option<String>, Error>;
    /// Whether an optional method is there.
    async fn has(&self, method: &str) -> Result<bool, Error>;
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, RoomsError>;
}

#[async_trait]
pub trait BrowserSession: Send + Sync {
    fn id(&self) -> String;
    async fn act(&self, action: &Value) -> Result<BrowserView, Error>;
    async fn close(&self) -> Result<(), Error>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProxyRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProxyAnswer {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Every request a task's browser makes goes through it; None means it was blocked.
pub type BrowserProxy = std::sync::Arc<dyn Fn(ProxyRequest) -> futures::future::BoxFuture<'static, Result<Option<ProxyAnswer>, Error>> + Send + Sync>;

#[async_trait]
pub trait BrowserPort: Send + Sync {
    async fn open(&self, task_id: &str, proxy: BrowserProxy) -> Result<std::sync::Arc<dyn BrowserSession>, Error>;
}

/// Reads a whole network response body, as `await response.arrayBuffer()` does.
pub async fn body_bytes(response: madops_base::seams::code_runtime::NetworkResponse) -> Result<Vec<u8>, madops_base::seams::code_runtime::ReachError> {
    use futures::StreamExt;
    let mut out = Vec::new();
    let mut body = response.body;
    while let Some(chunk) = body.next().await {
        out.extend(chunk?);
    }
    Ok(out)
}
