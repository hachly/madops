// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

static BRACED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{([^{}]*)\}\}").expect("braced pattern"));

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Braced {
    pub index: usize,
    pub whole: String,
    pub inner: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeFieldUse {
    pub index: usize,
    pub whole: String,
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeGrammar {
    #[serde(default)]
    pub open_braces: bool,
}

pub fn braced_in(text: &str) -> Vec<Braced> {
    if !text.contains("{{") {
        return Vec::new();
    }
    BRACED
        .captures_iter(text)
        .map(|c| {
            let whole = c.get(0).map_or("", |m| m.as_str());
            Braced { index: c.get(0).map_or(0, |m| m.start()), whole: whole.to_owned(), inner: c.get(1).map_or("", |m| m.as_str()).to_owned() }
        })
        .collect()
}

fn use_of(index: usize, whole: &str, inner: &str) -> MergeFieldUse {
    let (field, fallback) = match inner.find('|') {
        Some(bar) => (&inner[..bar], Some(inner[bar + 1..].to_owned())),
        None => (inner, None),
    };
    MergeFieldUse { index, whole: whole.to_owned(), field: crate::js::trim(field).to_owned(), fallback }
}

fn named(inner: &str) -> bool {
    !inner.is_empty() && !inner.starts_with('|')
}

fn find_from(text: &str, needle: &str, from: usize) -> Option<usize> {
    text.get(from..)?.find(needle).map(|i| i + from)
}

fn open_braced_uses(text: &str) -> Vec<MergeFieldUse> {
    let mut found = Vec::new();
    let mut from = 0;
    loop {
        let Some(mut open) = find_from(text, "{{", from) else { break };
        let Some(close) = find_from(text, "}", open + 2) else { break };
        from = close + 1;
        if text.as_bytes().get(close + 1) != Some(&b'}') {
            continue;
        }
        from = close + 2;
        loop {
            if open + 2 > close {
                break;
            }
            let inner = &text[open + 2..close];
            if named(inner) {
                found.push(use_of(open, &text[open..close + 2], inner));
                break;
            }
            match find_from(text, "{{", open + 1) {
                Some(next) => open = next,
                None => break,
            }
        }
    }
    found
}

pub fn merge_field_uses(text: &str, grammar: MergeGrammar) -> Vec<MergeFieldUse> {
    if !text.contains("{{") {
        return Vec::new();
    }
    if grammar.open_braces {
        return open_braced_uses(text);
    }
    braced_in(text).into_iter().filter(|b| named(&b.inner)).map(|b| use_of(b.index, &b.whole, &b.inner)).collect()
}

pub fn only_merge_field(text: &str, grammar: MergeGrammar) -> Option<MergeFieldUse> {
    let mut uses = merge_field_uses(text, grammar);
    if uses.len() != 1 {
        return None;
    }
    let only = uses.remove(0);
    (only.index == 0 && only.whole.len() == text.len()).then_some(only)
}

pub fn replace_merge_fields(text: &str, mut fill: impl FnMut(&MergeFieldUse) -> String, grammar: MergeGrammar) -> String {
    let mut out = String::new();
    let mut at = 0;
    for u in merge_field_uses(text, grammar) {
        out.push_str(&text[at..u.index]);
        at = u.index + u.whole.len();
        let value = fill(&u);
        if value.is_empty() && out.ends_with(' ') && text[at..].starts_with([',', '.', '!', '?']) {
            out.truncate(out.trim_end_matches(' ').trim_end_matches(',').len());
        }
        out.push_str(&value);
    }
    if at == 0 { text.to_owned() } else { out + &text[at..] }
}

const CLOSES: [char; 9] = [' ', '\n', ',', '.', '!', '?', ';', ':', ')'];

pub fn without_merge_fields(text: &str, gone: impl Fn(&MergeFieldUse) -> bool, grammar: MergeGrammar) -> String {
    let mut out = String::new();
    let mut at = 0;
    for u in merge_field_uses(text, grammar) {
        if !gone(&u) {
            continue;
        }
        out.push_str(&text[at..u.index]);
        at = u.index + u.whole.len();
        while let Some(mark) = ['*', '_'].into_iter().find(|m| out.ends_with(*m) && text[at..].starts_with(*m)) {
            out.pop();
            at += mark.len_utf8();
        }
        let rest = &text[at..];
        if out.ends_with(' ') && (rest.is_empty() || rest.starts_with(CLOSES)) {
            out.pop();
        } else if out.is_empty() || out.ends_with(['\n', '>']) {
            let after = rest.trim_start_matches([',', ' ']);
            if after.len() < rest.len() {
                at = text.len() - after.len();
                if let Some(first) = after.chars().next().filter(|c| rest.starts_with(',') && *c != '{') {
                    out.extend(first.to_uppercase());
                    at += first.len_utf8();
                }
            }
        }
    }
    out + &text[at..]
}
