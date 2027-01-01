// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

#[cfg(feature = "harness")]
pub mod bridge;
pub mod chatgpt;
pub mod compose;
pub mod compression;
pub mod config;
pub mod crashes;
pub mod first_operator;
pub mod first_run;
pub mod erasing;
#[cfg(feature = "harness")]
pub mod harness;
pub mod hosts;
pub mod http_client;
pub mod imap;
pub mod inbound;
pub mod install;
pub mod migrate;
pub mod mime;
pub mod sign_in;
pub mod mcp;
pub mod mcp_page;
pub mod mcp_shape;
pub mod code_mode;
pub mod outside;
pub mod paths;
pub mod pdf;
pub mod raw_inbound;
pub mod reply;
pub mod rest;
pub mod routes;
pub mod shared_address;
pub mod signals;
pub mod signing;
pub mod smtp;
pub mod sns;
pub mod start;
pub mod web;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};

use axum::body::Body;
use axum::extract::{ConnectInfo, FromRequestParts, ws::WebSocketUpgrade};
use axum::http::{HeaderMap, Method, Request as HttpRequest};
use madops_base_core::clock::SharedClock;
use madops_base_core::db::{Database, REQUEST_HOST};
use madops_base_core::error::Error;
use futures::future::BoxFuture;
use madops_base_identity::{Authenticate, ProxyTrust, TrustedProxies, normalize_host, request_origin, trusted_peer};
use madops_base_kit::RecipientLinks;
use madops_base_runtime::Runtime;
use reqwest::Url;
use serde_json::{Value, json};
use tower::ServiceExt;

pub use madops_base_core::log::{self, blocking};
pub use madops_base_identity::Request as Incoming;
pub use reply::{Answer, Reply};
pub use rest::{APPROVAL_ID_HEADER, OPERATION_ID_HEADER, RestRoute, SUB_ACCOUNT_HEADER, rest_route};

pub const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
pub const MCP_PATH: &str = "/mcp";
pub const TLS_ASKS_PER_SECOND: u32 = 20;
const NOT_FOUND_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><title>Not found</title></head><body style=\"font:16px system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem\"><h1 style=\"font-size:1.25rem\">Not found</h1></body></html>";

pub const SIGN_IN_PATHS: [&str; 4] = ["/.well-known/openid-configuration", "/oauth/v2/*", "/oidc/v1/*", "/idps/callback"];
pub const MCP_PATHS: [&str; 2] = ["/oauth/mcp/register", "/oauth/mcp/callback"];

pub fn sign_in_path(pathname: &str) -> bool {
    SIGN_IN_PATHS.iter().chain(MCP_PATHS.iter()).any(|path| match path.strip_suffix('*') {
        Some(prefix) => pathname.starts_with(prefix),
        None => pathname == *path,
    })
}

pub fn answers_on_moved_app_host(pathname: &str) -> bool {
    sign_in_path(pathname)
        || pathname == MCP_PATH
        || pathname == "/api"
        || pathname.starts_with("/api/")
        || pathname == sign_in::AUTHORIZATION_SERVER_PATH
        || madops_base_identity::PROTECTED_RESOURCE_PATHS.contains(&pathname)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppMove {
    pub to: String,
    pub from: Vec<String>,
}

impl AppMove {
    pub fn new(app_hosts: &[String], moved_from: &[String]) -> Option<Self> {
        let to = app_hosts.first().map(|h| log::js_trim(h).to_lowercase()).filter(|h| !h.is_empty())?;
        let from: Vec<String> = moved_from.iter().map(|h| log::js_trim(h).to_lowercase()).filter(|h| !h.is_empty() && *h != to).collect();
        (!from.is_empty()).then_some(Self { to, from })
    }

    pub fn location(&self, url: &Url) -> Option<String> {
        let host = url.host_str()?.to_lowercase();
        if !self.from.contains(&host) || answers_on_moved_app_host(url.path()) {
            return None;
        }
        Some(format!("https://{}{}{}", self.to, url.path(), url.query().map(|q| format!("?{q}")).unwrap_or_default()))
    }
}

fn app_moved(location: &str) -> Answer {
    let mut reply = Reply::default();
    reply.header("location", location);
    reply.header("cache-control", "no-store");
    reply.header("content-length", "0");
    reply.empty(308)
}

pub fn origin_host(origin: &str) -> Option<String> {
    let url = Url::parse(origin).ok()?;
    if url.scheme() != "https" && url.scheme() != "http" {
        return None;
    }
    Some(madops_base_identity::request::js_host(&url).to_lowercase())
}

pub(crate) fn handler_failed(error: &Error) -> Answer {
    blocking(|| eprintln!("{error}"));
    if let Some(again) = error.may_go_again() {
        return Reply::default().error(&again);
    }
    Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec())
}

#[derive(Clone, Copy)]
pub(crate) struct Unrouted;

pub type TlsLive = Arc<dyn Fn(String) -> BoxFuture<'static, Result<bool, Error>> + Send + Sync>;

pub struct TlsAsk {
    pub trusted: TrustedProxies,
    pub live: TlsLive,
    second: AtomicI64,
    asked: AtomicU32,
}

impl TlsAsk {
    pub fn new(trusted: TrustedProxies, live: TlsLive) -> Self {
        Self { trusted, live, second: AtomicI64::new(0), asked: AtomicU32::new(0) }
    }

    async fn answer(&self, method: &Method, headers: &HeaderMap, peer: Option<&str>, domain: Option<String>) -> bool {
        if method != Method::GET || headers.contains_key("x-forwarded-for") || !trusted_peer(peer, &self.trusted) {
            return false;
        }
        let second = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        if self.second.swap(second, Ordering::SeqCst) != second {
            self.asked.store(0, Ordering::SeqCst);
        }
        if self.asked.fetch_add(1, Ordering::SeqCst) + 1 > TLS_ASKS_PER_SECOND {
            return false;
        }
        let Some(name) = domain.and_then(|d| normalize_host(&d)) else { return false };
        let name = match name.rfind(':') {
            Some(at) if at + 1 < name.len() && name[at + 1..].bytes().all(|b| b.is_ascii_digit()) => name[..at].to_owned(),
            _ => name,
        };
        if name.is_empty() {
            return false;
        }
        (self.live)(name).await.unwrap_or(false)
    }
}

pub struct FrontParts {
    pub serves: bool,
    pub web: web::Web,
    pub tls_ask: Option<TlsAsk>,
    pub hosts: Option<Arc<hosts::Hosts>>,
    pub raw: Option<raw_inbound::RawInbound>,
    pub table: Arc<routes::RouteTable>,
    pub recipient: Option<RecipientLinks>,
    pub first: Vec<Arc<dyn hosts::FrontFirst>>,
    pub shared_address: Option<shared_address::SharedAddress>,
    pub link_key: Option<Vec<u8>>,
    pub sign_in: sign_in::SignIn,
}

impl Default for FrontParts {
    fn default() -> Self {
        Self {
            serves: true,
            web: web::Web::none(),
            tls_ask: None,
            hosts: None,
            raw: None,
            table: Arc::new(routes::RouteTable::default()),
            recipient: None,
            first: Vec::new(),
            shared_address: None,
            link_key: None,
            sign_in: sign_in::SignIn::default(),
        }
    }
}

pub struct FrontOptions {
    pub runtime: Runtime,
    pub authenticate: Arc<Authenticate>,
    pub trust: ProxyTrust,
    pub database: Database,
    pub clock: SharedClock,
    pub role: String,
    pub version: String,
    pub source: Option<String>,
    pub code_mode: bool,
    pub mcp_host: Option<String>,
    pub mcp_moved_from: Vec<String>,
    pub app_move: Option<AppMove>,
    pub routes: axum::Router,
    pub parts: FrontParts,
}

pub struct Front {
    rest: rest::Rest,
    mcp: mcp::Mcp,
    routes: axum::Router,
    trust: ProxyTrust,
    database: Database,
    clock: SharedClock,
    role: String,
    version: String,
    source: Option<String>,
    mcp_host: Option<String>,
    mcp_moved_from: Vec<String>,
    app_move: Option<AppMove>,
    parts: FrontParts,
    crashes: crashes::Crashes,
    #[cfg(feature = "harness")]
    pub harness: harness::HarnessState,
}

fn come_back(page: &str) -> Answer {
    let mut reply = Reply::default();
    reply.header("content-type", "text/html; charset=utf-8");
    reply.header("cache-control", "no-store");
    reply.header("retry-after", "2");
    reply.body(503, None, page.as_bytes().to_vec())
}

fn host_unread(error: &Error) -> Answer {
    log::report_error("front.hosts", &error.to_string());
    come_back(web::AWAY_PAGE)
}

fn host_of(trust: &ProxyTrust, request: &Incoming) -> String {
    request_origin(request, trust).map(|o| o.host).unwrap_or_else(|| madops_base_identity::request::js_host(&request.url))
}

async fn mcp_moved(method: &Method, headers: &HeaderMap, body: Body, to: &str) -> Answer {
    let text = format!("This MCP address has moved to https://{to}. Remove this connector and add one with the new address.");
    let mut reply = Reply::default();
    reply.header("cache-control", "no-store");
    let length = madops_base_identity::request::header(headers, "content-length").as_deref().map(madops_base_shared::js::number);
    if method == Method::POST && length.is_some_and(|n| n > 0.0 && n <= 65536.0)
        && let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY_BYTES).await
        && let Ok(message) = serde_json::from_str::<Value>(&String::from_utf8_lossy(&bytes))
        && let Some(id) = message.get("id").filter(|id| id.is_string() || id.is_number())
    {
        let answer = madops_base_core::json::stringify(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32001, "message": text } }));
        reply.header("content-length", answer.len().to_string());
        return reply.body(200, Some("application/json"), answer.into_bytes());
    }
    reply.header("connection", "close");
    reply.body(410, Some("text/plain; charset=utf-8"), format!("{text}\n").into_bytes())
}

impl Front {
    pub fn new(options: FrontOptions) -> Arc<Self> {
        let trust = options.trust.clone();
        let rest_trust = trust.clone();
        let rest = rest::Rest::new(options.runtime.clone(), options.authenticate.clone(), Arc::new(move |request: &Incoming| host_of(&rest_trust, request))).with_link_key(options.parts.link_key.clone());
        let mcp = mcp::Mcp::new(options.runtime.clone(), options.authenticate.clone(), options.code_mode);
        let routes = options.routes.fallback(|| async {
            let mut response = Reply::default().empty(404);
            response.extensions_mut().insert(Unrouted);
            response
        });
        Arc::new(Self {
            rest,
            mcp,
            routes,
            trust,
            database: options.database,
            clock: options.clock,
            role: options.role,
            version: options.version,
            source: options.source,
            mcp_host: options.mcp_host.map(|h| h.to_lowercase()),
            mcp_moved_from: options.mcp_moved_from,
            app_move: options.app_move,
            parts: options.parts,
            crashes: crashes::Crashes::default(),
            #[cfg(feature = "harness")]
            harness: harness::HarnessState::default(),
        })
    }

    pub fn host_of(&self, request: &Incoming) -> String {
        host_of(&self.trust, request)
    }

    pub async fn api(&self, request: Incoming) -> Answer {
        let host = self.host_of(&request);
        REQUEST_HOST.scope(Some(host), self.api_here(request)).await
    }

    pub(crate) async fn api_at(&self, host: String, request: Incoming) -> Answer {
        REQUEST_HOST.scope(Some(host), self.api_here(request)).await
    }

    async fn api_here(&self, request: Incoming) -> Answer {
        if request.method == Method::POST && request.url.path() == crashes::PATH {
            let address = request_origin(&request, &self.trust).and_then(|o| o.client_address).unwrap_or_default();
            return self.crashes.answer(&request, self.clock.now(), &address);
        }
        if let Some(answer) = self.rest.answer(&request).await {
            return answer;
        }
        let path = paths::route_path(request.url.path());
        if path == MCP_PATH {
            return self.mcp.answer(&request).await;
        }
        if self.parts.sign_in.service.is_some() {
            if let Some(answer) = sign_in::answer_sign_in(&self.parts.sign_in, &request, &self.host_of(&request)).await {
                return answer;
            }
        }
        if (request.method == Method::GET || request.method == Method::HEAD) && self.protected_resource_path(&path) {
            return self.protected_resource(&request).await;
        }
        if let Some(answer) = self.parts.table.answer(&request, &|| self.host_of(&request)).await {
            return answer;
        }
        let mut forwarded = HttpRequest::builder().method(request.method.clone()).uri(request.url.as_str());
        for (name, value) in &request.headers {
            forwarded = forwarded.header(name, value);
        }
        let Ok(mut forwarded) = forwarded.body(request.body.clone().map_or_else(Body::empty, Body::from)) else { return reply::text(400, "bad request target") };
        forwarded.extensions_mut().insert(request.clone());
        let answered = match self.routes.clone().oneshot(forwarded).await {
            Ok(answered) => answered,
            Err(never) => match never {},
        };
        if answered.extensions().get::<Unrouted>().is_some() {
            return self.rest.no_route(Reply::default(), &request, None);
        }
        answered
    }

    pub async fn answer(&self, mut request: Incoming) -> Answer {
        let mut host = self.host_of(&request);
        if let Some(shared) = self.parts.shared_address.as_ref().filter(|shared| shared.host == host) {
            match shared.home(&request).await {
                Ok(Some(shared_address::Home::Host(home))) => {
                    if request.url.set_host(Some(&home)).is_err() {
                        return handler_failed(&Error::other("an app host is no host name"));
                    }
                    request.headers.remove("x-forwarded-host");
                    host = home;
                }
                Ok(Some(shared_address::Home::Page(location))) => {
                    let mut reply = Reply::default();
                    reply.header("location", location);
                    reply.header("cache-control", "no-store");
                    reply.header("referrer-policy", "no-referrer");
                    return reply.empty(302);
                }
                Ok(None) => {}
                Err(error) => return handler_failed(&error),
            }
        }
        for first in &self.parts.first {
            if let Some(answer) = first.answer(&request, &host).await {
                return answer;
            }
        }
        if let Some(recipient) = &self.parts.recipient {
            let asked = http_request_of(&request, true);
            if recipient.matches(&asked) {
                return REQUEST_HOST.scope(Some(host), recipient.fetch(asked)).await;
            }
        }
        REQUEST_HOST.scope(Some(host), self.api_here(request)).await
    }

    fn protected_resource_path(&self, path: &str) -> bool {
        #[cfg(feature = "harness")]
        if self.harness.active() {
            return false;
        }
        madops_base_identity::PROTECTED_RESOURCE_PATHS.contains(&path)
    }

    async fn protected_resource(&self, request: &Incoming) -> Answer {
        let host = self.host_of(request);
        let app = async {
            let db = madops_base_core::db::Database::borrow(&self.database.app).await?;
            Ok::<bool, Error>(!db.query("SELECT 1 FROM identity.host_brand($1) h WHERE h.kind = 'app'", &[madops_base_core::db::Param::Text(host.clone())]).await?.is_empty())
        };
        if !app.await.unwrap_or(false) {
            return Reply::default().json(404, &json!({ "error": "not_found" }));
        }
        let tools = request.url.query_pairs().find(|(k, _)| k == "tools").map(|(_, v)| v.into_owned());
        let mut reply = Reply::default();
        reply.header("cache-control", "public, max-age=300");
        reply.json(200, &madops_base_identity::provider::protected_resource_metadata(&host, None, tools.as_deref()))
    }

    async fn routed(&self, request: &Incoming) -> bool {
        if self.parts.recipient.as_ref().is_some_and(|recipient| recipient.matches(&http_request_of(request, false))) {
            return true;
        }
        self.parts.table.probe(&request.method, request.url.path(), &|| self.host_of(request)).await
    }

    async fn web_here(&self, host: &str) -> Result<bool, Error> {
        match &self.parts.hosts {
            None => Ok(true),
            Some(hosts) => hosts.web_host(host).await,
        }
    }

    async fn web_header_here(&self, host: &str) -> bool {
        self.web_here(host).await.unwrap_or_else(|error| {
            log::report_error("front.hosts", &error.to_string());
            false
        })
    }

    async fn product(&self, host: &str) -> String {
        let named = match &self.parts.hosts {
            Some(hosts) => hosts.product(host).await.unwrap_or_else(|error| {
                log::report_error("front.product", &error.to_string());
                None
            }),
            None => None,
        };
        madops_base_shared::product_name(named.as_deref())
    }

    async fn health(&self) -> Answer {
        let reached = self.database.reachable().await;
        let database = if reached { "ok" } else { "unreachable" };
        let migrated = if reached { self.database.migrated().await } else { None };
        let body = json!({ "ok": reached, "service": self.role, "server": "rust", "version": self.version, "source": self.source, "database": database, "migrated": migrated, "time": madops_base_core::json::iso_ms(self.clock.now()) });
        let mut reply = Reply::default();
        reply.header("content-type", "application/json");
        reply.header("cache-control", "no-store");
        reply.json(if reached { 200 } else { 503 }, &body)
    }

    pub async fn dispatch(&self, method: Method, target: &str, headers: HeaderMap, peer: Option<String>, body: Body) -> Answer {
        let host = madops_base_identity::request::header(&headers, "host");
        if !target.starts_with('/') {
            return reply::text(400, "bad request target");
        }
        let Ok(base) = Url::parse(&format!("http://{}", host.as_deref().unwrap_or("localhost"))) else { return reply::text(400, "bad Host header") };
        if base.path() != "/" || base.query().is_some() || base.fragment().is_some() || !base.username().is_empty() || base.password().is_some() {
            return reply::text(400, "bad Host header");
        }
        let Ok(mut url) = Url::parse(&format!("{}{target}", base.origin().ascii_serialization())) else { return reply::text(400, "bad request target") };
        let head = method == Method::HEAD;
        let strip = |answer: Answer| if head { answer.map(|_| Body::empty()) } else { answer };
        if url.path() == "/_tls/ask" {
            if let Some(ask) = &self.parts.tls_ask {
                let domain = url.query_pairs().find(|(k, _)| k == "domain").map(|(_, v)| v.into_owned());
                let yes = ask.answer(&method, &headers, peer.as_deref(), domain).await;
                let mut reply = Reply::default();
                reply.header("cache-control", "no-store");
                reply.header("content-length", "0");
                return reply.empty(if yes { 200 } else { 404 });
            }
        }
        let health = matches!(url.path(), "/health" | "/api/health" | "/healthz");
        let api = url.path() == "/api" || url.path().starts_with("/api/");
        let routed = (health || api) && self.parts.table.probe(&method, url.path(), &|| {
            self.host_of(&Incoming { method: method.clone(), url: url.clone(), headers: headers.clone(), peer: peer.clone(), body: None })
        }).await;
        if health && !routed {
            return strip(self.health().await);
        }
        if let Some(to) = &self.mcp_host && url.host_str().is_some_and(|host| self.mcp_moved_from.iter().any(|from| from == host)) {
            return strip(mcp_moved(&method, &headers, body, to).await);
        }
        if let Some(location) = self.app_move.as_ref().and_then(|moved| moved.location(&url)) {
            return strip(app_moved(&location));
        }
        #[cfg(feature = "harness")]
        if let Some(route) = url.path().strip_prefix(harness::HARNESS_PREFIX) {
            let mut headers = headers;
            if let Some(observe) = headers.remove("x-harness-sql") {
                madops_base_core::harness::observe_sql(observe == "1");
            }
            let _advance = if route == "each/advance" { self.harness.begin_advance().await } else { None };
            self.harness.follow_clock(&headers);
            const HARNESS_BODY_BYTES: usize = 144 * 1024 * 1024;
            let Ok(bytes) = axum::body::to_bytes(body, HARNESS_BODY_BYTES).await else {
                return reply::text(413, "request body too large");
            };
            if let Some(rest) = url.path().strip_prefix(harness::API_PREFIX).map(|rest| format!("/{rest}")) {
                url.set_path(&rest);
                headers.remove(harness::NOW_HEADER);
                headers.remove(harness::FROZEN_HEADER);
                let peer = headers.remove("x-harness-peer").and_then(|v| v.to_str().ok().map(str::to_owned));
                if let Some(scheme) = headers.remove(harness::SCHEME_HEADER).and_then(|v| v.to_str().ok().map(str::to_owned)) {
                    let _ = url.set_scheme(&scheme);
                }
                let body = if method == Method::GET || head { None } else { Some(bytes) };
                return self.answer(Incoming { method, url, headers, peer, body }).await;
            }
            return self.harness_answer(url.path(), bytes).await;
        }
        if !self.parts.serves {
            return Reply::default().empty(404);
        }
        let on_mcp_host = self.mcp_host.as_deref().is_some_and(|mcp| url.host_str().is_some_and(|h| h.to_lowercase() == mcp) && url.port().is_none_or(|p| p == 443));
        let browsing = !on_mcp_host && (method == Method::GET || head) && !url.path().starts_with("/api/") && !sign_in_path(url.path());
        let accept = madops_base_identity::request::header(&headers, "accept").map(|a| log::js_trim(&a).to_owned()).unwrap_or_default();
        let linked_document = web::linked_document(url.path());
        let html = accept.contains("text/html") || (linked_document && (accept.is_empty() || accept == "*/*"));
        let vary = browsing && linked_document;
        let finish = |answer: Answer| {
            let mut answer = if head { answer.map(|_| Body::empty()) } else { answer };
            if vary && !answer.headers().contains_key("vary") {
                answer.headers_mut().insert("vary", axum::http::HeaderValue::from_static("Accept"));
            }
            answer
        };
        let host = madops_base_identity::request::js_host(&url);
        if browsing && (self.parts.web.root.is_some() || html) && !self.routed(&Incoming { method: method.clone(), url: url.clone(), headers: headers.clone(), peer: None, body: None }).await {
            let ours = match self.web_here(&host).await {
                Ok(ours) => ours,
                Err(error) => return finish(host_unread(&error)),
            };
            if ours {
                let accept_encoding = madops_base_identity::request::header(&headers, "accept-encoding").unwrap_or_default();
                let product = if html && self.parts.web.signup_page(&url) { Some(self.product(&host).await) } else { None };
                if let Some(answer) = self.parts.web.serve(&url, &accept_encoding, html, product.as_deref()).await {
                    return finish(answer);
                }
            } else if html {
                let pending = if self.parts.web.root.is_some() { self.pending_host(&host).await } else { Ok(false) };
                match pending {
                    Ok(true) => return finish(come_back(web::WAITING_PAGE)),
                    Ok(false) => {}
                    Err(error) => return finish(host_unread(&error)),
                }
                let to = match self.page_host(url.host_str().unwrap_or_default()).await {
                    Ok(to) => to,
                    Err(error) => return finish(host_unread(&error)),
                };
                if let Some(to) = to {
                    let mut reply = Reply::default();
                    reply.header("location", format!("https://{to}{}{}", url.path(), url.query().map(|q| format!("?{q}")).unwrap_or_default()));
                    reply.header("cache-control", "no-store");
                    reply.header("referrer-policy", "no-referrer");
                    return finish(reply.empty(302));
                }
            }
        }
        if on_mcp_host {
            let _ = url.set_port(None);
        } else if api && !routed {
            let rest = url.path()[4..].to_owned();
            url.set_path(if rest.is_empty() { "/" } else { &rest });
        }
        let body = if method == Method::GET || head {
            None
        } else {
            let most = if url.path() == crashes::PATH { crashes::MAX_BYTES } else { MAX_BODY_BYTES };
            match axum::body::to_bytes(body, most).await {
                Ok(bytes) => Some(bytes),
                Err(_) => return finish(reply::text(413, "request body too large")),
            }
        };
        let kept = match (&self.parts.raw, &body) {
            (Some(raw), Some(bytes)) => raw.keep(&method, &url, &headers, bytes).await,
            _ => None,
        };
        let request = Incoming { method, url, headers, peer, body };
        let web_host = request.url.clone();
        let mut answered = self.answer(request).await;
        if let Some(kept) = kept {
            let status = answered.status().as_u16();
            let (parts, body) = answered.into_parts();
            let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap_or_default();
            kept.answered(status, &bytes);
            answered = axum::http::Response::from_parts(parts, Body::from(bytes));
        }
        let here = madops_base_identity::request::js_host(&web_host);
        if browsing && html && answered.status() == 404 {
            let json = answered.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("application/json"));
            if json {
                let mut reply = Reply::default();
                for (name, value) in [
                    ("content-type", "text/html; charset=utf-8"),
                    ("cache-control", "no-store"),
                    ("x-content-type-options", "nosniff"),
                    ("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"),
                    ("referrer-policy", "no-referrer"),
                ] {
                    reply.header(name, value);
                }
                if self.web_header_here(&here).await {
                    reply.header("strict-transport-security", web::HSTS);
                }
                reply.header("content-length", NOT_FOUND_PAGE.len().to_string());
                return finish(reply.body(404, None, NOT_FOUND_PAGE.as_bytes().to_vec()));
            }
        }
        if !answered.headers().contains_key("strict-transport-security") && self.web_header_here(&here).await {
            answered.headers_mut().insert("strict-transport-security", axum::http::HeaderValue::from_static(web::HSTS));
        }
        finish(answered)
    }

    async fn pending_host(&self, host: &str) -> Result<bool, Error> {
        match &self.parts.hosts {
            None => Ok(false),
            Some(hosts) => hosts.pending_host(host).await,
        }
    }

    async fn page_host(&self, hostname: &str) -> Result<Option<String>, Error> {
        match &self.parts.hosts {
            None => Ok(None),
            Some(hosts) => hosts.page_host(hostname).await,
        }
    }

    pub fn router(self: Arc<Self>) -> axum::Router {
        axum::Router::new().fallback(move |ConnectInfo(peer): ConnectInfo<SocketAddr>, request: HttpRequest<Body>| {
            let front = self.clone();
            async move {
                let (mut parts, body) = request.into_parts();
                let upgrade = if parts.headers.contains_key("upgrade") {
                    WebSocketUpgrade::from_request_parts(&mut parts, &()).await.ok()
                } else {
                    None
                };
                let target = parts.uri.path_and_query().map_or_else(|| parts.uri.to_string(), |p| p.as_str().to_owned());
                let answer = front.dispatch(parts.method, &target, parts.headers, Some(peer.ip().to_string()), body);
                routes::UPGRADE.scope(std::cell::Cell::new(upgrade), answer).await
            }
        })
    }
}

fn http_request_of(request: &Incoming, with_body: bool) -> HttpRequest<Body> {
    let mut built = HttpRequest::builder().method(request.method.clone()).uri(request.url.as_str());
    for (name, value) in &request.headers {
        built = built.header(name, value);
    }
    let body = if with_body { request.body.clone().map_or_else(Body::empty, Body::from) } else { Body::empty() };
    let mut built = built.body(body).unwrap_or_default();
    built.extensions_mut().insert(request.clone());
    built
}
