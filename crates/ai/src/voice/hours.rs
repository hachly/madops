// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::Error;
use madops_base::shared::wall_clock::is_time_zone;
use serde_json::Value;

use crate::agents::prompt::wall_parts;

fn country_zones(country: &str) -> Option<&'static [&'static str]> {
    Some(match country {
        "US" => &["America/New_York", "America/Los_Angeles"],
        "CA" => &["America/Halifax", "America/Vancouver"],
        "AU" => &["Australia/Sydney", "Australia/Perth"],
        "GB" => &["Europe/London"],
        "IE" => &["Europe/Dublin"],
        "GE" => &["Asia/Tbilisi"],
        "DE" => &["Europe/Berlin"],
        "FR" => &["Europe/Paris"],
        "ES" => &["Europe/Madrid"],
        "IT" => &["Europe/Rome"],
        "NL" => &["Europe/Amsterdam"],
        "IN" => &["Asia/Kolkata"],
        "NZ" => &["Pacific/Auckland"],
        _ => return None,
    })
}

const CALLING_CODES: [(&str, &str); 12] = [
    ("+995", "GE"),
    ("+353", "IE"),
    ("+44", "GB"),
    ("+49", "DE"),
    ("+33", "FR"),
    ("+34", "ES"),
    ("+39", "IT"),
    ("+31", "NL"),
    ("+91", "IN"),
    ("+61", "AU"),
    ("+64", "NZ"),
    ("+1", "US"),
];

pub const CALL_HOURS_FROM: i64 = 8;
pub const CALL_HOURS_TO: i64 = 21;

pub fn zones_of(contact: &Value) -> Vec<String> {
    let owned = |list: &[&str]| list.iter().map(|z| (*z).to_owned()).collect::<Vec<_>>();
    if let Some(zone) = contact.get("timeZone").and_then(Value::as_str).filter(|z| !z.is_empty()) {
        return vec![zone.to_owned()];
    }
    let country = contact.get("address").and_then(|a| a.get("country")).and_then(Value::as_str).map(str::to_uppercase);
    if let Some(zones) = country.as_deref().filter(|c| !c.is_empty()).and_then(country_zones) {
        return owned(zones);
    }
    let phone = contact.get("phone").and_then(Value::as_str);
    let code = CALLING_CODES.iter().find(|(prefix, _)| phone.is_some_and(|p| p.starts_with(prefix))).map(|(_, c)| *c);
    code.and_then(country_zones).map(owned).unwrap_or_default()
}

pub fn in_calling_hours(zones: &[String], at: i64) -> Result<bool, Error> {
    for zone in zones {
        if !is_time_zone(zone) {
            return Err(Error::other(format!("Invalid time zone specified: {zone}")));
        }
        let hour = wall_parts(at, zone).hour;
        if !(CALL_HOURS_FROM..CALL_HOURS_TO).contains(&hour) {
            return Ok(false);
        }
    }
    Ok(true)
}
