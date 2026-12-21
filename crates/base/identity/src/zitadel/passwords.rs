// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use async_trait::async_trait;
use madops_base_core::clock::SharedClock;
use madops_base_core::error::Error;
use madops_base_shared::js;
use regex::Regex;
use serde_json::{Map, Value, json};
use tokio::sync::OnceCell;

use super::client::{Extra, Fail, NO_EXTRA, ZitadelClient, ZitadelError, instance_host};
use super::instances::{Instances, idempotent, urlencoding_component};
use super::lock::SignInLock;
use crate::crypto::{hmac_sha256, node_base64, same_bytes, sha256_hex};
use crate::hosts::HostKind;
use crate::jwt::{JoseError, JwkSet, KeyError, VerifyKey, VerifyOptions, b64url, b64url_decode, jwt_verify};
use crate::provider::{
    ExternalPerson, ExternalProvider, JsonObject, OidcProvider, Optional, PasskeyCheck, PasskeyStart, PasskeysToRemove, PasswordService, PendingSignIn, PersonName, SecondFactor, SignInError,
    SignInRefusal, SignInResult, SocialProvider, issued_to,
};

pub use super::mcp_clients::{OutsideAnswer, OutsideRead};

pub const LOCKOUT_MS: i64 = 5 * 60_000;
const SESSION_SECONDS: i64 = 300;
const HOLD_MS: i64 = 60_000;
const GOOGLE_ISSUER: &str = "https://accounts.google.com";
const GOOGLE_ISSUERS: [&str; 2] = [GOOGLE_ISSUER, "accounts.google.com"];
const SOCIAL: [&str; 3] = ["google", "microsoft", "apple"];
const VERIFY_ALGORITHMS: [&str; 10] = ["RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384", "ES512", "EdDSA"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPlace {
    pub account_id: String,
    pub kind: HostKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortalPlace {
    pub account_id: String,
    pub portal_id: String,
    pub brand_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocialClient {
    pub client_id: String,
    pub client_secret: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SocialClients {
    pub google: Option<Option<SocialClient>>,
    pub microsoft: Option<Option<SocialClient>>,
}

#[derive(Clone)]
pub struct SocialSetup {
    pub hosts: Vec<String>,
    pub clients: SocialClients,
    pub failed: Option<Arc<dyn Fn(&Fail) + Send + Sync>>,
}

#[async_trait]
pub trait HostPlaces: Send + Sync {
    async fn place(&self, host: &str) -> Result<Option<HostPlace>, Error>;
}

#[async_trait]
pub trait PortalClients: Send + Sync {
    async fn portal_client(&self, account_id: &str, brand_id: &str, client_id: &str) -> Result<bool, Error>;
}

pub struct ZitadelPasswordOptions {
    pub zitadel: Arc<ZitadelClient>,
    pub instances: Arc<dyn Instances>,
    pub places: Arc<dyn HostPlaces>,
    pub outside: Option<Arc<dyn OutsideRead>>,
    pub floor_ms: Option<i64>,
    pub clock: SharedClock,
    pub seal_key: Option<Vec<u8>>,
    pub social: Option<SocialSetup>,
    pub lock: SignInLock,
}

fn normal_email(email: &str) -> String {
    js::to_lower(js::trim(email))
}

pub fn person_id(org: &str, email: &str) -> String {
    format!("u{}", &sha256_hex(&format!("{org}\n{}", normal_email(email)))[..40])
}

fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items.iter().map(|item| if item.is_null() { String::new() } else { js_string(Some(item)) }).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
        Some(other) => madops_base_core::json::stringify(other),
    }
}

fn path<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().try_fold(value, |at, key| at.get(*key))
}

fn trim_slashes(text: &str) -> &str {
    text.trim_end_matches('/')
}

fn without_port(host: &str) -> String {
    static PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r":[0-9]+$").expect("port"));
    PORT.replace(host, "").into_owned()
}

fn refused(fail: &Fail) -> bool {
    fail.zitadel().is_some_and(ZitadelError::refused)
}

fn not_active(fail: &Fail) -> bool {
    static NOT_ACTIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)NotActive|locked").expect("not active"));
    fail.zitadel().is_some_and(|e| NOT_ACTIVE.is_match(&e.message))
}

fn unless_gone(step: Result<Value, Fail>) -> Result<(), Fail> {
    static GONE: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)NotExist|not exist|NotReady|not ready").expect("gone"));
    match step {
        Ok(_) => Ok(()),
        Err(Fail::Zitadel(e)) if e.refused() && (e.not_found() || GONE.is_match(&e.message)) => Ok(()),
        Err(other) => Err(other),
    }
}

fn swallow_refused(step: Result<Value, Fail>) -> Result<(), Fail> {
    match step {
        Err(fail) if !refused(&fail) => Err(fail),
        _ => Ok(()),
    }
}

fn password_refusal(fail: Fail) -> Fail {
    static PASSWORD: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)password|complexity|MinLength|too short").expect("password"));
    static LENGTH: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)MinLength|too short|length").expect("length"));
    if let Some(e) = fail.zitadel().filter(|e| e.refused() && PASSWORD.is_match(&format!("{} {}", e.id.as_deref().unwrap_or(""), e.message))) {
        let message = if LENGTH.is_match(&e.message) { "The password must be at least 8 characters." } else { "The sign-in service did not accept this password; choose another." };
        return Fail::Refused(SignInRefusal(message.to_owned()));
    }
    fail
}

fn seal(key: &[u8], handle: &str) -> String {
    b64url(&hmac_sha256(key, handle.as_bytes()))
}

fn same_seal(a: &str, b: &str) -> bool {
    a.len() == b.len() && same_bytes(a.as_bytes(), b.as_bytes())
}

fn decode_jwt_strict(token: &str) -> Result<JsonObject, Fail> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() == 5 {
        return Err(Fail::other("Only JWTs using Compact JWS serialization can be decoded"));
    }
    if parts.len() != 3 {
        return Err(Fail::other("Invalid JWT"));
    }
    if parts[1].is_empty() {
        return Err(Fail::other("JWTs must contain a payload"));
    }
    let decoded = b64url_decode(parts[1]).ok_or_else(|| Fail::other("Failed to base64url decode the payload"))?;
    let parsed: Value = serde_json::from_str(&String::from_utf8_lossy(&decoded)).map_err(|_| Fail::other("Failed to parse the decoded payload as JSON"))?;
    match parsed {
        Value::Object(claims) => Ok(claims),
        _ => Err(Fail::other("Invalid JWT Claims Set")),
    }
}

fn hmac_sha1(key: &[u8], message: &[u8]) -> Vec<u8> {
    use sha1::{Digest, Sha1};
    const BLOCK: usize = 64;
    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        let hashed = Sha1::digest(key);
        block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha1::new();
    inner.update(block.map(|b| b ^ 0x36));
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha1::new();
    outer.update(block.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().to_vec()
}

fn base32_decode(text: &str) -> Result<Vec<u8>, Fail> {
    const ALPHABET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let cleaned = text.replace(' ', "").to_uppercase();
    let cleaned = cleaned.trim_end_matches('=');
    let mut bits: u32 = 0;
    let mut value: u32 = 0;
    let mut out = Vec::with_capacity(cleaned.len() * 5 / 8);
    for c in cleaned.chars() {
        let index = ALPHABET.find(c).ok_or_else(|| Fail::other(format!("Invalid character found: {c}")))?;
        value = (value << 5) | u32::try_from(index).unwrap_or(0);
        bits += 5;
        if bits >= 8 {
            out.push(((value >> (bits - 8)) & 0xff) as u8);
            bits -= 8;
        }
    }
    Ok(out)
}

fn totp_code(secret: &str, timestamp_ms: i64) -> Result<String, Fail> {
    let key = base32_decode(secret)?;
    let counter = (timestamp_ms as f64 / 1000.0 / 30.0).floor() as u64;
    let mac = hmac_sha1(&key, &counter.to_be_bytes());
    let offset = usize::from(mac[mac.len() - 1] & 15);
    let code = (u32::from(mac[offset] & 0x7f) << 24) | (u32::from(mac[offset + 1]) << 16) | (u32::from(mac[offset + 2]) << 8) | u32::from(mac[offset + 3]);
    Ok(format!("{:06}", code % 1_000_000))
}

struct LocalKeys(JwkSet);

#[async_trait]
impl OidcProvider for LocalKeys {
    async fn key(&self, _issuer: &str, header: &JsonObject) -> Result<VerifyKey, KeyError> {
        self.0.select(header)
    }
}

#[derive(Clone)]
struct Held {
    session_id: String,
    session_token: String,
    user_id: String,
    until: i64,
}

enum Session {
    Made(Value),
    Locked,
    Missing,
    Nothing,
}

impl Session {
    fn made(self) -> Option<Value> {
        match self {
            Self::Made(value) if value.is_object() || value.is_array() => Some(value),
            _ => None,
        }
    }
}

#[derive(PartialEq, Eq)]
enum Unlock {
    Unlocked,
    Locked,
    Inactive,
}

struct Core {
    zitadel: Arc<ZitadelClient>,
    clock: SharedClock,
    floor_ms: i64,
    held: Mutex<HashMap<String, Held>>,
}

fn held_key(org: &str, email: &str) -> String {
    format!("{org}\n{}", normal_email(email))
}

impl Core {
    fn new(zitadel: Arc<ZitadelClient>, clock: SharedClock, floor_ms: Option<i64>) -> Self {
        Self { zitadel, clock, floor_ms: floor_ms.unwrap_or(350), held: Mutex::new(HashMap::new()) }
    }

    fn now(&self) -> i64 {
        self.clock.now()
    }

    async fn call(&self, at: &str, method: &str, path: &str, body: Option<Value>) -> Result<Value, Fail> {
        self.zitadel.call(Some(at), method, path, body.as_ref(), NO_EXTRA).await
    }

    async fn at_least<T>(&self, started: i64, work: impl Future<Output = T>) -> T {
        let done = work.await;
        let left = started + self.floor_ms - self.now();
        if left > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(left.unsigned_abs())).await;
        }
        done
    }

    async fn person(&self, at: &str, org: &str, email: &str) -> Result<Option<Value>, Fail> {
        match self.call(at, "GET", &format!("/v2/users/{}", person_id(org, email)), None).await {
            Ok(found) => {
                let Some(user) = found.get("user").filter(|u| !u.is_null()) else { return Err(Fail::other("Cannot read properties of undefined (reading 'details')")) };
                match path(user, &["details", "resourceOwner"]) {
                    None => return Ok(Some(user.clone())),
                    Some(owner) if owner.as_str() == Some(org) => return Ok(Some(user.clone())),
                    Some(_) => {}
                }
            }
            Err(Fail::Zitadel(e)) if e.not_found() => {}
            Err(other) => return Err(other),
        }
        let address = normal_email(email);
        let listed = self.call(at, "POST", "/v2/users", Some(json!({ "queries": [{ "emailQuery": { "emailAddress": address } }, { "organizationIdQuery": { "organizationId": org } }] }))).await?;
        let exact: Vec<&Value> = listed
            .get("result")
            .and_then(Value::as_array)
            .map(|all| all.iter().filter(|u| normal_email(path(u, &["human", "email", "email"]).and_then(Value::as_str).unwrap_or("")) == address).collect())
            .unwrap_or_default();
        Ok(if exact.len() == 1 { Some(exact[0].clone()) } else { None })
    }

    async fn unlock_if_due(&self, at: &str, user_id: &str) -> Result<Unlock, Fail> {
        let found = self.call(at, "GET", &format!("/v2/users/{user_id}"), None).await?;
        let state = path(&found, &["user", "state"]).and_then(Value::as_str);
        if state != Some("USER_STATE_LOCKED") {
            return Ok(if state == Some("USER_STATE_ACTIVE") { Unlock::Unlocked } else { Unlock::Inactive });
        }
        let changed = path(&found, &["user", "details", "changeDate"]).and_then(Value::as_str).unwrap_or("");
        if let Ok(locked_at) = chrono::DateTime::parse_from_rfc3339(changed) {
            if self.now() - locked_at.timestamp_millis() < LOCKOUT_MS {
                return Ok(Unlock::Locked);
            }
        }
        idempotent(self.call(at, "POST", &format!("/v2/users/{user_id}/unlock"), Some(json!({}))).await)?;
        Ok(Unlock::Unlocked)
    }

    async fn session(&self, at: &str, user_id: &str, checks: Value, extra: Value) -> Result<Session, Fail> {
        for attempt in 0..2 {
            let mut all = Map::new();
            all.insert("user".into(), json!({ "userId": user_id }));
            if let Value::Object(more) = &checks {
                all.extend(more.clone());
            }
            let mut body = Map::new();
            body.insert("checks".into(), Value::Object(all));
            body.insert("lifetime".into(), json!(format!("{SESSION_SECONDS}s")));
            if let Value::Object(more) = &extra {
                body.extend(more.clone());
            }
            match self.call(at, "POST", "/v2/sessions", Some(Value::Object(body))).await {
                Ok(made) => return Ok(Session::Made(made)),
                Err(fail) => {
                    let Some(e) = fail.zitadel().filter(|e| e.refused()) else { return Err(fail) };
                    if e.status == 404 {
                        return Ok(Session::Missing);
                    }
                    if !not_active(&fail) || attempt > 0 {
                        return Ok(Session::Nothing);
                    }
                    match self.unlock_if_due(at, user_id).await? {
                        Unlock::Locked => return Ok(Session::Locked),
                        Unlock::Inactive => return Ok(Session::Nothing),
                        Unlock::Unlocked => {}
                    }
                }
            }
        }
        Ok(Session::Nothing)
    }

    async fn drop_session(&self, at: &str, session_id: &str, session_token: &str) -> Result<(), Fail> {
        swallow_refused(self.call(at, "DELETE", &format!("/v2/sessions/{session_id}"), Some(json!({ "sessionToken": session_token }))).await)
    }

    async fn hold(&self, org: &str, email: &str, at: &str, session_id: String, session_token: String, user_id: String) -> Result<(), Fail> {
        let key = held_key(org, email);
        let old = {
            let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
            held.insert(key, Held { session_id: session_id.clone(), session_token, user_id, until: self.now() + HOLD_MS })
        };
        if let Some(old) = old.filter(|o| o.session_id != session_id) {
            self.drop_session(at, &old.session_id, &old.session_token).await?;
        }
        let now = self.now();
        self.held.lock().unwrap_or_else(PoisonError::into_inner).retain(|_, v| v.until > now);
        Ok(())
    }

    fn fresh(&self, org: &str, email: &str) -> Option<Held> {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.get(&held_key(org, email)).filter(|h| h.until > self.now()).cloned()
    }

    fn release(&self, org: &str, email: &str) {
        self.held.lock().unwrap_or_else(PoisonError::into_inner).remove(&held_key(org, email));
    }

    async fn hold_made(&self, org: &str, email: &str, at: &str, made: &Value, user_id: String) -> Result<(), Fail> {
        self.hold(org, email, at, js_string(made.get("sessionId")), js_string(made.get("sessionToken")), user_id).await
    }

    async fn finish(&self, at: &str, org: &str, id: &str, email: &str) -> Result<Option<String>, Fail> {
        let Some(ongoing) = self.fresh(org, email) else { return Ok(None) };
        let body = json!({ "session": { "sessionId": ongoing.session_id, "sessionToken": ongoing.session_token } });
        match self.call(at, "POST", &format!("/v2/oidc/auth_requests/{}", urlencoding_component(id)), Some(body)).await {
            Ok(done) => {
                self.release(org, email);
                Ok(done.get("callbackUrl").and_then(Value::as_str).map(str::to_owned))
            }
            Err(fail) if refused(&fail) => Ok(None),
            Err(fail) => Err(fail),
        }
    }

    async fn waiting(&self, at: &str, id: &str) -> Result<Option<PendingSignIn>, Fail> {
        match self.call(at, "GET", &format!("/v2/oidc/auth_requests/{}", urlencoding_component(id)), None).await {
            Ok(found) => Ok(path(&found, &["authRequest", "clientId"]).and_then(Value::as_str).map(|client_id| PendingSignIn {
                client_id: client_id.to_owned(),
                redirect_uri: path(&found, &["authRequest", "redirectUri"]).and_then(Value::as_str).map(str::to_owned),
            })),
            Err(fail) if refused(&fail) => Ok(None),
            Err(fail) => Err(fail),
        }
    }

    async fn otp_email_session(&self, at: &str, org: &str, email: &str, user_id: &str) -> Result<bool, Fail> {
        idempotent(self.call(at, "POST", &format!("/v2/users/{user_id}/otp_email"), Some(json!({}))).await)?;
        let Some(started) = self.session(at, user_id, json!({}), json!({ "challenges": { "otpEmail": { "returnCode": {} } } })).await?.made() else { return Ok(false) };
        let Some(code) = path(&started, &["challenges", "otpEmail"]).and_then(Value::as_str) else { return Ok(false) };
        let session_id = js_string(started.get("sessionId"));
        let body = json!({ "sessionToken": started.get("sessionToken"), "checks": { "otpEmail": { "code": code } } });
        let checked = self.call(at, "PATCH", &format!("/v2/sessions/{session_id}"), Some(body)).await?;
        self.hold(org, email, at, session_id, js_string(checked.get("sessionToken")), user_id.to_owned()).await?;
        Ok(true)
    }
}

struct Where {
    at: String,
    org: String,
}

struct Intent {
    idp_id: String,
    claims: JsonObject,
    external_id: String,
    user_name: Value,
    linked_user: Option<Value>,
}

struct Idp {
    id: String,
    client_id: String,
    issuer: Option<String>,
}

pub struct ZitadelPasswords {
    core: Core,
    options: ZitadelPasswordOptions,
    social_hosts: Vec<String>,
    kept: Mutex<HashMap<String, Arc<OnceCell<bool>>>>,
}

pub fn zitadel_passwords(options: ZitadelPasswordOptions) -> ZitadelPasswords {
    let social_hosts = options.social.as_ref().map(|s| s.hosts.iter().map(|h| js::to_lower(js::trim(h))).filter(|h| !h.is_empty()).collect()).unwrap_or_default();
    ZitadelPasswords { core: Core::new(options.zitadel.clone(), options.clock.clone(), options.floor_ms), options, social_hosts, kept: Mutex::new(HashMap::new()) }
}

fn user_id_of(user: &Value) -> String {
    js_string(user.get("userId"))
}

impl ZitadelPasswords {
    async fn call(&self, at: &str, method: &str, path: &str, body: Option<Value>) -> Result<Value, Fail> {
        self.core.call(at, method, path, body).await
    }

    async fn place(&self, host: &str) -> Result<Option<Where>, Fail> {
        let Some(place) = self.options.places.place(host).await? else { return Ok(None) };
        if place.kind != HostKind::App {
            return Ok(None);
        }
        self.options.instances.ensure(&place.account_id).await?;
        Ok(Some(Where { at: instance_host(&place.account_id), org: self.options.instances.staff_org(&place.account_id).await? }))
    }

    fn social_host(&self, host: &str) -> bool {
        let lowered = js::to_lower(host);
        self.social_hosts.iter().any(|h| *h == lowered)
    }

    async fn ensure_social(&self, at: &str) -> bool {
        let Some(social) = &self.options.social else { return true };
        let cell = self.kept.lock().unwrap_or_else(PoisonError::into_inner).entry(at.to_owned()).or_insert_with(|| Arc::new(OnceCell::new())).clone();
        let ok = *cell
            .get_or_init(|| async {
                match self.options.lock.run(&format!("zitadel-social:{at}"), || self.keep_social(at, &social.clients)).await {
                    Ok(()) => true,
                    Err(fail) => {
                        if let Some(failed) = &social.failed {
                            failed(&fail);
                        }
                        false
                    }
                }
            })
            .await;
        if !ok {
            let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
            if kept.get(at).is_some_and(|c| Arc::ptr_eq(c, &cell)) {
                kept.remove(at);
            }
        }
        ok
    }

    async fn keep_social(&self, at: &str, clients: &SocialClients) -> Result<(), Fail> {
        let listed = self.call(at, "POST", "/admin/v1/idps/templates/_search", Some(json!({}))).await?;
        let all: Vec<Value> = listed.get("result").and_then(Value::as_array).cloned().unwrap_or_default();
        for (provider, wanted) in [("google", &clients.google), ("microsoft", &clients.microsoft)] {
            let Some(wanted) = wanted else { continue };
            let kind = if provider == "microsoft" { "azure" } else { "google" };
            let ours: Vec<&Value> = all.iter().filter(|t| js::to_lower(t.get("type").and_then(Value::as_str).unwrap_or("")).contains(kind)).collect();
            let name = match wanted {
                None => String::new(),
                Some(client) => {
                    let key = self.options.seal_key.clone().unwrap_or_else(|| b"social-sign-in".to_vec());
                    let digest = hmac_sha256(&key, format!("{}\n{}", client.client_id, client.client_secret).as_bytes());
                    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
                    format!("{} {}", if provider == "google" { "Google" } else { "Microsoft" }, &hex[..12])
                }
            };
            let keep = match wanted {
                None => None,
                Some(_) => ours.iter().position(|t| t.get("name").and_then(Value::as_str) == Some(name.as_str())).or(if ours.is_empty() { None } else { Some(0) }),
            };
            if let Some(client) = wanted {
                let provider_options = json!({ "isLinkingAllowed": true, "isCreationAllowed": false, "isAutoCreation": false, "isAutoUpdate": false });
                let body = if provider == "google" {
                    json!({ "name": name, "clientId": client.client_id, "clientSecret": client.client_secret, "scopes": ["openid", "email", "profile"], "providerOptions": provider_options })
                } else {
                    json!({ "name": name, "clientId": client.client_id, "clientSecret": client.client_secret, "tenant": { "tenantType": "AZURE_AD_TENANT_TYPE_COMMON" }, "emailVerified": false, "scopes": ["openid", "email", "profile", "User.Read"], "providerOptions": provider_options })
                };
                match keep.map(|at_index| ours[at_index]) {
                    None => {
                        self.call(at, "POST", &format!("/admin/v1/idps/{kind}"), Some(body)).await?;
                    }
                    Some(kept) if kept.get("name").and_then(Value::as_str) != Some(name.as_str()) => {
                        self.call(at, "PUT", &format!("/admin/v1/idps/{kind}/{}", urlencoding_component(&js_string(kept.get("id")))), Some(body)).await?;
                    }
                    Some(_) => {}
                }
            }
            for (index, extra) in ours.iter().enumerate() {
                if Some(index) != keep {
                    unless_gone(self.call(at, "DELETE", &format!("/admin/v1/idps/templates/{}", urlencoding_component(&js_string(extra.get("id")))), None).await)?;
                }
            }
        }
        Ok(())
    }

    async fn social_place(&self, host: &str) -> Result<Option<Where>, Fail> {
        let found = self.place(host).await?;
        if let Some(w) = &found {
            if self.social_host(host) {
                self.ensure_social(&w.at).await;
            }
        }
        Ok(found)
    }

    async fn end_all_sessions(&self, at: &str, user_id: &str) -> Result<(), Fail> {
        let listed = self.call(at, "POST", "/v2/sessions/search", Some(json!({ "queries": [{ "userIdQuery": { "id": user_id } }] }))).await?;
        for found in listed.get("sessions").and_then(Value::as_array).cloned().unwrap_or_default() {
            swallow_refused(self.call(at, "DELETE", &format!("/v2/sessions/{}", js_string(found.get("id"))), Some(json!({}))).await)?;
        }
        Ok(())
    }

    async fn make_person(&self, w: &Where, email: &str, password: &str) -> Result<String, Fail> {
        let address = normal_email(email);
        let name = address.split('@').next().filter(|n| !n.is_empty()).unwrap_or(&address).to_owned();
        let user_id = person_id(&w.org, &address);
        let body = json!({
            "userId": user_id,
            "organization": { "orgId": w.org },
            "username": address,
            "profile": { "givenName": name, "familyName": name },
            "email": { "email": address, "isVerified": true },
            "password": { "password": password, "changeRequired": false },
        });
        match self.call(&w.at, "POST", "/v2/users/human", Some(body)).await {
            Ok(_) => return Ok(user_id),
            Err(Fail::Zitadel(e)) if e.already_exists() => {}
            Err(other) => return Err(password_refusal(other)),
        }
        let Some(existing) = self.core.person(&w.at, &w.org, &address).await? else {
            return Err(Fail::other(format!("{address} exists in the sign-in service but could not be read")));
        };
        let existing_id = user_id_of(&existing);
        self.call(&w.at, "POST", &format!("/v2/users/{existing_id}/password"), Some(json!({ "newPassword": { "password": password, "changeRequired": false } })))
            .await
            .map_err(password_refusal)?;
        Ok(existing_id)
    }

    async fn required(&self, host: &str, email: &str) -> Result<(String, String), Fail> {
        let Some(w) = self.place(host).await? else { return Err(Fail::other(format!("the sign-in service serves no host {host}"))) };
        let Some(user) = self.core.person(&w.at, &w.org, email).await? else {
            return Err(Fail::other(format!("no person {} signs in on {host}", normal_email(email))));
        };
        Ok((w.at, user_id_of(&user)))
    }

    async fn identity_provider(&self, at: &str, provider: &str) -> Result<Option<Idp>, Fail> {
        let listed = self.call(at, "POST", "/admin/v1/idps/templates/_search", Some(json!({}))).await?;
        let all: Vec<Value> = listed.get("result").and_then(Value::as_array).cloned().unwrap_or_default();
        let found = if SOCIAL.contains(&provider) {
            let wanted = if provider == "microsoft" { "azure" } else { provider };
            all.iter().find(|p| js::to_lower(p.get("type").and_then(Value::as_str).unwrap_or("")).contains(wanted))
        } else {
            all.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(provider))
        };
        let Some(found) = found else { return Ok(None) };
        let mut config = None;
        if let Some(Value::Object(configs)) = found.get("config") {
            for candidate in configs.values() {
                match candidate {
                    Value::Null => return Err(Fail::other("Cannot use 'in' operator to search for 'clientId' in null")),
                    Value::Object(fields) if fields.contains_key("clientId") => {
                        config = Some(fields);
                        break;
                    }
                    _ => {}
                }
            }
        }
        let Some(config) = config else { return Ok(None) };
        let Some(client_id) = config.get("clientId").filter(|v| crate::jwt::truthy(v)) else { return Ok(None) };
        let issuer = match config.get("issuer").and_then(Value::as_str) {
            Some(issuer) => Some(issuer.to_owned()),
            None if provider == "google" => Some(GOOGLE_ISSUER.to_owned()),
            None => None,
        };
        Ok(Some(Idp { id: js_string(found.get("id")), client_id: js_string(Some(client_id)), issuer }))
    }

    async fn verified_claims(&self, outside: &dyn OutsideRead, issuer: &str, client_id: &str, id_token: &str) -> Option<JsonObject> {
        let issuer = trim_slashes(issuer).to_owned();
        let discovery = outside.read(&format!("{issuer}/.well-known/openid-configuration")).await.ok()?.json;
        if discovery.is_null() {
            return None;
        }
        let jwks_uri = discovery.get("jwks_uri")?.as_str()?.to_owned();
        let keys = outside.read(&jwks_uri).await.ok()?.json;
        let local = LocalKeys(JwkSet::parse(&keys).ok()?);
        let token_issuer = crate::jwt::decode_jwt(id_token).and_then(|c| c.get("iss").and_then(Value::as_str).map(str::to_owned));
        let expected = if issuer == GOOGLE_ISSUER { token_issuer.filter(|i| GOOGLE_ISSUERS.contains(&i.as_str())).unwrap_or_else(|| GOOGLE_ISSUER.to_owned()) } else { issuer };
        let algorithms: Vec<String> = VERIFY_ALGORITHMS.iter().map(|a| (*a).to_owned()).collect();
        let options = VerifyOptions { issuer: &expected, algorithms: &algorithms, clock_tolerance_seconds: 30.0, now_ms: self.core.now(), required_claims: &[] };
        let claims = jwt_verify(id_token, &local, &options).await.map_err(|_: JoseError| ()).ok()?;
        let audience_ok = match claims.get("aud") {
            Some(Value::String(one)) => one == client_id,
            Some(Value::Array(many)) => many.iter().any(|a| a.as_str() == Some(client_id)),
            _ => false,
        };
        audience_ok.then_some(claims)
    }

    async fn intent(&self, at: &str, provider: &str, code: &str) -> Result<Option<Intent>, Fail> {
        let Some(split) = code.find(':').filter(|s| *s >= 1) else { return Ok(None) };
        let (intent_id, intent_token) = (&code[..split], &code[split + 1..]);
        let Some(idp) = self.identity_provider(at, provider).await? else { return Ok(None) };
        let answer = match self.call(at, "POST", &format!("/v2/idp_intents/{}", urlencoding_component(intent_id)), Some(json!({ "idpIntentToken": intent_token }))).await {
            Ok(answer) => answer,
            Err(fail) if refused(&fail) => return Ok(None),
            Err(fail) => return Err(fail),
        };
        let Some(info) = answer.get("idpInformation").filter(|i| crate::jwt::truthy(i)) else { return Ok(None) };
        if info.get("idpId").and_then(Value::as_str) != Some(idp.id.as_str()) {
            return Ok(None);
        }
        let Some(external_id) = info.get("userId").and_then(Value::as_str).filter(|u| !u.is_empty()).map(str::to_owned) else { return Ok(None) };
        let user_name = info.get("userName").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!(""));
        let linked_user = answer.get("userId").filter(|v| !v.is_null()).cloned();
        let id_token = path(info, &["oauth", "idToken"]);
        if provider == "microsoft" && id_token.and_then(Value::as_str).is_none_or(str::is_empty) {
            let raw = info.get("rawInformation").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!({}));
            let text = |key: &str| raw.get(key).and_then(Value::as_str).map(js::trim).filter(|t| !t.is_empty()).map(str::to_owned);
            let email = text("mail").or_else(|| text("userPrincipalName"));
            let mut claims = Map::new();
            if let Some(email) = email.filter(|e| !e.contains('#') && madops_base_shared::email::is_email_shaped(e)) {
                claims.insert("email".into(), json!(email));
            }
            for (from, to) in [("displayName", "name"), ("givenName", "given_name"), ("surname", "family_name")] {
                if let Some(value) = text(from) {
                    claims.insert(to.into(), json!(value));
                }
            }
            return Ok(Some(Intent { idp_id: idp.id, claims, external_id, user_name, linked_user }));
        }
        let Some(id_token) = id_token.and_then(Value::as_str) else { return Ok(None) };
        let claims = match (&idp.issuer, &self.options.outside) {
            (Some(issuer), Some(outside)) => match self.verified_claims(outside.as_ref(), issuer, &idp.client_id, id_token).await {
                Some(claims) => claims,
                None => return Ok(None),
            },
            _ => {
                let claims = decode_jwt_strict(id_token)?;
                let exp = claims.get("exp").and_then(Value::as_f64).unwrap_or(0.0);
                if exp * 1000.0 + 30_000.0 < self.core.now() as f64 {
                    return Ok(None);
                }
                claims
            }
        };
        if !issued_to(&claims, &idp.client_id) {
            return Ok(None);
        }
        Ok(Some(Intent { idp_id: idp.id, claims, external_id, user_name, linked_user }))
    }

    async fn link(&self, at: &str, user_id: &str, found: &Intent, email: &str) -> Result<(), Fail> {
        let user_name = if crate::jwt::truthy(&found.user_name) { found.user_name.clone() } else { json!(normal_email(email)) };
        idempotent(self.call(at, "POST", &format!("/v2/users/{user_id}/links"), Some(json!({ "idpLink": { "idpId": found.idp_id, "userId": found.external_id, "userName": user_name } }))).await)
    }

    fn idp_intent_check(code: &str) -> Value {
        let split = code.find(':');
        let (id, token) = match split {
            Some(at) => (&code[..at], &code[at + 1..]),
            None => (&code[..code.len().saturating_sub(1)], code),
        };
        json!({ "idpIntent": { "idpIntentId": id, "idpIntentToken": token } })
    }

    async fn external_sign_in(&self, host: &str, provider: &str, code: &str) -> Result<Option<String>, Fail> {
        let Some(w) = self.place(host).await? else { return Ok(None) };
        let Some(found) = self.intent(&w.at, provider, code).await? else { return Ok(None) };
        if SOCIAL.contains(&provider) {
            let Some(linked) = &found.linked_user else { return Ok(None) };
            let attempt = async {
                let answer = self.call(&w.at, "GET", &format!("/v2/users/{}", js_string(Some(linked))), None).await?;
                let Some(user) = answer.get("user").filter(|u| !u.is_null()) else { return Err(Fail::other("Cannot read properties of undefined (reading 'details')")) };
                if path(user, &["details", "resourceOwner"]).and_then(Value::as_str) != Some(w.org.as_str()) {
                    return Ok(None);
                }
                let Some(email) = path(user, &["human", "email", "email"]).and_then(Value::as_str) else { return Ok(None) };
                let user_id = user_id_of(user);
                if let Some(made) = self.core.session(&w.at, &user_id, Self::idp_intent_check(code), json!({})).await?.made() {
                    self.core.hold_made(&w.org, email, &w.at, &made, user_id).await?;
                }
                Ok(Some(normal_email(email)))
            };
            return match attempt.await {
                Err(fail) if refused(&fail) => Ok(None),
                other => other,
            };
        }
        let Some(email) = found.claims.get("email").and_then(Value::as_str) else { return Ok(None) };
        if found.claims.get("email_verified") == Some(&Value::Bool(false)) {
            return Ok(None);
        }
        if let Some(user) = self.core.person(&w.at, &w.org, email).await? {
            let user_id = user_id_of(&user);
            self.link(&w.at, &user_id, &found, email).await?;
            if let Some(made) = self.core.session(&w.at, &user_id, Self::idp_intent_check(code), json!({})).await?.made() {
                self.core.hold_made(&w.org, email, &w.at, &made, user_id).await?;
            }
        }
        Ok(Some(normal_email(email)))
    }

    async fn second_factor(&self, host: &str, email: &str, code: &str) -> Result<SecondFactor, Fail> {
        static SIX: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]{6}$").expect("six"));
        let Some(w) = self.place(host).await? else { return Ok(SecondFactor::Wrong) };
        let value = js::trim(code);
        let check = if SIX.is_match(value) { json!({ "totp": { "code": value } }) } else { json!({ "recoveryCode": { "code": js::to_lower(value) } }) };
        if let Some(ongoing) = self.core.fresh(&w.org, email) {
            for attempt in 0..2 {
                let body = json!({ "sessionToken": ongoing.session_token, "checks": check });
                match self.call(&w.at, "PATCH", &format!("/v2/sessions/{}", ongoing.session_id), Some(body)).await {
                    Ok(patched) => {
                        self.core.hold(&w.org, email, &w.at, ongoing.session_id.clone(), js_string(patched.get("sessionToken")), ongoing.user_id.clone()).await?;
                        return Ok(SecondFactor::Passed);
                    }
                    Err(fail) => {
                        if !refused(&fail) {
                            return Err(fail);
                        }
                        if !not_active(&fail) || attempt > 0 {
                            return Ok(SecondFactor::Wrong);
                        }
                        match self.core.unlock_if_due(&w.at, &ongoing.user_id).await? {
                            Unlock::Unlocked => {}
                            Unlock::Locked => return Ok(SecondFactor::Paused),
                            Unlock::Inactive => return Ok(SecondFactor::Wrong),
                        }
                    }
                }
            }
            return Ok(SecondFactor::Wrong);
        }
        let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(SecondFactor::Wrong) };
        let made = self.core.session(&w.at, &user_id_of(&user), check, json!({})).await?;
        if matches!(made, Session::Locked) {
            return Ok(SecondFactor::Paused);
        }
        let Some(made) = made.made() else { return Ok(SecondFactor::Wrong) };
        self.core.drop_session(&w.at, &js_string(made.get("sessionId")), &js_string(made.get("sessionToken"))).await?;
        Ok(SecondFactor::Passed)
    }

    async fn identity_provider_added(&self, host: &str, provider: &ExternalProvider) -> Result<String, Fail> {
        let Some(w) = self.place(host).await? else { return Err(Fail::other(format!("the sign-in service serves no host {host}"))) };
        let Some(outside) = &self.options.outside else { return Err(SignInRefusal("company sign-in is not set up on this server".into()).into()) };
        let issuer = trim_slashes(js::trim(&provider.issuer)).to_owned();
        let doc = match outside.read(&format!("{issuer}/.well-known/openid-configuration")).await {
            Ok(answer) if answer.status != 200 => return Err(SignInRefusal(format!("its discovery document answered {}", answer.status)).into()),
            Ok(answer) => answer.json,
            Err(error) => return Err(SignInRefusal(format!("its discovery document could not be read ({error})")).into()),
        };
        let named = doc.get("issuer");
        if named.and_then(Value::as_str).is_none_or(|n| trim_slashes(n) != issuer) {
            return Err(SignInRefusal(format!("its discovery document names another issuer ({})", js_string(named))).into());
        }
        if ["authorization_endpoint", "token_endpoint", "jwks_uri"].iter().any(|k| doc.get(*k).and_then(Value::as_str).is_none()) {
            return Err(SignInRefusal("its discovery document lacks the authorization, token or keys endpoint".into()).into());
        }
        let digest = sha256_hex(&format!("{issuer} {}", provider.client_id));
        let made = self
            .call(
                &w.at,
                "POST",
                "/admin/v1/idps/generic_oidc",
                Some(json!({
                    "name": format!("Company sign-in {}", &digest[..8]),
                    "issuer": issuer,
                    "clientId": provider.client_id,
                    "clientSecret": provider.client_secret,
                    "scopes": ["openid", "profile", "email"],
                    "isIdTokenMapping": true,
                    "providerOptions": { "isLinkingAllowed": true, "isCreationAllowed": false, "isAutoCreation": false, "isAutoUpdate": false },
                })),
            )
            .await?;
        Ok(js_string(made.get("id")))
    }

    async fn passkey_checked(&self, host: &str, email: &str, assertion: &Value) -> Result<bool, Fail> {
        let Some(w) = self.place(host).await? else { return Ok(false) };
        let (Some(session), Some(credential)) = (assertion.get("session").and_then(Value::as_str), assertion.get("credential")) else { return Ok(false) };
        let mut parts = session.split('.');
        let handle = parts.next().unwrap_or("");
        let sealed = parts.next();
        if let Some(key) = &self.options.seal_key {
            if sealed.is_none_or(|s| !same_seal(&seal(key, handle), s)) {
                return Ok(false);
            }
        }
        let parsed: Option<Value> = serde_json::from_str(&String::from_utf8_lossy(&node_base64(handle))).ok();
        let Some(Value::Array(items)) = parsed else { return Ok(false) };
        let (Some(Value::String(session_id)), Some(Value::String(session_token)), Some(Value::String(made_for))) = (items.first(), items.get(1), items.get(2)) else { return Ok(false) };
        if made_for != host {
            return Ok(false);
        }
        let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(false) };
        let attempt = async {
            let current = self.call(&w.at, "GET", &format!("/v2/sessions/{}", urlencoding_component(session_id)), None).await?;
            if path(&current, &["session", "factors", "user", "id"]) != user.get("userId") {
                return Ok(false);
            }
            let body = json!({ "sessionToken": session_token, "checks": { "webAuthN": { "credentialAssertionData": credential } } });
            let patched = self.call(&w.at, "PATCH", &format!("/v2/sessions/{}", urlencoding_component(session_id)), Some(body)).await?;
            self.core.hold(&w.org, email, &w.at, session_id.clone(), js_string(patched.get("sessionToken")), user_id_of(&user)).await?;
            Ok(true)
        };
        match attempt.await {
            Err(fail) if refused(&fail) => Ok(false),
            other => other,
        }
    }
}

fn some<T>(result: Result<T, Fail>) -> Optional<T> {
    Some(result.map_err(SignInError::from))
}

#[async_trait]
impl PasswordService for ZitadelPasswords {
    async fn check_password(&self, host: &str, email: &str, password: &str) -> SignInResult<bool> {
        let work = async {
            let Some(w) = self.place(host).await? else { return Ok(false) };
            let mut user_id = person_id(&w.org, email);
            let mut made = self.core.session(&w.at, &user_id, json!({ "password": { "password": password } }), json!({})).await?;
            if matches!(made, Session::Missing) {
                let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(false) };
                user_id = user_id_of(&user);
                made = self.core.session(&w.at, &user_id, json!({ "password": { "password": password } }), json!({})).await?;
            }
            let Some(made) = made.made() else { return Ok(false) };
            self.core.hold_made(&w.org, email, &w.at, &made, user_id).await?;
            Ok::<_, Fail>(true)
        };
        Ok(self.core.at_least(self.core.now(), work).await?)
    }

    async fn refuse(&self, _host: &str) -> Optional<()> {
        self.core.at_least(self.core.now(), async {}).await;
        Some(Ok(()))
    }

    async fn add_person(&self, host: &str, email: &str, password: &str) -> SignInResult<String> {
        let Some(w) = self.place(host).await? else { return Err(Fail::other(format!("the sign-in service serves no host {host}")).into()) };
        Ok(self.make_person(&w, email, password).await?)
    }

    async fn end_sessions(&self, host: &str, email: &str) -> Optional<()> {
        some(async {
            let Some(w) = self.place(host).await? else { return Ok(()) };
            let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(()) };
            self.end_all_sessions(&w.at, &user_id_of(&user)).await
        }
        .await)
    }

    async fn set_active(&self, host: &str, email: &str, active: bool) -> Optional<()> {
        static ALREADY: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)already|NotInactive|not inactive|NotActive").expect("already"));
        some(async {
            let Some(w) = self.place(host).await? else { return Ok(()) };
            let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(()) };
            let step = if active { "reactivate" } else { "deactivate" };
            match idempotent(self.call(&w.at, "POST", &format!("/v2/users/{}/{step}", user_id_of(&user)), Some(json!({}))).await) {
                Err(Fail::Zitadel(e)) if e.refused() && ALREADY.is_match(&format!("{} {}", e.id.as_deref().unwrap_or(""), e.message)) => Ok(()),
                other => other,
            }
        }
        .await)
    }

    async fn set_name(&self, host: &str, email: &str, name: &PersonName) -> Optional<()> {
        some(async {
            let Some(w) = self.place(host).await? else { return Ok(()) };
            let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(()) };
            let given = if name.first_name.is_empty() { &name.last_name } else { &name.first_name };
            let family = if name.last_name.is_empty() { &name.first_name } else { &name.last_name };
            let display = if name.display_name.is_empty() { format!("{given} {family}") } else { name.display_name.clone() };
            idempotent(
                self.call(&w.at, "PUT", &format!("/v2/users/human/{}", user_id_of(&user)), Some(json!({ "profile": { "givenName": given, "familyName": family, "displayName": display } })))
                    .await,
            )
        }
        .await)
    }

    async fn add_person_of(&self, account_id: &str, email: &str, password: &str) -> Optional<String> {
        some(async {
            self.options.instances.ensure(account_id).await?;
            let w = Where { at: instance_host(account_id), org: self.options.instances.staff_org(account_id).await? };
            self.make_person(&w, email, password).await
        }
        .await)
    }

    async fn add_authenticator(&self, host: &str, email: &str) -> SignInResult<String> {
        let (at, user_id) = self.required(host, email).await?;
        swallow_refused(self.call(&at, "DELETE", &format!("/v2/users/{user_id}/totp"), None).await)?;
        let made = self.call(&at, "POST", &format!("/v2/users/{user_id}/totp"), Some(json!({}))).await?;
        let secret = js_string(made.get("secret"));
        let code = totp_code(&secret, self.core.now() - 30_000)?;
        self.call(&at, "POST", &format!("/v2/users/{user_id}/totp/verify"), Some(json!({ "code": code }))).await?;
        Ok(secret)
    }

    async fn add_recovery_codes(&self, host: &str, email: &str) -> SignInResult<Vec<String>> {
        let (at, user_id) = self.required(host, email).await?;
        swallow_refused(self.call(&at, "DELETE", &format!("/v2/users/{user_id}/recovery_codes"), None).await)?;
        let made = self.call(&at, "POST", &format!("/v2/users/{user_id}/recovery_codes"), Some(json!({ "count": 8 }))).await?;
        Ok(made.get("recoveryCodes").and_then(Value::as_array).map(|codes| codes.iter().map(|c| js_string(Some(c))).collect()).unwrap_or_default())
    }

    async fn check_second_factor(&self, host: &str, email: &str, code: &str) -> SignInResult<SecondFactor> {
        Ok(self.second_factor(host, email, code).await?)
    }

    async fn remove_authenticator(&self, host: &str, email: &str) -> Optional<()> {
        some(async {
            let (at, user_id) = self.required(host, email).await?;
            unless_gone(self.call(&at, "DELETE", &format!("/v2/users/{user_id}/totp"), None).await)
        }
        .await)
    }

    async fn remove_recovery_codes(&self, host: &str, email: &str) -> Optional<()> {
        some(async {
            let (at, user_id) = self.required(host, email).await?;
            unless_gone(self.call(&at, "DELETE", &format!("/v2/users/{user_id}/recovery_codes"), None).await)
        }
        .await)
    }

    async fn remove_passkeys(&self, host: &str, email: &str, which: &PasskeysToRemove) -> Optional<()> {
        some(async {
            let (at, user_id) = self.required(host, email).await?;
            let ids: Vec<String> = match which {
                PasskeysToRemove::One { passkey_id } => vec![passkey_id.clone()],
                PasskeysToRemove::AllBut { keep } => {
                    let listed = self.call(&at, "POST", &format!("/v2/users/{user_id}/passkeys/_search"), Some(json!({}))).await?;
                    listed
                        .get("result")
                        .and_then(Value::as_array)
                        .map(|all| all.iter().map(|p| p.get("id").filter(|v| !v.is_null()).map_or_else(String::new, |v| js_string(Some(v)))).filter(|id| !id.is_empty() && !keep.contains(id)).collect())
                        .unwrap_or_default()
                }
            };
            for id in ids {
                unless_gone(self.call(&at, "DELETE", &format!("/v2/users/{user_id}/passkeys/{}", urlencoding_component(&id)), None).await)?;
            }
            Ok(())
        }
        .await)
    }

    async fn add_identity_provider(&self, host: &str, provider: &ExternalProvider) -> SignInResult<String> {
        Ok(self.identity_provider_added(host, provider).await?)
    }

    async fn sign_in_externally(&self, host: &str, provider: &str, code: &str) -> SignInResult<Option<String>> {
        Ok(self.external_sign_in(host, provider, code).await?)
    }

    async fn link_external(&self, host: &str, email: &str, provider: SocialProvider, code: &str) -> SignInResult<bool> {
        let Some(w) = self.place(host).await? else { return Ok(false) };
        let Some(found) = self.intent(&w.at, provider.as_str(), code).await? else { return Ok(false) };
        let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(false) };
        self.link(&w.at, &user_id_of(&user), &found, email).await?;
        Ok(true)
    }

    async fn identify_externally(&self, host: &str, provider: SocialProvider, code: &str) -> Optional<Option<ExternalPerson>> {
        some(async {
            let Some(w) = self.social_place(host).await? else { return Ok(None) };
            let Some(found) = self.intent(&w.at, provider.as_str(), code).await? else { return Ok(None) };
            let Some(email) = found.claims.get("email").and_then(Value::as_str).filter(|e| !js::trim(e).is_empty()) else { return Ok(None) };
            let given = ["given_name", "family_name"]
                .iter()
                .filter_map(|k| found.claims.get(*k).and_then(Value::as_str))
                .filter(|part| !js::trim(part).is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let name = match found.claims.get("name").and_then(Value::as_str).map(js::trim).filter(|n| !n.is_empty()) {
                Some(name) => Some(name.to_owned()),
                None if given.is_empty() => None,
                None => Some(given),
            };
            let verified = provider != SocialProvider::Microsoft && found.claims.get("email_verified") == Some(&Value::Bool(true));
            Ok(Some(ExternalPerson { email: normal_email(email), name, verified }))
        }
        .await)
    }

    async fn social_providers(&self, host: &str) -> Optional<Vec<SocialProvider>> {
        some(async {
            let Some(w) = self.place(host).await? else { return Ok(Vec::new()) };
            if self.social_host(host) && !self.ensure_social(&w.at).await {
                return Ok(Vec::new());
            }
            let listed = self.call(&w.at, "POST", "/admin/v1/idps/templates/_search", Some(json!({}))).await?;
            let types: Vec<String> = listed
                .get("result")
                .and_then(Value::as_array)
                .map(|all| all.iter().map(|p| js::to_lower(p.get("type").and_then(Value::as_str).unwrap_or(""))).collect())
                .unwrap_or_default();
            Ok([SocialProvider::Google, SocialProvider::Microsoft, SocialProvider::Apple]
                .into_iter()
                .filter(|p| {
                    let wanted = if *p == SocialProvider::Microsoft { "azure" } else { p.as_str() };
                    types.iter().any(|t| t.contains(wanted))
                })
                .collect())
        }
        .await)
    }

    async fn start_external(&self, host: &str, provider: &str, success: &str, failure: &str) -> Optional<Option<String>> {
        some(async {
            let Some(w) = self.social_place(host).await? else { return Ok(None) };
            let Some(idp) = self.identity_provider(&w.at, provider).await? else { return Ok(None) };
            let body = json!({ "idpId": idp.id, "urls": { "successUrl": success, "failureUrl": failure } });
            let started = self.options.zitadel.call(Some(host), "POST", "/v2/idp_intents", Some(&body), Extra { org: None, public_host: Some(host) }).await?;
            Ok(started.get("authUrl").and_then(Value::as_str).map(str::to_owned))
        }
        .await)
    }

    async fn start_passkey(&self, host: &str, email: &str) -> Optional<Option<PasskeyStart>> {
        some(async {
            let Some(w) = self.place(host).await? else { return Ok(None) };
            let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(None) };
            let body = json!({ "domain": without_port(host), "authenticator": "PASSKEY_AUTHENTICATOR_UNSPECIFIED" });
            let started = self.call(&w.at, "POST", &format!("/v2/users/{}/passkeys", user_id_of(&user)), Some(body)).await?;
            Ok(Some(PasskeyStart { passkey_id: js_string(started.get("passkeyId")), options: started.get("publicKeyCredentialCreationOptions").cloned().unwrap_or(Value::Null) }))
        }
        .await)
    }

    async fn add_passkey(&self, host: &str, email: &str, registration: &Value) -> SignInResult<bool> {
        let Some(w) = self.place(host).await? else { return Ok(false) };
        let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(false) };
        let (Some(passkey_id), Some(credential)) = (registration.get("passkeyId").and_then(Value::as_str), registration.get("credential")) else { return Ok(false) };
        let body = json!({ "publicKeyCredential": credential, "passkeyName": "Passkey" });
        match self.call(&w.at, "POST", &format!("/v2/users/{}/passkeys/{}", user_id_of(&user), urlencoding_component(passkey_id)), Some(body)).await {
            Ok(_) => Ok(true),
            Err(fail) if refused(&fail) => Ok(false),
            Err(fail) => Err(fail.into()),
        }
    }

    async fn start_passkey_check(&self, host: &str, email: &str) -> Optional<Option<PasskeyCheck>> {
        some(async {
            let Some(w) = self.place(host).await? else { return Ok(None) };
            let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(None) };
            let extra = json!({ "challenges": { "webAuthN": { "domain": without_port(host), "userVerificationRequirement": "USER_VERIFICATION_REQUIREMENT_REQUIRED" } } });
            let Some(made) = self.core.session(&w.at, &user_id_of(&user), json!({}), extra).await?.made() else { return Ok(None) };
            let challenge = path(&made, &["challenges", "webAuthN", "publicKeyCredentialRequestOptions"]).cloned().unwrap_or(Value::Null);
            let triple = json!([made.get("sessionId").cloned().unwrap_or(Value::Null), made.get("sessionToken").cloned().unwrap_or(Value::Null), host]);
            let handle = b64url(madops_base_core::json::stringify(&triple).as_bytes());
            let session = match &self.options.seal_key {
                None => handle,
                Some(key) => format!("{handle}.{}", seal(key, &handle)),
            };
            Ok(Some(PasskeyCheck { session, options: challenge }))
        }
        .await)
    }

    async fn check_passkey(&self, host: &str, email: &str, assertion: &Value) -> SignInResult<bool> {
        Ok(self.passkey_checked(host, email, assertion).await?)
    }

    async fn auth_request(&self, host: &str, id: &str) -> Optional<Option<PendingSignIn>> {
        some(async {
            match self.place(host).await? {
                None => Ok(None),
                Some(w) => self.core.waiting(&w.at, id).await,
            }
        }
        .await)
    }

    async fn finish_sign_in(&self, host: &str, id: &str, email: &str) -> Optional<Option<String>> {
        some(async {
            match self.place(host).await? {
                None => Ok(None),
                Some(w) => self.core.finish(&w.at, &w.org, id, email).await,
            }
        }
        .await)
    }

    async fn finish_sign_in_vouched(&self, host: &str, id: &str, email: &str) -> Optional<Option<String>> {
        some(async {
            let Some(w) = self.place(host).await? else { return Ok(None) };
            let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(None) };
            if !self.core.otp_email_session(&w.at, &w.org, email, &user_id_of(&user)).await? {
                return Ok(None);
            }
            self.core.finish(&w.at, &w.org, id, email).await
        }
        .await)
    }
}

pub struct ZitadelMemberPasswords {
    core: Core,
    instances: Arc<dyn Instances>,
    portal_clients: Arc<dyn PortalClients>,
}

pub fn zitadel_member_passwords(
    zitadel: Arc<ZitadelClient>,
    instances: Arc<dyn Instances>,
    portal_clients: Arc<dyn PortalClients>,
    floor_ms: Option<i64>,
    clock: SharedClock,
) -> ZitadelMemberPasswords {
    ZitadelMemberPasswords { core: Core::new(zitadel, clock, floor_ms), instances, portal_clients }
}

impl ZitadelMemberPasswords {
    async fn place(&self, place: &PortalPlace) -> Result<Where, Fail> {
        Ok(Where { at: instance_host(&place.account_id), org: self.instances.portal_org(&place.account_id, &place.portal_id).await? })
    }

    pub async fn set_password(&self, place: &PortalPlace, email: &str, password: &str) -> Result<String, Fail> {
        let w = self.place(place).await?;
        let address = normal_email(email);
        let name = address.split('@').next().filter(|n| !n.is_empty()).unwrap_or(&address).to_owned();
        let user_id = person_id(&w.org, &address);
        let body = json!({
            "userId": user_id,
            "organization": { "orgId": w.org },
            "username": address,
            "profile": { "givenName": name, "familyName": name },
            "email": { "email": address, "isVerified": true },
            "password": { "password": password, "changeRequired": false },
        });
        match self.core.call(&w.at, "POST", "/v2/users/human", Some(body)).await {
            Ok(_) => return Ok(user_id),
            Err(Fail::Zitadel(e)) if e.already_exists() => {}
            Err(other) => return Err(other),
        }
        let Some(existing) = self.core.person(&w.at, &w.org, &address).await? else {
            return Err(Fail::other(format!("{address} exists in the portal's sign-in but could not be read")));
        };
        let existing_id = user_id_of(&existing);
        self.core.call(&w.at, "POST", &format!("/v2/users/{existing_id}/password"), Some(json!({ "newPassword": { "password": password, "changeRequired": false } }))).await?;
        Ok(existing_id)
    }

    pub async fn check_password(&self, place: &PortalPlace, email: &str, password: &str) -> Result<Option<String>, Fail> {
        let work = async {
            let w = self.place(place).await?;
            let mut user_id = person_id(&w.org, email);
            let mut made = self.core.session(&w.at, &user_id, json!({ "password": { "password": password } }), json!({})).await?;
            if matches!(made, Session::Missing) {
                let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(None) };
                user_id = user_id_of(&user);
                made = self.core.session(&w.at, &user_id, json!({ "password": { "password": password } }), json!({})).await?;
            }
            let Some(made) = made.made() else { return Ok(None) };
            self.core.hold_made(&w.org, email, &w.at, &made, user_id.clone()).await?;
            Ok(Some(user_id))
        };
        self.core.at_least(self.core.now(), work).await
    }

    pub async fn end_sessions(&self, account_id: &str, subject: &str) -> Result<(), Fail> {
        let at = instance_host(account_id);
        let listed = self.core.call(&at, "POST", "/v2/sessions/search", Some(json!({ "queries": [{ "userIdQuery": { "id": subject } }] }))).await?;
        for found in listed.get("sessions").and_then(Value::as_array).cloned().unwrap_or_default() {
            swallow_refused(self.core.call(&at, "DELETE", &format!("/v2/sessions/{}", js_string(found.get("id"))), Some(json!({}))).await)?;
        }
        Ok(())
    }

    pub async fn finish_sign_in(&self, place: &PortalPlace, id: &str, email: &str, proof_link: bool) -> Result<Option<String>, Fail> {
        let w = self.place(place).await?;
        let Some(request) = self.core.waiting(&w.at, id).await? else { return Ok(None) };
        if !self.portal_clients.portal_client(&place.account_id, &place.brand_id, &request.client_id).await? {
            return Ok(None);
        }
        if proof_link {
            let Some(user) = self.core.person(&w.at, &w.org, email).await? else { return Ok(None) };
            if !self.core.otp_email_session(&w.at, &w.org, email, &user_id_of(&user)).await? {
                return Ok(None);
            }
        }
        self.core.finish(&w.at, &w.org, id, email).await
    }
}
