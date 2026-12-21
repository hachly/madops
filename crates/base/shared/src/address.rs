// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde::{Deserialize, Serialize};

use crate::js;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostalAddress {
    pub lines: Vec<String>,
    pub city: String,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub postal_code: Option<String>,
    pub country: String,
}

const POSTCODE_FIRST: [&str; 31] = [
    "AD", "AT", "BE", "CH", "CZ", "DE", "DK", "EE", "ES", "FI", "FO", "FR", "GL", "GR", "HR", "HU", "IS", "LI", "LT", "LU", "LV", "MC", "NL", "NO", "PL", "PT", "SE", "SI", "SK", "SM", "VA",
];
const POSTCODE_FIRST_REGION_AFTER: [&str; 1] = ["IT"];
const POSTCODE_BELOW: [&str; 5] = ["GB", "GG", "IM", "JE", "IE"];

fn words(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

pub fn address_lines(address: &PostalAddress, country_name: impl Fn(&str) -> String) -> Vec<String> {
    let city = js::trim(&address.city);
    let postal = address.postal_code.as_deref().map_or("", js::trim);
    let given = address.region.as_deref().map_or("", js::trim);
    let region = if given.to_lowercase() == city.to_lowercase() { "" } else { given };
    let country = address.country.to_uppercase();
    let town: Vec<String> = if POSTCODE_FIRST.contains(&country.as_str()) {
        vec![words(&[postal, city])]
    } else if POSTCODE_FIRST_REGION_AFTER.contains(&country.as_str()) {
        vec![words(&[postal, city, region])]
    } else if POSTCODE_BELOW.contains(&country.as_str()) {
        vec![city.to_owned(), region.to_owned(), postal.to_owned()]
    } else {
        let tail = words(&[region, postal]);
        vec![[city, tail.as_str()].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ")]
    };
    let name = if address.country.is_empty() { String::new() } else { country_name(&address.country) };
    address.lines.iter().map(|l| js::trim(l).to_owned()).chain(town).chain(std::iter::once(name)).filter(|l| !l.is_empty()).collect()
}
