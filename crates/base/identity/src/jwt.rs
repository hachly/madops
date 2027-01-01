// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::{DecodePaddingMode, general_purpose};
use jsonwebtoken::{Algorithm, DecodingKey};
use madops_base_core::error::Error;
use serde_json::Value;

use crate::provider::{JsonObject, OidcProvider};

const LOOSE_URL: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_encode_padding(false).with_decode_padding_mode(DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true),
);

pub fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    let cleaned: String = text.chars().filter(|c| !matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ')).collect();
    if cleaned.contains(['+', '/']) {
        return None;
    }
    LOOSE_URL.decode(cleaned).ok()
}

pub fn b64url(bytes: &[u8]) -> String {
    general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn parse_object(bytes: &[u8]) -> Option<JsonObject> {
    let text = std::str::from_utf8(bytes).ok()?;
    match serde_json::from_str::<Value>(text).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

pub fn decode_jwt(token: &str) -> Option<JsonObject> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 || parts[1].is_empty() {
        return None;
    }
    parse_object(&b64url_decode(parts[1])?)
}

pub fn token_session(claims: &JsonObject) -> Option<&str> {
    let (session, _) = claims.get("jti")?.as_str()?.split_once("-at_")?;
    Some(session).filter(|session| !session.is_empty())
}

#[derive(Clone)]
pub struct VerifyKey {
    key: Arc<DecodingKey>,
    modulus_bits: Option<usize>,
}

impl std::fmt::Debug for VerifyKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerifyKey").field("modulus_bits", &self.modulus_bits).finish()
    }
}

#[derive(Debug)]
pub enum KeyError {
    NoMatchingKey,
    MultipleMatchingKeys,
    NotSupported,
    Failed(Error),
}

impl From<Error> for KeyError {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

#[derive(Clone, Copy)]
struct Entry {
    algorithm: Algorithm,
    kty: &'static str,
    crv: Option<&'static str>,
}

fn entry(alg: &str) -> Option<Entry> {
    let rsa = |algorithm| Some(Entry { algorithm, kty: "RSA", crv: None });
    match alg {
        "RS256" => rsa(Algorithm::RS256),
        "RS384" => rsa(Algorithm::RS384),
        "RS512" => rsa(Algorithm::RS512),
        "PS256" => rsa(Algorithm::PS256),
        "PS384" => rsa(Algorithm::PS384),
        "PS512" => rsa(Algorithm::PS512),
        "ES256" => Some(Entry { algorithm: Algorithm::ES256, kty: "EC", crv: Some("P-256") }),
        "ES384" => Some(Entry { algorithm: Algorithm::ES384, kty: "EC", crv: Some("P-384") }),
        _ => None,
    }
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn is_jwk_set(value: &Value) -> bool {
    value.get("keys").and_then(Value::as_array).is_some_and(|keys| keys.iter().all(Value::is_object))
}

#[derive(Clone, Debug)]
pub struct JwkSet {
    keys: Vec<JsonObject>,
}

fn usable(jwk: &JsonObject, entry: Entry, alg: &str, kid: Option<&Value>) -> bool {
    let ext_ok = jwk.get("ext").is_none_or(Value::is_boolean);
    let ops_ok = match jwk.get("key_ops") {
        None => true,
        Some(Value::Array(ops)) => {
            let names: Vec<Option<&str>> = ops.iter().map(Value::as_str).collect();
            names.iter().all(Option::is_some) && names.iter().enumerate().all(|(i, op)| names.iter().position(|o| o == op) == Some(i)) && names.contains(&Some("verify"))
        }
        Some(_) => false,
    };
    let kty_ok = jwk.get("kty").and_then(Value::as_str) == Some(entry.kty);
    let kid_ok = match kid {
        None => true,
        Some(Value::String(k)) => jwk.get("kid").and_then(Value::as_str) == Some(k.as_str()),
        Some(_) => false,
    };
    let alg_ok = match jwk.get("alg") {
        None => true,
        Some(a) => a.as_str() == Some(alg),
    };
    let use_ok = jwk.get("use").is_none_or(|u| u.as_str() == Some("sig"));
    let crv_ok = entry.crv.is_none_or(|crv| jwk.get("crv").and_then(Value::as_str) == Some(crv));
    ext_ok && ops_ok && kty_ok && kid_ok && alg_ok && use_ok && crv_ok
}

fn import(jwk: &JsonObject, entry: Entry) -> Result<VerifyKey, KeyError> {
    let text = |name: &str| jwk.get(name).and_then(Value::as_str);
    if jwk.get("d").is_some_and(truthy) || jwk.get("priv").is_some_and(truthy) {
        return Err(KeyError::Failed(Error::other("JSON Web Key Set members must be public keys")));
    }
    let bad = || KeyError::Failed(Error::other("The JSON Web Key could not be imported"));
    match entry.kty {
        "RSA" => {
            let n = text("n").and_then(b64url_decode).ok_or_else(bad)?;
            let e = text("e").and_then(b64url_decode).ok_or_else(bad)?;
            let trimmed: &[u8] = {
                let start = n.iter().position(|b| *b != 0).unwrap_or(n.len());
                &n[start..]
            };
            let bits = trimmed.first().map_or(0, |first| (trimmed.len() - 1) * 8 + (8 - first.leading_zeros() as usize));
            Ok(VerifyKey { key: Arc::new(DecodingKey::from_rsa_raw_components(&n, &e)), modulus_bits: Some(bits) })
        }
        _ => {
            let x = text("x").ok_or_else(bad)?;
            let y = text("y").ok_or_else(bad)?;
            let key = DecodingKey::from_ec_components(x, y).map_err(|_| bad())?;
            Ok(VerifyKey { key: Arc::new(key), modulus_bits: None })
        }
    }
}

impl JwkSet {
    pub fn parse(value: &Value) -> Result<Self, Error> {
        if !is_jwk_set(value) {
            return Err(Error::other("JSON Web Key Set malformed"));
        }
        let keys = value.get("keys").and_then(Value::as_array).map(|k| k.iter().filter_map(|j| j.as_object().cloned()).collect()).unwrap_or_default();
        Ok(Self { keys })
    }

    pub fn select(&self, header: &JsonObject) -> Result<VerifyKey, KeyError> {
        let alg = header.get("alg").and_then(Value::as_str);
        let Some((alg, found)) = alg.and_then(|a| entry(a).map(|e| (a, e))) else { return Err(KeyError::NotSupported) };
        let kid = header.get("kid");
        let candidates: Vec<&JsonObject> = self.keys.iter().filter(|jwk| usable(jwk, found, alg, kid)).collect();
        match candidates.as_slice() {
            [] => Err(KeyError::NoMatchingKey),
            [one] => import(one, found),
            _ => Err(KeyError::MultipleMatchingKeys),
        }
    }
}

#[derive(Debug)]
pub enum JoseError {
    Expired,
    ClaimFailed(String),
    SignatureFailed,
    NoMatchingKey,
    MultipleMatchingKeys,
    AlgNotAllowed,
    JwsInvalid,
    NotSupported,
    JwtInvalid,
    Failed(Error),
}

pub struct VerifyOptions<'a> {
    pub issuer: &'a str,
    pub algorithms: &'a [String],
    pub clock_tolerance_seconds: f64,
    pub now_ms: i64,
    pub required_claims: &'a [&'a str],
}

fn has(map: &JsonObject, name: &str) -> bool {
    map.contains_key(name)
}

fn crit_b64(header: &JsonObject) -> Result<bool, JoseError> {
    let Some(crit) = header.get("crit") else { return Ok(true) };
    let Some(list) = crit.as_array() else { return Err(JoseError::JwsInvalid) };
    if list.is_empty() || list.iter().any(|v| v.as_str().is_none_or(str::is_empty)) {
        return Err(JoseError::JwsInvalid);
    }
    for parameter in list.iter().filter_map(Value::as_str) {
        if parameter != "b64" {
            return Err(JoseError::NotSupported);
        }
        if !has(header, parameter) {
            return Err(JoseError::JwsInvalid);
        }
    }
    match header.get("b64") {
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(JoseError::JwsInvalid),
    }
}

fn numeric(claims: &JsonObject, claim: &str) -> Result<Option<f64>, JoseError> {
    match claims.get(claim) {
        None => Ok(None),
        Some(Value::Number(n)) => Ok(n.as_f64()),
        Some(_) => Err(JoseError::ClaimFailed(claim.to_owned())),
    }
}

pub async fn jwt_verify(token: &str, provider: &dyn OidcProvider, options: &VerifyOptions<'_>) -> Result<JsonObject, JoseError> {
    let parts: Vec<&str> = token.split('.').collect();
    let [protected, payload, signature] = parts.as_slice() else { return Err(JoseError::JwsInvalid) };
    let header = b64url_decode(protected).and_then(|b| parse_object(&b)).ok_or(JoseError::JwsInvalid)?;
    let b64 = crit_b64(&header)?;
    let alg = match header.get("alg") {
        Some(Value::String(a)) if !a.is_empty() => a.clone(),
        _ => return Err(JoseError::JwsInvalid),
    };
    if !options.algorithms.iter().any(|a| *a == alg) {
        return Err(JoseError::AlgNotAllowed);
    }
    let key = provider.key(options.issuer, &header).await.map_err(|e| match e {
        KeyError::NoMatchingKey => JoseError::NoMatchingKey,
        KeyError::MultipleMatchingKeys => JoseError::MultipleMatchingKeys,
        KeyError::NotSupported => JoseError::NotSupported,
        KeyError::Failed(error) => JoseError::Failed(error),
    })?;
    let Some(algorithm) = entry(&alg).map(|e| e.algorithm) else { return Err(JoseError::NotSupported) };
    let signature = b64url_decode(signature).ok_or(JoseError::JwsInvalid)?;
    if let Some(bits) = key.modulus_bits {
        if bits < 2048 {
            return Err(JoseError::Failed(Error::other(format!("{alg} requires key modulusLength to be 2048 bits or larger"))));
        }
    }
    let message = format!("{protected}.{payload}");
    let verified = jsonwebtoken::crypto::verify(&b64url(&signature), message.as_bytes(), &key.key, algorithm).unwrap_or(false);
    if !verified {
        return Err(JoseError::SignatureFailed);
    }
    if !b64 {
        return Err(JoseError::JwtInvalid);
    }
    let claims = b64url_decode(payload).ok_or(JoseError::JwsInvalid)?;
    let claims = parse_object(&claims).ok_or(JoseError::JwtInvalid)?;
    let mut presence: Vec<&str> = options.required_claims.to_vec();
    presence.push("iss");
    presence.reverse();
    let mut seen: Vec<&str> = Vec::new();
    for claim in presence {
        if seen.contains(&claim) {
            continue;
        }
        seen.push(claim);
        if !has(&claims, claim) {
            return Err(JoseError::ClaimFailed(claim.to_owned()));
        }
    }
    if claims.get("iss").and_then(Value::as_str) != Some(options.issuer) {
        return Err(JoseError::ClaimFailed("iss".into()));
    }
    let tolerance = options.clock_tolerance_seconds;
    let now = (options.now_ms as f64 / 1000.0).floor();
    numeric(&claims, "iat")?;
    if let Some(nbf) = numeric(&claims, "nbf")? {
        if nbf > now + tolerance {
            return Err(JoseError::ClaimFailed("nbf".into()));
        }
    }
    if let Some(exp) = numeric(&claims, "exp")? {
        if exp <= now - tolerance {
            return Err(JoseError::Expired);
        }
    }
    Ok(claims)
}
