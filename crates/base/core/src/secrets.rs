// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rand::RngExt;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::db::{Db, Row};
use crate::error::Error;
use crate::json::stringify;
use crate::params;

const VERSION: u8 = 1;
const NONCE: usize = 12;
const TAG: usize = 16;
const KEY_BYTES: usize = 32;
const MAX_VALUE_BYTES: usize = 64 * 1024;
const CACHE_LIMIT: usize = 10_000;
const DEVELOPMENT_KEY_ID: &str = "local-development";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretIntegrityError(pub String);

impl std::fmt::Display for SecretIntegrityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<SecretIntegrityError> for Error {
    fn from(error: SecretIntegrityError) -> Self {
        Error::Other(error.0)
    }
}

#[async_trait]
pub trait MasterKey: Send + Sync {
    fn id(&self) -> &str;
    async fn wrap(&self, data_key: &[u8], context: &[u8]) -> Result<Vec<u8>, Error>;
    async fn unwrap(&self, wrapped: &[u8], context: &[u8]) -> Result<Vec<u8>, Error>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretUse {
    pub action: &'static str,
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub secret_id: String,
    pub purpose: String,
}

#[derive(Clone, Default)]
pub struct SecretsConfig {
    pub masters: Vec<Arc<dyn MasterKey>>,
    pub retired: Vec<Arc<dyn MasterKey>>,
    pub cache_ms: Option<u64>,
    pub on_use: Option<Arc<dyn Fn(&SecretUse) + Send + Sync>>,
}

fn random_bytes(n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    rand::rng().fill(&mut out[..]);
    out
}

fn seal_bytes(key: &[u8], plaintext: &[u8], context: &[u8]) -> Result<Vec<u8>, Error> {
    let mut nonce = [0u8; NONCE];
    rand::rng().fill(&mut nonce[..]);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| Error::other("a data key is 32 bytes"))?;
    let mut body = plaintext.to_vec();
    let tag: [u8; TAG] = cipher.encrypt_in_place_detached(&Nonce::from(nonce), context, &mut body).map_err(|_| Error::other("a value did not seal"))?.into();
    let mut out = Vec::with_capacity(1 + NONCE + TAG + body.len());
    out.push(VERSION);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&tag);
    out.extend_from_slice(&body);
    Ok(out)
}

fn open_bytes(key: &[u8], sealed: &[u8], context: &[u8]) -> Result<Vec<u8>, SecretIntegrityError> {
    if sealed.len() <= 1 + NONCE + TAG || sealed[0] != VERSION {
        return Err(SecretIntegrityError("a sealed value has an unknown format".into()));
    }
    let wrong = || SecretIntegrityError("a sealed value does not open with its key, place and purpose".into());
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| wrong())?;
    let mut body = sealed[1 + NONCE + TAG..].to_vec();
    let nonce: [u8; NONCE] = sealed[1..=NONCE].try_into().map_err(|_| wrong())?;
    let tag: [u8; TAG] = sealed[1 + NONCE..1 + NONCE + TAG].try_into().map_err(|_| wrong())?;
    cipher.decrypt_in_place_detached(&Nonce::from(nonce), context, &mut body, &Tag::from(tag)).map_err(|_| wrong())?;
    Ok(body)
}

struct LocalMasterKey {
    id: String,
    key: Vec<u8>,
}

#[async_trait]
impl MasterKey for LocalMasterKey {
    fn id(&self) -> &str {
        &self.id
    }
    async fn wrap(&self, data_key: &[u8], context: &[u8]) -> Result<Vec<u8>, Error> {
        seal_bytes(&self.key, data_key, context)
    }
    async fn unwrap(&self, wrapped: &[u8], context: &[u8]) -> Result<Vec<u8>, Error> {
        Ok(open_bytes(&self.key, wrapped, context)?)
    }
}

fn is_key_slug(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b[1..].iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-'))
}

pub fn local_master_key_bytes(key: &[u8], id: &str) -> Result<Arc<dyn MasterKey>, Error> {
    if key.len() != KEY_BYTES {
        return Err(Error::other(format!("a local master key is {KEY_BYTES} bytes")));
    }
    if !is_key_slug(id) {
        return Err(Error::other(format!("a local master key's id is a short slug, got {}", stringify(&Value::String(id.to_owned())))));
    }
    Ok(Arc::new(LocalMasterKey { id: id.to_owned(), key: key.to_vec() }))
}

pub fn local_master_key(base64_key: &str, id: &str) -> Result<Arc<dyn MasterKey>, Error> {
    let bytes = STANDARD.decode(base64_key.trim()).unwrap_or_default();
    local_master_key_bytes(&bytes, id)
}

fn development_master_key() -> Arc<dyn MasterKey> {
    let key = Sha256::digest(b"mados development secrets: never for production");
    Arc::new(LocalMasterKey { id: DEVELOPMENT_KEY_ID.to_owned(), key: key.to_vec() })
}

pub type AccessToken = Arc<dyn Fn() -> futures_lite::BoxFuture<Result<String, Error>> + Send + Sync>;

mod futures_lite {
    pub type BoxFuture<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>;
}

struct CloudKmsMasterKey {
    id: String,
    key_name: String,
    token: AccessToken,
    client: reqwest::Client,
}

impl CloudKmsMasterKey {
    async fn call(&self, verb: &str, body: Value, field: &str) -> Result<Vec<u8>, Error> {
        let token = (self.token)().await?;
        let response = self
            .client
            .post(format!("https://cloudkms.googleapis.com/v1/{}:{verb}", self.key_name))
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(stringify(&body))
            .send()
            .await
            .map_err(|e| Error::other(e.to_string()))?;
        if !response.status().is_success() {
            return Err(Error::other(format!("Cloud KMS {verb} with {} answered {}", self.key_name, response.status().as_u16())));
        }
        let out: Value = response.json().await.map_err(|e| Error::other(e.to_string()))?;
        let Some(value) = out.get(field).and_then(Value::as_str) else {
            return Err(Error::other(format!("Cloud KMS {verb} answered no {field}")));
        };
        Ok(STANDARD.decode(value).unwrap_or_default())
    }
}

#[async_trait]
impl MasterKey for CloudKmsMasterKey {
    fn id(&self) -> &str {
        &self.id
    }
    async fn wrap(&self, data_key: &[u8], context: &[u8]) -> Result<Vec<u8>, Error> {
        let mut body = Map::new();
        body.insert("plaintext".into(), Value::String(STANDARD.encode(data_key)));
        body.insert("additionalAuthenticatedData".into(), Value::String(STANDARD.encode(context)));
        self.call("encrypt", Value::Object(body), "ciphertext").await
    }
    async fn unwrap(&self, wrapped: &[u8], context: &[u8]) -> Result<Vec<u8>, Error> {
        let mut body = Map::new();
        body.insert("ciphertext".into(), Value::String(STANDARD.encode(wrapped)));
        body.insert("additionalAuthenticatedData".into(), Value::String(STANDARD.encode(context)));
        self.call("decrypt", Value::Object(body), "plaintext").await
    }
}

fn is_kms_key_name(name: &str) -> bool {
    let parts: Vec<&str> = name.split('/').collect();
    parts.len() == 8
        && parts[0] == "projects"
        && parts[2] == "locations"
        && parts[4] == "keyRings"
        && parts[6] == "cryptoKeys"
        && [1, 3, 5, 7].iter().all(|&i| !parts[i].is_empty())
}

pub fn cloud_kms_master_key(key_name: &str, access_token: AccessToken) -> Result<Arc<dyn MasterKey>, Error> {
    if !is_kms_key_name(key_name) {
        return Err(Error::other(format!("not a Cloud KMS crypto key name: {key_name}")));
    }
    Ok(Arc::new(CloudKmsMasterKey { id: format!("gcp-kms:{key_name}"), key_name: key_name.to_owned(), token: access_token, client: reqwest::Client::new() }))
}

pub fn metadata_access_token() -> AccessToken {
    let cached: Arc<Mutex<Option<(String, Instant)>>> = Arc::new(Mutex::new(None));
    let client = reqwest::Client::new();
    Arc::new(move || {
        let cached = cached.clone();
        let client = client.clone();
        Box::pin(async move {
            if let Some((token, until)) = cached.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() {
                if until > Instant::now() {
                    return Ok(token);
                }
            }
            let response = client
                .get("http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token")
                .header("Metadata-Flavor", "Google")
                .send()
                .await
                .map_err(|e| Error::other(e.to_string()))?;
            if !response.status().is_success() {
                return Err(Error::other(format!("the metadata server answered {} for an access token", response.status().as_u16())));
            }
            let out: Value = response.json().await.map_err(|e| Error::other(e.to_string()))?;
            let Some(token) = out.get("access_token").and_then(Value::as_str).map(str::to_owned) else {
                return Err(Error::other("the metadata server answered no access token"));
            };
            let seconds = out.get("expires_in").and_then(Value::as_f64).unwrap_or(300.0);
            let until = Instant::now() + Duration::from_secs_f64((seconds - 60.0).max(0.0));
            *cached.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((token.clone(), until));
            Ok(token)
        })
    })
}

fn list(value: Option<&str>) -> Vec<String> {
    value.unwrap_or("").split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

fn local_keys(value: Option<&str>, name: &str) -> Result<Vec<Arc<dyn MasterKey>>, Error> {
    list(value)
        .into_iter()
        .map(|entry| {
            let at = entry.find(':').map_or(-1, |i| entry[..i].encode_utf16().count() as i64);
            if at < 1 {
                return Err(Error::other(format!("{name} lists keys as <id>:<base64 of 32 bytes>, separated by commas")));
            }
            let split = entry.find(':').unwrap_or(0);
            local_master_key(&entry[split + 1..], &entry[..split])
        })
        .collect()
}

pub fn secrets_config_from_env(env: &dyn Fn(&str) -> Option<String>) -> Result<SecretsConfig, Error> {
    let token = metadata_access_token();
    let kms = |names: Option<String>| -> Result<Vec<Arc<dyn MasterKey>>, Error> { list(names.as_deref()).iter().map(|name| cloud_kms_master_key(name, token.clone())).collect() };
    let mut masters = kms(env("MADOS_SECRETS_KMS_KEYS"))?;
    masters.extend(local_keys(env("MADOS_SECRETS_KEYS").as_deref(), "MADOS_SECRETS_KEYS")?);
    let mut retired = kms(env("MADOS_SECRETS_RETIRED_KMS_KEYS"))?;
    retired.extend(local_keys(env("MADOS_SECRETS_RETIRED_KEYS").as_deref(), "MADOS_SECRETS_RETIRED_KEYS")?);
    if masters.is_empty() {
        if env("NODE_ENV").as_deref() == Some("production") {
            return Err(Error::other("no master key for the secrets store: set MADOS_SECRETS_KMS_KEYS (Cloud KMS) or MADOS_SECRETS_KEYS (local keys)"));
        }
        masters.push(development_master_key());
    }
    Ok(SecretsConfig { masters, retired, cache_ms: None, on_use: None })
}

static CONFIGURED: RwLock<Option<SecretsConfig>> = RwLock::new(None);
static CACHE: Mutex<Option<HashMap<String, (Vec<u8>, Instant)>>> = Mutex::new(None);

pub fn configure_secrets(config: SecretsConfig) -> Result<(), Error> {
    let mut ids: Vec<&str> = config.masters.iter().chain(config.retired.iter()).map(|m| m.id()).collect();
    if config.masters.is_empty() {
        return Err(Error::other("the secrets store needs at least one master key"));
    }
    let count = ids.len();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() != count {
        return Err(Error::other("two master keys share an id"));
    }
    *CONFIGURED.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(config);
    *CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    Ok(())
}

fn settings() -> Result<SecretsConfig, Error> {
    let existing = CONFIGURED.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    let config = match existing {
        Some(config) => config,
        None => {
            let config = secrets_config_from_env(&|name| std::env::var(name).ok())?;
            *CONFIGURED.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(config.clone());
            config
        }
    };
    if std::env::var("NODE_ENV").as_deref() == Ok("production") && config.masters.iter().any(|m| m.id() == DEVELOPMENT_KEY_ID) {
        return Err(Error::other("the development master key is never used in production"));
    }
    Ok(config)
}

struct DataKeyRow {
    id: String,
    account_id: String,
    sub_account_id: Option<String>,
    wraps: Map<String, Value>,
}

fn place_of(account_id: &str, sub_account_id: Option<&str>) -> String {
    match sub_account_id {
        None => format!("account:{account_id}"),
        Some(sub) => format!("sub-account:{sub}"),
    }
}

fn key_context(place: &str, key_id: &str) -> Vec<u8> {
    format!("mados/data-key/1|{place}|{key_id}").into_bytes()
}

fn secret_context(place: &str, purpose: &str, secret_id: &str) -> Vec<u8> {
    format!("mados/secret/1|{place}|{purpose}|{secret_id}").into_bytes()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

async fn unwrap_data_key(row: &DataKeyRow) -> Result<Vec<u8>, Error> {
    let config = settings()?;
    let cache_key = format!("{}|{}", row.id, hex(&Sha256::digest(stringify(&Value::Object(row.wraps.clone())).as_bytes())));
    if let Some((key, until)) = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().and_then(|c| c.get(&cache_key).cloned()) {
        if until > Instant::now() {
            return Ok(key);
        }
    }
    let context = key_context(&place_of(&row.account_id, row.sub_account_id.as_deref()), &row.id);
    let mut failure = Error::from(SecretIntegrityError(format!("no master key configured here holds data key {}", row.id)));
    for master in config.masters.iter().chain(config.retired.iter()) {
        let Some(wrapped) = row.wraps.get(master.id()).and_then(Value::as_str) else { continue };
        let attempt = async {
            let key = master.unwrap(&STANDARD.decode(wrapped).unwrap_or_default(), &context).await?;
            if key.len() != KEY_BYTES {
                return Err(Error::from(SecretIntegrityError(format!("data key {} is not {KEY_BYTES} bytes", row.id))));
            }
            Ok(key)
        };
        match attempt.await {
            Ok(key) => {
                let mut cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let cache = cache.get_or_insert_with(HashMap::new);
                if cache.len() >= CACHE_LIMIT {
                    if let Some(first) = cache.keys().next().cloned() {
                        cache.remove(&first);
                    }
                }
                cache.insert(cache_key, (key.clone(), Instant::now() + Duration::from_millis(config.cache_ms.unwrap_or(5 * 60_000))));
                return Ok(key);
            }
            Err(error) => failure = error,
        }
    }
    Err(failure)
}

async fn wrap_all(key: &[u8], context: &[u8]) -> Result<Map<String, Value>, Error> {
    let mut wraps = Map::new();
    for master in settings()?.masters {
        wraps.insert(master.id().to_owned(), Value::String(STANDARD.encode(master.wrap(key, context).await?)));
    }
    Ok(wraps)
}

fn data_key_row(row: &Row) -> DataKeyRow {
    DataKeyRow {
        id: row.string("id"),
        account_id: row.string("account_id"),
        sub_account_id: row.str("sub_account_id"),
        wraps: row.value("wraps").as_object().cloned().unwrap_or_default(),
    }
}

async fn current_data_key(db: &Db, account_id: &str, sub_account_id: Option<&str>) -> Result<(String, Vec<u8>), Error> {
    let select = || async {
        db.query_opt(
            "SELECT id::text, account_id::text, sub_account_id::text, wraps FROM secrets.data_keys
       WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND retired_at IS NULL",
            params![account_id, sub_account_id],
        )
        .await
    };
    let mut row = select().await?;
    if row.is_none() {
        let id = uuid::Uuid::new_v4().to_string();
        let key = random_bytes(KEY_BYTES);
        let wraps = wrap_all(&key, &key_context(&place_of(account_id, sub_account_id), &id)).await?;
        db.query(
            "INSERT INTO secrets.data_keys (account_id, sub_account_id, id, wraps) VALUES ($1, $2, $3, $4)
       ON CONFLICT (account_id, sub_account_id) WHERE retired_at IS NULL DO NOTHING",
            params![account_id, sub_account_id, id.as_str(), stringify(&Value::Object(wraps))],
        )
        .await?;
        row = select().await?;
        if row.is_none() {
            return Err(Error::other("the data key vanished as it was made"));
        }
    }
    let row = data_key_row(&row.unwrap_or_else(|| unreachable!()));
    let key = unwrap_data_key(&row).await?;
    Ok((row.id, key))
}

fn is_purpose(purpose: &str) -> bool {
    let mut parts = purpose.split('.');
    let Some(head) = parts.next() else { return false };
    let hb = head.as_bytes();
    let head_ok = !hb.is_empty() && hb[0].is_ascii_lowercase() && hb.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-');
    let rest: Vec<&str> = parts.collect();
    head_ok && !rest.is_empty() && rest.iter().all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'))
}

fn check_purpose(purpose: &str) -> Result<(), Error> {
    if !is_purpose(purpose) || purpose.encode_utf16().count() > 64 {
        return Err(Error::other(format!("a secret's purpose looks like \"<module>.<what>\", got {}", stringify(&Value::String(purpose.to_owned())))));
    }
    Ok(())
}

async fn tenant_of(db: &Db) -> Result<(String, Option<String>), Error> {
    let row = db.query_opt("SELECT tenancy.account_id()::text AS account_id, tenancy.sub_account_id()::text AS sub_account_id", &[]).await?;
    match row.as_ref().and_then(|r| r.str("account_id")) {
        Some(account) if !account.is_empty() => Ok((account, row.and_then(|r| r.str("sub_account_id")))),
        _ => Err(Error::other("secrets are kept and read inside a tenant transaction")),
    }
}

fn heard(usage: SecretUse) {
    if let Ok(config) = settings() {
        if let Some(on_use) = config.on_use {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_use(&usage)));
        }
    }
}

#[derive(Clone, Debug)]
pub struct SealedSecret {
    pub secret_id: String,
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub purpose: String,
    pub sealed: Vec<u8>,
    pub data_key_id: String,
    pub data_key_sub_account_id: Option<String>,
    pub data_key_wraps: Map<String, Value>,
}

pub async fn open_sealed_secret(secret: &SealedSecret, purpose: &str) -> Result<String, Error> {
    if secret.purpose != purpose {
        return Err(SecretIntegrityError(format!("secret {} is kept for {}, not {purpose}", secret.secret_id, secret.purpose)).into());
    }
    if secret.data_key_sub_account_id != secret.sub_account_id {
        return Err(SecretIntegrityError(format!("secret {} is sealed with another place's key", secret.secret_id)).into());
    }
    let key = unwrap_data_key(&DataKeyRow {
        id: secret.data_key_id.clone(),
        account_id: secret.account_id.clone(),
        sub_account_id: secret.data_key_sub_account_id.clone(),
        wraps: secret.data_key_wraps.clone(),
    })
    .await?;
    let plain = open_bytes(&key, &secret.sealed, &secret_context(&place_of(&secret.account_id, secret.sub_account_id.as_deref()), &secret.purpose, &secret.secret_id))?;
    heard(SecretUse { action: "get", account_id: secret.account_id.clone(), sub_account_id: secret.sub_account_id.clone(), secret_id: secret.secret_id.clone(), purpose: purpose.to_owned() });
    Ok(String::from_utf8_lossy(&plain).into_owned())
}

const SELECT_SEALED: &str = "SELECT s.id::text, s.account_id::text, s.sub_account_id::text, s.purpose, s.sealed,
                              k.id::text AS data_key_id, k.sub_account_id::text AS key_sub_account_id, k.wraps
                       FROM secrets.secrets s JOIN secrets.data_keys k ON k.account_id = s.account_id AND k.id = s.data_key_id";

fn bytes_of(value: &Value) -> Vec<u8> {
    value.get("data").and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_u64).map(|b| b as u8).collect()).unwrap_or_default()
}

fn sealed_of(row: &Row) -> SealedSecret {
    SealedSecret {
        secret_id: row.string("id"),
        account_id: row.string("account_id"),
        sub_account_id: row.str("sub_account_id"),
        purpose: row.string("purpose"),
        sealed: bytes_of(&row.value("sealed")),
        data_key_id: row.string("data_key_id"),
        data_key_sub_account_id: row.str("key_sub_account_id"),
        data_key_wraps: row.value("wraps").as_object().cloned().unwrap_or_default(),
    }
}

async fn seal_into(db: &Db, account_id: &str, sub_account_id: Option<&str>, purpose: &str, value: &str) -> Result<String, Error> {
    check_value(value)?;
    let (key_id, key) = current_data_key(db, account_id, sub_account_id).await?;
    let id = uuid::Uuid::new_v4().to_string();
    let sealed = seal_bytes(&key, value.as_bytes(), &secret_context(&place_of(account_id, sub_account_id), purpose, &id))?;
    db.query(
        "INSERT INTO secrets.secrets (account_id, sub_account_id, id, purpose, data_key_id, sealed) VALUES ($1, $2, $3, $4, $5, $6)",
        params![account_id, sub_account_id, id.as_str(), purpose, key_id.as_str(), crate::db::Param::bytea(&sealed)],
    )
    .await?;
    Ok(id)
}

fn check_value(value: &str) -> Result<(), Error> {
    if value.is_empty() {
        return Err(Error::other("a secret is a non-empty string"));
    }
    if value.len() > MAX_VALUE_BYTES {
        return Err(Error::other(format!("a secret is at most {MAX_VALUE_BYTES} bytes")));
    }
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub struct PutSecret {
    pub purpose: String,
    pub value: String,
    pub sub_account_id: Option<Option<String>>,
}

pub mod secrets {
    use super::*;

    pub async fn put(db: &Db, input: PutSecret) -> Result<String, Error> {
        check_purpose(&input.purpose)?;
        let (account_id, here_sub) = tenant_of(db).await?;
        let sub_account_id = match input.sub_account_id {
            None => here_sub,
            Some(sub) => sub,
        };
        let id = seal_into(db, &account_id, sub_account_id.as_deref(), &input.purpose, &input.value).await?;
        heard(SecretUse { action: "put", account_id, sub_account_id, secret_id: id.clone(), purpose: input.purpose });
        Ok(id)
    }

    pub async fn get(db: &Db, id: &str, purpose: &str) -> Result<Option<String>, Error> {
        check_purpose(purpose)?;
        if !crate::ids::is_uuid(id) {
            return Ok(None);
        }
        tenant_of(db).await?;
        let row = db.query_opt(&format!("{SELECT_SEALED} WHERE s.id = $1"), params![id]).await?;
        match row {
            Some(row) => Ok(Some(open_sealed_secret(&sealed_of(&row), purpose).await?)),
            None => Ok(None),
        }
    }

    pub async fn delete(db: &Db, id: &str) -> Result<bool, Error> {
        if !crate::ids::is_uuid(id) {
            return Ok(false);
        }
        tenant_of(db).await?;
        let row = db.query_opt("DELETE FROM secrets.secrets WHERE id = $1 RETURNING account_id::text, sub_account_id::text, purpose", params![id]).await?;
        let Some(row) = row else { return Ok(false) };
        heard(SecretUse { action: "delete", account_id: row.string("account_id"), sub_account_id: row.str("sub_account_id"), secret_id: id.to_owned(), purpose: row.string("purpose") });
        Ok(true)
    }

    pub async fn rotate(db: &Db, sub_account_id: Option<Option<String>>) -> Result<usize, Error> {
        let (account_id, here_sub) = tenant_of(db).await?;
        let sub_account_id = match sub_account_id {
            None => here_sub,
            Some(sub) => sub,
        };
        let place = place_of(&account_id, sub_account_id.as_deref());
        db.query(
            "UPDATE secrets.data_keys SET retired_at = now()
     WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND retired_at IS NULL",
            params![account_id.as_str(), sub_account_id.clone()],
        )
        .await?;
        let (fresh_id, fresh_key) = current_data_key(db, &account_id, sub_account_id.as_deref()).await?;
        let rows = db
            .query(
                &format!("{SELECT_SEALED} WHERE s.account_id = $1 AND s.sub_account_id IS NOT DISTINCT FROM $2 AND s.data_key_id <> $3"),
                params![account_id.as_str(), sub_account_id.clone(), fresh_id.as_str()],
            )
            .await?;
        for row in &rows {
            let secret = sealed_of(row);
            let old = unwrap_data_key(&DataKeyRow {
                id: secret.data_key_id.clone(),
                account_id: secret.account_id.clone(),
                sub_account_id: secret.data_key_sub_account_id.clone(),
                wraps: secret.data_key_wraps.clone(),
            })
            .await?;
            let context = secret_context(&place, &secret.purpose, &secret.secret_id);
            let resealed = seal_bytes(&fresh_key, &open_bytes(&old, &secret.sealed, &context)?, &context)?;
            db.query(
                "UPDATE secrets.secrets SET data_key_id = $3, sealed = $4 WHERE account_id = $1 AND id = $2",
                params![account_id.as_str(), secret.secret_id.as_str(), fresh_id.as_str(), crate::db::Param::bytea(&resealed)],
            )
            .await?;
            heard(SecretUse { action: "rotate", account_id: account_id.clone(), sub_account_id: sub_account_id.clone(), secret_id: secret.secret_id.clone(), purpose: secret.purpose.clone() });
        }
        db.query(
            "DELETE FROM secrets.data_keys WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND retired_at IS NOT NULL",
            params![account_id.as_str(), sub_account_id],
        )
        .await?;
        Ok(rows.len())
    }
}

pub async fn rewrap_data_keys(db: &Db) -> Result<usize, Error> {
    let mut wanted: Vec<String> = settings()?.masters.iter().map(|m| m.id().to_owned()).collect();
    wanted.sort();
    let wanted = wanted.join("\n");
    let rows = db.query("SELECT id::text, account_id::text, sub_account_id::text, wraps FROM secrets.data_keys ORDER BY account_id, id", &[]).await?;
    let mut rewrapped = 0;
    for row in &rows {
        let row = data_key_row(row);
        let mut have: Vec<String> = row.wraps.keys().cloned().collect();
        have.sort();
        if have.join("\n") == wanted {
            continue;
        }
        let key = unwrap_data_key(&row).await?;
        let wraps = wrap_all(&key, &key_context(&place_of(&row.account_id, row.sub_account_id.as_deref()), &row.id)).await?;
        db.query(
            "UPDATE secrets.data_keys SET wraps = $3 WHERE account_id = $1 AND id = $2",
            params![row.account_id.as_str(), row.id.as_str(), stringify(&Value::Object(wraps))],
        )
        .await?;
        rewrapped += 1;
    }
    Ok(rewrapped)
}

fn is_identifier(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty() && (b[0].is_ascii_lowercase() || b[0] == b'_') && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

fn qualified(relation: &str) -> Result<String, Error> {
    let parts: Vec<&str> = relation.split('.').collect();
    if parts.len() != 2 || !parts.iter().all(|p| is_identifier(p)) {
        return Err(Error::other(format!("not a table name: {relation}")));
    }
    Ok(parts.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join("."))
}

pub async fn seal_staged_secrets(db: &Db) -> Result<usize, Error> {
    let rows = db
        .query("SELECT relation, column_name, account_id::text, sub_account_id::text, row_id::text, purpose, plaintext FROM secrets.unsealed ORDER BY 1, 2, 3, 5", &[])
        .await?;
    for row in &rows {
        let purpose = row.string("purpose");
        let column = row.string("column_name");
        check_purpose(&purpose)?;
        if !is_identifier(&column) {
            return Err(Error::other(format!("not a column name: {column}")));
        }
        let account_id = row.string("account_id");
        let sub_account_id = row.str("sub_account_id");
        let id = seal_into(db, &account_id, sub_account_id.as_deref(), &purpose, &row.string("plaintext")).await?;
        db.query(
            &format!("UPDATE {} SET \"{column}\" = $3 WHERE account_id = $1 AND id = $2", qualified(&row.string("relation"))?),
            params![account_id.as_str(), row.string("row_id"), id],
        )
        .await?;
        db.query(
            "DELETE FROM secrets.unsealed WHERE relation = $1 AND column_name = $2 AND account_id = $3 AND row_id = $4",
            params![row.string("relation"), column, account_id, row.string("row_id")],
        )
        .await?;
    }
    Ok(rows.len())
}
