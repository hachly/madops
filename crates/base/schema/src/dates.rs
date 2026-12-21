// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::{IsoOptions, Schema, iso_date, iso_datetime, string};
use serde_json::{Value, json};
use std::cell::Cell;

pub const SANE_YEARS_FROM: i32 = 1900;
pub const SANE_YEARS_TO: i32 = 2999;
pub const SANE_YEAR_PATTERN: &str = r"(19\d{2}|2\d{3})";

thread_local! {
    static BOUNDING: Cell<u32> = const { Cell::new(0) };
}

pub fn in_sane_years(text: &str) -> bool {
    let head: String = text.encode_utf16().take(4).map(|u| char::from_u32(u as u32).unwrap_or('\u{FFFD}')).collect();
    let year = crate::js::string_to_number(&head);
    year >= SANE_YEARS_FROM as f64 && year <= SANE_YEARS_TO as f64
}

struct Bounding;

impl Drop for Bounding {
    fn drop(&mut self) {
        BOUNDING.with(|b| b.set(b.get() - 1));
    }
}

pub fn bounding_dates<T>(parse: impl FnOnce() -> T) -> T {
    BOUNDING.with(|b| b.set(b.get() + 1));
    let _guard = Bounding;
    parse()
}

fn in_bound(value: &Value) -> bool {
    BOUNDING.with(Cell::get) == 0 || value.as_str().is_some_and(in_sane_years)
}

fn date_bound() -> String {
    format!("a date between the years {SANE_YEARS_FROM} and {SANE_YEARS_TO}, written YYYY-MM-DD")
}

fn instant_bound() -> String {
    format!("an instant between the years {SANE_YEARS_FROM} and {SANE_YEARS_TO}")
}

pub fn bounded_local_date() -> Schema {
    iso_date().refine(in_bound, &date_bound())
}

pub fn bounded_instant() -> Schema {
    iso_datetime(IsoOptions::default()).refine(in_bound, &instant_bound())
}

pub fn bounded_offset_instant() -> Schema {
    iso_datetime(IsoOptions { offset: true, ..IsoOptions::default() }).refine(in_bound, &instant_bound())
}

pub fn with_sane_years(schema: Schema, what: &str, published: Option<&str>) -> Schema {
    let bounded = schema.refine(in_bound, &format!("{what} between the years {SANE_YEARS_FROM} and {SANE_YEARS_TO}"));
    match published {
        None => bounded,
        Some(pattern) => bounded.meta(json!({ "pattern": pattern })),
    }
}

pub fn bounded_month() -> Schema {
    with_sane_years(string().regex(r"^\d{4}-(0[1-9]|1[0-2])$", Some("a month written YYYY-MM")), "a month", Some(&format!("^{SANE_YEAR_PATTERN}-(0[1-9]|1[0-2])$")))
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub(crate) fn iso_string(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rest = ms.rem_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    let year = if (0..=9999).contains(&y) { format!("{y:04}") } else if y < 0 { format!("-{:06}", -y) } else { format!("+{y:06}") };
    format!("{year}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60, rest % 1000)
}

pub(crate) struct OffsetInstant {
    pub ms: i64,
    pub has_fraction: bool,
}

pub(crate) fn offset_instant(text: &str) -> Option<OffsetInstant> {
    let b = text.as_bytes();
    let digits = |from: usize, len: usize| -> Option<i64> {
        let part = b.get(from..from + len)?;
        part.iter().all(u8::is_ascii_digit).then(|| part.iter().fold(0i64, |acc, d| acc * 10 + (d - b'0') as i64))
    };
    let year = digits(0, 4)?;
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') || b.get(10) != Some(&b'T') || b.get(13) != Some(&b':') {
        return None;
    }
    let (month, day, hour, minute) = (digits(5, 2)?, digits(8, 2)?, digits(11, 2)?, digits(14, 2)?);
    let mut at = 16;
    let mut second = 0;
    let mut millis = 0;
    let mut has_fraction = false;
    if b.get(at) == Some(&b':') {
        second = digits(at + 1, 2)?;
        at += 3;
        if b.get(at) == Some(&b'.') {
            let start = at + 1;
            let mut end = start;
            while end < b.len() && b[end].is_ascii_digit() {
                end += 1;
            }
            let count = end - start;
            if !(1..=9).contains(&count) {
                return None;
            }
            let frac: String = text[start..end].chars().chain("000".chars()).take(3).collect();
            millis = frac.parse::<i64>().ok()?;
            has_fraction = true;
            at = end;
        }
    }
    let sign = match b.get(at) {
        Some(b'+') => 1,
        Some(b'-') => -1,
        _ => return None,
    };
    let (oh, om) = (digits(at + 1, 2)?, digits(at + 4, 2)?);
    if b.get(at + 3) != Some(&b':') || b.len() != at + 6 {
        return None;
    }
    let valid = (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && minute <= 59
        && second <= 59
        && (hour <= 23 || (hour == 24 && minute == 0 && second == 0 && millis == 0))
        && oh <= 23
        && om <= 59;
    if !valid {
        return None;
    }
    let local = days_from_civil(year, month, 1) * 86_400_000 + (day - 1) * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1000 + millis;
    Some(OffsetInstant { ms: local - sign * (oh * 3_600_000 + om * 60_000), has_fraction })
}
