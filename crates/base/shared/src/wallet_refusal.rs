// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const AGENCY_WALLET_EMPTY: &str = "agency_wallet_empty";

pub const WALLET_REFUSAL_REASONS: [&str; 6] = ["wallet_empty", "client_wallet_empty", AGENCY_WALLET_EMPTY, "account_paused", "daily_cap", "monthly_cap"];

pub fn is_wallet_refusal(code: Option<&str>) -> bool {
    code.is_some_and(|c| WALLET_REFUSAL_REASONS.contains(&c))
}

pub const WALLET_STOPS: [&str; 4] = ["wallet-empty", "client-wallet-empty", "spending-cap", "sending-paused"];

pub fn is_wallet_stop(reason: Option<&str>) -> bool {
    reason.is_some_and(|r| WALLET_STOPS.contains(&r))
}

pub fn wallet_stop(reason: &str) -> &'static str {
    match reason {
        "daily_cap" | "monthly_cap" => "spending-cap",
        "account_paused" => "sending-paused",
        "client_wallet_empty" => "client-wallet-empty",
        _ => "wallet-empty",
    }
}

pub const UNPRICED: &str = "unpriced";

pub fn wallet_cause(reason: &str) -> &'static str {
    match reason {
        UNPRICED => "it has no price here yet (texts to that country are not priced)",
        "client_wallet_empty" => "the client's Wallet cannot cover it",
        AGENCY_WALLET_EMPTY => "paid services are paused on the agency's side",
        "account_paused" => "paid sending is paused after a disputed top-up",
        "daily_cap" => "the Sub-account's daily spending cap is reached",
        "monthly_cap" => "the Sub-account's monthly spending cap is reached",
        _ => "the Wallet is too low",
    }
}

pub fn wallet_remedy(reason: &str, then: Option<&str>) -> String {
    let after = then.map_or_else(String::new, |t| format!(", then {t}"));
    match reason {
        UNPRICED => "It goes nowhere until a price for it is in force.".to_owned(),
        "client_wallet_empty" => format!("Top it up{after}."),
        AGENCY_WALLET_EMPTY => String::new(),
        "account_paused" => format!("Top up the Wallet to resume{after}."),
        "daily_cap" => "It resets at midnight, or the Account can raise it.".to_owned(),
        "monthly_cap" => "It resets on the 1st, or the Account can raise it.".to_owned(),
        _ => format!("Top up the Wallet{after}."),
    }
}

pub fn on_agency(words: &str) -> bool {
    words.to_lowercase().contains(wallet_cause(AGENCY_WALLET_EMPTY))
}

pub fn topping_up_fixes(reason: &str) -> bool {
    matches!(reason, "wallet_empty" | "client_wallet_empty" | AGENCY_WALLET_EMPTY | "account_paused" | "wallet-empty" | "client-wallet-empty" | "sending-paused")
}

pub fn wallet_stopped(what: &str, reason: &str, then: Option<&str>) -> String {
    format!("{what}: {}. {}", wallet_cause(reason), wallet_remedy(reason, then)).trim_end().to_owned()
}

pub fn wallet_not_sent(reason: &str, then: Option<&str>) -> String {
    wallet_stopped("Not sent", reason, then)
}

pub fn wallet_refused(reason: &str, then: Option<&str>) -> String {
    let cause = wallet_cause(reason);
    let mut chars = cause.chars();
    let first: String = chars.next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    format!("{first}{}. {}", chars.as_str(), wallet_remedy(reason, then)).trim_end().to_owned()
}
