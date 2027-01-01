// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use madops_base_core::json::stringify;
use serde_json::{Value, json};

use crate::jwt::b64url;

pub const ED25519_SPKI_PREFIX: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];

pub fn ed25519_public_key(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

pub fn ed25519_sign(seed: &[u8; 32], message: &[u8]) -> [u8; 64] {
    SigningKey::from_bytes(seed).sign(message).to_bytes()
}

pub fn ed25519_verify(public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    let (Ok(public_key), Ok(signature)) = (<[u8; 32]>::try_from(public_key), <[u8; 64]>::try_from(signature)) else { return false };
    let Ok(key) = VerifyingKey::from_bytes(&public_key) else { return false };
    key.verify_strict(message, &Signature::from_bytes(&signature)).is_ok()
}

pub fn ed25519_spki(public_key: &[u8; 32]) -> Vec<u8> {
    [&ED25519_SPKI_PREFIX[..], &public_key[..]].concat()
}

pub fn ed25519_jwk(public_key: &[u8; 32]) -> Value {
    json!({ "kty": "OKP", "crv": "Ed25519", "x": b64url(public_key) })
}

pub fn eddsa_jwt(seed: &[u8; 32], header: &Value, payload: &Value) -> String {
    let signing_input = format!("{}.{}", b64url(stringify(header).as_bytes()), b64url(stringify(payload).as_bytes()));
    let signature = ed25519_sign(seed, signing_input.as_bytes());
    format!("{signing_input}.{}", b64url(&signature))
}
