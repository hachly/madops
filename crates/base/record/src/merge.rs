// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use indexmap::IndexSet;
use madops_base_shared::js;
use madops_base_shared::{MergeGrammar, merge_field_uses, replace_merge_fields};

pub fn merge_fields_in(text: &str) -> Vec<String> {
    merge_field_uses(text, MergeGrammar::default()).into_iter().map(|u| u.field).collect::<IndexSet<String>>().into_iter().collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MergeSpot {
    pub in_link: bool,
    pub as_data: bool,
    pub in_query: bool,
}

pub type MergeValue<'a> = &'a dyn Fn(&str, &MergeSpot) -> Option<String>;

fn run_before(text: &str, offset: usize) -> String {
    let unit = js::unit_of_byte(text, offset) as i64;
    let before = js::slice(text, (unit - 2048).max(0), Some(unit));
    let units = js::units(&before);
    let start = [' ', '\n', '\t', '"', '\'', '(', '<', '>'].iter().filter_map(|c| units.iter().rposition(|u| *u == *c as u16)).max().map_or(-1, |at| at as i64);
    js::slice(&before, start + 1, None)
}

pub fn in_link(text: &str, offset: usize) -> bool {
    let run = run_before(text, offset);
    let lower = run.to_ascii_lowercase();
    lower.starts_with("tel:") || lower.starts_with("sms:") || run.contains("://")
}

pub fn merge_spot_at(text: &str, offset: usize) -> MergeSpot {
    if !in_link(text, offset) {
        return MergeSpot::default();
    }
    let run = run_before(text, offset);
    let query = run.find("://").and_then(|web| run[web..].find('?').map(|q| web + q));
    match query {
        Some(q) if !run[q..].contains('#') => MergeSpot { in_link: true, in_query: true, as_data: false },
        _ => MergeSpot { in_link: true, ..MergeSpot::default() },
    }
}

fn present(value: &Option<String>) -> bool {
    value.as_ref().is_some_and(|v| !js::trim(v).is_empty())
}

pub fn fill_merge_fields(text: &str, value: MergeValue<'_>, spot: MergeSpot) -> String {
    replace_merge_fields(
        text,
        |found| {
            let at = merge_spot_at(text, found.index);
            let joined = MergeSpot { in_link: spot.in_link || at.in_link, as_data: spot.as_data, in_query: spot.in_query || at.in_query };
            let filled = value(&found.field, &joined);
            if present(&filled) { filled.unwrap_or_default() } else { js::trim(found.fallback.as_deref().unwrap_or("")).to_owned() }
        },
        MergeGrammar::default(),
    )
}

pub const CUSTOM_VALUE_FIELD: &str = "custom_values.";

pub const BUSINESS_HOURS_FIELDS: [&str; 2] = ["business.hours", "hours"];
