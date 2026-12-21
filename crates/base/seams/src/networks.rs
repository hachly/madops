// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base_core::clock::SharedClock;
use madops_base_core::error::Error;
use madops_base_core::script::Stopped;
use madops_base_core::seams::Seams;
use madops_base_core::tool::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TroubleKind {
    Revoked,
    Throttled,
    Unavailable,
    Gone,
    Refused,
}

impl TroubleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Revoked => "revoked",
            Self::Throttled => "throttled",
            Self::Unavailable => "unavailable",
            Self::Gone => "gone",
            Self::Refused => "refused",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Trouble {
    pub kind: TroubleKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<i64>,
}

impl Trouble {
    pub fn new(kind: TroubleKind, reason: impl Into<String>) -> Self {
        Self { kind, message: reason.into(), code: None, retry_after_seconds: None }
    }

    pub fn with_code(mut self, code: Option<String>) -> Self {
        self.code = code;
        self
    }

    pub fn with_retry_after(mut self, seconds: Option<i64>) -> Self {
        self.retry_after_seconds = seconds;
        self
    }
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Trouble {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unreached {
    pub message: String,
    pub before: bool,
}

impl Unreached {
    pub fn new(message: impl Into<String>, before: bool) -> Self {
        Self { message: message.into(), before }
    }
}

impl std::fmt::Display for Unreached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Unreached {}

#[derive(Debug)]
pub enum CallError {
    Trouble(Trouble),
    Unreached(Unreached),
    Other(Error),
}

impl CallError {
    pub fn trouble(&self) -> Option<&Trouble> {
        match self {
            Self::Trouble(trouble) => Some(trouble),
            _ => None,
        }
    }

    pub fn unreached(&self) -> Option<&Unreached> {
        match self {
            Self::Unreached(unreached) => Some(unreached),
            _ => None,
        }
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Trouble(trouble) => f.write_str(&trouble.message),
            Self::Unreached(unreached) => f.write_str(&unreached.message),
            Self::Other(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for CallError {}

impl From<Trouble> for CallError {
    fn from(trouble: Trouble) -> Self {
        Self::Trouble(trouble)
    }
}

impl From<Unreached> for CallError {
    fn from(unreached: Unreached) -> Self {
        Self::Unreached(unreached)
    }
}

impl From<Error> for CallError {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Propfind,
    Report,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Propfind => "PROPFIND",
            Self::Report => "REPORT",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub json: Option<Value>,
    pub form: Option<Vec<(String, String)>>,
    pub bytes: Option<Vec<u8>>,
    pub timeout_ms: Option<u64>,
    pub max_bytes: Option<usize>,
}

impl Call {
    pub fn new(method: Method, url: impl Into<String>) -> Self {
        Self { method, url: url.into(), headers: Vec::new(), json: None, form: None, bytes: None, timeout_ms: None, max_bytes: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub bytes: Vec<u8>,
}

impl Answer {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }

    pub fn json(&self) -> Value {
        serde_json::from_str::<Value>(&quoted_unsafe_integers(&self.text())).unwrap_or(Value::Null)
    }
}

const SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn quoted_unsafe_integers(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut copied = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                at += 1;
                while at < bytes.len() && bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
            }
            b'-' | b'0'..=b'9' => {
                let from = at;
                while at < bytes.len() && matches!(bytes[at], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    at += 1;
                }
                let token = &text[from..at];
                let digits = token.strip_prefix('-').unwrap_or(token);
                let integer = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) && (digits == "0" || !digits.starts_with('0'));
                if integer && token.parse::<f64>().is_ok_and(|n| n.abs() > SAFE_INTEGER) {
                    out.push_str(&text[copied..from]);
                    out.push('"');
                    out.push_str(token);
                    out.push('"');
                    copied = at;
                }
            }
            _ => at += 1,
        }
    }
    out.push_str(&text[copied.min(text.len())..]);
    out
}

pub type Caller = Arc<dyn Fn(Call) -> BoxFuture<Result<Answer, CallError>> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reaching {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub allow_hosts: BTreeSet<String>,
    pub max_response_bytes: usize,
    pub timeout_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reached {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReachFailure {
    Refused(String),
    TimedOut,
    Failed(String),
}

#[async_trait]
pub trait NetworkReach: Send + Sync {
    async fn reach(&self, reaching: Reaching) -> Result<Reached, ReachFailure>;
}

const DEFAULT_TIMEOUT_MS: u64 = 15_000;
const DEFAULT_MAX_BYTES: usize = 2 * 1024 * 1024;

pub fn caller_for<N: NetworkReach + Clone + 'static>(network: N, hosts: &[&str]) -> Caller {
    let allow_hosts: Arc<BTreeSet<String>> = Arc::new(hosts.iter().map(|h| h.to_lowercase()).collect());
    Arc::new(move |call: Call| {
        let network = network.clone();
        let allow_hosts = allow_hosts.clone();
        Box::pin(async move { send(&network, &allow_hosts, call).await })
    })
}

pub async fn fetch_once<N: NetworkReach + ?Sized>(network: &N, call: Call) -> Result<Answer, CallError> {
    let Some(host) = url_hostname(&call.url) else {
        return Err(Trouble::new(TroubleKind::Refused, "A media file of the post has an address that is not a web address.").into());
    };
    send(network, &BTreeSet::from([host]), call).await
}

fn url_hostname(url: &str) -> Option<String> {
    url::Url::parse(url).ok().map(|parsed| parsed.host_str().unwrap_or("").to_owned())
}

static CODE_STEP: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?-u:\b)(?:a )?code steps?(?-u:\b)").expect("code step words"));
static AFTER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new("redirect|answer from").expect("after words"));

fn form_encode(pairs: &[(String, String)]) -> String {
    pairs.iter().map(|(name, value)| format!("{}={}", url_encoded(name), url_encoded(value))).collect::<Vec<_>>().join("&")
}

fn url_encoded(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

async fn send<N: NetworkReach + ?Sized>(network: &N, allow_hosts: &BTreeSet<String>, call: Call) -> Result<Answer, CallError> {
    let mut headers: Vec<(String, String)> = call.headers.clone();
    let mut body: Option<Vec<u8>> = None;
    if let Some(json) = &call.json {
        body = Some(madops_base_core::json::stringify(json).into_bytes());
        headers.push(("content-type".into(), "application/json; charset=UTF-8".into()));
    } else if let Some(form) = &call.form {
        body = Some(form_encode(form).into_bytes());
        headers.push(("content-type".into(), "application/x-www-form-urlencoded".into()));
    } else if let Some(bytes) = &call.bytes {
        body = Some(bytes.clone());
    }
    if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("accept")) {
        headers.push(("accept".into(), "application/json".into()));
    }
    let reaching = Reaching {
        url: call.url.clone(),
        method: call.method.as_str().to_owned(),
        headers,
        body,
        allow_hosts: allow_hosts.clone(),
        max_response_bytes: call.max_bytes.unwrap_or(DEFAULT_MAX_BYTES),
        timeout_ms: call.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS),
    };
    match network.reach(reaching).await {
        Ok(answer) => {
            let mut map = BTreeMap::new();
            for (name, value) in answer.headers {
                map.insert(name.to_lowercase(), value);
            }
            Ok(Answer { status: answer.status, headers: map, bytes: answer.body })
        }
        Err(ReachFailure::Refused(message)) => {
            let after = AFTER.is_match(&message);
            let said = CODE_STEP.replace_all(&message, "we").into_owned();
            Err(Unreached::new(if after { format!("The network answered in a way we do not follow: {said}") } else { said }, !after).into())
        }
        Err(ReachFailure::TimedOut) => Err(Unreached::new("The network did not answer in time.", false).into()),
        Err(ReachFailure::Failed(message)) => Err(Unreached::new(format!("The network could not be reached: {message}"), false).into()),
    }
}

static EMPTY: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);

pub fn obj(value: &Value) -> &Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => &EMPTY,
    }
}

pub fn str(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}

pub fn num(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) if !madops_base_schema::js_trim(s).is_empty() => Some(madops_base_schema::string_to_number(s)).filter(|f| f.is_finite()),
        _ => None,
    }
}

pub fn retry_after(answer: &Answer) -> Option<i64> {
    let value = answer.headers.get("retry-after")?;
    let seconds = madops_base_schema::string_to_number(value);
    (seconds.is_finite() && seconds >= 0.0).then(|| seconds.ceil() as i64)
}

pub fn kind_of_status(status: u16) -> TroubleKind {
    match status {
        401 => TroubleKind::Revoked,
        429 => TroubleKind::Throttled,
        404 | 410 => TroubleKind::Gone,
        s if s >= 500 => TroubleKind::Unavailable,
        _ => TroubleKind::Refused,
    }
}

pub fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => text[..at].to_owned(),
        None => text.to_owned(),
    }
}

pub async fn pause(ms: u64, stop: Option<Stopped>) -> Result<(), Error> {
    let Some(mut stop) = stop else {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        return Ok(());
    };
    if *stop.borrow() {
        return Err(Error::other("aborted"));
    }
    tokio::select! {
        () = tokio::time::sleep(std::time::Duration::from_millis(ms)) => Ok(()),
        _ = stop.wait_for(|stopped| *stopped) => Err(Error::other("aborted")),
    }
}

pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' | '<' | '>' | '"' | '\'' => out.push_str(&format!("&#{};", c as u32)),
            _ => out.push(c),
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaLeadNotice {
    pub page_id: String,
    pub form_id: String,
    pub lead_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ad_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInPlace {
    pub sub_account_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInRecipient {
    pub product: String,
    pub sub_account: String,
    pub account: String,
    pub user: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmationAsk {
    pub origin: Option<String>,
    pub sub_account_id: String,
    pub user_id: Option<String>,
}

pub type SignInConfirmation = Arc<dyn Fn(ConfirmationAsk) -> BoxFuture<Result<Option<SignInRecipient>, Error>> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInState {
    pub sub_account_id: String,
    pub network: String,
    pub expires_at: i64,
    pub origin: Option<String>,
    pub object: Option<String>,
    pub user: Option<String>,
}

#[derive(Clone)]
pub struct SignInOptions {
    pub key: Vec<u8>,
    pub hook_base: String,
    pub clock: SharedClock,
    pub purpose: Option<String>,
    pub path: Option<String>,
    pub result_key: Option<String>,
    pub confirmation: Option<SignInConfirmation>,
}

#[async_trait]
pub trait SignIn: Send + Sync {
    fn redirect_uri(&self, network: &str) -> String;
    fn state(&self, place: &SignInPlace, network: &str, origin: Option<&str>, object: Option<&str>) -> String;
    fn check(&self, state: &str, place: &SignInPlace, network: &str, object: Option<&str>) -> bool;
    fn read(&self, state: &str) -> Option<SignInState>;
    fn verifier(&self, state: &str) -> String;
    fn challenge(&self, state: &str) -> String;
    async fn callback(&self, request: axum::extract::Request) -> axum::response::Response;
}

pub trait NetworkHelpers: Send + Sync {
    fn create_sign_in(&self, options: SignInOptions) -> Arc<dyn SignIn>;
}

fn helpers(seams: &Seams) -> Result<Arc<dyn NetworkHelpers>, Error> {
    seams.find::<dyn NetworkHelpers>().ok_or_else(|| Error::other("No network sign-in is registered: the networks crate provides it"))
}

pub fn put_network_helpers(seams: &Seams, helpers: Arc<dyn NetworkHelpers>) {
    seams.put::<dyn NetworkHelpers>(helpers);
}

pub fn create_sign_in(seams: &Seams, options: SignInOptions) -> Result<Arc<dyn SignIn>, Error> {
    Ok(helpers(seams)?.create_sign_in(options))
}

pub fn app_secret_proof(app_secret: &str, token: &str) -> String {
    hmac_sha256(app_secret.as_bytes(), token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|b| b ^ 0x36));
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(block.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().to_vec()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelaySignInStart {
    pub network: String,
    pub sub_account_id: String,
    pub return_to: String,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelaySignInStarted {
    pub url: String,
    pub expires_at: String,
}

#[async_trait]
pub trait RelaySignInAsks: Send + Sync {
    type Failure: Send;
    async fn start(&self, input: RelaySignInStart) -> Result<RelaySignInStarted, Self::Failure>;
}

#[derive(Debug)]
pub enum RelayAuthorizeError<F> {
    Relay(F),
    InvalidUrl(String),
}

impl<F: std::fmt::Display> std::fmt::Display for RelayAuthorizeError<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Relay(failure) => write!(f, "{failure}"),
            Self::InvalidUrl(url) => write!(f, "Invalid URL: {url}"),
        }
    }
}

impl<F: std::fmt::Debug + std::fmt::Display> std::error::Error for RelayAuthorizeError<F> {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayAuthorizeAsk {
    pub place: SignInPlace,
    pub network: String,
    pub callback: Option<String>,
    pub origin: Option<String>,
    pub object: Option<String>,
}

pub async fn relay_authorize<R: RelaySignInAsks + ?Sized>(relay: &R, sign_in: &dyn SignIn, ask: RelayAuthorizeAsk) -> Result<String, RelayAuthorizeError<R::Failure>> {
    let named = ask.callback.as_deref().unwrap_or(&ask.network);
    let state = sign_in.state(&ask.place, named, ask.origin.as_deref(), ask.object.as_deref());
    let return_to = sign_in.redirect_uri(named);
    let started = relay.start(RelaySignInStart { network: ask.network.clone(), sub_account_id: ask.place.sub_account_id.clone(), return_to: return_to.clone(), state: state.clone() }).await.map_err(RelayAuthorizeError::Relay)?;
    let mut link = url::Url::parse(&started.url).map_err(|_| RelayAuthorizeError::InvalidUrl(started.url.clone()))?;
    set_search_params(&mut link, &[("state", &state), ("redirect_uri", &return_to)]);
    Ok(link.to_string())
}

fn set_search_params(link: &mut url::Url, set: &[(&str, &str)]) {
    let mut pairs: Vec<(String, String)> = link.query_pairs().into_owned().collect();
    for (name, value) in set {
        match pairs.iter().position(|(n, _)| n == name) {
            Some(first) => {
                pairs[first].1 = (*value).to_owned();
                let mut seen = 0;
                pairs.retain(|(n, _)| {
                    if n != name {
                        return true;
                    }
                    seen += 1;
                    seen == 1
                });
            }
            None => pairs.push(((*name).to_owned(), (*value).to_owned())),
        }
    }
    link.set_query(Some(&form_encode(&pairs)));
}

#[cfg(feature = "harness")]
pub mod bridge {
    use madops_base_core::harness::HarnessBridge;
    use serde::Deserialize;
    use serde_json::{Map, Value, json};

    #[derive(Clone, Debug, PartialEq, Deserialize)]
    pub struct Thrown {
        pub name: String,
        #[serde(default)]
        pub class: Option<String>,
        pub message: String,
        #[serde(flatten)]
        pub fields: Map<String, Value>,
    }

    impl Thrown {
        pub fn error(message: impl Into<String>) -> Self {
            Self { name: "Error".into(), class: None, message: message.into(), fields: Map::new() }
        }

        pub fn is(&self, name: &str) -> bool {
            self.name == name || self.class.as_deref() == Some(name)
        }
    }

    pub async fn call(bridge: &dyn HarnessBridge, path: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        let answered = bridge.post(path, &json!({ "args": args })).await.map_err(|error| Thrown::error(error.to_string()))?;
        let Value::Object(mut reply) = answered else {
            return Err(Thrown::error(format!("{path}: the harness answered {answered} instead of a value or a thrown error")));
        };
        if let Some(thrown) = reply.remove("thrown") {
            return Err(serde_json::from_value(thrown).map_err(|error| Thrown::error(format!("{path}: the harness threw in another shape: {error}")))?);
        }
        reply.remove("value").ok_or_else(|| Thrown::error(format!("{path}: the harness answered {} instead of a value or a thrown error", Value::Object(reply))))
    }
}
