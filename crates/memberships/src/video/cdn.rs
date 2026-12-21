// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use madops_base::error::Error;
use madops_base::front::Incoming;
use madops_base::front::start::url_host;
use madops_base::identity::crypto::hmac_sha1;
use madops_base::js::{encode_uri_component, node_base64};
use madops_base::json::js_number;
use madops_base::seams::declared::media::MediaLinks;
use madops_base::shared::js;

#[derive(Clone, Debug)]
pub struct CdnOptions {
    pub origin: String,
    pub key_name: String,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SignedPrefix {
    pub query: String,
    pub expires_at: i64,
}

fn b64url(bytes: &[u8]) -> String {
    STANDARD.encode(bytes).replace('+', "-").replace('/', "_")
}

fn signature(key: &str, policy: &str) -> String {
    let raw = node_base64(&key.replace('-', "+").replace('_', "/"));
    b64url(&hmac_sha1(&raw, policy.as_bytes()))
}

fn search_param(query: &str, name: &str) -> Option<String> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let decode = |s: &str| madops_base::front::paths::decode_uri_component(&s.replace('+', " "));
        if decode(key) == name {
            return Some(decode(value));
        }
    }
    None
}

#[derive(Clone, Debug)]
pub struct CdnSigner {
    pub origin: String,
    pub host: String,
    key_name: String,
    key: String,
}

impl CdnSigner {
    pub fn new(options: CdnOptions) -> Result<Self, Error> {
        let origin = options.origin.trim_end_matches('/').to_owned();
        let host = url_host(&origin).ok_or_else(|| Error::other("Invalid URL"))?;
        Ok(Self { host, origin, key_name: options.key_name, key: options.key })
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}/{}", self.origin, path.trim_start_matches('/'))
    }

    pub fn sign(&self, path: &str, expires_at: i64) -> SignedPrefix {
        let prefix = self.url(path);
        let expires = expires_at.div_euclid(1000);
        let policy = format!("URLPrefix={}&Expires={expires}&KeyName={}", b64url(prefix.as_bytes()), encode_uri_component(&self.key_name));
        SignedPrefix { query: format!("{policy}&Signature={}", signature(&self.key, &policy)), expires_at: expires * 1000 }
    }

    pub fn verify(&self, request: &Incoming, now: i64) -> bool {
        let request = &request.url;
        let query = request.query().unwrap_or("");
        let encoded = search_param(query, "URLPrefix");
        let expires_text = search_param(query, "Expires");
        let key_name = search_param(query, "KeyName");
        let given = search_param(query, "Signature");
        let expires = expires_text.as_deref().map_or(0.0, js::number);
        let (Some(encoded), Some(key_name), Some(given)) = (encoded, key_name, given) else { return false };
        if !expires.is_finite() {
            return false;
        }
        if key_name != self.key_name || expires * 1000.0 <= now as f64 {
            return false;
        }
        let policy = format!("URLPrefix={encoded}&Expires={}&KeyName={}", js_number(expires), encode_uri_component(&key_name));
        let wanted = signature(&self.key, &policy);
        if wanted.len() != given.len() || wanted.as_bytes().iter().zip(given.as_bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) != 0 {
            return false;
        }
        let prefix = String::from_utf8_lossy(&node_base64(&encoded.replace('-', "+").replace('_', "/"))).into_owned();
        let address = format!("{}{}", request.origin().ascii_serialization(), request.path());
        ((prefix.ends_with('/') && address.starts_with(&prefix)) || address == prefix) && !request.path().split('/').any(|p| p == "..")
    }
}

impl MediaLinks for CdnSigner {
    fn folder_query(&self, url: &str, expires_at: i64) -> Option<String> {
        let path = url.strip_prefix(&format!("{}/", self.origin))?;
        let folder = &path[..path.rfind('/')? + 1];
        Some(self.sign(folder, expires_at).query)
    }

    fn file_query(&self, url: &str, expires_at: i64) -> Option<String> {
        let path = url.strip_prefix(&format!("{}/", self.origin))?;
        (!path.is_empty() && !path.ends_with('/')).then(|| self.sign(path, expires_at).query)
    }
}
