// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::js;
use crate::phone_parse::{example, has_country, parse};
use crate::wall_clock::{is_time_zone, offset_at};

pub const DEFAULT_PHONE_COUNTRY: &str = "US";

fn typed(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_digit() || matches!(c, '+' | '(' | ')' | '.' | '-' | '/') || js::is_space(c))
}

fn region_or_default(country: Option<&str>) -> &str {
    country.filter(|c| has_country(c)).unwrap_or(DEFAULT_PHONE_COUNTRY)
}

pub fn is_supported_phone_country(country: &str) -> bool {
    has_country(country)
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

pub fn dialable_phone(raw: &str, country: Option<&str>) -> Option<String> {
    let phone = normalise_phone(raw, country)?;
    parse(&phone, None).filter(|p| p.is_valid()).map(|_| phone)
}

pub fn display_phone(phone: &str, country: Option<&str>) -> String {
    let Some(parsed) = parse(js::trim(phone), None) else { return phone.to_owned() };
    let national = country.is_some_and(|c| parsed.country.as_deref() == Some(c) || (parsed.calling_code == "44" && ["GB", "GG", "IM", "JE"].contains(&c)));
    if national { parsed.format_national() } else { parsed.format_international() }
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
    let zones = crate::phone_zones::zones_of(&country);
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
