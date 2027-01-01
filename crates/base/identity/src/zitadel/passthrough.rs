// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base_core::error::Error;
use madops_base_core::urls;
use regex::Regex;
use reqwest::Url;
use serde_json::{Map, Value, json};

use super::apps::ZitadelAppClients;
use super::chains::{ChainStart, HANDLE_PREFIX, Presented, RefreshChain, RefreshChains, Replayed};
use super::client::{Fetch, INSTANCE_HOST_HEADER, PUBLIC_HOST_HEADER, ReqwestFetch, StartingRetry, instance_domain, starting_retry};
use super::instances::urlencoding_component;
use super::mcp_clients::{MCP_CALLBACK_PATH, MCP_REGISTER_PATH, McpClients, SignInStart, redirect_matches};
use crate::authenticate::js_decode;
use crate::crypto::{node_base64, random_b64url, same_bytes, sha256_hex};
use crate::jwt::{decode_jwt, token_session};
use crate::request::Request;

pub const SIGN_IN_PATHS: &[&str] = &["/.well-known/openid-configuration", "/oauth/v2/*", "/oidc/v1/*", "/idps/callback"];

const WRONG_SECRETS: u32 = 10;
const PAUSE_MS: f64 = 10.0 * 60_000.0;
const PER_MINUTE: u32 = 120;
const REGISTRATIONS_PER_MINUTE: u32 = 20;

static DROPPED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("(?i)^(host|forwarded|x-forwarded-.*|x-real-ip|x-zitadel-.*|x-mados-.*|connection|keep-alive|proxy-.*|te|trailer|transfer-encoding|upgrade|content-length)$").expect("dropped pattern")
});
static HOP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("(?i)^(connection|keep-alive|proxy-.*|te|trailer|transfer-encoding|upgrade|content-length|content-encoding)$").expect("hop pattern"));
static BASIC: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)^Basic[\\t\\n\\x0B\\x0C\\r \\x{a0}]+([A-Za-z0-9+/=]+)[\\t\\n\\x0B\\x0C\\r \\x{a0}]*$").expect("basic pattern"));
static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditStep {
    Authorize,
    Token,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditOutcome {
    Passed,
    Refused,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppAudit {
    pub step: AuditStep,
    pub host: String,
    pub app_client_id: String,
    pub outcome: AuditOutcome,
    pub reason: Option<String>,
    pub grant: Option<String>,
    pub status: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReuseLine {
    pub host: String,
    pub client_id: String,
    pub client_kind: String,
}

#[async_trait]
pub trait SignInPlaces: Send + Sync {
    async fn active_host(&self, host: &str) -> Result<bool, Error>;
    async fn first_party(&self, _host: &str, _client_id: &str) -> Option<Result<bool, Error>> {
        None
    }
    fn checks_first_party(&self) -> bool {
        false
    }
}

pub struct PassThroughOptions {
    pub url: String,
    pub places: Arc<dyn SignInPlaces>,
    pub apps: Option<Arc<ZitadelAppClients>>,
    pub on_audit: Option<Arc<dyn Fn(AppAudit) + Send + Sync>>,
    pub chains: Option<Arc<dyn RefreshChains>>,
    pub on_reuse: Option<Arc<dyn Fn(ReuseLine) + Send + Sync>>,
    pub mcp: Option<Arc<McpClients>>,
    pub fetch: Option<Arc<dyn Fetch>>,
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Option<Bytes>,
}

impl Answer {
    pub fn ok(&self) -> bool {
        self.status.is_success()
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(self.body.as_deref().unwrap_or_default()).into_owned()
    }

    pub fn json(&self) -> Result<Value, Error> {
        serde_json::from_str(&self.text()).map_err(|e| Error::other(e.to_string()))
    }

    pub fn into_response(self) -> axum::response::Response {
        let mut response = axum::response::Response::new(self.body.map_or_else(Body::empty, Body::from));
        *response.status_mut() = self.status;
        *response.headers_mut() = self.headers;
        response
    }
}

pub(crate) fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

pub(crate) fn latin1_value(text: &str) -> HeaderValue {
    let bytes: Vec<u8> = text.chars().map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')).collect();
    HeaderValue::from_bytes(&bytes).unwrap_or_else(|_| HeaderValue::from_static(""))
}

pub(crate) fn headers_of(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        if let Ok(name) = HeaderName::from_bytes(name.as_bytes()) {
            headers.insert(name, latin1_value(value));
        }
    }
    headers
}

pub(crate) fn plain(code: u16, text: Option<&str>, pairs: &[(&str, &str)]) -> Answer {
    let mut headers = headers_of(pairs);
    if text.is_some() && !headers.contains_key("content-type") {
        headers.insert("content-type", HeaderValue::from_static("text/plain;charset=UTF-8"));
    }
    Answer { status: status(code), headers, body: text.map(|t| Bytes::from(t.to_owned())) }
}

pub(crate) fn oauth_error(code: u16, error: &str, description: &str, extra: &[(&str, &str)]) -> Answer {
    let mut pairs = vec![("content-type", "application/json"), ("cache-control", "no-store")];
    pairs.extend_from_slice(extra);
    let body = madops_base_core::json::stringify(&json!({ "error": error, "error_description": description }));
    Answer { status: status(code), headers: headers_of(&pairs), body: Some(Bytes::from(body)) }
}

fn not_found() -> Answer {
    plain(404, Some("Not found"), &[])
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form(Vec<(String, String)>);

impl Form {
    pub fn parse(text: &str) -> Self {
        let mut url = Url::parse("http://form.invalid/").expect("form base");
        url.set_query(Some(text));
        Self(url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect())
    }

    fn of_url(url: &Url) -> Self {
        Self(url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect())
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.0.iter().filter(|(k, _)| k == name).map(|(_, v)| v.as_str()).collect()
    }

    pub fn set(&mut self, name: &str, value: &str) {
        match self.0.iter().position(|(k, _)| k == name) {
            Some(first) => {
                self.0[first].1 = value.to_owned();
                let mut index = 0;
                self.0.retain(|(k, _)| {
                    let keep = index <= first || k != name;
                    index += 1;
                    keep
                });
            }
            None => self.0.push((name.to_owned(), value.to_owned())),
        }
    }

    pub fn append(&mut self, name: &str, value: &str) {
        self.0.push((name.to_owned(), value.to_owned()));
    }

    pub fn delete(&mut self, name: &str) {
        self.0.retain(|(k, _)| k != name);
    }

    pub fn serialize(&self) -> String {
        let mut url = Url::parse("http://form.invalid/").expect("form base");
        url.query_pairs_mut().clear().extend_pairs(self.0.iter());
        url.query().unwrap_or("").to_owned()
    }

    fn write_to(&self, url: &mut Url) {
        let text = self.serialize();
        url.set_query(if text.is_empty() { None } else { Some(&text) });
    }
}

fn js_search(url: &Url) -> String {
    match url.query() {
        Some(query) if !query.is_empty() => format!("?{query}"),
        _ => String::new(),
    }
}

fn canonical_path(pathname: &str) -> Option<String> {
    static SLASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new("/+").expect("slashes"));
    static TRAILING: LazyLock<Regex> = LazyLock::new(|| Regex::new("/+$").expect("trailing"));
    let decoded = js_decode(pathname, "")?;
    let single = SLASHES.replace_all(&decoded, "/");
    Some(madops_base_shared::js::to_lower(&TRAILING.replace(&single, "")))
}

fn chain_path(pathname: &str) -> Option<String> {
    match canonical_path(pathname) {
        None => Some("/oauth/v2/token".to_owned()),
        Some(canonical) if canonical == "/oauth/v2/token" || canonical == "/oauth/v2/revoke" => Some(canonical),
        Some(_) => None,
    }
}

pub fn matches(pathname: &str) -> bool {
    pathname == "/.well-known/openid-configuration" || pathname == "/idps/callback" || pathname.starts_with("/oauth/v2/") || pathname.starts_with("/oidc/v1/")
}

struct Presentation {
    id: Option<String>,
    secret: Option<String>,
    basic: bool,
}

fn credentials_of(request: &Request, form: &Form) -> Presentation {
    let authorization = request.header("authorization").unwrap_or_default();
    let Some(basic) = BASIC.captures(&authorization).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned()) else {
        return Presentation { id: form.get("client_id").map(str::to_owned), secret: form.get("client_secret").map(str::to_owned), basic: false };
    };
    let decoded = String::from_utf8_lossy(&node_base64(&basic)).into_owned();
    let part = |text: &str| js_decode(&text.replace('+', " "), "");
    match decoded.find(':') {
        None => Presentation { id: None, secret: None, basic: true },
        Some(colon) => Presentation { id: part(&decoded[..colon]), secret: part(&decoded[colon + 1..]), basic: true },
    }
}

fn basic_header(client_id: &str, secret: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{}:{}", urlencoding_component(client_id), urlencoding_component(secret))))
}

fn same_hex(a: &str, b: &str) -> bool {
    a.len() == b.len() && same_bytes(a.as_bytes(), b.as_bytes())
}

fn with_form(request: &Request, form: &Form) -> Request {
    let mut headers = request.headers.clone();
    headers.insert("content-type", HeaderValue::from_static("application/x-www-form-urlencoded"));
    let mut url = request.url.clone();
    url.set_query(None);
    Request { method: Method::POST, url, headers, peer: request.peer.clone(), body: Some(Bytes::from(form.serialize())) }
}

fn subject_of(body: &Map<String, Value>) -> Option<String> {
    for key in ["id_token", "access_token"] {
        let Some(token) = body.get(key).and_then(Value::as_str) else { continue };
        if let Some(sub) = decode_jwt(token).and_then(|claims| claims.get("sub").and_then(Value::as_str).map(str::to_owned)) {
            if !sub.is_empty() {
                return Some(sub);
            }
        }
    }
    None
}

fn answer_with(answer: &Answer, handle: Option<&str>) -> Result<Answer, Error> {
    let Value::Object(mut body) = answer.json()? else {
        return Err(Error::other("the sign-in service answered a token request with something other than a JSON object"));
    };
    match handle {
        None => body.retain(|k, _| k != "refresh_token"),
        Some(handle) => {
            body.insert("refresh_token".to_owned(), Value::String(handle.to_owned()));
        }
    }
    let mut headers = answer.headers.clone();
    if !headers.contains_key("content-type") {
        headers.insert("content-type", HeaderValue::from_static("text/plain;charset=UTF-8"));
    }
    Ok(Answer { status: answer.status, headers, body: Some(Bytes::from(madops_base_core::json::stringify(&Value::Object(body)))) })
}

fn stored_answer(replayed: &Map<String, Value>) -> Answer {
    let body = madops_base_core::json::stringify(&Value::Object(replayed.clone()));
    Answer { status: StatusCode::OK, headers: headers_of(&[("content-type", "application/json"), ("cache-control", "no-store"), ("pragma", "no-cache")]), body: Some(Bytes::from(body)) }
}

pub struct SignInPassThrough {
    base: Url,
    send: StartingRetry,
    timeout: Duration,
    places: Arc<dyn SignInPlaces>,
    apps: Option<Arc<ZitadelAppClients>>,
    on_audit: Option<Arc<dyn Fn(AppAudit) + Send + Sync>>,
    chains: Option<Arc<dyn RefreshChains>>,
    on_reuse: Option<Arc<dyn Fn(ReuseLine) + Send + Sync>>,
    mcp: Option<Arc<McpClients>>,
    minute: Mutex<HashMap<String, (i64, u32)>>,
    wrong: Mutex<HashMap<String, (u32, f64)>>,
}

pub fn sign_in_pass_through(options: PassThroughOptions) -> Result<SignInPassThrough, Error> {
    let base = Url::parse(&options.url).map_err(|e| Error::other(format!("Invalid URL: {e}")))?;
    let fetch = options.fetch.unwrap_or_else(|| Arc::new(ReqwestFetch::new()));
    Ok(SignInPassThrough {
        base,
        send: starting_retry(fetch, None, None),
        timeout: Duration::from_millis(options.timeout_ms.unwrap_or(15_000)),
        places: options.places,
        apps: options.apps,
        on_audit: options.on_audit,
        chains: options.chains,
        on_reuse: options.on_reuse,
        mcp: options.mcp,
        minute: Mutex::new(HashMap::new()),
        wrong: Mutex::new(HashMap::new()),
    })
}

fn clock() -> f64 {
    STARTED.elapsed().as_secs_f64() * 1000.0
}

impl SignInPassThrough {
    pub fn matches(&self, pathname: &str) -> bool {
        matches(pathname)
    }

    fn flooded(&self, key: &str, limit: u32) -> bool {
        let window = (clock() / 60_000.0).floor() as i64;
        let mut minute = self.minute.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = match minute.get(key) {
            Some((seen, count)) if *seen == window => count + 1,
            _ => 1,
        };
        minute.insert(key.to_owned(), (window, count));
        if minute.len() > 50_000 {
            minute.clear();
        }
        count > limit
    }

    fn target(&self, path_and_search: &str) -> Result<Url, Error> {
        urls::join(&self.base, path_and_search).map_err(|e| Error::other(format!("Invalid URL: {e}")))
    }

    async fn forward(&self, request: &Request, host: &str, target: Url, body: Option<Bytes>, headers: Option<HeaderMap>) -> Result<Answer, Error> {
        let mut out = match headers {
            Some(headers) => headers,
            None => {
                let mut out = HeaderMap::new();
                let mut names: Vec<&HeaderName> = request.headers.keys().collect();
                names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
                for name in names {
                    if !DROPPED.is_match(name.as_str()) {
                        if let Some(value) = request.header(name.as_str()) {
                            out.insert(name.clone(), latin1_value(&value));
                        }
                    }
                }
                out
            }
        };
        out.insert(INSTANCE_HOST_HEADER, latin1_value(&instance_domain(host)));
        out.insert(PUBLIC_HOST_HEADER, latin1_value(host));
        let mut outgoing = reqwest::Request::new(request.method.clone(), target);
        *outgoing.headers_mut() = out;
        if let Some(body) = body {
            *outgoing.body_mut() = Some(body.into());
        }
        let head = request.method == Method::HEAD;
        let work = async {
            let answer = self.send.fetch(outgoing).await.map_err(Error::from)?;
            let status = answer.status();
            let mut back = HeaderMap::new();
            let upstream = answer.headers().clone();
            for name in upstream.keys() {
                if HOP.is_match(name.as_str()) || name.as_str() == "set-cookie" {
                    continue;
                }
                let joined: Vec<&[u8]> = upstream.get_all(name).iter().map(HeaderValue::as_bytes).collect();
                if let Ok(value) = HeaderValue::from_bytes(&joined.join(&b", "[..])) {
                    back.insert(name.clone(), value);
                }
            }
            for cookie in upstream.get_all("set-cookie") {
                back.append("set-cookie", cookie.clone());
            }
            let body = answer.bytes().await.map_err(|e| Error::other(e.to_string()))?;
            Ok::<_, Error>(Answer { status, headers: back, body: if head { None } else { Some(body) } })
        };
        match tokio::time::timeout(self.timeout, work).await {
            Ok(done) => done,
            Err(_) => Err(Error::other("The operation was aborted due to timeout")),
        }
    }

    fn audit(&self, line: AppAudit) {
        if let Some(on_audit) = &self.on_audit {
            on_audit(line);
        }
    }

    async fn mcp_authorize(&self, request: &Request, host: &str, url: &Url, mcp: &McpClients) -> Result<Option<Answer>, Error> {
        let params = Form::of_url(url);
        let client_id = params.get("client_id").unwrap_or("").to_owned();
        if !mcp.ours(&client_id) {
            return Ok(None);
        }
        if self.flooded(&format!("authorize {host} {client_id}"), PER_MINUTE) {
            return Ok(Some(oauth_error(429, "slow_down", "too many requests for this client; try again in a minute", &[("retry-after", "60")])));
        }
        let documents = format!("documents {host}");
        let client = match mcp.for_sign_in(host, &client_id, || !self.flooded(&documents, REGISTRATIONS_PER_MINUTE)).await? {
            Ok(client) => client,
            Err(refused) => {
                let extra: &[(&str, &str)] = if refused.status == Some(429) { &[("retry-after", "60")] } else { &[] };
                return Ok(Some(oauth_error(refused.status.unwrap_or(400), &refused.error, &refused.description, extra)));
            }
        };
        let redirect_uri = params.get("redirect_uri").unwrap_or("").to_owned();
        if !redirect_matches(&client.redirect_uris, &redirect_uri) {
            return Ok(Some(oauth_error(400, "invalid_request", "the redirect_uri is not one of this client's", &[])));
        }
        if params.get("response_type") != Some("code") || params.get("code_challenge").is_none_or(str::is_empty) || params.get("code_challenge_method") != Some("S256") {
            return Ok(Some(oauth_error(400, "invalid_request", "an assistant signs in with the authorization code flow and a S256 code_challenge", &[])));
        }
        let mut target = self.target("/oauth/v2/authorize")?;
        let mut forwarded = Form::of_url(&target);
        for (key, value) in &params.0 {
            if key != "resource" {
                forwarded.append(key, value);
            }
        }
        let fresh = client.service_client_id.is_none();
        let sign_in = random_b64url(18);
        let service = mcp.service(&client).await?;
        forwarded.set("client_id", &service);
        forwarded.set("redirect_uri", &format!("https://{host}{MCP_CALLBACK_PATH}"));
        let state = params.get("state").map(str::to_owned);
        forwarded.set("state", &mcp.seal(&sign_in, host, &client_id, &redirect_uri, state.as_deref()));
        forwarded.write_to(&mut target);
        let mut attempt = 0;
        loop {
            let answer = self.forward(request, host, target.clone(), None, None).await?;
            if !fresh || attempt >= 10 || answer.status != StatusCode::BAD_REQUEST || !answer.text().contains("App.NotFound") {
                let location = crate::request::header(&answer.headers, "location");
                let auth_request = location.and_then(|l| urls::join(&self.base, &l).ok()).and_then(|u| Form::of_url(&u).get("authRequest").map(str::to_owned));
                let kept_state = state.filter(|s| madops_base_shared::js::len16(s) <= 2000);
                mcp.began(SignInStart {
                    id: &sign_in,
                    host,
                    client_id: &client_id,
                    redirect_uri: &redirect_uri,
                    auth_request: auth_request.as_deref(),
                    state: kept_state.as_deref(),
                })
                .await?;
                return Ok(Some(answer));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            attempt += 1;
        }
    }

    async fn mcp_callback(&self, host: &str, url: &Url, mcp: &McpClients) -> Result<Answer, Error> {
        let params = Form::of_url(url);
        let Some(sealed) = mcp.open(params.get("state").unwrap_or(""), host) else {
            return Ok(plain(
                400,
                Some("This sign-in has ended. Connect the assistant again from where you started."),
                &[("content-type", "text/plain; charset=utf-8"), ("cache-control", "no-store")],
            ));
        };
        if let Some(code) = params.get("code") {
            mcp.landed(&sealed.sign_in, host, code).await?;
        }
        let mut back = Url::parse(&sealed.redirect_uri).map_err(|_| Error::other("Invalid URL"))?;
        let mut query = Form::of_url(&back);
        for key in ["code", "error", "error_description"] {
            if let Some(value) = params.get(key) {
                query.set(key, value);
            }
        }
        if let Some(state) = &sealed.state {
            query.set("state", state);
        }
        query.set("iss", &format!("https://{host}"));
        query.write_to(&mut back);
        Ok(plain(302, None, &[("location", back.as_str()), ("cache-control", "no-store"), ("referrer-policy", "no-referrer")]))
    }

    async fn mcp_token(&self, request: &Request, host: &str, url: &Url, mcp: &McpClients, stored: Option<&Map<String, Value>>) -> Result<Option<Answer>, Error> {
        let mut form = Form::parse(&String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()));
        let presented = credentials_of(request, &form);
        let Some(id) = presented.id else { return Ok(None) };
        if !mcp.ours(&id) {
            return Ok(if mcp.stands_in(&id).await? { Some(oauth_error(401, "invalid_client", "client authentication failed", &[])) } else { None });
        }
        if self.flooded(&format!("token {host} {id}"), PER_MINUTE) {
            return Ok(Some(oauth_error(429, "slow_down", "too many requests for this client; try again later", &[("retry-after", "60")])));
        }
        let client = mcp.kept(host, &id).await?;
        let Some((client, service_client_id)) = client.and_then(|c| c.service_client_id.clone().map(|s| (c, s))) else {
            return Ok(Some(oauth_error(401, "invalid_client", "the client is not known here; sign in again", &[])));
        };
        let grant = form.get("grant_type").unwrap_or("").to_owned();
        let mut approved = None;
        if grant == "authorization_code" {
            if form.get("code_verifier").is_none_or(str::is_empty) {
                return Ok(Some(oauth_error(400, "invalid_grant", "the code_verifier is missing", &[])));
            }
            let redeemed = mcp.redeem(host, &client.client_id, form.get("redirect_uri").unwrap_or(""), form.get("code").unwrap_or("")).await?;
            let Some(redeemed) = redeemed else {
                return Ok(Some(oauth_error(400, "invalid_grant", "the code was not given to this client at this redirect_uri, or is used or old; sign in again", &[])));
            };
            approved = redeemed.grant_id;
            form.set("redirect_uri", &format!("https://{host}{MCP_CALLBACK_PATH}"));
        } else if grant != "refresh_token" {
            return Ok(Some(oauth_error(400, "unsupported_grant_type", "authorization_code or refresh_token", &[])));
        }
        if let Some(stored) = stored {
            return Ok(Some(stored_answer(stored)));
        }
        form.delete("client_secret");
        form.delete("resource");
        form.set("client_id", &service_client_id);
        let headers = headers_of(&[("content-type", "application/x-www-form-urlencoded"), ("accept", "application/json")]);
        let answer = self.forward(request, host, self.target(url.path())?, Some(Bytes::from(form.serialize())), Some(headers)).await?;
        if let Some(grant_id) = approved.filter(|_| answer.ok()) {
            let given = answer.json()?;
            let claims = given.get("access_token").and_then(Value::as_str).and_then(decode_jwt).unwrap_or_default();
            let Some(session) = token_session(&claims) else { return Err(Error::other("the sign-in service's access token names no session, so it cannot be tied to its Grant")) };
            mcp.bind(host, session, &grant_id).await?;
        }
        Ok(Some(answer))
    }

    async fn app_authorize(&self, request: &Request, host: &str, url: &Url, apps: &ZitadelAppClients) -> Result<Option<Answer>, Error> {
        let params = Form::of_url(url);
        let client_id = params.get("client_id").unwrap_or("").to_owned();
        if apps.stands_in(host, &client_id).await? {
            return Ok(Some(oauth_error(400, "invalid_request", "the client is not registered here", &[])));
        }
        let link = if client_id.is_empty() { None } else { apps.link(host, &client_id).await? };
        let Some(link) = link else { return Ok(None) };
        let audit = |outcome: AuditOutcome, reason: Option<&str>| {
            self.audit(AppAudit { step: AuditStep::Authorize, host: host.to_owned(), app_client_id: client_id.clone(), outcome, reason: reason.map(str::to_owned), grant: None, status: None });
        };
        if self.flooded(&format!("authorize {host} {client_id}"), PER_MINUTE) {
            audit(AuditOutcome::Refused, Some("rate"));
            return Ok(Some(oauth_error(429, "slow_down", "too many requests for this client; try again in a minute", &[("retry-after", "60")])));
        }
        if !link.redirect_uris.iter().any(|u| u == params.get("redirect_uri").unwrap_or("")) {
            audit(AuditOutcome::Refused, Some("redirect_uri"));
            return Ok(Some(oauth_error(400, "invalid_request", "the redirect_uri is not registered for this client", &[])));
        }
        if params.get("response_type") != Some("code") || params.get("code_challenge").is_none_or(str::is_empty) || params.get("code_challenge_method") != Some("S256") {
            audit(AuditOutcome::Refused, Some("pkce"));
            return Ok(Some(oauth_error(400, "invalid_request", "an App signs in with the authorization code flow and a S256 code_challenge", &[])));
        }
        let mut target = self.target(&format!("{}{}", url.path(), js_search(url)))?;
        let mut query = Form::of_url(&target);
        query.set("client_id", &link.service_client_id);
        query.write_to(&mut target);
        audit(AuditOutcome::Passed, None);
        Ok(Some(self.forward(request, host, target, None, None).await?))
    }

    async fn app_token(&self, request: &Request, host: &str, url: &Url, apps: &ZitadelAppClients, stored: Option<&Map<String, Value>>) -> Result<Option<Answer>, Error> {
        let mut form = Form::parse(&String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()));
        let presented = credentials_of(request, &form);
        if let Some(id) = &presented.id {
            if apps.stands_in(host, id).await? {
                return Ok(Some(oauth_error(401, "invalid_client", "client authentication failed", &[])));
            }
        }
        let link = match &presented.id {
            None => None,
            Some(id) => apps.link(host, id).await?,
        };
        let Some(link) = link else { return Ok(None) };
        let grant = form.get("grant_type").unwrap_or("").to_owned();
        let audit = |outcome: AuditOutcome, reason: Option<&str>, code: Option<u16>| {
            self.audit(AppAudit {
                step: AuditStep::Token,
                host: host.to_owned(),
                app_client_id: link.app_client_id.clone(),
                outcome,
                reason: reason.map(str::to_owned),
                grant: Some(grant.clone()),
                status: code,
            });
        };
        let key = format!("{host} {}", link.app_client_id);
        let tries = self.wrong.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key).copied();
        if tries.is_some_and(|(_, paused_until)| paused_until > clock()) || self.flooded(&format!("token {key}"), PER_MINUTE) {
            audit(AuditOutcome::Refused, Some("rate"), None);
            return Ok(Some(oauth_error(429, "slow_down", "too many requests for this client; try again later", &[("retry-after", "60")])));
        }
        if presented.secret.as_deref().is_none_or(|secret| !same_hex(&sha256_hex(secret), &link.secret_sha256)) {
            let count = tries.map_or(0, |(count, _)| count) + 1;
            let next = if count >= WRONG_SECRETS { (0, clock() + PAUSE_MS) } else { (count, 0.0) };
            self.wrong.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, next);
            audit(AuditOutcome::Refused, Some("secret"), None);
            let extra: &[(&str, &str)] = if presented.basic { &[("www-authenticate", "Basic realm=\"token\"")] } else { &[] };
            return Ok(Some(oauth_error(401, "invalid_client", "client authentication failed", extra)));
        }
        self.wrong.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&key);
        if grant != "authorization_code" && grant != "refresh_token" {
            audit(AuditOutcome::Refused, Some("grant"), None);
            return Ok(Some(oauth_error(400, "unsupported_grant_type", "authorization_code or refresh_token", &[])));
        }
        if grant == "authorization_code" && form.get("code_verifier").is_none_or(str::is_empty) {
            audit(AuditOutcome::Refused, Some("pkce"), None);
            return Ok(Some(oauth_error(400, "invalid_grant", "the code_verifier is missing", &[])));
        }
        if let Some(stored) = stored {
            audit(AuditOutcome::Passed, None, Some(200));
            return Ok(Some(stored_answer(stored)));
        }
        let Some(secret) = apps.secret_of(&link).await? else {
            audit(AuditOutcome::Refused, Some("service-secret"), None);
            return Ok(Some(oauth_error(500, "server_error", "the client cannot be used here right now", &[])));
        };
        form.delete("client_secret");
        form.set("client_id", &link.service_client_id);
        let mut headers = headers_of(&[("content-type", "application/x-www-form-urlencoded"), ("accept", "application/json")]);
        headers.insert("authorization", latin1_value(&basic_header(&link.service_client_id, &secret)));
        let answer = self.forward(request, host, self.target(url.path())?, Some(Bytes::from(form.serialize())), Some(headers)).await?;
        audit(if answer.ok() { AuditOutcome::Passed } else { AuditOutcome::Refused }, None, Some(answer.status.as_u16()));
        Ok(Some(answer))
    }

    async fn token_step(&self, request: &Request, host: &str, url: &Url, stored: Option<&Map<String, Value>>) -> Result<Answer, Error> {
        if let Some(mcp) = &self.mcp {
            if let Some(handled) = self.mcp_token(request, host, url, mcp, stored).await? {
                return Ok(handled);
            }
        }
        if let Some(apps) = &self.apps {
            if let Some(handled) = self.app_token(request, host, url, apps, stored).await? {
                return Ok(handled);
            }
        }
        if let Some(stored) = stored {
            return Ok(stored_answer(stored));
        }
        let target = self.target(&format!("{}{}", url.path(), js_search(url)))?;
        self.forward(request, host, target, Some(request.body.clone().unwrap_or_default()), None).await
    }

    async fn revoke_at_zitadel(&self, request: &Request, host: &str, given_to: &str, refresh_token: &str) {
        let mut headers = headers_of(&[("content-type", "application/x-www-form-urlencoded")]);
        let mut client_id = given_to.to_owned();
        if let Some(mcp) = self.mcp.as_ref().filter(|m| m.ours(&client_id)) {
            if let Some(service) = mcp.kept(host, &client_id).await.ok().flatten().and_then(|c| c.service_client_id) {
                client_id = service;
            }
        }
        if let Some(apps) = &self.apps {
            if let Some(link) = apps.link(host, given_to).await.ok().flatten() {
                if let Some(secret) = apps.secret_of(&link).await.ok().flatten() {
                    client_id = link.service_client_id.clone();
                    headers.insert("authorization", latin1_value(&basic_header(&link.service_client_id, &secret)));
                }
            }
        }
        let mut form = Form::default();
        form.append("token", refresh_token);
        form.append("token_type_hint", "refresh_token");
        form.append("client_id", &client_id);
        let Ok(target) = self.target("/oauth/v2/revoke") else { return };
        let _ = self.forward(&with_form(request, &form), host, target, Some(Bytes::from(form.serialize())), Some(headers)).await;
    }

    async fn ended(&self, request: &Request, host: &str, chains: &dyn RefreshChains, chain: &RefreshChain, refresh_token: &str) -> Result<(), Error> {
        chains.end(&chain.account_id, &chain.id).await?;
        self.revoke_at_zitadel(request, host, &chain.client_id, refresh_token).await;
        Ok(())
    }

    async fn chained(&self, request: &Request, host: &str, url: &Url, chains: &dyn RefreshChains) -> Result<Answer, Error> {
        if request.method != Method::POST {
            return Ok(plain(405, None, &[("allow", "POST"), ("cache-control", "no-store")]));
        }
        if !js_search(url).is_empty() {
            return Ok(oauth_error(400, "invalid_request", "send the parameters in the body of a POST, not in the address", &[]));
        }
        let mut form = Form::parse(&String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()));
        if url.path() == "/oauth/v2/revoke" {
            let presented = form.get("token").unwrap_or("").to_owned();
            if !presented.starts_with(HANDLE_PREFIX) {
                return self.forward(&with_form(request, &form), host, self.target(url.path())?, Some(Bytes::from(form.serialize())), None).await;
            }
            if let Some(chain) = chains.find(&presented).await?.filter(|c| c.host == host) {
                self.ended(request, host, chains, &chain, &chain.refresh_token).await?;
            }
            return Ok(plain(200, None, &[("cache-control", "no-store")]));
        }
        let grant = form.get("grant_type").unwrap_or("").to_owned();
        if grant == "refresh_token" {
            let Some(chain) = chains.find(form.get("refresh_token").unwrap_or("")).await?.filter(|c| c.host == host) else {
                return Ok(oauth_error(400, "invalid_grant", "the refresh token is not valid here; sign in again", &[]));
            };
            if chain.presented == Presented::Spent {
                chains.end(&chain.account_id, &chain.id).await?;
                if let Some(on_reuse) = &self.on_reuse {
                    let client_kind = chains.client_kind(&chain.account_id, &chain.host, &chain.client_id).await?;
                    on_reuse(ReuseLine { host: host.to_owned(), client_id: chain.client_id.clone(), client_kind });
                }
                self.revoke_at_zitadel(request, host, &chain.client_id, &chain.refresh_token).await;
                return Ok(oauth_error(400, "invalid_grant", "this refresh token was used already; sign in again", &[]));
            }
            if chain.ended {
                self.ended(request, host, chains, &chain, &chain.refresh_token).await?;
                return Ok(oauth_error(400, "invalid_grant", "this session was ended; sign in again", &[]));
            }
            form.set("refresh_token", &chain.refresh_token);
            if form.get("client_id").is_none_or(str::is_empty) && request.header("authorization").is_none_or(|a| a.is_empty()) {
                form.set("client_id", &chain.client_id);
            }
            if chain.presented == Presented::Previous {
                match chains.replay(&chain).await? {
                    Some(Replayed::Ended) => {
                        self.ended(request, host, chains, &chain, &chain.refresh_token).await?;
                        return Ok(oauth_error(400, "invalid_grant", "this session was ended; sign in again", &[]));
                    }
                    Some(Replayed::Moved) => return Ok(oauth_error(400, "invalid_grant", "the refresh token is not valid here; sign in again", &[])),
                    Some(Replayed::Answer(replayed)) => {
                        if credentials_of(request, &form).id.as_deref() != Some(chain.client_id.as_str()) {
                            return Ok(oauth_error(400, "invalid_grant", "the refresh token was not given to this client; sign in again", &[]));
                        }
                        return self.token_step(&with_form(request, &form), host, url, Some(&replayed)).await;
                    }
                    None => {}
                }
            }
            let answer = self.token_step(&with_form(request, &form), host, url, None).await?;
            if !answer.ok() {
                return Ok(answer);
            }
            let Value::Object(body) = answer.json()? else { return Err(Error::other("the sign-in service answered a token request with something other than a JSON object")) };
            let renewed = body.get("refresh_token").and_then(Value::as_str).map_or_else(|| chain.refresh_token.clone(), str::to_owned);
            let mut given = body.clone();
            given.retain(|k, _| k != "refresh_token");
            let kept = chains.renew(&chain, &renewed, &given).await?;
            if kept.ended {
                self.ended(request, host, chains, &chain, &renewed).await?;
                return Ok(oauth_error(400, "invalid_grant", "this session was ended; sign in again", &[]));
            }
            return answer_with(&answer, kept.handle.as_deref());
        }
        let answer = self.token_step(&with_form(request, &form), host, url, None).await?;
        if !answer.ok() {
            return Ok(answer);
        }
        let Value::Object(body) = answer.json()? else { return Ok(answer) };
        let refresh_token = body.get("refresh_token").and_then(Value::as_str);
        let client_id = form.get("client_id").map(str::to_owned).or_else(|| credentials_of(request, &form).id);
        let Some(subject) = subject_of(&body) else { return if refresh_token.is_none() { Ok(answer) } else { answer_with(&answer, None) } };
        let begun = chains.begun(host, &subject, form.get("code").filter(|_| grant == "authorization_code")).await?;
        if begun.ended {
            if let (Some(client_id), Some(refresh_token)) = (&client_id, refresh_token) {
                self.revoke_at_zitadel(request, host, client_id, refresh_token).await;
            }
            return Ok(oauth_error(400, "invalid_grant", "this session was ended; sign in again", &[]));
        }
        let Some(refresh_token) = refresh_token else { return Ok(answer) };
        let handle = match client_id {
            Some(client_id) => chains.start(ChainStart { host, client_id: &client_id, subject: &subject, refresh_token, signed_in_at: &begun.at }).await?,
            None => None,
        };
        answer_with(&answer, handle.as_deref())
    }

    pub async fn fetch(&self, request: &Request, host: &str) -> Result<axum::response::Response, Error> {
        Ok(self.answer(request, host).await?.into_response())
    }

    pub async fn answer(&self, request: &Request, host: &str) -> Result<Answer, Error> {
        let url = request.url.clone();
        let path = url.path().to_owned();
        if let Some(mcp) = self.mcp.as_ref().filter(|_| path == MCP_REGISTER_PATH || path == MCP_CALLBACK_PATH) {
            if !self.places.active_host(host).await? {
                return Ok(not_found());
            }
            if path == MCP_CALLBACK_PATH {
                return if request.method == Method::GET { self.mcp_callback(host, &url, mcp).await } else { Ok(plain(405, None, &[("allow", "GET")])) };
            }
            if request.method != Method::POST {
                return Ok(plain(405, None, &[("allow", "POST")]));
            }
            if self.flooded(&format!("register {host}"), REGISTRATIONS_PER_MINUTE) {
                return Ok(oauth_error(429, "slow_down", "too many registrations here; try again in a minute", &[("retry-after", "60")]));
            }
            let text = String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()).into_owned();
            let metadata = if madops_base_shared::js::len16(&text) <= 20_000 { serde_json::from_str(&text).unwrap_or(Value::Null) } else { Value::Null };
            let made = mcp.register(host, &metadata).await?;
            let body = madops_base_core::json::stringify(&made.body);
            return Ok(Answer { status: status(made.status), headers: headers_of(&[("content-type", "application/json"), ("cache-control", "no-store")]), body: Some(Bytes::from(body)) });
        }
        if !matches(&path) || !self.places.active_host(host).await? {
            return Ok(not_found());
        }
        if let Some(chains) = &self.chains {
            if let Some(chain_path) = chain_path(&path) {
                return if chain_path == path { self.chained(request, host, &url, chains.as_ref()).await } else { Ok(not_found()) };
            }
        }
        let params = Form::of_url(&url);
        let first_party = self.places.checks_first_party();
        if first_party && canonical_path(&path).as_deref() == Some("/oauth/v2/authorize") {
            if path != "/oauth/v2/authorize" {
                return Ok(not_found());
            }
            if request.method != Method::GET {
                return Ok(plain(405, None, &[("allow", "GET"), ("cache-control", "no-store")]));
            }
            if params.get_all("client_id").len() != 1 {
                return Ok(oauth_error(400, "invalid_request", "name one client_id", &[]));
            }
        }
        if let Some(mcp) = &self.mcp {
            if path == "/oauth/v2/authorize" && request.method == Method::GET {
                if let Some(handled) = self.mcp_authorize(request, host, &url, mcp).await? {
                    return Ok(handled);
                }
            }
            if path == "/oauth/v2/token" && request.method == Method::POST {
                if let Some(handled) = self.mcp_token(request, host, &url, mcp, None).await? {
                    return Ok(handled);
                }
            }
        }
        if let Some(apps) = &self.apps {
            if path == "/oauth/v2/authorize" && request.method == Method::GET {
                if let Some(handled) = self.app_authorize(request, host, &url, apps).await? {
                    return Ok(handled);
                }
            }
            if path == "/oauth/v2/token" && request.method == Method::POST {
                if let Some(handled) = self.app_token(request, host, &url, apps, None).await? {
                    return Ok(handled);
                }
            }
        }
        if first_party && path == "/oauth/v2/authorize" {
            if let Some(known) = self.places.first_party(host, params.get("client_id").unwrap_or("")).await {
                if !known? {
                    return Ok(oauth_error(400, "invalid_request", "the client is not registered here", &[]));
                }
            }
        }
        let target = self.target(&format!("{path}{}", js_search(&url)))?;
        let body = if request.method == Method::GET || request.method == Method::HEAD { None } else { Some(request.body.clone().unwrap_or_default()) };
        self.forward(request, host, target, body, None).await
    }
}
