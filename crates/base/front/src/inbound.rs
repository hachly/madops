// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use madops_base_core::error::Error;
use madops_base_kit::journal::{TokenSource, metadata_token};
use madops_base_runtime::{InboundArchive, KeptInboundEvent};
use regex::Regex;
use serde_json::{Map, Value, json};

const MAX_DATA_BYTES: usize = 9 * 1024 * 1024;
const SURFACES: [&str; 6] = ["web", "rest", "mcp", "cli", "workflow", "in-app-assistant"];

static REGION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z]+-[a-z]+\d+$").expect("region"));
static TOPIC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^projects/([^/]+)/topics/[^/]+$").expect("topic"));

pub fn regional_pubsub_endpoint(region: &str) -> Result<String, Error> {
    if !REGION.is_match(region) {
        return Err(Error::other(format!("{region} is not a Google Cloud region")));
    }
    Ok(format!("https://{region}-pubsub.googleapis.com"))
}

fn seal_of(key: &[u8], data: &str) -> String {
    let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(key).expect("hmac takes any key");
    mac.update(data.as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

#[derive(Clone)]
pub struct Pubsub {
    pub topic: String,
    pub endpoint: String,
    pub token: Option<TokenSource>,
    pub timeout_ms: Option<u64>,
}

struct Answered {
    status: u16,
    body: Vec<u8>,
}

impl Answered {
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

impl Pubsub {
    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>, timeout_ms: Option<u64>) -> Result<Answered, Error> {
        let base = self.endpoint.trim_end_matches('/');
        let url = format!("{base}/v1/{path}");
        let mut request = reqwest::Client::new().request(method, &url).header("content-type", "application/json");
        if let Some(token) = &self.token {
            request = request.header("authorization", format!("Bearer {}", token().await?));
        }
        if let Some(body) = body {
            request = request.body(madops_base_core::json::stringify(&body));
        }
        madops_base_core::outside::before(&url).await;
        let wait = Duration::from_millis(timeout_ms.or(self.timeout_ms).unwrap_or(5_000));
        let sent = async {
            let answer = request.send().await.map_err(|e| Error::other(format!("fetch failed: {e}")))?;
            let status = answer.status().as_u16();
            let body = answer.bytes().await.map_err(|e| Error::other(e.to_string()))?.to_vec();
            Ok::<Answered, Error>(Answered { status, body })
        };
        match tokio::time::timeout(wait, sent).await {
            Ok(answered) => answered,
            Err(_) => Err(Error::other("The operation was aborted due to timeout")),
        }
    }
}

fn failed(answer: &Answered, what: &str) -> Error {
    let units: Vec<u16> = String::from_utf8_lossy(&answer.body).encode_utf16().take(300).collect();
    Error::other(format!("Pub/Sub answered {} {what}: {}", answer.status, String::from_utf16_lossy(&units)))
}

pub struct PubsubArchive {
    pubsub: Pubsub,
    key: Vec<u8>,
}

pub fn inbound_archive(pubsub: Pubsub, key: &[u8]) -> Result<PubsubArchive, Error> {
    if key.len() < 32 {
        return Err(Error::other("the inbound archive is sealed with a key of at least 32 bytes"));
    }
    Ok(PubsubArchive { pubsub, key: key.to_vec() })
}

fn gunzip(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::MultiGzDecoder::new(bytes).read_to_end(&mut out).ok()?;
    Some(out)
}

fn lenient_base64(text: &str) -> Vec<u8> {
    let kept: String = text.chars().map(|c| match c {
        '-' => '+',
        '_' => '/',
        other => other,
    }).filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/').collect();
    let mut padded = kept.clone();
    if padded.len() % 4 == 1 {
        padded.pop();
    }
    while padded.len() % 4 != 0 {
        padded.push('=');
    }
    base64::engine::general_purpose::GeneralPurpose::new(&base64::alphabet::STANDARD, base64::engine::GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true))
        .decode(padded.as_bytes())
        .unwrap_or_default()
}

fn open_event(key: &[u8], message: &Value) -> Option<KeptInboundEvent> {
    let message = message.as_object()?;
    let data = message.get("data").and_then(Value::as_str).filter(|d| !d.is_empty())?;
    let given = message.get("attributes").and_then(|a| a.get("seal")).and_then(Value::as_str)?;
    let expected = seal_of(key, data);
    if given.len() != expected.len() || !same_bytes(given.as_bytes(), expected.as_bytes()) {
        return None;
    }
    let event: Value = serde_json::from_slice(&gunzip(&lenient_base64(data))?).ok()?;
    let event_map = event.as_object()?;
    if event_map.get("v") != Some(&json!(1)) || !event_map.get("tool").is_some_and(Value::is_string) || !event_map.get("at").is_some_and(Value::is_string) {
        return None;
    }
    if !event_map.get("surface").and_then(Value::as_str).is_some_and(|surface| SURFACES.contains(&surface)) {
        return None;
    }
    let verified = event_map.get("verified")?.as_object()?;
    if !["connectionId", "accountId", "eventId"].iter().all(|k| verified.get(*k).is_some_and(Value::is_string)) {
        return None;
    }
    if !matches!(verified.get("subAccountId"), Some(Value::Null | Value::String(_))) {
        return None;
    }
    serde_json::from_value(event).ok()
}

fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

#[async_trait]
impl InboundArchive for PubsubArchive {
    async fn keep(&self, event: &KeptInboundEvent) -> Result<(), Error> {
        let text = madops_base_core::json::stringify(&serde_json::to_value(event)?);
        let data = STANDARD.encode(crate::compression::gzip(text.as_bytes()).map_err(|e| Error::other(e.to_string()))?);
        if data.len() > MAX_DATA_BYTES {
            return Err(Error::other(format!("an event for {} is too large to keep ({} bytes gzipped)", event.tool, data.len())));
        }
        let attributes = json!({ "v": "1", "tool": event.tool, "seal": seal_of(&self.key, &data) });
        let answer = self.pubsub.call(reqwest::Method::POST, &format!("{}:publish", self.pubsub.topic), Some(json!({ "messages": [{ "data": data, "attributes": attributes }] })), None).await?;
        if !answer.ok() {
            return Err(failed(&answer, &format!("keeping an event for {}", event.tool)));
        }
        Ok(())
    }

    fn open(&self, message: &Value) -> Option<KeptInboundEvent> {
        open_event(&self.key, message)
    }
}

pub fn inbound_from_env(env: &BTreeMap<String, String>, key: &[u8]) -> Result<Option<PubsubArchive>, Error> {
    let Some(topic) = env.get("MADOS_INBOUND_TOPIC").filter(|t| !t.is_empty()) else { return Ok(None) };
    let emulator = env.get("MADOS_INBOUND_ENDPOINT").filter(|e| !e.is_empty());
    let region = env.get("MADOS_RECOVERY_REGION").filter(|r| !r.is_empty());
    if emulator.is_none() && region.is_none() {
        return Err(Error::other("MADOS_INBOUND_TOPIC needs MADOS_RECOVERY_REGION, whose endpoint alone may store its messages"));
    }
    let endpoint = match emulator {
        Some(emulator) => emulator.clone(),
        None => regional_pubsub_endpoint(region.map_or("", String::as_str))?,
    };
    let token: Option<TokenSource> = if emulator.is_some() {
        None
    } else {
        match env.get("GOOGLE_OAUTH_ACCESS_TOKEN").filter(|t| !t.is_empty()).cloned() {
            Some(operator) => Some(Arc::new(move || {
                let operator = operator.clone();
                Box::pin(async move { Ok(operator) })
            })),
            None => Some(metadata_token()),
        }
    };
    inbound_archive(Pubsub { topic: topic.clone(), endpoint, token, timeout_ms: None }, key).map(Some)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayOutcome {
    Replayed,
    Skipped,
    Refused,
    Rejected,
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct InboundReplayResult {
    pub replayed: u64,
    pub skipped: u64,
    pub refused: u64,
    pub rejected: u64,
    pub failed: u64,
    pub newest: Option<String>,
}

impl InboundReplayResult {
    pub fn json(&self) -> Value {
        json!({ "replayed": self.replayed, "skipped": self.skipped, "refused": self.refused, "rejected": self.rejected, "failed": self.failed, "newest": self.newest })
    }

    fn count(&mut self, outcome: ReplayOutcome) {
        match outcome {
            ReplayOutcome::Replayed => self.replayed += 1,
            ReplayOutcome::Skipped => self.skipped += 1,
            ReplayOutcome::Refused => self.refused += 1,
            ReplayOutcome::Rejected => self.rejected += 1,
            ReplayOutcome::Failed => self.failed += 1,
        }
    }
}

pub type Take = Arc<dyn Fn(Value) -> futures::future::BoxFuture<'static, Result<ReplayOutcome, Error>> + Send + Sync>;

pub struct ReplayOptions {
    pub pubsub: Pubsub,
    pub since_iso: String,
    pub take: Take,
    pub subscription: Option<String>,
    pub idle_pulls: Option<u32>,
    pub on_progress: Option<Arc<dyn Fn(&InboundReplayResult) + Send + Sync>>,
}

pub async fn replay_kept_inbound(options: ReplayOptions) -> Result<InboundReplayResult, Error> {
    let pubsub = &options.pubsub;
    let Some(project) = TOPIC.captures(&pubsub.topic).map(|c| c[1].to_owned()) else {
        return Err(Error::other(format!("{} is not a topic's full name (projects/<project>/topics/<topic>)", pubsub.topic)));
    };
    let name = options.subscription.clone().unwrap_or_else(|| format!("inbound-replay-{}", &uuid::Uuid::new_v4().to_string()[..13]));
    let subscription = format!("projects/{project}/subscriptions/{name}");
    let made = pubsub.call(reqwest::Method::PUT, &subscription, Some(json!({ "topic": pubsub.topic, "ackDeadlineSeconds": 300, "expirationPolicy": { "ttl": "86400s" } })), None).await?;
    if !made.ok() && made.status != 409 {
        return Err(failed(&made, &format!("making {subscription}")));
    }
    let mut result = InboundReplayResult::default();
    let run = async {
        let sought = pubsub.call(reqwest::Method::POST, &format!("{subscription}:seek"), Some(json!({ "time": options.since_iso })), None).await?;
        if !sought.ok() {
            return Err(failed(&sought, &format!("seeking {subscription} to {}", options.since_iso)));
        }
        let mut tries: HashMap<String, u32> = HashMap::new();
        let mut idle = 0;
        while idle < options.idle_pulls.unwrap_or(3) {
            let pulled = pubsub.call(reqwest::Method::POST, &format!("{subscription}:pull"), Some(json!({ "maxMessages": 100 })), Some(60_000)).await?;
            if !pulled.ok() {
                return Err(failed(&pulled, &format!("pulling {subscription}")));
            }
            let body: Value = serde_json::from_slice(&pulled.body).map_err(|e| Error::other(e.to_string()))?;
            let received: Vec<Map<String, Value>> = body.get("receivedMessages").and_then(Value::as_array).map(|all| all.iter().filter_map(|m| m.as_object().cloned()).collect()).unwrap_or_default();
            if received.is_empty() {
                idle += 1;
                continue;
            }
            idle = 0;
            let mut done: Vec<String> = Vec::new();
            for one in &received {
                let ack_id = one.get("ackId").and_then(Value::as_str).unwrap_or_default().to_owned();
                let message = one.get("message").cloned().unwrap_or(Value::Null);
                let id = message.get("messageId").and_then(Value::as_str).map_or_else(|| ack_id.clone(), str::to_owned);
                let outcome = (options.take)(message.clone()).await.unwrap_or(ReplayOutcome::Failed);
                if outcome == ReplayOutcome::Failed {
                    let n = tries.get(&id).copied().unwrap_or(0) + 1;
                    tries.insert(id, n);
                    if n < 3 {
                        continue;
                    }
                }
                result.count(outcome);
                if let Some(published) = message.get("publishTime").and_then(Value::as_str) {
                    if result.newest.as_deref().is_none_or(|newest| published > newest) {
                        result.newest = Some(published.to_owned());
                    }
                }
                done.push(ack_id);
            }
            if !done.is_empty() {
                let acked = pubsub.call(reqwest::Method::POST, &format!("{subscription}:acknowledge"), Some(json!({ "ackIds": done })), None).await?;
                if !acked.ok() {
                    return Err(failed(&acked, &format!("acknowledging on {subscription}")));
                }
            }
            let again: Vec<String> = received.iter().filter_map(|m| m.get("ackId").and_then(Value::as_str).map(str::to_owned)).filter(|ack| !done.contains(ack)).collect();
            if !again.is_empty() {
                let _ = pubsub.call(reqwest::Method::POST, &format!("{subscription}:modifyAckDeadline"), Some(json!({ "ackIds": again, "ackDeadlineSeconds": 0 })), None).await;
            }
            if let Some(progress) = &options.on_progress {
                progress(&result);
            }
        }
        Ok(())
    };
    let out = run.await;
    let _ = pubsub.call(reqwest::Method::DELETE, &subscription, None, None).await;
    out.map(|()| result)
}
