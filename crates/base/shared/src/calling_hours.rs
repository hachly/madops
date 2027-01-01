// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use serde_json::Value;

use crate::phone::phone_possible_countries;
use crate::phone_zones::region_zones;
use crate::wall_clock::{OpenHours, RangeError, is_time_zone, shut_until};

fn country_zones(country: &str) -> &'static [&'static str] {
    match country {
        "US" => &["America/New_York", "America/Los_Angeles"],
        "CA" => &["America/Halifax", "America/Vancouver"],
        "AU" => &["Australia/Sydney", "Australia/Perth"],
        "ES" => &["Europe/Madrid"],
        "NZ" => &["Pacific/Auckland"],
        _ => crate::phone_zones::zones_of(country),
    }
}

const HOURS: OpenHours<'static> = OpenHours { opens: "08:00", closes: "21:00" };

fn zones_of(contact: &Value) -> Vec<String> {
    let text = |value: &Value| value.as_str().filter(|t| !t.is_empty()).map(str::to_owned);
    if let Some(zone) = text(&contact["timeZone"]) {
        return vec![zone];
    }
    let by_address = text(&contact["address"]["country"]).map(|c| c.to_uppercase()).filter(|c| !country_zones(c).is_empty());
    let by_phone = || contact["phone"].as_str().and_then(|phone| phone_possible_countries(phone).into_iter().next());
    let Some(country) = by_address.or_else(by_phone) else { return Vec::new() };
    let mut zones = region_zones(&country, contact["address"]["region"].as_str().unwrap_or(""));
    if zones.is_empty() {
        zones = country_zones(&country).to_vec();
    }
    zones.into_iter().map(str::to_owned).collect()
}

pub struct OutsideHours {
    pub until: i64,
    pub zones: Vec<String>,
}

impl OutsideHours {
    pub fn words(&self, what: &str) -> String {
        let zones = if self.zones.len() > 3 { format!("any of the {} their country has", self.zones.len()) } else { self.zones.join(", ") };
        format!("{what} only between 8 am and 9 pm in the Contact's time zone ({zones}).")
    }
}

pub fn outside_calling_hours(contact: &Value, now: i64) -> Result<Option<OutsideHours>, RangeError> {
    let zones = zones_of(contact);
    if let Some(unknown) = zones.iter().find(|zone| !is_time_zone(zone)) {
        return Err(RangeError(format!("Invalid time zone specified: {unknown}")));
    }
    let mut until = now;
    for zone in zones.iter().cycle().take(2 * zones.len()) {
        until = shut_until(Some(HOURS), &HashSet::new(), zone, until, None).unwrap_or(until);
    }
    Ok((until > now).then_some(OutsideHours { until, zones }))
}
