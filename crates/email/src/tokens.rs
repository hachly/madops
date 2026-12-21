// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::js::encode_uri_component;
use madops_base::kit::signed::{read_claims, sign_claims};
use serde_json::{Value, json};

pub const LINK_TOKEN_KIND: &str = "email.link";

pub const CONFIRM_TTL_MS: i64 = 7 * 86_400_000;

#[derive(Clone, Debug, PartialEq)]
pub struct LinkClaims {
    pub purpose: String,
    pub account_id: String,
    pub sub_account_id: String,
    pub address: String,
    pub email_id: Option<String>,
    pub at: f64,
}

pub fn link_expiry(purpose: &str, at: f64) -> Option<f64> {
    if purpose == "confirm" { Some(at + CONFIRM_TTL_MS as f64) } else { None }
}

pub fn sign_link(key: &str, claims: &LinkClaims) -> String {
    sign_claims(key.as_bytes(), &json!([claims.purpose, claims.account_id, claims.sub_account_id, claims.address, claims.email_id, claims.at]))
}

pub fn read_link(key: &str, token: &str) -> Option<LinkClaims> {
    let parts = read_claims(key.as_bytes(), token)?;
    let parts = parts.as_array().filter(|p| p.len() == 6)?;
    let purpose = parts[0].as_str().filter(|p| matches!(*p, "unsubscribe" | "preferences" | "confirm"))?;
    let (Some(account_id), Some(sub_account_id), Some(address), Some(at)) = (parts[1].as_str(), parts[2].as_str(), parts[3].as_str(), parts[5].as_f64()) else {
        return None;
    };
    let email_id = match &parts[4] {
        Value::Null => None,
        Value::String(id) => Some(id.clone()),
        _ => return None,
    };
    Some(LinkClaims { purpose: purpose.to_owned(), account_id: account_id.to_owned(), sub_account_id: sub_account_id.to_owned(), address: address.to_owned(), email_id, at })
}

pub fn link_url(origin: &str, path: &str, token: &str) -> String {
    format!("{}/email/{path}?token={}", origin.strip_suffix('/').unwrap_or(origin), encode_uri_component(token))
}
