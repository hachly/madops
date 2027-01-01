// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_shared::js;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::jwt::{KeyError, VerifyKey};

pub type JsonObject = Map<String, Value>;

#[async_trait]
pub trait OidcProvider: Send + Sync {
    async fn key(&self, issuer: &str, header: &JsonObject) -> Result<VerifyKey, KeyError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SocialProvider {
    Google,
    Microsoft,
    Apple,
}

impl SocialProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Microsoft => "microsoft",
            Self::Apple => "apple",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "google" => Some(Self::Google),
            "microsoft" => Some(Self::Microsoft),
            "apple" => Some(Self::Apple),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecondFactor {
    Passed,
    Wrong,
    Paused,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct CheckedSession {
    pub id: String,
    pub token: String,
    pub user_id: String,
}

pub struct ExternalSignIn {
    pub email: String,
    pub session: Option<CheckedSession>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersonName {
    pub first_name: String,
    pub last_name: String,
    pub display_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasskeysToRemove {
    One { passkey_id: String },
    AllBut { keep: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalProvider {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalPerson {
    pub email: String,
    pub name: Option<String>,
    pub verified: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingSignIn {
    pub client_id: String,
    pub redirect_uri: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PasskeyCheck {
    pub session: String,
    pub options: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PasskeyStart {
    pub passkey_id: String,
    pub options: Value,
}

pub fn password_too_long(password: &str) -> Option<&'static str> {
    (password.len() > 72).then_some("Choose a shorter password: at most 72 letters, or 24 outside the Latin alphabet.")
}

#[derive(Debug)]
pub enum SignInError {
    Refused(SignInRefusal),
    Failed(Error),
}

impl From<Error> for SignInError {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

impl From<SignInRefusal> for SignInError {
    fn from(refusal: SignInRefusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<SignInError> for Error {
    fn from(error: SignInError) -> Self {
        match error {
            SignInError::Refused(refusal) => Error::other(refusal.0),
            SignInError::Failed(error) => error,
        }
    }
}

impl std::fmt::Display for SignInError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(refusal) => write!(f, "{refusal}"),
            Self::Failed(error) => write!(f, "{error}"),
        }
    }
}

pub type SignInResult<T> = Result<T, SignInError>;
pub type Optional<T> = Option<SignInResult<T>>;

#[async_trait]
pub trait PasswordService: Send + Sync {
    async fn check_password(&self, host: &str, email: &str, password: &str) -> SignInResult<Option<CheckedSession>>;
    async fn add_person(&self, host: &str, email: &str, password: &str) -> SignInResult<String>;
    async fn add_person_of(&self, _account_id: &str, _email: &str, _password: &str) -> Optional<String> {
        None
    }
    async fn remove_person(&self, host: &str, email: &str) -> SignInResult<()>;
    async fn end_sessions(&self, _host: &str, _email: &str) -> Optional<()> {
        None
    }
    async fn set_active(&self, _host: &str, _email: &str, _active: bool) -> Optional<()> {
        None
    }
    async fn set_name(&self, _host: &str, _email: &str, _name: &PersonName) -> Optional<()> {
        None
    }
    async fn add_authenticator(&self, host: &str, email: &str) -> SignInResult<String>;
    async fn add_recovery_codes(&self, host: &str, email: &str) -> SignInResult<Vec<String>>;
    async fn check_second_factor(&self, host: &str, email: &str, code: &str, session: Option<&mut CheckedSession>) -> SignInResult<SecondFactor>;
    async fn remove_authenticator(&self, _host: &str, _email: &str) -> Optional<()> {
        None
    }
    async fn remove_recovery_codes(&self, _host: &str, _email: &str) -> Optional<()> {
        None
    }
    async fn remove_passkeys(&self, _host: &str, _email: &str, _which: &PasskeysToRemove) -> Optional<()> {
        None
    }
    async fn add_identity_provider(&self, host: &str, provider: &ExternalProvider) -> SignInResult<String>;
    async fn sign_in_externally(&self, host: &str, provider: &str, code: &str) -> SignInResult<Option<ExternalSignIn>>;
    async fn link_external(&self, host: &str, email: &str, provider: SocialProvider, code: &str) -> SignInResult<bool>;
    async fn identify_externally(&self, _host: &str, _provider: SocialProvider, _code: &str) -> Optional<Option<ExternalPerson>> {
        None
    }
    async fn social_providers(&self, _host: &str) -> Optional<Vec<SocialProvider>> {
        None
    }
    async fn start_external(&self, _host: &str, _provider: &str, _success: &str, _failure: &str) -> Optional<Option<String>> {
        None
    }
    async fn start_passkey_check(&self, _host: &str, _email: &str) -> Optional<Option<PasskeyCheck>> {
        None
    }
    async fn start_passkey(&self, _host: &str, _email: &str) -> Optional<Option<PasskeyStart>> {
        None
    }
    async fn add_passkey(&self, host: &str, email: &str, registration: &Value) -> SignInResult<bool>;
    async fn check_passkey(&self, host: &str, email: &str, assertion: &Value) -> SignInResult<Option<CheckedSession>>;
    async fn refuse(&self, _host: &str) -> Optional<()> {
        None
    }
    async fn auth_request(&self, _host: &str, _id: &str) -> Optional<Option<PendingSignIn>> {
        None
    }
    async fn finish_sign_in(&self, _host: &str, _id: &str, _session: &CheckedSession) -> Optional<Option<String>> {
        None
    }
    async fn finish_sign_in_vouched(&self, _host: &str, _id: &str, _email: &str) -> Optional<Option<String>> {
        None
    }
}

fn audience_list(aud: Option<&Value>) -> Vec<&str> {
    match aud {
        Some(Value::String(one)) => vec![one.as_str()],
        Some(Value::Array(many)) => many.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

pub fn issued_to(claims: &JsonObject, client_id: &str) -> bool {
    let aud = audience_list(claims.get("aud"));
    if client_id.is_empty() || !aud.contains(&client_id) {
        return false;
    }
    match claims.get("azp") {
        Some(azp) => azp.as_str() == Some(client_id),
        None if aud.len() > 1 => false,
        None => true,
    }
}

pub fn normal_email_domain(domain: &str) -> String {
    let lower = js::to_lower(js::trim(domain));
    let lower = lower.strip_prefix('@').unwrap_or(&lower);
    lower.strip_suffix('.').unwrap_or(lower).to_owned()
}

pub fn in_email_domains<S: AsRef<str>>(email: &str, domains: &[S]) -> bool {
    let Some(at) = email.rfind('@') else { return false };
    if at < 1 || at == email.len() - 1 {
        return false;
    }
    let domain = normal_email_domain(&email[at + 1..]);
    domains.iter().any(|d| normal_email_domain(d.as_ref()) == domain && !domain.is_empty())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInRefusal(pub String);

impl std::fmt::Display for SignInRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SignInRefusal {}

pub fn issuer_for_host(host: &str) -> String {
    format!("https://{host}")
}

pub const PROTECTED_RESOURCE_PATHS: &[&str] = &["/.well-known/oauth-protected-resource", "/.well-known/oauth-protected-resource/mcp"];

pub fn protected_resource_metadata(host: &str, resource_name: Option<&str>, tools: Option<&str>) -> Value {
    let issuer = issuer_for_host(host);
    let surface = match tools {
        Some(t @ ("lean" | "code")) => format!("?tools={t}"),
        _ => String::new(),
    };
    let mut out = json!({
        "resource": format!("{issuer}/mcp{surface}"),
        "authorization_servers": [issuer],
        "bearer_methods_supported": ["header"],
        "scopes_supported": ["openid", "profile", "email", "offline_access"],
    });
    if let (Some(name), Some(map)) = (resource_name, out.as_object_mut()) {
        map.insert("resource_name".into(), Value::String(name.to_owned()));
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInEndpoints {
    pub issuer: String,
    pub authorization: String,
    pub token: String,
    pub keys: String,
    pub discovery: String,
}

pub fn sign_in_endpoints(host: &str) -> SignInEndpoints {
    let issuer = issuer_for_host(host);
    SignInEndpoints {
        authorization: format!("{issuer}/oauth/v2/authorize"),
        token: format!("{issuer}/oauth/v2/token"),
        keys: format!("{issuer}/oauth/v2/keys"),
        discovery: format!("{issuer}/.well-known/openid-configuration"),
        issuer,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppClient {
    pub host: String,
    pub client_id: String,
    pub name: String,
    pub secret_hash: String,
    pub redirect_uris: Vec<String>,
}

#[async_trait]
pub trait AppClientService: Send + Sync {
    async fn put(&self, client: &AppClient) -> Result<Option<String>, Error>;
    async fn remove(&self, host: &str, client_id: &str) -> Result<(), Error>;
}
