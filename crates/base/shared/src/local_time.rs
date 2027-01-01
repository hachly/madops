// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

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

pub fn length_in_words(minutes: i64) -> String {
    let said = |n: i64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match (minutes / 60, minutes % 60) {
        (0, m) => said(m, "minute"),
        (h, 0) if h > 24 && h % 24 == 0 => said(h / 24, "day"),
        (h, 0) => said(h, "hour"),
        (h, m) => format!("{h} h {m} min"),
    }
}

pub const SANE_YEAR_PATTERN: &str = r"(19\d{2}|2\d{3})";
