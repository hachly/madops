// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use hmac::{Hmac, KeyInit, Mac};
use madops_base_core::bearer::SIGNED_LEAD;
use madops_base_core::json::stringify;
use serde_json::Value;
use sha2::Sha256;

const LENIENT: GeneralPurpose = GeneralPurpose::new(&base64::alphabet::URL_SAFE, GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true));

fn mac(key: &[u8], body: &str) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).unwrap_or_else(|_| unreachable!("HMAC takes a key of any length"));
    mac.update(body.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

pub fn sign_claims(key: &[u8], claims: &Value) -> String {
    signed(key, format!("{SIGNED_LEAD}{}", stringify(claims)))
}

pub fn sign_public(key: &[u8], claims: &Value) -> String {
    signed(key, stringify(claims))
}

fn signed(key: &[u8], claims: String) -> String {
    let body = URL_SAFE_NO_PAD.encode(claims);
    let signature = URL_SAFE_NO_PAD.encode(mac(key, &body));
    format!("{body}.{signature}")
}

pub fn read_claims(key: &[u8], token: &str) -> Option<Value> {
    let mut parts = token.split('.');
    let body = parts.next().filter(|b| !b.is_empty())?;
    let signature = parts.next().filter(|s| !s.is_empty())?;
    if parts.next().is_some() {
        return None;
    }
    let given = URL_SAFE_NO_PAD.decode(signature).ok()?;
    let wanted = mac(key, body);
    let mut check = <Hmac<Sha256> as KeyInit>::new_from_slice(key).ok()?;
    check.update(body.as_bytes());
    if given.len() != wanted.len() || check.verify_slice(&given).is_err() || URL_SAFE_NO_PAD.encode(&given) != signature {
        return None;
    }
    let text = LENIENT.decode(body).ok()?;
    serde_json::from_slice(&text).ok().map(madops_base_core::json::normalize_numbers)
}

pub fn claims_part(token: &str) -> &str {
    token.split('.').next().unwrap_or("")
}
