// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::js;
use crate::money_data::EN_GB_CURRENCIES;

pub const MICROS: i64 = 1_000_000;
pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const MOST_WHOLE: i64 = MAX_SAFE_INTEGER / MICROS;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Money {
    pub amount_micros: i64,
    pub currency: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MoneyErrorReason {
    Currency,
    Range,
    Quantity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoneyError {
    pub path: String,
    pub reason: MoneyErrorReason,
    pub message: String,
}

impl MoneyError {
    fn new(path: &str, reason: MoneyErrorReason, message: String) -> Self {
        Self { path: path.to_owned(), reason, message }
    }
}

impl fmt::Display for MoneyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MoneyError {}

pub const AMOUNT_PATH: &str = "amount";

fn is_safe(n: i128) -> bool {
    n.abs() <= i128::from(MAX_SAFE_INTEGER)
}

fn too_large(path: &str, currency: &str) -> MoneyError {
    MoneyError::new(path, MoneyErrorReason::Range, format!("That amount is too large: amounts stay below {MOST_WHOLE} {currency}."))
}

pub fn exact(amount: Money, path: &str) -> Result<Money, MoneyError> {
    if is_safe(i128::from(amount.amount_micros)) { Ok(amount) } else { Err(too_large(path, &amount.currency)) }
}

fn exact_micros(micros: i128, currency: &str, path: &str) -> Result<Money, MoneyError> {
    match i64::try_from(micros) {
        Ok(m) if is_safe(micros) => Ok(Money { amount_micros: m, currency: currency.to_owned() }),
        _ => Err(too_large(path, currency)),
    }
}

pub fn same_currency(a: &str, b: &str) -> bool {
    a == b
}

pub fn require_same_currency(a: &Money, b: &Money, path: &str) -> Result<(), MoneyError> {
    if same_currency(&a.currency, &b.currency) {
        return Ok(());
    }
    Err(MoneyError::new(path, MoneyErrorReason::Currency, format!("Amounts in {} and {} cannot be put together; use one currency.", a.currency, b.currency)))
}

pub fn add(a: &Money, b: &Money, path: &str) -> Result<Money, MoneyError> {
    require_same_currency(a, b, path)?;
    let x = exact(a.clone(), path)?.amount_micros;
    let y = exact(b.clone(), path)?.amount_micros;
    exact_micros(i128::from(x) + i128::from(y), &a.currency, path)
}

pub fn subtract(a: &Money, b: &Money, path: &str) -> Result<Money, MoneyError> {
    require_same_currency(a, b, path)?;
    let x = exact(a.clone(), path)?.amount_micros;
    let y = exact(b.clone(), path)?.amount_micros;
    exact_micros(i128::from(x) - i128::from(y), &a.currency, path)
}

pub fn times(a: &Money, quantity: f64, path: &str) -> Result<Money, MoneyError> {
    if !(quantity.is_finite() && quantity.fract() == 0.0 && quantity.abs() <= MAX_SAFE_INTEGER as f64) {
        return Err(MoneyError::new(path, MoneyErrorReason::Quantity, "A quantity is a whole number.".to_owned()));
    }
    let x = exact(a.clone(), path)?.amount_micros;
    exact_micros(i128::from(x) * (quantity as i128), &a.currency, path)
}

pub fn sum(currency: &str, amounts: &[Money], path: &str) -> Result<Money, MoneyError> {
    let mut total = Money { amount_micros: 0, currency: currency.to_owned() };
    for a in amounts {
        total = add(&total, a, path)?;
    }
    Ok(total)
}

const ZERO_DECIMAL: [&str; 17] = ["BIF", "CLP", "DJF", "GNF", "ISK", "JPY", "KMF", "KRW", "PYG", "RWF", "UGX", "UYI", "VND", "VUV", "XAF", "XOF", "XPF"];
const THREE_DECIMAL: [&str; 7] = ["BHD", "IQD", "JOD", "KWD", "LYD", "OMR", "TND"];

pub fn minor_unit(currency: &str) -> i64 {
    if ZERO_DECIMAL.contains(&currency) {
        MICROS
    } else if THREE_DECIMAL.contains(&currency) {
        1_000
    } else {
        10_000
    }
}

pub fn decimals_of(currency: &str) -> usize {
    match minor_unit(currency) {
        MICROS => 0,
        1_000 => 3,
        _ => 2,
    }
}

static WRITTEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(-?)([0-9]+)(?:\.([0-9]+))?(?:e([+-][0-9]+))?$").expect("written amount pattern"));

pub fn micros_of_amount(amount: f64, currency: Option<&str>, path: &str) -> Result<i64, MoneyError> {
    let text = js::number_string(amount);
    let caps = if amount.is_finite() { WRITTEN.captures(&text) } else { None };
    let Some(caps) = caps else {
        return Err(MoneyError::new(path, MoneyErrorReason::Range, "An amount is a number in the currency's own unit, such as 49.99.".to_owned()));
    };
    let part = |i: usize| caps.get(i).map_or("", |m| m.as_str());
    let negative = part(1) == "-";
    let whole = part(2);
    let exponent: i64 = caps.get(4).map_or(Ok(0), |m| m.as_str().trim_start_matches('+').parse()).unwrap_or(0);
    let joined = format!("{whole}{}", part(3));
    let digits = joined.trim_end_matches('0');
    let point = whole.len() as i64 + exponent;
    let places = (digits.len() as i64 - point).max(0);
    let most = currency.map_or(6, |c| decimals_of(c) as i64);
    if places > most {
        let which = currency.map_or_else(|| "An amount".to_owned(), |c| format!("A {c} amount"));
        let message = if most == 0 { format!("{which} is a whole number: {text} has decimals.") } else { format!("{which} has at most {most} decimal places: {text} has {places}.") };
        return Err(MoneyError::new(path, MoneyErrorReason::Range, message));
    }
    let range = || {
        let suffix = currency.map_or_else(String::new, |c| format!(" {c}"));
        MoneyError::new(path, MoneyErrorReason::Range, format!("That amount is too large: amounts stay below {MOST_WHOLE}{suffix}."))
    };
    let micros: i128 = if digits.is_empty() {
        0
    } else {
        let scale = u32::try_from(point - digits.len() as i64 + 6).map_err(|_| range())?;
        let base: i128 = digits.parse().map_err(|_| range())?;
        10i128.checked_pow(scale).and_then(|p| base.checked_mul(p)).ok_or_else(range)?
    };
    let signed = if negative { -micros } else { micros };
    if !is_safe(signed) {
        return Err(range());
    }
    Ok(signed as i64)
}

pub fn is_whole_minor(amount_micros: i64, currency: &str) -> bool {
    is_safe(i128::from(amount_micros)) && amount_micros % minor_unit(currency) == 0
}

pub fn round_minor(amount_micros: i64, currency: &str) -> i64 {
    let unit = minor_unit(currency);
    let sign = if amount_micros < 0 { -1 } else { 1 };
    sign * ((amount_micros.abs() + unit / 2) / unit) * unit
}

pub fn floor_minor(amount_micros: i64, currency: &str) -> i64 {
    let unit = minor_unit(currency);
    amount_micros.div_euclid(unit) * unit
}

pub fn share(amount_micros: i64, numerator: i64, denominator: i64, currency: &str) -> Result<i64, MoneyError> {
    let d = i128::from(denominator);
    assert!(d != 0, "Division by zero");
    let result = (i128::from(amount_micros) * i128::from(numerator) * 2 + d) / (d * 2);
    let number = result as f64;
    let rounded = if number.abs() <= MAX_SAFE_INTEGER as f64 { round_minor(number as i64, currency) } else { return Err(too_large(AMOUNT_PATH, currency)) };
    exact(Money { amount_micros: rounded, currency: currency.to_owned() }, AMOUNT_PATH).map(|m| m.amount_micros)
}

pub fn money(amount_micros: i64, currency: &str) -> Money {
    Money { amount_micros, currency: currency.to_owned() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CurrencyDisplay {
    Symbol,
    NarrowSymbol,
}

fn en_gb(currency: &str) -> Option<&'static (&'static str, bool, &'static str, &'static str, u32)> {
    EN_GB_CURRENCIES.iter().find(|(c, ..)| *c == currency)
}

fn well_formed(currency: &str) -> bool {
    currency.len() == 3 && currency.bytes().all(|b| b.is_ascii_alphabetic())
}

pub fn currency_display(locale: &str, currency: &str) -> Option<CurrencyDisplay> {
    if locale != "en-GB" {
        return None;
    }
    let narrow = en_gb(currency).is_some_and(|e| e.1);
    Some(if narrow { CurrencyDisplay::NarrowSymbol } else { CurrencyDisplay::Symbol })
}

fn currency_parts(currency: &str, british: bool) -> Option<(String, usize)> {
    if !well_formed(currency) {
        return None;
    }
    let code = currency.to_ascii_uppercase();
    let data = en_gb(&code);
    let prefix = match code.as_str() {
        "USD" if !british => "$".to_owned(),
        "JPY" if !british => "¥".to_owned(),
        _ => match data {
            Some(&(_, false, prefix, ..)) => prefix.to_owned(),
            _ => format!("{code}\u{a0}"),
        },
    };
    Some((prefix, data.map_or(2, |c| c.4 as usize)))
}

pub fn currency_digits(currency: &str) -> Option<usize> {
    currency_parts(currency, false).map(|(_, digits)| digits)
}

pub fn currency_symbol_en(currency: &str) -> Option<String> {
    currency_parts(currency, false).map(|(prefix, _)| prefix.trim_end_matches('\u{a0}').to_owned())
}

pub fn format_currency_en(amount: f64, currency: &str) -> Option<String> {
    let (prefix, digits) = currency_parts(currency, false)?;
    let micros = amount * MICROS as f64;
    if micros.is_finite() && micros.abs() < 1e30 {
        return Some(display(micros.round() as i128, currency));
    }
    Some(format_currency(amount, &prefix, "", digits))
}

pub fn format_currency_en_gb_symbol(amount: f64, currency: &str) -> Option<String> {
    let (prefix, digits) = currency_parts(currency, true)?;
    Some(format_currency(amount, &prefix, "", digits))
}

pub fn format_currency_en_gb(amount: f64, currency: &str) -> String {
    let code = currency.to_ascii_uppercase();
    assert!(well_formed(&code), "Invalid currency code : {currency}");
    let (prefix, suffix, digits) = match en_gb(&code) {
        Some(&(_, _, p, s, d)) => (p.to_owned(), s.to_owned(), d as usize),
        None => (format!("{code}\u{a0}"), String::new(), 2),
    };
    format_currency(amount, &prefix, &suffix, digits)
}

fn format_currency(amount: f64, prefix: &str, suffix: &str, digits: usize) -> String {
    let sign = if amount.is_sign_negative() && !amount.is_nan() { "-" } else { "" };
    if !amount.is_finite() {
        let shown = if amount.is_nan() { "NaN" } else { "∞" };
        return format!("{sign}{}{shown}{suffix}", prefix.trim_end_matches('\u{a0}'));
    }
    let (whole, fraction) = rounded_half_expand(amount.abs(), digits);
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let fraction = if digits == 0 { String::new() } else { format!(".{fraction}") };
    format!("{sign}{prefix}{grouped}{fraction}{suffix}")
}

fn rounded_half_expand(abs: f64, digits: usize) -> (String, String) {
    let text = js::number_string(abs);
    let (mantissa, exponent) = match text.split_once('e') {
        Some((m, e)) => (m.to_owned(), e.trim_start_matches('+').parse::<i64>().unwrap_or(0)),
        None => (text, 0),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa.as_str(), ""));
    let all: Vec<u8> = format!("{int_part}{frac_part}").bytes().map(|b| b - b'0').collect();
    let shift = int_part.len() as i64 + exponent - all.len() as i64 + digits as i64;
    let mut kept: Vec<u8> = if shift >= 0 {
        all.iter().copied().chain(std::iter::repeat_n(0, shift as usize)).collect()
    } else {
        let cut = all.len() as i64 + shift;
        if cut < 0 {
            Vec::new()
        } else {
            let mut kept = all[..cut as usize].to_vec();
            if all.get(cut as usize).is_some_and(|d| *d >= 5) {
                let mut i = kept.len();
                loop {
                    if i == 0 {
                        kept.insert(0, 1);
                        break;
                    }
                    i -= 1;
                    if kept[i] == 9 {
                        kept[i] = 0;
                    } else {
                        kept[i] += 1;
                        break;
                    }
                }
            }
            kept
        }
    };
    while kept.len() < digits + 1 {
        kept.insert(0, 0);
    }
    let s: String = kept.iter().map(|d| char::from(b'0' + d)).collect();
    let (w, f) = s.split_at(s.len() - digits);
    let w = w.trim_start_matches('0');
    (if w.is_empty() { "0".to_owned() } else { w.to_owned() }, f.to_owned())
}

pub fn display(amount_micros: impl Into<i128>, currency: &str) -> String {
    let micros: i128 = amount_micros.into();
    let code = currency.to_ascii_uppercase();
    if !well_formed(&code) {
        return coded(micros, currency);
    }
    let (prefix, digits) = match code.as_str() {
        "USD" => ("$".to_owned(), 2),
        "JPY" => ("\u{a5}".to_owned(), 0),
        _ => match en_gb(&code) {
            Some(&(_, _, prefix, _, digits)) => (prefix.to_owned(), digits),
            None => (format!("{code}\u{a0}"), 2),
        },
    };
    let unit = 10i128.pow(6u32.saturating_sub(digits));
    let abs = micros.abs();
    let sign = if micros < 0 { "-" } else { "" };
    if abs > 0 && abs * 2 < unit {
        return format!("{sign}<{}", display(unit, &code));
    }
    let units = (abs + unit / 2) / unit;
    let scale = 10i128.pow(digits);
    let whole = (units / scale).to_string();
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let fraction = if digits == 0 { String::new() } else { format!(".{:0width$}", units % scale, width = digits as usize) };
    format!("{sign}{prefix}{grouped}{fraction}")
}

pub fn format(amount_micros: impl Into<i128>, currency: &str) -> String {
    display(amount_micros, currency)
}

fn coded(micros: i128, currency: &str) -> String {
    let unit = i128::from(minor_unit(currency));
    let decimals = decimals_of(currency);
    let abs = micros.abs();
    let whole = abs / i128::from(MICROS);
    let fraction = (abs % i128::from(MICROS)) / unit;
    let sign = if micros < 0 { "-" } else { "" };
    if decimals == 0 { format!("{sign}{whole} {currency}") } else { format!("{sign}{whole}.{fraction:0decimals$} {currency}") }
}

pub trait IntoMicros {
    fn micros(&self) -> i128;
}

impl IntoMicros for i64 {
    fn micros(&self) -> i128 {
        i128::from(*self)
    }
}

impl IntoMicros for i128 {
    fn micros(&self) -> i128 {
        *self
    }
}

impl IntoMicros for f64 {
    fn micros(&self) -> i128 {
        if self.is_finite() { self.trunc() as i128 } else { 0 }
    }
}

impl IntoMicros for &str {
    fn micros(&self) -> i128 {
        let text = js::trim(self);
        let b = text.as_bytes();
        let start = usize::from(matches!(b.first(), Some(b'+' | b'-')));
        let end = start + b[start..].iter().take_while(|c| c.is_ascii_digit()).count();
        if end == start {
            return 0;
        }
        let digits = text[start..end].trim_start_matches('0');
        let n: i128 = if digits.is_empty() { 0 } else { digits.parse().unwrap_or(i128::MAX) };
        if b[0] == b'-' { -n } else { n }
    }
}

impl IntoMicros for String {
    fn micros(&self) -> i128 {
        self.as_str().micros()
    }
}

impl IntoMicros for Value {
    fn micros(&self) -> i128 {
        match self {
            Value::Number(n) => n.as_i64().map(i128::from).or_else(|| n.as_u64().map(i128::from)).unwrap_or_else(|| n.as_f64().unwrap_or(0.0).micros()),
            Value::String(s) => s.as_str().micros(),
            _ => panic!("Cannot convert {self} to a BigInt"),
        }
    }
}

impl<T: IntoMicros> IntoMicros for &T {
    fn micros(&self) -> i128 {
        (**self).micros()
    }
}

pub fn micros_of(value: impl IntoMicros) -> i128 {
    value.micros()
}

pub fn total_of<T: IntoMicros>(amounts: &[T]) -> i128 {
    amounts.iter().map(IntoMicros::micros).sum()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrencyTotal {
    pub currency: String,
    pub amount_micros: i128,
}

pub fn totals_by_currency<M: IntoMicros, C: AsRef<str>>(items: impl IntoIterator<Item = (M, C)>) -> Vec<CurrencyTotal> {
    let mut by: Vec<(String, i128)> = Vec::new();
    for (amount, currency) in items {
        let currency = currency.as_ref();
        match by.iter_mut().find(|(c, _)| c == currency) {
            Some((_, total)) => *total += amount.micros(),
            None => by.push((currency.to_owned(), amount.micros())),
        }
    }
    by.sort_by(|(a, _), (b, _)| js::cmp16(a, b));
    by.into_iter().map(|(currency, amount_micros)| CurrencyTotal { currency, amount_micros }).collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AsNumber {
    pub amount_micros: serde_json::Number,
    pub exact: bool,
}

pub fn as_number(micros: i128) -> AsNumber {
    let number = micros as f64;
    let exact = is_safe(micros);
    let text = js::number_string(number);
    let amount_micros = match (text.parse::<i64>(), text.parse::<u64>()) {
        (Ok(n), _) => serde_json::Number::from(n),
        (_, Ok(n)) => serde_json::Number::from(n),
        _ => serde_json::Number::from_f64(number).unwrap_or_else(|| serde_json::Number::from(0)),
    };
    AsNumber { amount_micros, exact }
}

pub fn to_locale_string_en(amount: f64) -> String {
    let text = format_currency(amount, "", "", 3);
    if amount.is_finite() {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}
