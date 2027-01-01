// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use fancy_regex::Regex;
use madops_base::shared::regions::region_name_or_code;

use crate::prices::kind_of;

static SCREEN: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../../../apps/web/src/locales/en/account.json")).expect("the web app's English words"));
static MODEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ai\.(?:m|partner)\.(.+?)(?:\.(in|out|cached))?$").expect("model item"));
static ABROAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^((?:sms|mms|voice)\.(?:out|in)|number\.[a-z-]+\.month)\.([a-z]{2})(?:\..+)?$").expect("item abroad"));
static VOICE_MINUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ai\.(?:voice\..+|partner\..+\.minute)$").expect("voice minute"));
static REGIONAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(voice\.conference)\..+$").expect("regional item"));
static DATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-(\d{8}|\d{4}-\d\d-\d\d)$").expect("model date"));
static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d)-(?=\d)").expect("model version"));

pub fn words(key: &str) -> &'static str {
    SCREEN.get(key).map_or("", String::as_str)
}

pub fn is_elsewhere(item: &str) -> bool {
    ABROAD.is_match(item).unwrap_or(false) || REGIONAL.is_match(item).unwrap_or(false)
}

pub fn is_part(item: &str) -> bool {
    item.starts_with("ai.hearing.") || item.starts_with("ai.speaking.")
}

fn model_name(id: &str) -> String {
    let id = DATED.replace(id, "").into_owned();
    let id = VERSION.replace_all(&id, "$1.").replacen("flash-lite", "flash_lite", 1);
    let id = id.strip_prefix("gpt-").map_or(id.clone(), |rest| format!("GPT~{rest}"));
    let name = |word: &str| match word {
        "flash_lite" => "Flash-Lite".to_owned(),
        _ => word.chars().next().map_or_else(String::new, |first| first.to_uppercase().collect::<String>() + &word[first.len_utf8()..]),
    };
    id.split('-').map(name).collect::<Vec<_>>().join(" ").replacen('~', "-", 1)
}

pub fn item_name(wanted: &str) -> String {
    let item = VOICE_MINUTE.replace(wanted, "ai.voice").into_owned();
    let item = REGIONAL.replace(&item, "$1").into_owned();
    let own = words(&format!("wallet.item.{item}"));
    if !own.is_empty() {
        return own.to_owned();
    }
    let found = |pattern: &Regex| pattern.captures(item.as_str()).ok().flatten();
    if let Some(model) = found(&MODEL) {
        let part = model.get(2).map_or_else(String::new, |p| format!(".{}", p.as_str()));
        return words(&format!("wallet.item.model{part}")).replace("{model}", &model_name(&model[1]));
    }
    if let Some(abroad) = found(&ABROAD) {
        let code = abroad[2].to_uppercase();
        return words("wallet.item.abroad").replace("{item}", words(&format!("wallet.item.{}", &abroad[1]))).replace("{country}", region_name_or_code(&code).unwrap_or(&code));
    }
    words(&format!("wallet.item.kind.{}", kind_of(&item).unwrap_or("other"))).to_owned()
}
