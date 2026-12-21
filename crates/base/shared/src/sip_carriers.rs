// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SipAuth {
    Password,
    Addresses,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SipCarrier {
    pub id: String,
    pub name: String,
    pub auth: SipAuth,
    pub signalling: Vec<String>,
}

#[derive(Deserialize)]
struct Listed {
    id: String,
    name: String,
    auth: String,
    signalling: Vec<String>,
}

#[derive(Deserialize)]
struct List {
    carriers: Vec<Listed>,
}

pub static SIP_CARRIERS: LazyLock<Vec<SipCarrier>> = LazyLock::new(|| {
    let list: List = serde_json::from_str(include_str!("../../../../packages/shared/src/sip-carriers.json")).expect("sip carriers list");
    list.carriers
        .into_iter()
        .map(|c| SipCarrier { id: c.id, name: c.name, auth: if c.auth == "password" { SipAuth::Password } else { SipAuth::Addresses }, signalling: c.signalling })
        .collect()
});
