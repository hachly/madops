// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cmp::Ordering;
use std::collections::BTreeSet;

use madops_base_core::tool::Tool;

const STOP_WORDS: [&str; 46] = [
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "did", "do", "does", "for", "from", "had", "has", "have", "how", "i", "in", "into", "is", "it", "its", "me", "my", "of", "on", "or", "our", "the", "their", "this", "to",
    "us", "was", "we", "were", "what", "when", "where", "which", "who", "why", "with", "you",
];

fn plain(word: &str) -> String {
    let w = word.to_ascii_lowercase();
    if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") { w[..w.len() - 1].to_owned() } else { w }
}

fn root(word: &str) -> String {
    let w = word.to_ascii_lowercase();
    for ending in ["ings", "ing", "ers", "er", "ies", "ied", "ed", "es", "s"] {
        if w.len() >= ending.len() + 4 && w.ends_with(ending) && !(ending == "s" && w.ends_with("ss")) {
            return w[..w.len() - ending.len()].to_owned();
        }
    }
    w
}

fn split_alnum(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|s| !s.is_empty())
}

fn words_of(text: &str) -> BTreeSet<String> {
    split_alnum(text).map(plain).collect()
}

struct Wanted {
    exact: String,
    prefix: Option<String>,
}

fn wanted_of(query: &str) -> Vec<Wanted> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for word in split_alnum(query).filter(|w| !STOP_WORDS.contains(&w.to_ascii_lowercase().as_str())) {
        let exact = plain(word);
        if !seen.insert(exact.clone()) {
            continue;
        }
        let start = root(word);
        out.push(Wanted { exact, prefix: (start.len() >= 4).then_some(start) });
    }
    out
}

fn has(field: &BTreeSet<String>, word: &Wanted) -> bool {
    field.iter().any(|w| *w == word.exact || word.prefix.as_ref().is_some_and(|p| w.starts_with(p.as_str())))
}

const FIELD_WEIGHTS: [f64; 4] = [4.0, 3.0, 2.0, 1.0];

fn phrase(text: &str) -> String {
    text.to_lowercase().split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit())).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

fn collation_rank(c: u8) -> u16 {
    match c {
        b'_' => 0,
        b'-' => 1,
        b'.' => 2,
        _ => 3 + u16::from(c),
    }
}

fn name_order(a: &str, b: &str) -> Ordering {
    a.bytes().map(collation_rank).cmp(b.bytes().map(collation_rank))
}

pub struct Searched<'s> {
    pub name: &'s str,
    pub phrases: &'s [&'s str],
    pub fields: [&'s str; 3],
}

fn scored_by<'a, T: ?Sized>(items: &[&'a T], query: &str, of: impl Fn(&'a T) -> Searched<'a>) -> Vec<(&'a T, &'a str, f64)> {
    let wanted = wanted_of(query);
    let asked = phrase(query);
    if wanted.is_empty() && asked.is_empty() {
        return Vec::new();
    }
    let read: Vec<Searched<'a>> = items.iter().map(|item| of(*item)).collect();
    let indexed: Vec<[BTreeSet<String>; 4]> = read.iter().map(|it| [words_of(&it.phrases.join(" ")), words_of(it.fields[0]), words_of(it.fields[1]), words_of(it.fields[2])]).collect();
    let rarity: Vec<f64> = wanted
        .iter()
        .map(|word| {
            let holding = indexed.iter().filter(|fields| fields.iter().any(|field| has(field, word))).count();
            ((indexed.len() + 1) as f64 / (holding + 1) as f64).ln() + 0.1
        })
        .collect();
    items
        .iter()
        .zip(&read)
        .zip(&indexed)
        .map(|((item, it), fields)| {
            let mut score = if !asked.is_empty() && it.phrases.iter().any(|said| phrase(said) == asked) { 1_000.0 } else { 0.0 };
            for (n, word) in wanted.iter().enumerate() {
                if let Some(at) = fields.iter().position(|field| has(field, word)) {
                    score += FIELD_WEIGHTS.get(at).copied().unwrap_or(1.0) * rarity.get(n).copied().unwrap_or(0.0);
                }
            }
            (*item, it.name, score)
        })
        .filter(|(_, _, score)| *score > 0.0)
        .collect()
}

fn first<'a, T: ?Sized>(scored: Vec<(&'a T, &'a str, f64)>, limit: f64) -> Vec<&'a T> {
    if limit.is_nan() {
        return Vec::new();
    }
    let keep = limit.trunc().clamp(1.0, 50.0) as usize;
    scored.into_iter().take(keep).map(|(item, _, _)| item).collect()
}

fn best_first(x: f64, y: f64) -> Ordering {
    y.partial_cmp(&x).unwrap_or(Ordering::Equal)
}

pub fn search_by<'a, T: ?Sized>(items: &[&'a T], query: &str, limit: f64, of: impl Fn(&'a T) -> Searched<'a>) -> Vec<&'a T> {
    let mut scored = scored_by(items, query, of);
    scored.sort_by(|(_, a, x), (_, b, y)| best_first(*x, *y).then_with(|| name_order(a, b)));
    first(scored, limit)
}

fn searched(tool: &Tool) -> Searched<'_> {
    Searched { name: tool.name, phrases: &tool.asked_as, fields: [tool.name, tool.title, tool.description] }
}

pub fn search_tools<'a>(tools: &[&'a Tool], query: &str, limit: f64) -> Vec<&'a Tool> {
    search_by(tools, query, limit, searched)
}

const COMMON_WEIGHT: f64 = 2.0;

pub fn search_common_first<'a>(tools: &[&'a Tool], query: &str, limit: f64, common: &[&str]) -> Vec<&'a Tool> {
    let mut scored = scored_by(tools, query, searched);
    for (_, name, score) in &mut scored {
        if common.contains(name) {
            *score *= COMMON_WEIGHT;
        }
    }
    scored.sort_by(|(_, a, x), (_, b, y)| best_first(*x, *y).then_with(|| a.len().cmp(&b.len())).then_with(|| name_order(a, b)));
    first(scored, limit)
}
