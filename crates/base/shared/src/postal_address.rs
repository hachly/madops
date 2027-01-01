// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::address::{PostalAddress, address_lines};
use crate::country_data::{COUNTRY_NAMES, CURRENT_CODES};
use crate::js;
use crate::own::own_in;
use crate::regions::region_name;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressAnswer {
    pub lines: Vec<String>,
    pub city: String,
    pub region: String,
    pub postal_code: String,
    pub country: String,
}

fn words(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => js::trim(s).to_owned(),
        _ => String::new(),
    }
}

pub fn address_answer(value: &Value) -> Option<AddressAnswer> {
    if !value.is_object() {
        return None;
    }
    let lines: Vec<String> = match own_in(value, "lines") {
        Some(Value::Array(items)) => items.iter().map(|v| words(Some(v))).collect(),
        other => vec![words(other)],
    }
    .into_iter()
    .filter(|l| !l.is_empty())
    .collect();
    let answer = AddressAnswer {
        lines,
        city: words(own_in(value, "city")),
        region: words(own_in(value, "region")),
        postal_code: words(own_in(value, "postalCode")),
        country: words(own_in(value, "country")),
    };
    let empty = answer.lines.is_empty() && answer.city.is_empty() && answer.region.is_empty() && answer.postal_code.is_empty() && answer.country.is_empty();
    (!empty).then_some(answer)
}

pub fn address_text(value: &Value) -> Option<String> {
    let a = address_answer(value)?;
    let address = PostalAddress {
        lines: a.lines.clone(),
        city: a.city.clone(),
        region: Some(a.region.clone()),
        postal_code: Some(a.postal_code.clone()),
        country: country_code(&a.country).unwrap_or_else(|| a.country.clone()),
    };
    Some(address_lines(&address, |_| a.country.clone()).join(", "))
}

static MARKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{M}").expect("marks pattern"));
static NOT_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").expect("not word pattern"));

fn key(name: &str) -> String {
    let decomposed: String = name.nfkd().collect();
    let lower = MARKS.replace_all(&decomposed, "").to_lowercase();
    js::trim(&NOT_WORD.replace_all(&lower, " ")).to_owned()
}

static BY_NAME: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| COUNTRY_NAMES.iter().copied().collect());
static CODES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| COUNTRY_NAMES.iter().map(|(_, c)| *c).collect());

const NOT_OFFERED: [&str; 10] = ["AC", "CP", "CQ", "DG", "EA", "IC", "TA", "XA", "XB", "XK"];

pub fn countries() -> Vec<(&'static str, &'static str)> {
    let mut all: Vec<_> = CODES.iter().filter(|code| !NOT_OFFERED.contains(code)).map(|code| (*code, region_name(code).unwrap_or(code))).collect();
    all.sort_unstable_by_key(|(_, name)| *name);
    all
}

const ALIASES: [(&str, &str); 12] = [
    ("us", "US"),
    ("usa", "US"),
    ("unitedstatesofamerica", "US"),
    ("america", "US"),
    ("uk", "GB"),
    ("greatbritain", "GB"),
    ("england", "GB"),
    ("scotland", "GB"),
    ("wales", "GB"),
    ("northernireland", "GB"),
    ("holland", "NL"),
    ("brd", "DE"),
];

fn current_code(code: &str) -> Option<String> {
    let upper = code.to_ascii_uppercase();
    match CURRENT_CODES.iter().find(|(c, _)| *c == upper) {
        Some((_, now)) => now.map(str::to_owned),
        None => Some(upper),
    }
}

pub fn country_code(country: &str) -> Option<String> {
    let given = js::trim(country);
    if given.is_empty() {
        return None;
    }
    if given.len() == 2
        && given.bytes().all(|b| b.is_ascii_alphabetic())
        && let Some(code) = current_code(given)
        && CODES.contains(code.as_str())
    {
        return Some(code);
    }
    let k = key(given);
    if let Some(code) = BY_NAME.get(k.as_str()) {
        return Some((*code).to_owned());
    }
    let joined = k.replace(' ', "");
    ALIASES.iter().find(|(a, _)| *a == joined).map(|(_, c)| (*c).to_owned())
}

pub fn postal_address_of(value: &Value) -> Option<PostalAddress> {
    let a = address_answer(value)?;
    if a.lines.is_empty() || a.city.is_empty() {
        return None;
    }
    let country = country_code(&a.country)?;
    Some(PostalAddress {
        lines: a.lines.into_iter().take(5).collect(),
        city: a.city,
        region: (!a.region.is_empty()).then_some(a.region),
        postal_code: (!a.postal_code.is_empty()).then_some(a.postal_code),
        country,
    })
}
