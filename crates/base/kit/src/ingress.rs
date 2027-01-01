// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures::future::BoxFuture;
use hmac::{Hmac, KeyInit, Mac};
use madops_base_core::error::Error;
use madops_base_core::tool::{IngressQuota, IngressRequest, SignedIngress, VerifiedEvent};
use madops_base_shared::js;
use serde_json::Value;
use sha1::Digest as _;
use sha2::{Sha256, Sha512};

use crate::db::ProviderConnection;

pub const SIGNED_TIMESTAMP_TOLERANCE_MS: i64 = 5 * 60 * 1000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Algorithm {
    Sha1,
    #[default]
    Sha256,
    Sha512,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    #[default]
    Hex,
    Base64,
}

impl Algorithm {
    fn bytes(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
            Self::Sha512 => 64,
        }
    }

    fn sign(self, secret: &[u8], text: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha256 => {
                let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret).expect("HMAC takes a key of any length");
                mac.update(text);
                mac.finalize().into_bytes().to_vec()
            }
            Self::Sha512 => {
                let mut mac = <Hmac<Sha512> as KeyInit>::new_from_slice(secret).expect("HMAC takes a key of any length");
                mac.update(text);
                mac.finalize().into_bytes().to_vec()
            }
            Self::Sha1 => hmac_sha1(secret, text),
        }
    }
}

fn hmac_sha1(secret: &[u8], text: &[u8]) -> Vec<u8> {
    const BLOCK: usize = 64;
    let mut key = if secret.len() > BLOCK { sha1::Sha1::digest(secret).to_vec() } else { secret.to_vec() };
    key.resize(BLOCK, 0);
    let mut inner = sha1::Sha1::new();
    inner.update(key.iter().map(|b| b ^ 0x36).collect::<Vec<u8>>());
    inner.update(text);
    let mut outer = sha1::Sha1::new();
    outer.update(key.iter().map(|b| b ^ 0x5c).collect::<Vec<u8>>());
    outer.update(inner.finalize());
    outer.finalize().to_vec()
}

fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn sign_delivery(secret: &str, id: &str, timestamp: i64, body: &str) -> Vec<(&'static str, String)> {
    let at = timestamp.to_string();
    let signed = |key: &[u8]| format!("v1,{}", STANDARD.encode(Algorithm::Sha256.sign(key, format!("{id}.{at}.{body}").as_bytes())));
    let mut signature = signed(secret.as_bytes());
    if let Some(key) = secret.strip_prefix("whsec_").filter(|s| s.ends_with('=')).and_then(|s| STANDARD.decode(s).ok()) {
        signature = format!("{} {signature}", signed(&key));
    }
    vec![("webhook-id", id.to_owned()), ("webhook-timestamp", at), ("webhook-signature", signature)]
}

fn decode_signature(signature: &str, encoding: Encoding, bytes: usize) -> Option<Vec<u8>> {
    let text = js::trim(signature);
    match encoding {
        Encoding::Hex => {
            if text.len() != bytes * 2 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            (0..bytes).map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()).collect()
        }
        Encoding::Base64 => {
            let body = text.trim_end_matches('=');
            let padding = text.len() - body.len();
            if text.len() != bytes.div_ceil(3) * 4 || body.is_empty() || padding > 2 || !body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/') {
                return None;
            }
            let decoded = STANDARD.decode(text).ok()?;
            (decoded.len() == bytes && STANDARD.encode(&decoded) == text).then_some(decoded)
        }
    }
}

pub fn signature_matches(text: &str, signature: &str, secrets: &[String], algorithm: Algorithm, encoding: Encoding) -> bool {
    let Some(given) = decode_signature(signature, encoding, algorithm.bytes()) else { return false };
    let mut found = false;
    for secret in secrets {
        if same_bytes(&given, &algorithm.sign(secret.as_bytes(), text.as_bytes())) {
            found = true;
        }
    }
    found
}

#[derive(Clone, Debug, PartialEq)]
pub enum Timestamp {
    Text(String),
    Number(f64),
}

pub type Find = Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<Option<ProviderConnection>, Error>> + Send + Sync>;
pub type Named = Arc<dyn Fn(&Value, &IngressRequest) -> Option<(String, String)> + Send + Sync>;
pub type Part = Arc<dyn Fn(&Value, &IngressRequest) -> Option<String> + Send + Sync>;

#[derive(Clone)]
pub struct HmacIngressOptions {
    pub find: Find,
    pub connection: Named,
    pub accepts: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub signed: Part,
    pub signature: Part,
    pub event_id: Arc<dyn Fn(&str, &Value) -> Option<String> + Send + Sync>,
    pub algorithm: Algorithm,
    pub encoding: Encoding,
    pub timestamp: Option<Arc<dyn Fn(&Value, &IngressRequest) -> Option<Timestamp> + Send + Sync>>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub replayed: Option<Arc<dyn Fn(Value) -> Value + Send + Sync>>,
    pub quota: Option<Arc<dyn Fn(&Value, &str) -> Option<IngressQuota> + Send + Sync>>,
    pub after_region_loss: Option<Arc<dyn Fn(&Value) -> &'static str + Send + Sync>>,
}

fn is_recent(timestamp: Option<Timestamp>, now: Option<i64>) -> bool {
    let text = match timestamp {
        None => return false,
        Some(Timestamp::Number(n)) => madops_base_core::json::js_number(n),
        Some(Timestamp::Text(t)) => js::trim(&t).to_owned(),
    };
    if text.is_empty() || text.len() > 15 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Some(now) = now else { return false };
    let Ok(seconds) = text.parse::<f64>() else { return false };
    (seconds * 1000.0 - now as f64).abs() <= SIGNED_TIMESTAMP_TOLERANCE_MS as f64
}

pub fn is_recent_timestamp(timestamp: &str, now: i64) -> bool {
    is_recent(Some(Timestamp::Text(timestamp.to_owned())), Some(now))
}

pub fn timestamped_signature_matches(timestamp: &str, body: &str, signatures: &[&str], secret: &str, now: i64) -> bool {
    if signatures.is_empty() || !is_recent(Some(Timestamp::Text(timestamp.to_owned())), Some(now)) {
        return false;
    }
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body.as_bytes());
    let expected = mac.finalize().into_bytes();
    signatures.iter().any(|signature| decode_signature(signature, Encoding::Hex, expected.len()).is_some_and(|given| same_bytes(&given, &expected)))
}

pub fn hmac_ingress(options: HmacIngressOptions) -> SignedIngress {
    ingress_with(options, None)
}

pub type Accepts = Arc<dyn Fn(String) -> BoxFuture<'static, Result<bool, Error>> + Send + Sync>;

pub fn hmac_ingress_async(options: HmacIngressOptions, accepts: Accepts) -> SignedIngress {
    ingress_with(options, Some(accepts))
}

fn ingress_with(options: HmacIngressOptions, accepts: Option<Accepts>) -> SignedIngress {
    let verifying = options.clone();
    let verify = Arc::new(move |input: Value, request: IngressRequest| -> BoxFuture<'static, Result<Option<VerifiedEvent>, Error>> {
        let options = verifying.clone();
        let accepts = accepts.clone();
        Box::pin(async move {
            let named = (options.connection)(&input, &request);
            let signed = (options.signed)(&input, &request);
            let signature = (options.signature)(&input, &request);
            let (Some((provider, reference)), Some(signed), Some(signature)) = (named, signed, signature) else { return Ok(None) };
            if signature.is_empty() || !(options.accepts)(&provider) {
                return Ok(None);
            }
            if let Some(accepts) = accepts && !accepts(provider.clone()).await? {
                return Ok(None);
            }
            if let Some(timestamp) = &options.timestamp {
                let now = options.now.as_ref().map(|now| now()).or(request.now);
                if !is_recent(timestamp(&input, &request), now) {
                    return Ok(None);
                }
            }
            let Some(connection) = (options.find)(provider, reference).await? else { return Ok(None) };
            if !signature_matches(&signed, &signature, &connection.secrets, options.algorithm, options.encoding) {
                return Ok(None);
            }
            let Some(event_id) = (options.event_id)(&signed, &input).filter(|id| !id.is_empty()) else { return Ok(None) };
            Ok(Some(VerifiedEvent { connection_id: connection.id, account_id: connection.account_id, sub_account_id: connection.sub_account_id, event_id }))
        })
    });
    let quota = options.quota.clone().map(|quota| {
        let signed = options.signed.clone();
        Arc::new(move |input: &Value, request: &IngressRequest| signed(input, request).and_then(|text| quota(input, &text))) as Arc<dyn Fn(&Value, &IngressRequest) -> Option<IngressQuota> + Send + Sync>
    });
    SignedIngress { verify, verify_all: None, replayed: options.replayed.clone(), quota, after_region_loss: options.after_region_loss.clone(), address: None }
}

fn utf16_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

pub fn twilio_signature(secret: &str, url: &str, params: &[(&str, &str)]) -> String {
    let mut sorted = params.to_vec();
    sorted.sort_by(|(a, _), (b, _)| utf16_order(a, b));
    let signed: String = sorted.iter().map(|(name, value)| format!("{name}{value}")).collect();
    STANDARD.encode(hmac_sha1(secret.as_bytes(), format!("{url}{signed}").as_bytes()))
}

pub fn twilio_signature_matches(params: &Value, signature: &str, secrets: &[String], urls: &[String]) -> bool {
    let Value::Object(fields) = params else { return false };
    let mut texts: Vec<(&String, &str)> = Vec::with_capacity(fields.len());
    for (name, value) in fields {
        let Some(value) = value.as_str() else { return false };
        texts.push((name, value));
    }
    texts.sort_by(|(a, _), (b, _)| utf16_order(a, b));
    let signed: String = texts.iter().map(|(name, value)| format!("{name}{value}")).collect();
    urls.iter().any(|url| signature_matches(&format!("{url}{signed}"), signature, secrets, Algorithm::Sha1, Encoding::Base64))
}
