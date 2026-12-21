// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::js;
use crate::money::{MAX_SAFE_INTEGER, MICROS, decimals_of};
use crate::money_data::{CURRENCY_NAMES, NUMBER_FORMATS};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NumberFormat {
    pub decimal: char,
    pub group: String,
}

pub fn default_number_format() -> NumberFormat {
    NumberFormat { decimal: '.', group: ",".to_owned() }
}

pub fn number_format_of(country: Option<&str>) -> NumberFormat {
    let Some(country) = country.filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase())) else { return default_number_format() };
    NUMBER_FORMATS.iter().find(|(c, ..)| *c == country).map_or_else(default_number_format, |&(_, decimal, group)| NumberFormat { decimal, group: group.to_owned() })
}

static ZEROS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[-−]?0*$").expect("zeros pattern"));

pub fn decimal_mark_of(digits: &str, currency: Option<&str>) -> Option<char> {
    let body: String = digits.chars().filter(|c| !(js::is_space(*c) || *c == '\'' || *c == '’')).collect();
    let at = match (body.rfind('.'), body.rfind(',')) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => return None,
    };
    let after = js::len16(&body[at + 1..]);
    let decimal = after != 3 || currency.is_some_and(|c| decimals_of(c) == 3) || ZEROS.is_match(&body[..at]);
    decimal.then(|| char::from(body.as_bytes()[at]))
}

pub fn written_micros(amount_micros: i64, currency: &str) -> String {
    let digits = format!("{:07}", amount_micros.unsigned_abs());
    let places = decimals_of(currency);
    let (whole, tail) = digits.split_at(digits.len() - 6);
    let mut fraction = tail.trim_end_matches('0').to_owned();
    while fraction.len() < places {
        fraction.push('0');
    }
    if fraction.len() == 3 && places != 3 {
        fraction.push('0');
    }
    let sign = if amount_micros < 0 { "-" } else { "" };
    if fraction.is_empty() { format!("{sign}{whole}") } else { format!("{sign}{whole}.{fraction}") }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MoneyTextErrorReason {
    Empty,
    Malformed,
    Currency,
    Decimals,
    Range,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoneyTextError {
    pub reason: MoneyTextErrorReason,
    pub message: String,
}

impl fmt::Display for MoneyTextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MoneyTextError {}

fn currency_names(currency: &str) -> Vec<String> {
    let mut names = vec![currency.to_owned()];
    if currency.len() == 3 && currency.bytes().all(|b| b.is_ascii_alphabetic()) {
        let code = currency.to_ascii_uppercase();
        match CURRENCY_NAMES.iter().find(|(c, _)| *c == code) {
            Some((_, symbols)) => names.extend(symbols.iter().map(|s| (*s).to_owned())),
            None => names.push(code),
        }
    }
    names
}

static CURRENCY_SIGN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Sc}").expect("currency sign pattern"));
static THREE_LETTERS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z]{3}$").expect("three letters pattern"));

fn looks_like_currency(marker: &str) -> bool {
    CURRENCY_SIGN.is_match(marker) || THREE_LETTERS.is_match(marker)
}

fn spaces() -> &'static str {
    js::SPACE_CLASS.trim_start_matches('[').trim_end_matches(']')
}

static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"[{}\x{{a0}}\x{{2007}}\x{{202f}}\x{{2009}}]", spaces())).expect("spaces pattern"));
static SIGN: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^[-−]{}*", js::SPACE_CLASS)).expect("sign pattern"));
static BRACKETED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\(([^\n\r\x{2028}\x{2029}]*)\)$").expect("bracketed pattern"));
static LEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^([^0-9{}.,'’()\-−+]+){}*", spaces(), js::SPACE_CLASS)).expect("lead pattern"));
static TRAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"{}*([^0-9{}.,'’()\-−+]+)$", js::SPACE_CLASS, spaces())).expect("trail pattern"));
static BODY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9.,'’ ]+$").expect("body pattern"));
static PLAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]+)(?:\.([0-9]+))?$").expect("plain pattern"));

fn all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn grouped(whole: &str, separators: &[&str]) -> Option<String> {
    if all_digits(whole) {
        return Some(whole.to_owned());
    }
    for g in separators {
        if !whole.contains(g) {
            continue;
        }
        let groups: Vec<&str> = whole.split(g).collect();
        let first = groups[0];
        let rest = &groups[1..];
        let last = rest.last().copied().unwrap_or("");
        let middle = &rest[..rest.len().saturating_sub(1)];
        let sized = |x: &str, lo: usize, hi: usize| all_digits(x) && (lo..=hi).contains(&x.len());
        let western = sized(first, 1, 3) && rest.iter().all(|x| sized(x, 3, 3));
        let indian = sized(first, 1, 2) && sized(last, 3, 3) && middle.iter().all(|x| sized(x, 2, 2));
        return (western || indian).then(|| groups.concat());
    }
    None
}

pub fn micros_of_text(text: &str, currency: &str, format: Option<&NumberFormat>) -> Result<i64, MoneyTextError> {
    let default = default_number_format();
    let format = format.unwrap_or(&default);
    let raw = js::trim(text);
    let said = js::json_string(raw);
    if raw.is_empty() {
        return Err(MoneyTextError { reason: MoneyTextErrorReason::Empty, message: "There is no amount.".to_owned() });
    }
    let example = if format.decimal == '.' { "1,234.56".to_owned() } else { format!("1{}234,56", if format.group == "," { "." } else { format.group.as_str() }) };
    let malformed = || MoneyTextError { reason: MoneyTextErrorReason::Malformed, message: format!("{said} is not an amount of money as this Sub-account writes them, such as {example}.") };
    let normalized: String = raw.nfkc().collect();
    let mut body = js::trim(&SPACES.replace_all(&normalized, " ")).to_owned();
    let mut negative = false;
    let sign = |body: &mut String, negative: &mut bool| -> Result<(), MoneyTextError> {
        let Some(m) = SIGN.find(body) else { return Ok(()) };
        if *negative {
            return Err(malformed());
        }
        *negative = true;
        *body = body[m.end()..].to_owned();
        Ok(())
    };
    if let Some(inner) = BRACKETED.captures(&body).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned()) {
        negative = true;
        body = js::trim(&inner).to_owned();
    }
    sign(&mut body, &mut negative)?;
    let mut markers: Vec<String> = Vec::new();
    if let Some(c) = LEAD.captures(&body) {
        markers.push(c.get(1).map_or("", |m| m.as_str()).to_owned());
        let end = c.get(0).map_or(0, |m| m.end());
        body = body[end..].to_owned();
    }
    sign(&mut body, &mut negative)?;
    if let Some(c) = TRAIL.captures(&body) {
        markers.push(c.get(1).map_or("", |m| m.as_str()).to_owned());
        let start = c.get(0).map_or(body.len(), |m| m.start());
        body.truncate(start);
    }
    let names = currency_names(currency);
    for marker in &markers {
        let upper = marker.to_uppercase();
        if names.iter().any(|n| *n == upper) {
            continue;
        }
        if !looks_like_currency(marker) {
            return Err(malformed());
        }
        return Err(MoneyTextError { reason: MoneyTextErrorReason::Currency, message: format!("{said} is in another currency ({marker}); values here are in {currency}.") });
    }
    if !BODY.is_match(&body) || !body.ends_with(|c: char| c.is_ascii_digit()) {
        return Err(malformed());
    }
    let mark = decimal_mark_of(&body, Some(currency));
    let read = || -> Option<(String, String)> {
        let parts: Vec<&str> = match mark {
            None => vec![body.as_str()],
            Some(m) => body.split(m).collect(),
        };
        if parts.len() > 2 {
            return None;
        }
        let before = parts[0];
        let fraction = parts.get(1).copied().unwrap_or("");
        if parts.len() == 2 && !all_digits(fraction) {
            return None;
        }
        let mut separators: Vec<&str> = Vec::new();
        if mark != Some(',') {
            separators.push(",");
        }
        if mark != Some('.') {
            separators.push(".");
        }
        separators.extend([" ", "'", "’"]);
        let whole = grouped(if before.is_empty() && parts.len() == 2 { "0" } else { before }, &separators)?;
        Some((whole, fraction.to_owned()))
    };
    let plain = || -> Option<(String, String)> {
        let c = PLAIN.captures(&body)?;
        Some((c.get(1).map_or("0", |m| m.as_str()).to_owned(), c.get(2).map_or("", |m| m.as_str()).to_owned()))
    };
    let (whole, fraction) = read().or_else(plain).ok_or_else(malformed)?;
    let fraction = fraction.trim_end_matches('0');
    if fraction.len() > 6 {
        return Err(MoneyTextError { reason: MoneyTextErrorReason::Decimals, message: format!("{said} has more than 6 decimal places, the most an amount keeps.") });
    }
    let range = || MoneyTextError { reason: MoneyTextErrorReason::Range, message: format!("{said} is more than the largest amount that can be kept, 9,007,199,254.740991.") };
    let whole = whole.trim_start_matches('0');
    let whole: i128 = if whole.is_empty() { 0 } else if whole.len() > 30 { return Err(range()) } else { whole.parse().map_err(|_| range())? };
    let fraction: i128 = format!("{fraction:0<6}").parse().unwrap_or(0);
    let micros = whole * i128::from(MICROS) + fraction;
    if micros > i128::from(MAX_SAFE_INTEGER) {
        return Err(range());
    }
    let amount = micros as i64;
    Ok(if negative && amount != 0 { -amount } else { amount })
}
