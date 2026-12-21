// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;

pub use crate::wall_clock::*;
use crate::js;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SaneYears {
    pub from: i64,
    pub to: i64,
}

pub const SANE_YEARS: SaneYears = SaneYears { from: 1900, to: 2999 };

pub fn in_sane_years(text: &str) -> bool {
    let year = js::number(&js::slice(text, 0, Some(4)));
    year >= 1900.0 && year <= 2999.0
}

pub const DATE_BOUND: &str = "a date between the years 1900 and 2999, written YYYY-MM-DD";
pub const INSTANT_BOUND: &str = "an instant between the years 1900 and 2999";
pub const SANE_YEAR_PATTERN: &str = r"(19\d{2}|2\d{3})";

pub fn sane_years_message(what: &str) -> String {
    format!("{what} between the years 1900 and 2999")
}

pub const ISO_DATE_SOURCE: &str = r"^(?:(?:\d\d[2468][048]|\d\d[13579][26]|\d\d0[48]|[02468][048]00|[13579][26]00)-02-29|\d{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12]\d|3[01])|(?:0[469]|11)-(?:0[1-9]|[12]\d|30)|(?:02)-(?:0[1-9]|1\d|2[0-8])))$";
pub const ISO_DATETIME_SOURCE: &str = r"^(?:(?:\d\d[2468][048]|\d\d[13579][26]|\d\d0[48]|[02468][048]00|[13579][26]00)-02-29|\d{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12]\d|3[01])|(?:0[469]|11)-(?:0[1-9]|[12]\d|30)|(?:02)-(?:0[1-9]|1\d|2[0-8])))T(?:(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d+)?(?:Z))$";
pub const ISO_OFFSET_DATETIME_SOURCE: &str = r"^(?:(?:\d\d[2468][048]|\d\d[13579][26]|\d\d0[48]|[02468][048]00|[13579][26]00)-02-29|\d{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12]\d|3[01])|(?:0[469]|11)-(?:0[1-9]|[12]\d|30)|(?:02)-(?:0[1-9]|1\d|2[0-8])))T(?:(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d+)?(?:Z|([+-](?:[01]\d|2[0-3]):[0-5]\d)))$";
pub const MONTH_SOURCE: &str = r"^\d{4}-(0[1-9]|1[0-2])$";
pub const MONTH_MESSAGE: &str = "a month written YYYY-MM";
pub const MONTH_PUBLISHED_PATTERN: &str = r"^(19\d{2}|2\d{3})-(0[1-9]|1[0-2])$";

fn ascii(source: &str) -> Regex {
    Regex::new(&source.replace(r"\d", "[0-9]")).expect("iso pattern")
}

static ISO_DATE: LazyLock<Regex> = LazyLock::new(|| ascii(ISO_DATE_SOURCE));
static ISO_DATETIME: LazyLock<Regex> = LazyLock::new(|| ascii(ISO_DATETIME_SOURCE));
static ISO_OFFSET_DATETIME: LazyLock<Regex> = LazyLock::new(|| ascii(ISO_OFFSET_DATETIME_SOURCE));
static MONTH: LazyLock<Regex> = LazyLock::new(|| ascii(MONTH_SOURCE));

pub fn is_iso_date(text: &str) -> bool {
    ISO_DATE.is_match(text)
}

pub fn is_iso_datetime(text: &str) -> bool {
    ISO_DATETIME.is_match(text)
}

pub fn is_iso_offset_datetime(text: &str) -> bool {
    ISO_OFFSET_DATETIME.is_match(text)
}

pub fn is_month(text: &str) -> bool {
    MONTH.is_match(text)
}
