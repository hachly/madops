// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::js::encode_uri_component;
use madops_base::shared::js::{to_lower, trim};
use madops_base::shared::url::safe_url;

const CARRIERS: [(&str, &str); 8] = [
    ("ups", "https://www.ups.com/track?tracknum="),
    ("usps", "https://tools.usps.com/go/TrackConfirmAction?tLabels="),
    ("fedex", "https://www.fedex.com/fedextrack/?trknbr="),
    ("dhl", "https://www.dhl.com/global-en/home/tracking.html?tracking-id="),
    ("royalmail", "https://www.royalmail.com/track-your-item#/tracking-results/"),
    ("evri", "https://www.evri.com/track/parcel/"),
    ("canadapost", "https://www.canadapost-postescanada.ca/track-reperage/en#/details/"),
    ("australiapost", "https://auspost.com.au/mypost/track/details/"),
];

pub fn same_number(a: &str, b: &str) -> bool {
    let plain = |n: &str| to_lower(&n.replace([' ', '-'], ""));
    plain(a) == plain(b)
}

fn by_shape(number: &str) -> Option<&'static str> {
    let digits = number.chars().all(|c| c.is_ascii_digit());
    match number.len() {
        18 if number.to_ascii_uppercase().starts_with("1Z") => Some("ups"),
        20..=22 if digits && number.starts_with('9') => Some("usps"),
        _ => None,
    }
}

pub fn tracking_url(carrier: &str, number: &str) -> Option<String> {
    let number = trim(number);
    if number.is_empty() {
        return None;
    }
    if number.contains("://") {
        return safe_url(number, &["https", "http"]);
    }
    let named = to_lower(&carrier.replace(|c: char| !c.is_alphanumeric(), ""));
    let known = CARRIERS.iter().find(|(name, _)| if named.is_empty() { by_shape(&number.replace(' ', "")) == Some(*name) } else { named.starts_with(name) });
    Some(match known {
        Some((_, page)) => format!("{page}{}", encode_uri_component(&number.replace(' ', ""))),
        None => format!("https://www.google.com/search?q={}", encode_uri_component(trim(&format!("{} {number}", trim(carrier))))),
    })
}
