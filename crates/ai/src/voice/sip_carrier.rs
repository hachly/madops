// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::js::trim as js_trim;
use madops_base::shared::sip_carriers::{SIP_CARRIERS, SipAuth, SipCarrier};

pub const SIP_CARRIER: &str = "sip";

static E164: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^\+[1-9][0-9]{6,14}$").expect("pattern"));
static ROOM: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\.sip_\+?[0-9]{1,20}_[A-Za-z0-9]{1,40}$").expect("pattern"));
static SPACING: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[\s().-]").expect("pattern"));
static INTERNATIONAL: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^00[1-9][0-9]{6,14}$").expect("pattern"));
static BARE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^[1-9][0-9]{7,14}$").expect("pattern"));
static SEPARATORS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[\s,;]+").expect("pattern"));

pub(super) fn is_e164(n: &str) -> bool {
    E164.is_match(n) && n.is_ascii()
}

pub fn e164(raw: &str) -> String {
    let n = SPACING.replace_all(js_trim(raw), "").into_owned();
    if is_e164(&n) {
        return n;
    }
    if INTERNATIONAL.is_match(&n) && n.is_ascii() {
        return format!("+{}", &n[2..]);
    }
    if BARE.is_match(&n) && n.is_ascii() { format!("+{n}") } else { js_trim(raw).to_owned() }
}

pub fn sub_account_of_sip_room(room: &str) -> Option<String> {
    if !room.is_ascii() {
        return None;
    }
    ROOM.captures(room).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned())
}

pub struct SipKeys {
    pub carrier: SipCarrier,
    pub numbers: Vec<String>,
    pub username: String,
    pub password: String,
    pub addresses: Vec<String>,
}

pub fn sip_keys(keys: &[(String, String)]) -> Result<SipKeys, String> {
    let key = |name: &str| keys.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    let Some(carrier) = SIP_CARRIERS.iter().find(|c| Some(&c.id) == key("carrier").as_ref()).cloned() else {
        let names: Vec<String> = SIP_CARRIERS.iter().map(|c| format!("{} ({})", c.name, c.id)).collect();
        return Err(format!("choose the carrier: {}. We add any other on request.", names.join(", ")));
    };
    let mut numbers: Vec<String> = Vec::new();
    for n in SEPARATORS.split(&key("numbers").unwrap_or_default()).filter(|v| !v.is_empty()).map(e164) {
        if !numbers.contains(&n) {
            numbers.push(n);
        }
    }
    let wrong = numbers.iter().find(|n| !is_e164(n)).cloned();
    if numbers.is_empty() || numbers.len() > 200 {
        return Err("list between 1 and 200 numbers, each in international format such as +995322000000.".to_owned());
    }
    if let Some(wrong) = wrong {
        return Err(format!("{wrong} is not a number in international format, such as +995322000000."));
    }
    let username = key("username").map(|u| js_trim(&u).to_owned()).unwrap_or_default();
    let password = key("password").unwrap_or_default();
    if carrier.auth == SipAuth::Addresses && (!username.is_empty() || !password.is_empty()) {
        return Err(format!("{} sends its calls with no SIP username or password: leave them out.", carrier.name));
    }
    if carrier.auth == SipAuth::Password && (username.is_empty() || password.encode_utf16().count() < 12) {
        return Err(format!("give the SIP username and password (at least 12 characters) you also set at {} for its calls to us.", carrier.name));
    }
    let addresses = carrier.signalling.clone();
    Ok(SipKeys { carrier, numbers, username, password, addresses })
}
