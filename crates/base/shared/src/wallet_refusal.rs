// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::js;

pub const WALLET_REFUSAL_REASONS: [&str; 5] = ["wallet_empty", "client_wallet_empty", "account_paused", "daily_cap", "monthly_cap"];

pub fn is_wallet_refusal(code: Option<&str>) -> bool {
    code.is_some_and(|c| WALLET_REFUSAL_REASONS.contains(&c))
}

pub const WALLET_STOPS: [&str; 3] = ["wallet-empty", "spending-cap", "sending-paused"];

pub fn is_wallet_stop(reason: Option<&str>) -> bool {
    reason.is_some_and(|r| WALLET_STOPS.contains(&r))
}

pub fn wallet_stop(reason: &str) -> &'static str {
    match reason {
        "daily_cap" | "monthly_cap" => "spending-cap",
        "account_paused" => "sending-paused",
        _ => "wallet-empty",
    }
}

pub const UNPRICED: &str = "unpriced";

pub fn wallet_cause(reason: &str) -> &'static str {
    match reason {
        UNPRICED => "it has no price here yet (texts to that country are not priced)",
        "client_wallet_empty" => "the client's Wallet cannot cover it",
        "account_paused" => "paid sending is paused after a disputed top-up",
        "daily_cap" => "the Sub-account's daily spending cap is reached",
        "monthly_cap" => "the Sub-account's monthly spending cap is reached",
        _ => "the Wallet is empty",
    }
}

pub fn wallet_remedy(reason: &str, then: Option<&str>) -> String {
    let after = then.map_or_else(String::new, |t| format!(", then {t}"));
    match reason {
        UNPRICED => "It goes nowhere until a price for it is in force.".to_owned(),
        "client_wallet_empty" => format!("Top it up{after}."),
        "account_paused" => format!("Top up the Wallet to resume{after}."),
        "daily_cap" => "It resets at midnight, or the Account can raise it.".to_owned(),
        "monthly_cap" => "It resets on the 1st, or the Account can raise it.".to_owned(),
        _ => format!("Top up the Wallet{after}."),
    }
}

pub fn wallet_reason_in(message: &str) -> Option<&'static str> {
    let said = message.to_lowercase();
    ["client_wallet_empty", "account_paused", "wallet_empty"].into_iter().find(|r| said.contains(&wallet_cause(r).to_lowercase()))
}

static TOPPING_UP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?-u:\b)Top (it up|up the Wallet)(?-u:\b)").expect("topping up pattern"));

pub fn topping_up_fixes(message: &str) -> bool {
    TOPPING_UP.is_match(message)
}

pub const WALLET_PAID_CHANNELS: [&str; 3] = ["sms", "mms", "email"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalletAvailable {
    pub amount_micros: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubAccountWallet {
    pub available: WalletAvailable,
    #[serde(default)]
    pub paused: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendingWallet {
    #[serde(default)]
    pub account_pays: Option<bool>,
    #[serde(default)]
    pub pays_here: Option<bool>,
    pub sub_account_wallet: Option<SubAccountWallet>,
}

pub fn wallet_cannot_pay(view: Option<&SendingWallet>) -> Option<&'static str> {
    let view = view?;
    if let Some(own) = &view.sub_account_wallet {
        let amount = js::big_int(&own.available.amount_micros).unwrap_or_else(|| panic!("Cannot convert {} to a BigInt", own.available.amount_micros));
        if own.paused == Some(true) || amount <= 0 {
            return Some("client_wallet_empty");
        }
    }
    (view.pays_here.or(view.account_pays) == Some(false)).then_some("wallet_empty")
}

pub fn wallet_stopped(what: &str, reason: &str, then: Option<&str>) -> String {
    format!("{what}: {}. {}", wallet_cause(reason), wallet_remedy(reason, then))
}

pub fn wallet_not_sent(reason: &str, then: Option<&str>) -> String {
    wallet_stopped("Not sent", reason, then)
}

pub const WALLET_NOT_SENT_THEN: &str = "send it again";
pub const WALLET_REFUSED_THEN: &str = "try again";

pub fn wallet_refused(reason: &str, then: Option<&str>) -> String {
    let cause = wallet_cause(reason);
    let mut chars = cause.chars();
    let first: String = chars.next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    format!("{first}{}. {}", chars.as_str(), wallet_remedy(reason, then))
}
