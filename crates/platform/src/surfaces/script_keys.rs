// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::identity::crypto::{hmac_sha256, sha256};
use madops_base::identity::ed25519::{ed25519_jwk, ed25519_public_key, ed25519_spki, eddsa_jwt};
use madops_base::identity::jwt::b64url;
use serde_json::{Map, Value, json};

struct BrandKey {
    seed: [u8; 32],
    public: [u8; 32],
    kid: String,
}

fn brand_key(script_key: &str, brand_id: &str) -> BrandKey {
    let seed = hmac_sha256(script_key.as_bytes(), format!("script-identity-key:{brand_id}").as_bytes()).try_into().expect("HMAC-SHA256 is 32 bytes");
    let public = ed25519_public_key(&seed);
    let kid = b64url(&sha256(&ed25519_spki(&public)))[..22].to_owned();
    BrandKey { seed, public, kid }
}

pub fn brand_key_set(script_key: &str, brand_id: &str) -> Vec<Value> {
    let key = brand_key(script_key, brand_id);
    let mut jwk = ed25519_jwk(&key.public);
    jwk["kid"] = Value::String(key.kid);
    jwk["alg"] = json!("EdDSA");
    jwk["use"] = json!("sig");
    vec![jwk]
}

pub fn sign_for_brand(script_key: &str, brand_id: &str, mut claims: Map<String, Value>, issued_at: i64, expires_at: i64) -> String {
    let key = brand_key(script_key, brand_id);
    let header = json!({ "alg": "EdDSA", "typ": "JWT", "kid": key.kid });
    claims.insert("iss".into(), json!(format!("brand:{brand_id}")));
    claims.insert("iat".into(), json!(issued_at.div_euclid(1000)));
    claims.insert("exp".into(), json!(expires_at.div_euclid(1000)));
    eddsa_jwt(&key.seed, &header, &Value::Object(claims))
}
