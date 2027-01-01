// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::{Captures, Regex};

struct Words {
    pattern: Regex,
    to: HashMap<String, String>,
}

static OF_COUNTRY: LazyLock<HashMap<String, Words>> = LazyLock::new(|| {
    let list: HashMap<String, Vec<(String, String)>> = serde_json::from_str(include_str!("../../../../packages/shared/src/country-words.json")).expect("country words list");
    list.into_iter()
        .map(|(country, pairs)| {
            let any = pairs.iter().map(|(from, _)| from.as_str()).collect::<Vec<_>>().join("|");
            (country, Words { pattern: Regex::new(&format!(r"(?i)\b({any})(s?)\b")).expect("country words pattern"), to: pairs.into_iter().collect() })
        })
        .collect()
});

pub fn country_words(text: &str, country: Option<&str>) -> String {
    let Some(own) = country.and_then(|c| OF_COUNTRY.get(c)) else { return text.to_owned() };
    own.pattern
        .replace_all(text, |found: &Captures<'_>| {
            let word = own.to.get(&found[1].to_lowercase()).map_or(&found[1], String::as_str);
            let mut letters = word.chars();
            let first = letters.next().map(|c| if found[1].starts_with(char::is_uppercase) { c.to_uppercase().to_string() } else { c.to_string() }).unwrap_or_default();
            format!("{first}{}{}", letters.as_str(), &found[2])
        })
        .into_owned()
}
