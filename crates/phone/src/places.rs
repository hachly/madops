// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::collate::locale_compare;
use madops_base::seams::declared::phone::OfferedNumber;
use madops_base::shared::js::{is_space, len16, to_lower, trim};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::area_codes::{AREA_CODES, TOLL_FREE_CODES};

const BY_AREA_CODE: [&str; 2] = ["US", "CA"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchBy {
    AreaCode,
    Locality,
}

impl SearchBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AreaCode => "areaCode",
            Self::Locality => "locality",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub value: String,
    pub name: String,
}

pub fn search_by(country: &str, number_type: Option<&str>) -> Option<SearchBy> {
    if BY_AREA_CODE.contains(&country) {
        return if number_type == Some("mobile") { None } else { Some(SearchBy::AreaCode) };
    }
    if number_type == Some("mobile") || number_type == Some("toll-free") { None } else { Some(SearchBy::Locality) }
}

pub fn toll_free_places() -> Vec<Place> {
    TOLL_FREE_CODES.iter().map(|code| Place { value: (*code).to_owned(), name: "Toll-free".to_owned() }).collect()
}

pub fn area_code_places(country: &str) -> Vec<Place> {
    AREA_CODES
        .iter()
        .filter(|(_, c, _, _)| *c == country)
        .map(|(code, _, region, cities)| {
            let mut parts: Vec<&str> = cities.to_vec();
            parts.push(region);
            Place { value: (*code).to_owned(), name: parts.join(", ") }
        })
        .collect()
}

pub fn locality_places(offers: &[OfferedNumber]) -> Vec<Place> {
    let mut named: Vec<(String, String)> = Vec::new();
    for o in offers {
        let Some(Some(locality)) = &o.locality else { continue };
        let town = trim(locality);
        if town.is_empty() || named.iter().any(|(value, _)| value == town) {
            continue;
        }
        let region = o.region.as_deref().map(trim).unwrap_or("");
        let name = if !region.is_empty() && region != o.country && region != town { format!("{town}, {region}") } else { town.to_owned() };
        named.push((town.to_owned(), name));
    }
    let mut places: Vec<Place> = named.into_iter().map(|(value, name)| Place { value, name }).collect();
    places.sort_by(|a, b| locale_compare(&a.name, &b.name));
    places
}

static CONTAINS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([+*%])?([0-9A-Za-z]+)([$*%])?$").expect("contains pattern"));

pub fn contains_pattern(raw: &str) -> Option<String> {
    let pattern: String = raw.chars().filter(|c| !(is_space(*c) || matches!(c, '-' | '.' | '(' | ')'))).collect();
    let length = len16(&pattern);
    if !(2..=16).contains(&length) {
        return None;
    }
    let parts = CONTAINS.captures(&pattern)?;
    let wildcard = pattern.contains('*') || pattern.contains('%');
    let core = parts.get(2).map(|m| m.as_str().len()).unwrap_or(0);
    if wildcard && core < 2 { None } else { Some(pattern) }
}

pub fn in_town(offers: &[OfferedNumber], town: &str) -> Option<Vec<OfferedNumber>> {
    if !offers.is_empty() && offers.iter().all(|o| !matches!(o.locality, Some(Some(_)))) {
        return None;
    }
    let want = to_lower(trim(town));
    Some(offers.iter().filter(|o| matches!(&o.locality, Some(Some(l)) if to_lower(trim(l)) == want)).cloned().collect())
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeptTown {
    pub place: Place,
    pub seen: i64,
}

pub fn kept_towns(before: &[KeptTown], found: &[Place], now: i64, keep_ms: i64, most: usize) -> Vec<KeptTown> {
    let mut kept: Vec<KeptTown> = Vec::new();
    for place in found {
        match kept.iter_mut().find(|t| t.place.value == place.value) {
            Some(existing) => *existing = KeptTown { place: place.clone(), seen: now },
            None => kept.push(KeptTown { place: place.clone(), seen: now }),
        }
    }
    for town in before {
        if !kept.iter().any(|t| t.place.value == town.place.value) && now - town.seen < keep_ms {
            kept.push(town.clone());
        }
    }
    kept.sort_by(|a, b| b.seen.cmp(&a.seen));
    kept.truncate(most);
    kept
}

static TOWN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\p{L}\p{M}][\p{L}\p{M}\s'’.,&()/-]{0,79}$").expect("town pattern"));
static THREE_DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{3}$").expect("area code pattern"));

fn type_word(number_type: &str) -> &'static str {
    match number_type {
        "mobile" => "Mobile",
        "toll-free" => "Toll-free",
        _ => "Local",
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SearchProblem {
    pub field: String,
    pub message: String,
}

fn problem(field: &str, message: String) -> Option<SearchProblem> {
    Some(SearchProblem { field: field.to_owned(), message })
}

pub fn search_problem(country: &str, number_type: Option<&str>, area_code: Option<&str>, locality: Option<&str>, contains: Option<&str>) -> Option<SearchProblem> {
    let by = search_by(country, number_type);
    let places = "phone-numbers.places lists the places to pick from.";
    let code = area_code.map(trim);
    if let Some(code) = code.filter(|_| number_type == Some("toll-free") && BY_AREA_CODE.contains(&country)) {
        if !TOLL_FREE_CODES.contains(&code) {
            return problem("areaCode", format!("\"{code}\" is not a toll-free code. Toll-free numbers are searched by {}, or without one.", TOLL_FREE_CODES.join(", ")));
        }
    } else if let Some(code) = code {
        let Some(by) = by else {
            return problem("areaCode", format!("{} numbers are not searched by area code. Search without one.", type_word(number_type.unwrap_or("local"))));
        };
        if by != SearchBy::AreaCode {
            return problem("areaCode", format!("Only US and Canadian numbers are searched by area code; numbers elsewhere by town or city (locality). {places}"));
        }
        if !THREE_DIGITS.is_match(code) {
            return problem("areaCode", format!("\"{code}\" is not an area code: an area code is three digits, such as 212. {places}"));
        }
        if TOLL_FREE_CODES.contains(&code) {
            return problem("areaCode", format!("{code} is a toll-free code: search toll-free numbers (type toll-free) with it."));
        }
        if !AREA_CODES.iter().any(|(c, k, _, _)| *c == code && *k == country) {
            return problem("areaCode", format!("{code} is not an area code in service in {}. {places}", if country == "US" { "the US" } else { "Canada" }));
        }
    }
    if let Some(locality) = locality {
        let town = trim(locality);
        if let Some(kind @ ("mobile" | "toll-free")) = number_type {
            return problem("locality", format!("{} numbers are not searched by town or city. Search without one.", type_word(kind)));
        }
        let Some(by) = by else {
            return problem("locality", format!("{} numbers are not searched by town or city. Search without one.", type_word(number_type.unwrap_or("local"))));
        };
        if by != SearchBy::Locality {
            return problem("locality", format!("US and Canadian numbers are searched by area code, not by town or city. {places}"));
        }
        if !TOWN.is_match(town) {
            return problem("locality", format!("\"{town}\" is not a town or city. {places}"));
        }
    }
    if let Some(contains) = contains {
        if contains_pattern(contains).is_none() {
            return problem(
                "contains",
                format!(
                    "\"{}\" is not a pattern the carrier searches by. Give 2 to 16 digits or letters the number has in it (such as 555 or FLOWERS); + first matches its start and $ last its end; * (one character) or % (any run) only at either end, with at least two digits or letters, and never two of + $ * % side by side.",
                    trim(contains)
                ),
            );
        }
    }
    None
}

static AREA_REASON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)AreaCode").expect("reason pattern"));
static LOCALITY_REASON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)InLocality|Locality").expect("reason pattern"));
static CONTAINS_REASON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)Contains").expect("reason pattern"));

pub fn refused_field(reason: &str) -> &'static str {
    if AREA_REASON.is_match(reason) {
        return "areaCode";
    }
    if LOCALITY_REASON.is_match(reason) {
        return "locality";
    }
    if CONTAINS_REASON.is_match(reason) {
        return "contains";
    }
    "country"
}
