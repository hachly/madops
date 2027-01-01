// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use madops_base_core::tool::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use madops_base_kit::sign_delivery;

use super::dispatch::{MessageAnswers, MessageTemplate, MessageTracking, ReplyVisibility};
use crate::relay::{
    MethodRule, NetworkOf, PutRule, RelayAnswer, RelayConnector, RelayError, RelayFilesPort, RelaySignInPort, SeamCalls, SeamHandles, SeamOptions, SeamRules, SignInHandle, SignInState, Unstage, define_seam, refusal_passes,
    relay_files, relay_seam, relay_sign_in,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMedia {
    pub file_name: String,
    pub content_type: String,
    pub content_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendRequest {
    #[serde(rename = "ref")]
    pub reference: String,
    pub channel: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    pub body: String,
    pub purpose: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cc: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bcc: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Vec<SendMedia>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<MessageTemplate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<ReplyVisibility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<MessageAnswers>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking: Option<MessageTracking>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum SendResult {
    Sent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipient: Option<String>,
    },
    Refused {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
    Uncertain,
    NotWritten,
    Throttled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after_seconds: Option<f64>,
    },
    Unavailable {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after_seconds: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

impl SendResult {
    pub fn unconnected(name: &str) -> Self {
        Self::Unavailable { retry_after_seconds: None, reason: Some(format!("{name} could not be reached.")) }
    }
}

#[derive(Clone)]
pub struct SendOptions {
    pub timeout_ms: i64,
    pub may_write: Arc<dyn Fn() -> bool + Send + Sync>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookupResult {
    ProviderId(String),
    Unknown,
    Bool(bool),
    Null,
}

impl LookupResult {
    pub fn to_value(&self) -> Value {
        match self {
            Self::ProviderId(id) => json!({ "providerId": id }),
            Self::Unknown => json!({ "unknown": true }),
            Self::Bool(found) => Value::Bool(*found),
            Self::Null => Value::Null,
        }
    }

    pub fn from_value(value: &Value) -> Self {
        match value {
            Value::Bool(found) => Self::Bool(*found),
            Value::Object(map) => match map.get("providerId").and_then(Value::as_str) {
                Some(id) => Self::ProviderId(id.to_owned()),
                None => Self::Unknown,
            },
            _ => Self::Null,
        }
    }

    pub fn provider_id(&self) -> Option<&str> {
        match self {
            Self::ProviderId(id) => Some(id),
            _ => None,
        }
    }
}

impl Serialize for LookupResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for LookupResult {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Value::deserialize(deserializer).map(|value| Self::from_value(&value))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookupOptions {
    pub attempt_at: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteFailure {
    pub status: Option<i64>,
    pub graph_code: Option<i64>,
    pub cut: Option<bool>,
}

pub fn failed_after_write(failure: &WriteFailure) -> bool {
    if failure.cut == Some(true) {
        return true;
    }
    if matches!(failure.graph_code, Some(1 | 2)) {
        return true;
    }
    failure.status.is_some_and(|status| status >= 500)
}

#[async_trait]
pub trait SendProvider: Send + Sync {
    fn retry_without_receipt(&self) -> Option<bool> {
        None
    }

    fn timeout_ms(&self) -> Option<i64> {
        None
    }

    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error>;

    async fn lookup(&self, reference: &str, options: Option<&LookupOptions>) -> Result<LookupResult, Error>;
}

pub struct ChannelSendProvider {
    pub channel: String,
    pub provider: Arc<dyn SendProvider>,
}

pub fn add_send_provider(seams: &Seams, channel: &str, provider: Arc<dyn SendProvider>) {
    seams.add::<ChannelSendProvider>(Arc::new(ChannelSendProvider { channel: channel.to_owned(), provider }));
}

pub const SEND_LAYER_ROUTE: u8 = 1;
pub const SEND_LAYER_RELAY_CHANNEL: u8 = 2;

pub struct ChannelSendLayer {
    pub channel: String,
    pub rank: u8,
    pub provider: Arc<dyn SendProvider>,
}

pub fn add_send_layer(seams: &Seams, channel: &str, rank: u8, provider: Arc<dyn SendProvider>) {
    seams.add::<ChannelSendLayer>(Arc::new(ChannelSendLayer { channel: channel.to_owned(), rank, provider }));
}

pub fn own_send_provider(seams: &Seams, channel: &str) -> Option<Arc<dyn SendProvider>> {
    seams.all::<ChannelSendProvider>().into_iter().filter(|part| part.channel == channel).last().map(|part| part.provider.clone())
}

fn top_layer(seams: &Seams, channel: &str, below: Option<u8>) -> Option<Arc<dyn SendProvider>> {
    let mut found: Option<(u8, Arc<dyn SendProvider>)> = None;
    for layer in seams.all::<ChannelSendLayer>() {
        if layer.channel != channel || below.is_some_and(|rank| layer.rank >= rank) {
            continue;
        }
        if found.as_ref().is_none_or(|(rank, _)| layer.rank >= *rank) {
            found = Some((layer.rank, layer.provider.clone()));
        }
    }
    found.map(|(_, provider)| provider)
}

pub fn send_layer_inner(seams: &Seams, channel: &str, rank: u8) -> Option<Arc<dyn SendProvider>> {
    top_layer(seams, channel, Some(rank)).or_else(|| own_send_provider(seams, channel))
}

pub fn send_providers(seams: &Seams) -> Vec<(String, Arc<dyn SendProvider>)> {
    let mut out: Vec<(String, Arc<dyn SendProvider>)> = Vec::new();
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base_core::harness::bridge(seams) {
        for sender in seams.all::<madops_base_core::harness::Sender>() {
            let declared = super::SendDeclared { timeout_ms: sender.timeout_ms, retry_without_receipt: sender.retry_without_receipt };
            out.push((sender.channel.clone(), super::bridged_send_provider(bridge.clone(), &sender.channel, declared)));
        }
    }
    for part in seams.all::<ChannelSendProvider>() {
        match out.iter_mut().find(|(channel, _)| *channel == part.channel) {
            Some(slot) => slot.1 = part.provider.clone(),
            None => out.push((part.channel.clone(), part.provider.clone())),
        }
    }
    for layer in seams.all::<ChannelSendLayer>() {
        if !out.iter().any(|(channel, _)| *channel == layer.channel) {
            out.push((layer.channel.clone(), layer.provider.clone()));
        }
    }
    for (channel, provider) in &mut out {
        if let Some(top) = top_layer(seams, channel, None) {
            *provider = top;
        }
    }
    out
}

pub fn send_provider(seams: &Seams, channel: &str) -> Option<Arc<dyn SendProvider>> {
    send_providers(seams).into_iter().find(|(c, _)| c == channel).map(|(_, provider)| provider)
}

pub type LaterProvider = Arc<dyn Fn() -> Option<Arc<dyn SendProvider>> + Send + Sync>;

#[derive(Clone)]
pub enum ThroughPart {
    Now(Option<Arc<dyn SendProvider>>),
    Later(LaterProvider),
}

pub struct ThroughOptions {
    pub provider: Arc<dyn SendProvider>,
    pub timeout_ms: Option<i64>,
    pub retry_without_receipt: Option<bool>,
}

struct Through {
    inner: Vec<ThroughPart>,
    own: ThroughOptions,
}

impl Through {
    fn parts(&self) -> Vec<Arc<dyn SendProvider>> {
        self.inner
            .iter()
            .filter_map(|part| match part {
                ThroughPart::Now(provider) => provider.clone(),
                ThroughPart::Later(later) => later(),
            })
            .collect()
    }
}

#[async_trait]
impl SendProvider for Through {
    fn timeout_ms(&self) -> Option<i64> {
        let mut longest = self.own.timeout_ms.unwrap_or(0);
        for part in self.parts() {
            longest = longest.max(part.timeout_ms().unwrap_or(0));
        }
        if longest > 0 { Some(longest) } else { None }
    }

    fn retry_without_receipt(&self) -> Option<bool> {
        let all = self.parts();
        if self.own.retry_without_receipt == Some(false) || all.iter().any(|p| p.retry_without_receipt() == Some(false)) {
            return Some(false);
        }
        if !all.is_empty() && all.iter().all(|p| p.retry_without_receipt() == Some(true)) { Some(true) } else { None }
    }

    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        self.own.provider.send(request, options).await
    }

    async fn lookup(&self, reference: &str, options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        self.own.provider.lookup(reference, options).await
    }
}

pub fn send_through(inner: Vec<ThroughPart>, own: ThroughOptions) -> Arc<dyn SendProvider> {
    Arc::new(Through { inner, own })
}

pub type KeyOf = Arc<dyn Fn(&str, &Value) -> String + Send + Sync>;

static BEARER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\ABearer ([^\n\r\x{2028}\x{2029}]+)\z").unwrap_or_else(|e| panic!("bearer pattern: {e}")));

fn bearer(args: &[Value]) -> Option<String> {
    let authorization = args.first().and_then(|a| a.get("headers")).and_then(|h| h.get("authorization")).and_then(Value::as_str).unwrap_or("");
    BEARER.captures(authorization).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned())
}

pub fn send_handles(network: NetworkOf, key_of: Option<KeyOf>) -> SeamHandles {
    let key_of: KeyOf = key_of.unwrap_or_else(|| Arc::new(|kept: &str, _: &Value| kept.to_owned()));
    let account: MethodRule<Option<String>> = Arc::new(|method: &str, args: &[Value]| if method == "send" { args.first().and_then(|a| a.get("account")).and_then(Value::as_str).map(str::to_owned) } else { None });
    let of: MethodRule<Vec<String>> = Arc::new(|method: &str, args: &[Value]| if method == "send" { bearer(args).into_iter().collect() } else { Vec::new() });
    let put: PutRule = Arc::new(move |method: &str, args: &[Value], kept: &dyn Fn(&str) -> String| {
        let key = if method == "send" { bearer(args) } else { None };
        let Some(key) = key else { return args.to_vec() };
        let sent = args.first().cloned().unwrap_or(Value::Null);
        let mut request = sent.as_object().cloned().unwrap_or_default();
        let mut headers = sent.get("headers").and_then(Value::as_object).cloned().unwrap_or_default();
        headers.insert("authorization".to_owned(), Value::String(format!("Bearer {}", key_of(&kept(&key), &sent))));
        request.insert("headers".to_owned(), Value::Object(headers));
        let mut out = vec![Value::Object(request)];
        out.extend(args.iter().skip(1).cloned());
        out
    });
    SeamHandles { network, of, free: Some(vec!["lookup".to_owned()]), account: Some(account), put: Some(put) }
}

pub fn send_seam(channel: &str, handles: Option<SeamHandles>) -> crate::relay::Seam {
    let open = Arc::new(|method: &str, answer: &RelayAnswer| {
        let sent = matches!(answer, RelayAnswer::Ok { value, .. } if value.get("status").and_then(Value::as_str) == Some("sent"));
        method == "send" && !sent
    });
    let identity: MethodRule<Value> = Arc::new(|method: &str, args: &[Value]| {
        if method != "send" {
            return Value::Array(args.to_vec());
        }
        let request = args.first().cloned().unwrap_or(Value::Null);
        let field = |key: &str| request.get(key).cloned().unwrap_or(Value::Null);
        Value::Array(vec![field("ref"), field("channel"), field("to"), field("from")])
    });
    define_seam(&format!("send.{channel}"), &["send", "lookup"], SeamRules { open: Some(open), identity: Some(identity), handles })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Staged {
    Releasable { id: String, url: String },
    Url(String),
}

pub type StageMedia = Arc<dyn Fn(SendMedia, SendRequest) -> BoxFuture<Result<Option<Staged>, RelayError>> + Send + Sync>;

#[derive(Clone, Default)]
pub struct RelaySendOptions {
    pub stage: Option<StageMedia>,
    pub timeout_ms: Option<i64>,
    pub retry_without_receipt: Option<bool>,
}

const RELEASE_WAIT_MS: u64 = 5_000;

struct RelaySend {
    handles: Option<SeamHandles>,
    options: RelaySendOptions,
    sign_in: Arc<dyn RelaySignInPort>,
    files: Arc<dyn RelayFilesPort>,
    relayed: SeamCalls,
}

impl RelaySend {
    async fn ended(&self, request: &SendRequest) -> bool {
        let Some(handles) = &self.handles else { return false };
        let args = vec![serde_json::to_value(request).unwrap_or(Value::Null)];
        for handle in (handles.of)("send", &args) {
            if self.sign_in.status(&SignInHandle { handle }).await.ok().map(|s| s.state) == Some(SignInState::Ended) {
                return true;
            }
        }
        false
    }

    async fn staged(&self, request: &SendRequest, ids: &mut Vec<String>) -> Result<SendRequest, RelayError> {
        let Some(stage) = &self.options.stage else { return Ok(request.clone()) };
        let Some(files) = request.media.as_ref().filter(|media| media.iter().any(|file| !file.content_base64.is_empty())) else { return Ok(request.clone()) };
        let mut media = Vec::new();
        for file in files {
            let at = if file.content_base64.is_empty() { None } else { stage(file.clone(), request.clone()).await? };
            let url = match at {
                None => None,
                Some(Staged::Url(url)) => Some(url),
                Some(Staged::Releasable { id, url }) => {
                    ids.push(id);
                    Some(url)
                }
            };
            media.push(match url {
                None => file.clone(),
                Some(url) => SendMedia { file_name: file.file_name.clone(), content_type: file.content_type.clone(), content_base64: String::new(), url: Some(url) },
            });
        }
        Ok(SendRequest { media: Some(media), ..request.clone() })
    }

    async fn release(&self, ids: &[String], sent: bool) {
        if ids.is_empty() {
            return;
        }
        let unstaging = futures::future::join_all(ids.iter().map(|id| {
            let files = self.files.clone();
            let ask = Unstage { id: id.clone(), sent: if sent { Some(true) } else { None } };
            async move {
                let _ = files.unstage(&ask).await;
            }
        }));
        let _ = tokio::time::timeout(Duration::from_millis(RELEASE_WAIT_MS), unstaging).await;
    }
}

#[async_trait]
impl SendProvider for RelaySend {
    fn retry_without_receipt(&self) -> Option<bool> {
        Some(self.options.retry_without_receipt.unwrap_or(true))
    }

    fn timeout_ms(&self) -> Option<i64> {
        self.options.timeout_ms
    }

    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        if !(options.may_write)() {
            return Ok(SendResult::NotWritten);
        }
        let mut ids: Vec<String> = Vec::new();
        let prepared = match self.staged(request, &mut ids).await {
            Ok(prepared) => prepared,
            Err(error) => {
                self.release(&ids, false).await;
                if let (Some(status), false) = (error.status(), refusal_passes(&error)) {
                    return Ok(SendResult::Refused { reason: error.message().to_owned(), code: Some(format!("relay_{status}")) });
                }
                return Ok(SendResult::Unavailable { retry_after_seconds: None, reason: Some(error.message().to_owned()) });
            }
        };
        let args = vec![serde_json::to_value(&prepared).unwrap_or(Value::Null), json!({ "timeoutMs": options.timeout_ms })];
        let result = match self.relayed.call("send", args).await {
            Ok(value) => serde_json::from_value::<SendResult>(value).map_err(|e| Error::other(format!("{}.send answered in another shape: {e}", self.relayed.seam.name)))?,
            Err(error @ RelayError::Refusal { .. }) => {
                self.release(&ids, false).await;
                if refusal_passes(&error) {
                    return Ok(SendResult::Unavailable { retry_after_seconds: None, reason: Some(error.message().to_owned()) });
                }
                let status = error.status().unwrap_or(0);
                let code = if status == 403 && self.ended(&prepared).await { "revoked".to_owned() } else { format!("relay_{status}") };
                return Ok(SendResult::Refused { reason: error.message().to_owned(), code: Some(code) });
            }
            Err(RelayError::Uncertain { message, before: true }) if self.retry_without_receipt() == Some(false) => {
                self.release(&ids, false).await;
                return Ok(SendResult::Unavailable { retry_after_seconds: None, reason: Some(message) });
            }
            Err(RelayError::Uncertain { .. }) => return Ok(SendResult::Uncertain),
            Err(error) => return Err(error.into()),
        };
        if result != SendResult::Uncertain {
            self.release(&ids, matches!(result, SendResult::Sent { .. })).await;
        }
        Ok(result)
    }

    async fn lookup(&self, reference: &str, _options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        match self.relayed.call("lookup", vec![Value::String(reference.to_owned())]).await {
            Ok(value) => Ok(LookupResult::from_value(&value)),
            Err(RelayError::Refusal { .. } | RelayError::Uncertain { .. }) => Ok(LookupResult::Null),
            Err(error) => Err(error.into()),
        }
    }
}

pub fn relay_send_provider(connector: &Arc<dyn RelayConnector>, channel: &str, handles: Option<SeamHandles>, options: RelaySendOptions) -> Arc<dyn SendProvider> {
    let seam = send_seam(channel, handles.clone());
    let name = seam.name.clone();
    let key: MethodRule<Option<String>> = Arc::new(move |method: &str, args: &[Value]| {
        if method != "send" {
            return None;
        }
        let reference = args.first().and_then(|a| a.get("ref")).map(|r| r.as_str().map_or_else(|| r.to_string(), str::to_owned)).unwrap_or_else(|| "undefined".to_owned());
        Some(format!("{name}:{reference}"))
    });
    let sub_account: MethodRule<Option<String>> = Arc::new(|method: &str, args: &[Value]| if method == "send" { args.first().and_then(|a| a.get("subAccountId")).and_then(Value::as_str).map(str::to_owned) } else { None });
    Arc::new(RelaySend {
        handles,
        options,
        sign_in: relay_sign_in(connector),
        files: relay_files(connector),
        relayed: relay_seam(connector, &seam, SeamOptions { key: Some(key), sub_account: Some(sub_account) }),
    })
}

pub const WEBHOOK_CHANNEL: &str = "webhook";
