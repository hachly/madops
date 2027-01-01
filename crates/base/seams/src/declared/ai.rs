// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use madops_base_core::context::Ctx;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use super::wallet::UnitsAsk;

pub const NOT_STATED: &str = "not stated, so it was left empty.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SipLogin {
    pub username: String,
    pub password: String,
}

static ROOM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\.[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("the room pattern compiles"));

pub fn room_sip_login(key: &[u8], room: &str) -> Option<SipLogin> {
    if !ROOM.is_match(room) {
        return None;
    }
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(room.as_bytes());
    Some(SipLogin { username: "room".into(), password: URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()) })
}

pub trait SipLogins: Send + Sync {
    fn login(&self, address: &str) -> Option<SipLogin>;
}

pub fn put_sip_logins(seams: &Seams, logins: Arc<dyn SipLogins>) {
    seams.put::<dyn SipLogins>(logins);
}

pub fn sip_login(seams: &Seams, address: &str) -> Option<SipLogin> {
    seams.find::<dyn SipLogins>().and_then(|logins| logins.login(address))
}

#[async_trait]
pub trait SipCalls: Send + Sync {
    async fn hangup(&self, reference: &str) -> Result<bool, Error>;
}

pub fn put_sip_calls(seams: &Seams, calls: Arc<dyn SipCalls>) {
    seams.put::<dyn SipCalls>(calls);
}

pub fn sip_calls(seams: &Seams) -> Option<Arc<dyn SipCalls>> {
    seams.find::<dyn SipCalls>()
}

pub const SIP_HANGUP_ONLY: &str = "A SIP carrier's call can only be hung up here.";

#[async_trait]
pub trait AiHolds: Send + Sync {
    async fn first(&self, ctx: &Ctx, account_id: &str, sub_account_id: &str) -> Result<Vec<UnitsAsk>, Error>;
}

pub fn put_ai_holds(seams: &Seams, holds: Arc<dyn AiHolds>) {
    seams.put::<dyn AiHolds>(holds);
}

pub fn ai_holds(seams: &Seams) -> Option<Arc<dyn AiHolds>> {
    seams.find::<dyn AiHolds>()
}
