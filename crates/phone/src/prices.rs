// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::seams::declared::phone::NumberType;
use regex::Regex;

const OFFERED: [(&str, &[&str]); 35] = [
    ("AR", &["toll-free"]),
    ("AT", &["local", "mobile", "toll-free"]),
    ("AU", &["local", "mobile", "toll-free"]),
    ("BE", &["local", "mobile", "toll-free"]),
    ("BR", &["local"]),
    ("CA", &["local", "toll-free"]),
    ("CH", &["local"]),
    ("CL", &["local"]),
    ("CN", &["local", "toll-free"]),
    ("CO", &["local", "toll-free"]),
    ("CZ", &["toll-free"]),
    ("DE", &["local", "mobile"]),
    ("DK", &["mobile"]),
    ("ES", &["local", "toll-free"]),
    ("FI", &["local", "mobile", "toll-free"]),
    ("FR", &["local"]),
    ("GB", &["local", "mobile", "toll-free"]),
    ("ID", &["local", "toll-free"]),
    ("IE", &["local"]),
    ("IL", &["local", "mobile", "toll-free"]),
    ("IT", &["toll-free"]),
    ("JP", &["local", "toll-free"]),
    ("MX", &["local", "mobile", "toll-free"]),
    ("MY", &["local", "toll-free"]),
    ("NL", &["mobile"]),
    ("NO", &["local", "toll-free"]),
    ("NZ", &["local", "toll-free"]),
    ("PE", &["toll-free"]),
    ("PH", &["local", "toll-free"]),
    ("PL", &["local"]),
    ("PT", &["mobile"]),
    ("RO", &["local", "toll-free"]),
    ("TH", &["local", "mobile", "toll-free"]),
    ("US", &["local", "toll-free"]),
    ("ZA", &["local", "mobile"]),
];

pub fn type_word(number_type: NumberType) -> &'static str {
    match number_type {
        NumberType::Local => "local",
        NumberType::Mobile => "mobile",
        NumberType::TollFree => "toll-free",
    }
}

pub fn type_of_word(word: &str) -> Option<NumberType> {
    match word {
        "local" => Some(NumberType::Local),
        "mobile" => Some(NumberType::Mobile),
        "toll-free" => Some(NumberType::TollFree),
        _ => None,
    }
}

pub fn offered(country: &str, number_type: Option<&str>) -> bool {
    OFFERED.iter().find(|(c, _)| *c == country).is_some_and(|(_, types)| number_type.is_none_or(|t| types.contains(&t)))
}

pub fn offered_countries() -> Vec<String> {
    OFFERED.iter().map(|(c, _)| (*c).to_owned()).collect()
}

pub fn month_item_word(number_type: &str, country: Option<&str>, priced: Option<&dyn Fn(&str) -> bool>) -> String {
    let base = format!("number.{number_type}.month");
    let Some(country) = country.filter(|c| *c != "US") else { return base };
    let own = format!("{base}.{}", country.to_lowercase());
    match priced {
        None => own,
        Some(priced) if priced(&own) => own,
        Some(_) => base,
    }
}

pub fn month_item(number_type: NumberType, country: Option<&str>, priced: Option<&dyn Fn(&str) -> bool>) -> String {
    month_item_word(type_word(number_type), country, priced)
}

static MONTH_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(number\.(?:local|mobile|national|toll-free)\.month)\.[a-z]{2}$").expect("month line pattern"));

pub fn month_line(item: &str, priced: &dyn Fn(&str) -> bool) -> String {
    match MONTH_LINE.captures(item).and_then(|c| c.get(1)) {
        Some(base) if !priced(item) => base.as_str().to_owned(),
        _ => item.to_owned(),
    }
}

pub fn month_price_word(number_type: &str) -> i64 {
    match number_type {
        "toll-free" => 2_150_000,
        _ => 1_150_000,
    }
}
