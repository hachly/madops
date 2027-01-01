// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::js;
use crate::phone_parse::{example, has_country, parse};
use crate::phone_zones::{address_time_zone, zones_of};
use crate::wall_clock::{is_time_zone, offset_at};

pub const DEFAULT_PHONE_COUNTRY: &str = "US";

fn typed(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_digit() || matches!(c, '+' | '(' | ')' | '.' | '-' | '/') || js::is_space(c))
}

fn region_or_default(country: Option<&str>) -> &str {
    country.filter(|c| has_country(c)).unwrap_or(DEFAULT_PHONE_COUNTRY)
}

pub fn normalise_phone(raw: &str, country: Option<&str>) -> Option<String> {
    let text = js::trim(raw);
    if !typed(text) {
        return None;
    }
    let written = match text.strip_prefix("00") {
        Some(rest) => format!("+{rest}"),
        None => text.to_owned(),
    };
    let parsed = parse(&written, Some(region_or_default(country)))?;
    parsed.is_possible().then(|| parsed.number())
}

const PHONE_KINDS: [&str; 21] =
    ["cell", "cellphone", "cellular", "mobile", "mob", "mobil", "handy", "home", "house", "work", "office", "business", "direct", "main", "landline", "personal", "private", "phone", "c", "h", "w"];

pub fn phone_and_kind(raw: &str) -> Option<(&str, &str)> {
    let (number, kind) = raw.split_at(raw.rfind(|c: char| c.is_ascii_digit())? + 1);
    let mut words = kind.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).peekable();
    words.peek()?;
    (typed(js::trim(number)) && words.all(|w| PHONE_KINDS.contains(&js::to_lower(w).as_str()))).then(|| (js::trim(number), js::trim(kind)))
}

pub fn dialable_phone(raw: &str, country: Option<&str>) -> Option<String> {
    let phone = normalise_phone(raw, country)?;
    parse(&phone, None).filter(|p| p.is_valid()).map(|_| phone)
}

pub fn display_phone(phone: &str, country: Option<&str>) -> String {
    let Some(parsed) = parse(js::trim(phone), None) else { return phone.to_owned() };
    let national = country.is_some_and(|c| parsed.country.as_deref() == Some(c) || (parsed.calling_code == "44" && ["GB", "GG", "IM", "JE"].contains(&c)));
    if national { parsed.format_national() } else { parsed.format_international() }
}

static IN_WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(^|[\s("'“‘])(\+[1-9]\d{6,14})\b"#).unwrap_or_else(|e| panic!("phone in words: {e}")));

pub fn display_phones(text: &str) -> String {
    IN_WORDS.replace_all(text, |found: &regex::Captures<'_>| format!("{}{}", &found[1], display_phone(&found[2], None))).into_owned()
}

pub fn example_phone(country: Option<&str>) -> String {
    example(region_or_default(country)).or_else(|| example(DEFAULT_PHONE_COUNTRY)).map(|p| p.format_international()).unwrap_or_default()
}

pub fn is_e164(value: &str) -> bool {
    value.starts_with('+') && normalise_phone(value, Some(DEFAULT_PHONE_COUNTRY)).as_deref() == Some(value)
}

pub fn phone_country(phone: &str) -> Option<String> {
    parse(js::trim(phone), None)?.country
}

pub fn phone_calling_code(phone: &str) -> Option<String> {
    parse(js::trim(phone), None).map(|p| p.calling_code)
}

pub fn phone_possible_countries(phone: &str) -> Vec<String> {
    parse(js::trim(phone), None).map(|p| p.possible_countries()).unwrap_or_default()
}

const HALF_YEAR_MS: i64 = 182 * 86_400_000;

pub fn phone_time_zone(phone: &str, now: i64) -> Option<String> {
    let country = phone_country(phone)?;
    let zones = zones_of(&country);
    let first = *zones.first()?;
    let one_clock = [now, now + HALF_YEAR_MS].iter().all(|at| zones.iter().all(|z| offset_at(*at, z) == offset_at(*at, first)));
    one_clock.then(|| first.to_owned())
}

pub fn contact_zone(time_zone: Option<&str>, phone: Option<&str>, now: i64) -> Option<String> {
    if let Some(own) = time_zone
        && is_time_zone(own)
    {
        return Some(own.to_owned());
    }
    phone.and_then(|p| phone_time_zone(p, now))
}

fn has_clock(country: &str, zone: &str, now: i64) -> bool {
    let start = now - now.rem_euclid(31_557_600_000);
    [start, start + HALF_YEAR_MS].iter().any(|at| {
        let (own, theirs) = (Some(offset_at(*at, zone)), zones_of(country).iter().map(|z| offset_at(*at, z)));
        theirs.clone().min() <= own && own <= theirs.max()
    })
}

pub fn zone_from_home(phone: Option<&str>, address: Option<&Value>, home: &str, now: i64) -> String {
    let Some(by_phone) = phone.and_then(phone_country) else { return home.to_owned() };
    let text = |key: &str| address.and_then(|a| a[key].as_str()).unwrap_or_default();
    let country = Some(text("country")).filter(|c| !zones_of(c).is_empty()).unwrap_or(&by_phone);
    if [country, &by_phone].iter().any(|c| has_clock(c, home, now)) { home.to_owned() } else { address_time_zone(country, text("region"), home) }
}
