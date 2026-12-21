// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use jsonwebtoken::{Algorithm, EncodingKey};
use madops_base_core::error::Error;
use madops_base_core::urls;
use regex::Regex;
use reqwest::Url;
use serde_json::{Value, json};

use crate::jwt::b64url;
use crate::provider::{SignInError, SignInRefusal};

pub const INSTANCE_HOST_HEADER: &str = "x-mados-instance-host";
pub const PUBLIC_HOST_HEADER: &str = "x-mados-public-host";
pub const STARTING_WAIT_MS: u64 = 4_000;

static SEARCH: LazyLock<Regex> = LazyLock::new(|| Regex::new("/_?search$").expect("search pattern"));
static SERVICE_READ: LazyLock<Regex> = LazyLock::new(|| Regex::new("^/zitadel\\.[a-z0-9.]+\\.[A-Za-z]+Service/(?:Get|List|Search)[A-Z]").expect("service read pattern"));
static LOCAL_REFUSED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("(?i)dial tcp (?:127\\.0\\.0\\.1|\\[::1\\]|localhost):[0-9]+:(?: connect:)? connection refused").expect("refused pattern"));

pub fn zitadel_read(method: &str, pathname: &str) -> bool {
    if method == "GET" || method == "HEAD" {
        return true;
    }
    if method != "POST" {
        return false;
    }
    SEARCH.is_match(pathname) || pathname == "/v2/users" || SERVICE_READ.is_match(pathname)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchError {
    pub message: String,
    pub connection_refused: bool,
    pub timed_out: bool,
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<FetchError> for Error {
    fn from(error: FetchError) -> Self {
        Error::other(error.message)
    }
}

fn refused_in(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut at: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(e) = at {
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            if io.kind() == std::io::ErrorKind::ConnectionRefused {
                return true;
            }
        }
        at = e.source();
    }
    false
}

impl From<reqwest::Error> for FetchError {
    fn from(error: reqwest::Error) -> Self {
        Self { message: error.to_string(), connection_refused: refused_in(&error), timed_out: error.is_timeout() }
    }
}

#[async_trait]
pub trait Fetch: Send + Sync {
    async fn fetch(&self, request: reqwest::Request) -> Result<reqwest::Response, FetchError>;
}

pub struct ReqwestFetch {
    client: reqwest::Client,
}

impl ReqwestFetch {
    pub fn new() -> Self {
        let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default();
        Self { client }
    }
}

impl Default for ReqwestFetch {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Fetch for ReqwestFetch {
    async fn fetch(&self, request: reqwest::Request) -> Result<reqwest::Response, FetchError> {
        madops_base_core::outside::before(request.url().as_str()).await;
        Ok(self.client.execute(request).await?)
    }
}

pub type ReadCheck = fn(&str, &str) -> bool;

pub struct StartingRetry {
    send: Arc<dyn Fetch>,
    read: Option<ReadCheck>,
    within_ms: u64,
}

pub fn starting_retry(send: Arc<dyn Fetch>, read: Option<ReadCheck>, within_ms: Option<u64>) -> StartingRetry {
    StartingRetry { send, read, within_ms: within_ms.unwrap_or(STARTING_WAIT_MS) }
}

pub fn response_of(status: StatusCode, headers: &HeaderMap, body: impl Into<reqwest::Body>) -> reqwest::Response {
    let mut built = axum::http::Response::new(body.into());
    *built.status_mut() = status;
    *built.headers_mut() = headers.clone();
    reqwest::Response::from(built)
}

#[async_trait]
impl Fetch for StartingRetry {
    async fn fetch(&self, request: reqwest::Request) -> Result<reqwest::Response, FetchError> {
        let method = request.method().as_str().to_uppercase();
        let read = self.read.is_some_and(|check| check(&method, request.url().path()));
        let once = request.try_clone().is_none();
        let started = Instant::now();
        let mut pending = Some(request);
        for attempt in 0u32.. {
            let pause = (100u64.saturating_mul(2u64.saturating_pow(attempt))).min(1_000);
            let may_wait = !once && started.elapsed().as_millis() as u64 + pause <= self.within_ms;
            let Some(current) = pending.take() else { break };
            let next = if may_wait { current.try_clone() } else { None };
            match self.send.fetch(current).await {
                Err(error) => {
                    if !may_wait || error.timed_out || !(read || error.connection_refused) {
                        return Err(error);
                    }
                }
                Ok(answer) => {
                    let status = answer.status();
                    if status != StatusCode::BAD_GATEWAY && status != StatusCode::SERVICE_UNAVAILABLE {
                        return Ok(answer);
                    }
                    let headers = answer.headers().clone();
                    let text = answer.text().await.map_err(FetchError::from)?;
                    let local_refusal = status == StatusCode::SERVICE_UNAVAILABLE && LOCAL_REFUSED.is_match(&text);
                    if !(may_wait && (read || local_refusal)) {
                        return Ok(response_of(status, &headers, text));
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(pause)).await;
            pending = next;
        }
        Err(FetchError { message: "the request could not be sent again".into(), connection_refused: false, timed_out: false })
    }
}

pub fn instance_domain(host: &str) -> String {
    static PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(":[0-9]+$").expect("port pattern"));
    PORT.replace(host, "").into_owned()
}

pub fn instance_host(account_id: &str) -> String {
    format!("{}.account.invalid", account_id.to_lowercase())
}

#[derive(Clone, Debug, PartialEq)]
pub enum ZitadelCode {
    Number(f64),
    Text(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ZitadelError {
    pub status: u16,
    pub code: Option<ZitadelCode>,
    pub id: Option<String>,
    pub message: String,
}

static NOT_FOUND: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)NotFound|not be found|not found").expect("not found pattern"));
static ALREADY: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)AlreadyExist|already exists").expect("already pattern"));
static UNCHANGED: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)not been changed|no changes|NotChanged").expect("unchanged pattern"));
static TRAILING_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("\\(([A-Z0-9]+-[A-Za-z0-9]+)\\)$").expect("id pattern"));

impl ZitadelError {
    fn code_is(&self, number: f64, text: &str) -> bool {
        match &self.code {
            Some(ZitadelCode::Number(n)) => *n == number,
            Some(ZitadelCode::Text(t)) => t == text,
            None => false,
        }
    }

    pub fn refused(&self) -> bool {
        (400..500).contains(&self.status)
    }

    pub fn not_found(&self) -> bool {
        self.status == 404 || self.code_is(5.0, "not_found") || NOT_FOUND.is_match(&self.message)
    }

    pub fn already_exists(&self) -> bool {
        self.status == 409 || self.code_is(6.0, "already_exists") || ALREADY.is_match(&self.message)
    }

    pub fn unchanged(&self) -> bool {
        self.code_is(9.0, "failed_precondition") && UNCHANGED.is_match(&self.message)
    }
}

impl std::fmt::Display for ZitadelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[derive(Debug)]
pub enum Fail {
    Zitadel(ZitadelError),
    Refused(SignInRefusal),
    Failed(Error),
}

impl Fail {
    pub fn zitadel(&self) -> Option<&ZitadelError> {
        match self {
            Self::Zitadel(error) => Some(error),
            _ => None,
        }
    }

    pub fn other(message: impl Into<String>) -> Self {
        Self::Failed(Error::other(message))
    }
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Zitadel(error) => write!(f, "{error}"),
            Self::Refused(refusal) => write!(f, "{refusal}"),
            Self::Failed(error) => write!(f, "{error}"),
        }
    }
}

impl From<Error> for Fail {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

impl From<madops_base_core::db::DbError> for Fail {
    fn from(error: madops_base_core::db::DbError) -> Self {
        Self::Failed(error.into())
    }
}

impl From<FetchError> for Fail {
    fn from(error: FetchError) -> Self {
        Self::Failed(error.into())
    }
}

impl From<SignInRefusal> for Fail {
    fn from(refusal: SignInRefusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<Fail> for Error {
    fn from(fail: Fail) -> Self {
        match fail {
            Fail::Zitadel(error) => Error::other(error.message),
            Fail::Refused(refusal) => Error::other(refusal.0),
            Fail::Failed(error) => error,
        }
    }
}

impl From<Fail> for SignInError {
    fn from(fail: Fail) -> Self {
        match fail {
            Fail::Refused(refusal) => SignInError::Refused(refusal),
            other => SignInError::Failed(other.into()),
        }
    }
}

#[derive(Clone)]
pub struct ZitadelOptions {
    pub url: String,
    pub audience: Option<String>,
    pub system_user: Option<String>,
    pub system_key: String,
    pub fetch: Option<Arc<dyn Fetch>>,
    pub timeout_ms: Option<u64>,
    pub starting_wait_ms: Option<u64>,
}

impl ZitadelOptions {
    pub fn new(url: impl Into<String>, system_key: impl Into<String>) -> Self {
        Self { url: url.into(), audience: None, system_user: None, system_key: system_key.into(), fetch: None, timeout_ms: None, starting_wait_ms: None }
    }
}

fn der_length(bytes: &[u8], at: &mut usize) -> Option<usize> {
    let first = *bytes.get(*at)?;
    *at += 1;
    if first < 0x80 {
        return Some(usize::from(first));
    }
    let count = usize::from(first & 0x7f);
    let mut len = 0usize;
    for _ in 0..count {
        len = len.checked_mul(256)? + usize::from(*bytes.get(*at)?);
        *at += 1;
    }
    Some(len)
}

fn der_element<'a>(bytes: &'a [u8], at: &mut usize, tag: u8) -> Option<&'a [u8]> {
    if *bytes.get(*at)? != tag {
        return None;
    }
    *at += 1;
    let len = der_length(bytes, at)?;
    let body = bytes.get(*at..*at + len)?;
    *at += len;
    Some(body)
}

fn pkcs1_of_pkcs8(der: &[u8]) -> Option<Vec<u8>> {
    let mut at = 0;
    let info = der_element(der, &mut at, 0x30)?;
    let mut inner = 0;
    der_element(info, &mut inner, 0x02)?;
    der_element(info, &mut inner, 0x30)?;
    der_element(info, &mut inner, 0x04).map(<[u8]>::to_vec)
}

pub fn rsa_private_key(pem: &str) -> Result<EncodingKey, Error> {
    let label = if pem.contains("-----BEGIN RSA PRIVATE KEY-----") { "RSA PRIVATE KEY" } else { "PRIVATE KEY" };
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let body = pem.split(&begin).nth(1).and_then(|rest| rest.split(&end).next()).ok_or_else(|| Error::other("the Zitadel system key is not a PEM private key"))?;
    let cleaned: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let der = STANDARD.decode(cleaned).map_err(|_| Error::other("the Zitadel system key is not a PEM private key"))?;
    let pkcs1 = if label == "RSA PRIVATE KEY" { der } else { pkcs1_of_pkcs8(&der).ok_or_else(|| Error::other("the Zitadel system key is not an RSA private key"))? };
    Ok(EncodingKey::from_rsa_der(&pkcs1))
}

pub struct ZitadelClient {
    base: Url,
    audience: String,
    system_host: String,
    user: String,
    system_key: String,
    send: StartingRetry,
    timeout: Duration,
    key: Mutex<Option<EncodingKey>>,
    token: Mutex<Option<(String, Instant)>>,
}

pub fn origin_of(url: &Url) -> String {
    url.origin().ascii_serialization()
}

pub fn zitadel_client(options: &ZitadelOptions) -> Result<ZitadelClient, Error> {
    let base = Url::parse(&options.url).map_err(|e| Error::other(format!("Invalid URL: {e}")))?;
    let audience = options.audience.clone().unwrap_or_else(|| origin_of(&base));
    let system_host = Url::parse(&audience).map(|u| crate::request::js_host(&u)).map_err(|e| Error::other(format!("Invalid URL: {e}")))?;
    let fetch = options.fetch.clone().unwrap_or_else(|| Arc::new(ReqwestFetch::new()));
    Ok(ZitadelClient {
        base,
        audience,
        system_host,
        user: options.system_user.clone().unwrap_or_else(|| "mados".to_owned()),
        system_key: options.system_key.clone(),
        send: starting_retry(fetch, Some(zitadel_read), options.starting_wait_ms),
        timeout: Duration::from_millis(options.timeout_ms.unwrap_or(10_000)),
        key: Mutex::new(None),
        token: Mutex::new(None),
    })
}

pub struct Extra<'a> {
    pub org: Option<&'a str>,
    pub public_host: Option<&'a str>,
}

impl ZitadelClient {
    pub fn url(&self) -> String {
        origin_of(&self.base)
    }

    pub fn base(&self) -> &Url {
        &self.base
    }

    fn system_token(&self) -> Result<String, Error> {
        let now = Instant::now();
        let mut held = self.token.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((value, until)) = held.as_ref() {
            if *until > now {
                return Ok(value.clone());
            }
        }
        let mut key = self.key.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if key.is_none() {
            *key = Some(rsa_private_key(&self.system_key)?);
        }
        let Some(signing) = key.as_ref() else { return Err(Error::other("the Zitadel system key could not be read")) };
        let iat = chrono::Utc::now().timestamp();
        let header = b64url(br#"{"alg":"RS256"}"#);
        let claims = json!({ "iss": self.user, "sub": self.user, "aud": self.audience, "iat": iat, "exp": iat + 3600 });
        let payload = b64url(madops_base_core::json::stringify(&claims).as_bytes());
        let message = format!("{header}.{payload}");
        let signature = jsonwebtoken::crypto::sign(message.as_bytes(), signing, Algorithm::RS256).map_err(|e| Error::other(e.to_string()))?;
        let value = format!("{message}.{signature}");
        *held = Some((value.clone(), now + Duration::from_secs(50 * 60)));
        Ok(value)
    }

    async fn request(&self, host: Option<&str>, method: &str, path: &str, body: Option<&Value>, headers: &[(&str, String)]) -> Result<Value, Fail> {
        let url = urls::join(&self.base, path).map_err(|e| Fail::other(format!("Invalid URL: {e}")))?;
        let method_value = Method::from_bytes(method.as_bytes()).map_err(|e| Fail::other(e.to_string()))?;
        let mut request = reqwest::Request::new(method_value, url);
        let set = |request: &mut reqwest::Request, name: &str, value: &str| -> Result<(), Fail> {
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(|e| Fail::other(e.to_string()))?;
            let value = HeaderValue::from_str(value).map_err(|e| Fail::other(e.to_string()))?;
            request.headers_mut().insert(name, value);
            Ok(())
        };
        set(&mut request, "authorization", &format!("Bearer {}", self.system_token()?))?;
        set(&mut request, "accept", "application/json")?;
        set(&mut request, INSTANCE_HOST_HEADER, &instance_domain(host.unwrap_or(&self.system_host)))?;
        if body.is_some() {
            set(&mut request, "content-type", "application/json")?;
        }
        for (name, value) in headers {
            set(&mut request, name, value)?;
        }
        if let Some(body) = body {
            *request.body_mut() = Some(madops_base_core::json::stringify(body).into());
        }
        let work = async {
            let response = self.send.fetch(request).await?;
            let status = response.status();
            let text = response.text().await.map_err(FetchError::from)?;
            Ok::<_, FetchError>((status, text))
        };
        let (status, text) = match tokio::time::timeout(self.timeout, work).await {
            Ok(done) => done?,
            Err(_) => return Err(Fail::other("The operation was aborted due to timeout")),
        };
        let parsed: Option<Value> = if text.is_empty() { Some(json!({})) } else { serde_json::from_str(&text).ok() };
        if !status.is_success() {
            let error = parsed.clone().unwrap_or_else(|| json!({}));
            let message = error.get("message").and_then(Value::as_str).map(str::to_owned);
            let code = match error.get("code") {
                Some(Value::Number(n)) => n.as_f64().map(ZitadelCode::Number),
                Some(Value::String(s)) => Some(ZitadelCode::Text(s.clone())),
                _ => None,
            };
            let detail_id = error.get("details").and_then(Value::as_array).and_then(|d| d.iter().find_map(|d| d.get("id").and_then(Value::as_str).map(str::to_owned)));
            let id = detail_id.or_else(|| TRAILING_ID.captures(message.as_deref().unwrap_or("")).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned()));
            let said = message.unwrap_or_else(|| madops_base_shared::js::slice(&text, 0, Some(200)));
            return Err(Fail::Zitadel(ZitadelError { status: status.as_u16(), code, id, message: format!("Zitadel answered {} to {method} {path}: {said}", status.as_u16()) }));
        }
        parsed.ok_or_else(|| Fail::Zitadel(ZitadelError { status: status.as_u16(), code: None, id: None, message: format!("Zitadel answered {method} {path} with something other than JSON") }))
    }

    pub async fn call(&self, host: Option<&str>, method: &str, path: &str, body: Option<&Value>, extra: Extra<'_>) -> Result<Value, Fail> {
        let mut headers: Vec<(&str, String)> = Vec::new();
        if let Some(org) = extra.org.filter(|o| !o.is_empty()) {
            headers.push(("x-zitadel-orgid", org.to_owned()));
        }
        if let Some(public) = extra.public_host.filter(|p| !p.is_empty()) {
            headers.push((PUBLIC_HOST_HEADER, public.to_owned()));
        }
        self.request(host, method, path, body, &headers).await
    }

    pub async fn rpc(&self, host: &str, method: &str, body: &Value) -> Result<Value, Fail> {
        self.request(Some(host), "POST", &format!("/{method}"), Some(body), &[("connect-protocol-version", "1".to_owned())]).await
    }
}

pub const NO_EXTRA: Extra<'static> = Extra { org: None, public_host: None };
