// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use axum::http::Method;
use madops_base_core::clock::SharedClock;
use madops_base_core::db::{Database, TxOptions};
use madops_base_core::error::Error;
use madops_base_core::secrets::{PutSecret, secrets};
use madops_base_core::tenant::TenantContext;
use madops_base_identity::authenticate::{FrontToken, FrontTokens, SessionsFrom};
use madops_base_identity::outside::InternetRead;
use madops_base_identity::provider::PasswordService;
use madops_base_identity::zitadel::apps::HostPlace;
use madops_base_identity::zitadel::passthrough::{AppAudit, AuditOutcome, AuditStep, ReuseLine};
use madops_base_identity::zitadel::{
    AppClientSecrets, McpFrontDoor, McpFrontDoorOptions, OutsideRead, SocialClient, SocialClients, SocialSetup, ZitadelOptions, ZitadelSignInOptions, ZitadelSignInService, mcp_front_door,
    mcp_server_metadata, zitadel_sign_in,
};
use madops_base_identity::{ProxyTrust, request_origin};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::config::Config;
use crate::hosts::FrontFirst;
use crate::log::{Severity, log};
use crate::outside::{Outside, gated_address};
use crate::paths::PathPattern;
use crate::reply::{Answer, Reply};
use crate::routes::FrontHandle;
use crate::{Incoming, MCP_PATHS, SIGN_IN_PATHS};

const EDGE_SIGN_IN_PATHS: [&str; 3] = ["/oauth/v2/authorize", "/oauth/v2/token", "/oauth/v2/revoke"];
pub const AUTHORIZATION_SERVER_PATH: &str = "/.well-known/oauth-authorization-server";
const VIA_HEADER: &str = "x-mados-front-door";

#[derive(Clone, Default)]
pub struct SignIn {
    pub service: Option<Arc<ZitadelSignInService>>,
    pub door: Option<Arc<McpFrontDoor>>,
    pub edge: bool,
}

fn trimmed(value: Option<&str>) -> String {
    crate::log::js_trim(value.unwrap_or("")).to_owned()
}

fn social_client(id: Option<&str>, secret: Option<&str>) -> Option<Option<SocialClient>> {
    let client_id = trimmed(id);
    let client_secret = trimmed(secret);
    if client_id.is_empty() {
        return Some(None);
    }
    if client_secret.is_empty() { None } else { Some(Some(SocialClient { client_id, client_secret })) }
}

fn host_tenant(place: &HostPlace) -> Result<TenantContext, Error> {
    serde_json::from_value(json!({
        "accountId": place.account_id,
        "subAccountId": null,
        "principal": { "kind": "visitor", "id": format!("host:{}:sign-in-service", place.host) },
        "permissionVersion": 1,
    }))
    .map_err(|e| Error::other(e.to_string()))
}

struct HostSecrets {
    database: Database,
}

#[async_trait]
impl AppClientSecrets for HostSecrets {
    async fn keep(&self, place: &HostPlace, secret: &str) -> Result<String, Error> {
        let value = secret.to_owned();
        self.database
            .with_tenant(&host_tenant(place)?, &TxOptions::default(), |db| async move {
                secrets::put(&db, PutSecret { purpose: "identity.app-client".into(), value, sub_account_id: None }).await
            })
            .await
    }

    async fn read(&self, place: &HostPlace, secret_id: &str) -> Result<Option<String>, Error> {
        let id = secret_id.to_owned();
        self.database.with_tenant(&host_tenant(place)?, &TxOptions::default(), |db| async move { secrets::get(&db, &id, "identity.app-client").await }).await
    }
}

fn audit_line(line: &AppAudit) -> Value {
    let mut out = Map::new();
    out.insert("step".into(), json!(if line.step == AuditStep::Authorize { "authorize" } else { "token" }));
    out.insert("host".into(), json!(line.host));
    out.insert("appClientId".into(), json!(line.app_client_id));
    out.insert("outcome".into(), json!(if line.outcome == AuditOutcome::Passed { "passed" } else { "refused" }));
    if let Some(grant) = &line.grant {
        out.insert("grant".into(), json!(grant));
    }
    if let Some(reason) = &line.reason {
        out.insert("reason".into(), json!(reason));
    }
    if let Some(status) = line.status {
        out.insert("status".into(), json!(status));
    }
    Value::Object(out)
}

pub fn sign_in_service(config: &Config, database: &Database, clock: SharedClock, outside: Option<Arc<Outside>>) -> Result<Option<Arc<ZitadelSignInService>>, Error> {
    let Some(zitadel) = &config.zitadel else { return Ok(None) };
    let Some(system_key) = zitadel.system_key.clone().filter(|k| !k.is_empty()) else { return Ok(None) };
    let read: Arc<dyn OutsideRead> = Arc::new(InternetRead::new(gated_address(outside)));
    let service = zitadel_sign_in(ZitadelSignInOptions {
        zitadel: ZitadelOptions {
            url: zitadel.url.clone(),
            audience: zitadel.audience.clone().filter(|a| !a.is_empty()),
            system_user: None,
            system_key,
            fetch: None,
            timeout_ms: None,
            starting_wait_ms: None,
        },
        database: database.clone(),
        outside: Some(read),
        floor_ms: None,
        seal_key: Some(config.key("passkey-sessions").to_vec()),
        app_secrets: Some(Arc::new(HostSecrets { database: database.clone() })),
        social: Some(SocialSetup {
            hosts: config.app_hosts.iter().chain(config.signup_hosts.iter()).cloned().collect(),
            clients: SocialClients {
                google: social_client(config.env("MADOS_SIGNIN_GOOGLE_CLIENT_ID"), config.env("MADOS_SIGNIN_GOOGLE_CLIENT_SECRET")),
                microsoft: social_client(config.env("MADOS_SIGNIN_MICROSOFT_CLIENT_ID"), config.env("MADOS_SIGNIN_MICROSOFT_CLIENT_SECRET")),
            },
            failed: Some(Arc::new(|error| log(Severity::Warning, "Social sign-in clients could not be kept in the sign-in service", json!({ "error": error.to_string() })))),
        }),
        on_audit: Some(Arc::new(|line: AppAudit| log(Severity::Info, "App authorisation", audit_line(&line)))),
        on_reuse: Some(Arc::new(|line: ReuseLine| {
            log(Severity::Warning, "Refresh handle reused: chain ended", json!({ "host": line.host, "clientId": line.client_id, "clientKind": line.client_kind }))
        })),
        clock,
    })?;
    Ok(Some(Arc::new(service)))
}

pub fn log_social_providers(service: &Arc<ZitadelSignInService>, config: &Config) {
    let Some(install_host) = config.app_hosts.first().map(|h| crate::log::js_trim(h).to_lowercase()).filter(|h| !h.is_empty()) else { return };
    let passwords = service.passwords.clone();
    tokio::spawn(async move {
        match passwords.social_providers(&install_host).await {
            None => {}
            Some(Ok(providers)) => {
                let names: Vec<&str> = providers.iter().map(|p| p.as_str()).collect();
                log(Severity::Info, "Social sign-in offered on the install host", json!({ "host": install_host, "providers": names }));
            }
            Some(Err(error)) => log(Severity::Warning, "Social sign-in could not be read on the install host", json!({ "host": install_host, "error": error.to_string() })),
        }
    });
}

pub fn front_door(config: &Config, database: &Database, clock: SharedClock, service: &ZitadelSignInService) -> Option<Arc<McpFrontDoor>> {
    let mcp = service.mcp.clone()?;
    let host = config.mcp_host.clone()?;
    Some(Arc::new(mcp_front_door(McpFrontDoorOptions {
        database: database.clone(),
        host,
        app_host: config.app_hosts.first().map(|h| crate::log::js_trim(h).to_lowercase()).filter(|h| !h.is_empty()),
        signup_host: config.signup_hosts.first().cloned(),
        neutral_domain: config.neutral_domain.clone(),
        openai_apps_challenge: config.openai_apps_challenge.clone(),
        mcp,
        pass_through: service.pass_through.clone(),
        seal_key: config.key("mcp-front-door").to_vec(),
        clock,
    })))
}

tokio::task_local! {
    static VIA_DOOR: String;
}

pub struct DoorTokens(pub Arc<McpFrontDoor>);

#[async_trait]
impl FrontTokens for DoorTokens {
    fn via(&self, request: &Incoming) -> bool {
        VIA_DOOR.try_with(|nonce| request.header(VIA_HEADER).as_deref() == Some(nonce.as_str())).unwrap_or(false)
    }

    async fn find(&self, token: &str) -> Result<Option<FrontToken>, Error> {
        self.0.find(token).await
    }
}

pub struct RecoverySessions {
    database: Database,
    clock: SharedClock,
    cached: Mutex<Option<(Option<i64>, i64)>>,
}

impl RecoverySessions {
    pub fn new(database: Database, clock: SharedClock) -> Self {
        Self { database, clock, cached: Mutex::new(None) }
    }
}

#[async_trait]
impl SessionsFrom for RecoverySessions {
    async fn sessions_from(&self) -> Result<Option<i64>, Error> {
        let now = self.clock.now();
        if let Some((value, at)) = *self.cached.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
            if now - at < 10_000 {
                return Ok(value);
            }
        }
        let db = Database::borrow(&self.database.migrator).await?;
        let value = db.query_opt("SELECT recovery.sessions_from() AS cutoff", &[]).await?.and_then(|row| row.ms("cutoff"));
        *self.cached.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((value, self.clock.now()));
        Ok(value)
    }
}

static BEARER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^Bearer\s+(\S+)\s*$").expect("bearer"));

pub struct DoorFirst {
    door: Arc<McpFrontDoor>,
    handle: Arc<FrontHandle>,
    trust: ProxyTrust,
}

impl DoorFirst {
    pub fn new(door: Arc<McpFrontDoor>, handle: Arc<FrontHandle>, trust: ProxyTrust) -> Self {
        Self { door, handle, trust }
    }

    fn sign_in_again(&self, url: &reqwest::Url) -> Answer {
        let mut reply = Reply::default();
        reply.header("WWW-Authenticate", self.door.challenge(url));
        reply.header("cache-control", "no-store");
        reply.json(401, &json!({ "error": { "code": "unauthenticated", "message": "Sign in again." } }))
    }

    async fn answer_door(&self, request: &Incoming) -> Answer {
        let url = request.url.clone();
        if !self.door.is_mcp(url.path()) {
            let client = request_origin(request, &self.trust).and_then(|o| o.client_address);
            return match self.door.fetch(request, client.as_deref()).await {
                Ok(answer) => answer,
                Err(error) => crate::handler_failed(&error),
            };
        }
        let presented = request.header("authorization").and_then(|h| BEARER.captures(&h).map(|c| c[1].to_owned()));
        let binding = match presented {
            None => None,
            Some(token) => match self.door.find(&token).await {
                Ok(found) => found,
                Err(error) => return crate::handler_failed(&error),
            },
        };
        let Some(binding) = binding else { return self.sign_in_again(&url) };
        let Some(front) = self.handle.front() else { return crate::handler_failed(&Error::other("the front is not composed yet")) };
        let mut inward = url.clone();
        let hostname = binding.host.split(':').next().unwrap_or(&binding.host).to_owned();
        let _ = inward.set_host(Some(&hostname));
        let _ = inward.set_port(None);
        inward.set_path("/mcp");
        let read = request.method == Method::GET || request.method == Method::HEAD;
        let nonce = madops_base_identity::crypto::hex(&madops_base_identity::crypto::random_bytes(16));
        let mut headers = request.headers.clone();
        if let Ok(value) = axum::http::HeaderValue::from_str(&nonce) {
            headers.insert(VIA_HEADER, value);
        }
        let forwarded = Incoming { method: request.method.clone(), url: inward, headers, peer: request.peer.clone(), body: if read { None } else { Some(request.body.clone().unwrap_or_default()) } };
        let answered = VIA_DOOR.scope(nonce, front.api_at(binding.host.clone(), forwarded)).await;
        if answered.status().as_u16() == 401 { self.sign_in_again(&url) } else { answered }
    }
}

#[async_trait]
impl FrontFirst for DoorFirst {
    async fn answer(&self, request: &Incoming, host: &str) -> Option<Answer> {
        if host != self.door.host {
            return None;
        }
        Some(self.answer_door(request).await)
    }
}

static PATHS: LazyLock<Vec<PathPattern>> = LazyLock::new(|| SIGN_IN_PATHS.iter().chain(MCP_PATHS.iter()).map(|p| PathPattern::of(p)).collect());
static EDGE_PATHS: LazyLock<Vec<PathPattern>> = LazyLock::new(|| EDGE_SIGN_IN_PATHS.iter().chain(MCP_PATHS.iter()).map(|p| PathPattern::of(p)).collect());

pub async fn answer_sign_in(sign_in: &SignIn, request: &Incoming, host: &str) -> Option<Answer> {
    let service = sign_in.service.as_ref()?;
    let path = crate::paths::route_path(request.url.path());
    let paths = if sign_in.edge { &*EDGE_PATHS } else { &*PATHS };
    if paths.iter().any(|p| p.matches_decoded(&path).is_some()) {
        return Some(match service.pass_through.fetch(request, host).await {
            Ok(answer) => answer,
            Err(error) => crate::handler_failed(&error),
        });
    }
    if path == AUTHORIZATION_SERVER_PATH && (request.method == Method::GET || request.method == Method::HEAD) {
        return Some(authorization_server(service, request, host).await.unwrap_or_else(|error| crate::handler_failed(&error)));
    }
    None
}

async fn authorization_server(service: &ZitadelSignInService, request: &Incoming, host: &str) -> Result<Answer, Error> {
    let mut url = request.url.clone();
    url.set_path("/.well-known/openid-configuration");
    let asked = Incoming { url, ..request.clone() };
    let answer = service.pass_through.answer(&asked, host).await?;
    if !answer.ok() {
        return Ok(answer.into_response());
    }
    let Value::Object(mut document) = answer.json()? else { return Err(Error::other("the sign-in service's configuration is not an object")) };
    if let Value::Object(more) = mcp_server_metadata(host, &document) {
        for (key, value) in more {
            document.insert(key, value);
        }
    }
    let mut reply = Reply::default();
    reply.header("cache-control", "public, max-age=300");
    Ok(reply.json(200, &Value::Object(document)))
}
