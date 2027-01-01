// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use indexmap::IndexSet;
use madops_base_shared::js;
use madops_base_shared::money::currency_symbol_en;
use madops_base_shared::words::before_stop;
use madops_base_shared::{MergeFieldUse, MergeGrammar, merge_field_uses, replace_merge_fields, without_merge_fields, without_sentences};
use regex::{Captures, Regex};
use serde_json::{Value, json};

use crate::merge_fields::{contact_merge_field, contact_name_field, merge_key};

pub fn merge_fields_in(text: &str) -> Vec<String> {
    merge_field_uses(text, MergeGrammar::default()).into_iter().map(|u| u.field).collect::<IndexSet<String>>().into_iter().collect()
}

pub fn unopened(mut text: String) -> String {
    while text.contains("{{") {
        text = text.replace("{{", "{");
    }
    text
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MergeSpot {
    pub in_link: bool,
    pub as_data: bool,
    pub in_query: bool,
    pub as_money: bool,
}

impl MergeSpot {
    pub fn is_raw(&self) -> bool {
        self.in_link || self.as_data || self.in_query
    }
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
        Some(q) if !run[q..].contains('#') => MergeSpot { in_link: true, in_query: true, ..MergeSpot::default() },
        _ => MergeSpot { in_link: true, ..MergeSpot::default() },
    }
}

static AMOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(-?)([A-Z]{0,3}\p{Sc}|[A-Z]{3}\x{a0})(\d[\d,]*(?:\.\d+)?)$").expect("a fixed pattern"));
static CURRENCY_BEFORE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:(\p{Sc}|\b[A-Z]{3})|\{\{\s*([^{}|]*currency)\s*(?:\|[^{}]*)?\}\})[ \x{a0}]*$").expect("a fixed pattern"));
static CURRENCY_AFTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[ \x{a0}]*(?:(\p{Sc})(?:[^\d{]|$)|([A-Z]{3})\b|\{\{\s*([^{}|]*currency)\s*(?:\|[^{}]*)?\}\})").expect("a fixed pattern"));

pub fn said_once(text: &str, found: &MergeFieldUse, spot: &MergeSpot, said: String, value: &dyn Fn(&str) -> Option<String>) -> String {
    let Some(amount) = AMOUNT.captures(&said).filter(|_| !spot.is_raw()) else { return said };
    let sign = amount[2].trim_end_matches('\u{a0}');
    let names = |beside: &str| !beside.is_empty() && (sign.ends_with(beside) || currency_symbol_en(beside).as_deref() == Some(sign));
    let named = |beside: &str| if beside.ends_with("currency") { value(beside).is_some_and(|said| names(js::trim(&said))) } else { names(beside) };
    let beside = [CURRENCY_BEFORE.captures(&text[..found.index]), CURRENCY_AFTER.captures(&text[found.index + found.whole.len()..])];
    if beside.into_iter().flatten().any(|at| at.iter().skip(1).flatten().next().is_some_and(|m| named(m.as_str()))) { format!("{}{}", &amount[1], &amount[3]) } else { said }
}

fn present(value: &Option<String>) -> bool {
    value.as_ref().is_some_and(|v| !js::trim(v).is_empty())
}

fn spot_of(text: &str, found: &MergeFieldUse, spot: MergeSpot) -> MergeSpot {
    let at = merge_spot_at(text, found.index);
    MergeSpot { in_link: spot.in_link || at.in_link, in_query: spot.in_query || at.in_query, ..spot }
}

fn says(text: &str, found: &MergeFieldUse, value: MergeValue<'_>, spot: MergeSpot) -> String {
    let at = spot_of(text, found, spot);
    let filled = value(&found.field, &at);
    if present(&filled) { said_once(text, found, &at, filled.unwrap_or_default(), &|field| value(field, &at)) } else { js::trim(found.fallback.as_deref().unwrap_or("")).to_owned() }
}

pub fn fill_merge_fields(text: &str, value: MergeValue<'_>, spot: MergeSpot) -> String {
    fill_merge_fields_as(text, value, spot, MergeGrammar::default())
}

pub fn fill_merge_fields_as(text: &str, value: MergeValue<'_>, spot: MergeSpot, grammar: MergeGrammar) -> String {
    let nothing = |found: &MergeFieldUse| (found.fallback.is_some() || contact_name_field(&found.field)) && !spot_of(text, found, spot).is_raw() && says(text, found, value, spot).is_empty();
    let text = &without_merge_fields(text, nothing, grammar);
    let said = |found: &MergeFieldUse| {
        let said = says(text, found, value, spot);
        if spot_of(text, found, spot).is_raw() { said } else { before_stop(said, &text[found.index + found.whole.len()..]) }
    };
    replace_merge_fields(text, said, grammar)
}

pub fn empty_merge_fields(text: &str, value: MergeValue<'_>, grammar: MergeGrammar) -> Vec<String> {
    merge_field_uses(text, grammar).into_iter().filter(|found| hole(text, found, value)).map(|found| found.field).collect::<IndexSet<String>>().into_iter().collect()
}

fn hole(text: &str, found: &MergeFieldUse, value: MergeValue<'_>) -> bool {
    found.fallback.is_none() && !contact_name_field(&found.field) && !merge_spot_at(text, found.index).in_query && says(text, found, value, MergeSpot::default()).is_empty()
}

pub struct Whole {
    pub text: String,
    pub without: Vec<String>,
    pub held: bool,
}

static MARK_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\[)([^\[\]]*)(\]\()(https?://[^\s()]+)(\))").expect("a fixed pattern"));
static HTML_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)(<a\b[^>]*?)(\bhref=["'])(https?://[^"']+)(["'][^>]*>)(.*?)(</a>)"#).expect("a fixed pattern"));

pub fn address_words(url: &str) -> String {
    let bare = url.split_once("://").map_or(url, |(_, rest)| rest);
    let bare = bare.split(['?', '#']).next().unwrap_or(bare).trim_end_matches('/');
    bare.strip_prefix("www.").unwrap_or(bare).to_owned()
}

pub fn whole_sentences(text: &str, value: MergeValue<'_>, grammar: MergeGrammar, html: bool) -> Whole {
    let without = empty_merge_fields(text, value, grammar);
    if without.is_empty() {
        return Whole { text: text.to_owned(), without, held: false };
    }
    let says = |words: &str| empty_merge_fields(words, value, grammar).is_empty();
    let named = if html {
        HTML_LINK.replace_all(text, |c: &Captures<'_>| if says(&c[5]) { c[0].to_owned() } else { format!("{}{}{}{}{}{}", &c[1], &c[2], &c[3], &c[4], address_words(&c[3]), &c[6]) })
    } else {
        MARK_LINK.replace_all(text, |c: &Captures<'_>| if says(&c[2]) { c[0].to_owned() } else { format!("[{}{}{}{}", address_words(&c[4]), &c[3], &c[4], &c[5]) })
    };
    let kept = without_sentences(&named, |found| hole(&named, found, value), grammar, html);
    Whole { held: !kept.says || without.iter().any(|field| meant_for(field)), text: kept.text, without }
}

pub fn meant_for(field: &str) -> bool {
    let key = merge_key(field.rsplit('.').next().unwrap_or(field));
    let words: Vec<&str> = key.split('_').collect();
    let place = ["postal", "post", "zip", "country", "area", "dial", "region", "state"];
    !field.starts_with("booking.") && !key.contains("unsubscribe") && (words.iter().any(|word| ["link", "url"].contains(word)) || (words.last() == Some(&"code") && !words.iter().any(|word| place.contains(word))))
}

pub fn fill_whole_sentences(text: &str, value: MergeValue<'_>) -> Whole {
    let whole = whole_sentences(text, value, MergeGrammar::default(), false);
    Whole { text: fill_merge_fields(&whole.text, value, MergeSpot::default()), ..whole }
}

pub const NAME_BLANK: &str = "{{contact.first_name}}";

pub fn fill_blank(words: &str, said: String) -> String {
    let named = merge_field_uses(words, MergeGrammar::default());
    let first = |field: &str| contact_merge_field(field).is_some_and(|f| f.key == "firstName");
    let nameless = js::trim(&said).is_empty() && named.iter().any(|found| first(&found.field)) && named.iter().all(|found| contact_name_field(&found.field));
    if nameless { NAME_BLANK.to_owned() } else { said }
}

pub const EMPTY_HERE: &str = "no value here";

pub fn empty_merge_fields_words(fields: &[String]) -> String {
    let named = fields.iter().map(|f| format!("{{{{{f}}}}}")).collect::<Vec<_>>().join(", ");
    let has = if fields.len() == 1 { "has" } else { "have" };
    format!("{named} {has} {EMPTY_HERE}. Check the spelling, or write what to say instead after a bar, as in {{{{contact.first_name|there}}}}.")
}

pub fn went_without_words(fields: &[String]) -> String {
    let named = fields.iter().map(|f| format!("{{{{{f}}}}}")).collect::<Vec<_>>().join(", ");
    format!("Sent without {named}: no value here, and no fallback.")
}

pub fn fields_said_empty(reason: &str) -> Vec<String> {
    if !reason.contains(EMPTY_HERE) {
        return Vec::new();
    }
    let named = merge_field_uses(reason, MergeGrammar::default()).into_iter().filter(|found| found.fallback.is_none()).map(|found| found.field);
    named.collect::<IndexSet<String>>().into_iter().collect()
}

pub fn last_word(field: &str) -> &str {
    let named = field.strip_suffix(".money").filter(|fact| fact.starts_with("trigger.")).unwrap_or(field);
    named.rsplit('.').next().unwrap_or(named)
}

pub fn field_words(field: &str) -> String {
    let key = merge_key(last_word(field));
    let said = key.trim_end_matches(|c: char| c.is_ascii_digit()).replace('_', " ");
    if said.trim().is_empty() { "value".to_owned() } else { said.trim().to_owned() }
}

pub fn without_item(of: &str, field: &str, held: bool) -> Value {
    let what = field_words(field);
    let (one, many) = if held { ("was not sent: no", "were not sent: no") } else { ("went without the", "went without the") };
    let then = if held { "Nothing worth sending was left without it." } else { "The sentence that needs it was left out." };
    json!({
        "title": format!("1 message {one} {what}"),
        "many": format!("{{count}} messages {many} {what}"),
        "detail": format!("{of}: {{{{{field}}}}} had no value and no fallback. {then}"),
    })
}

pub fn no_value_words(field: &str) -> String {
    format!("(no {})", field_words(field))
}

pub const CUSTOM_VALUE_FIELD: &str = "custom_values.";

pub const BUSINESS_HOURS_FIELDS: [&str; 2] = ["business.hours", "hours"];
