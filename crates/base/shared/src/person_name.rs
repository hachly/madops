// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::js;

static MARKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{M}").unwrap_or_else(|_| unreachable!()));
static NOT_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]").unwrap_or_else(|_| unreachable!()));

const NAME_SHOWN: usize = 120;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitName {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_name: Option<String>,
}

const TITLES: [&str; 16] = ["mr", "mrs", "ms", "miss", "mx", "dr", "prof", "professor", "herr", "frau", "mme", "mlle", "sr", "sra", "srta", "dra"];

const AFTER_NAMES: [&str; 16] = ["jr", "sr", "ii", "iii", "iv", "md", "phd", "dds", "esq", "cpa", "mba", "rn", "inc", "llc", "ltd", "corp"];

const FIRMS: [&str; 14] = ["ag", "bv", "co", "gmbh", "kg", "llp", "lp", "pc", "plc", "pllc", "sa", "sl", "srl", "company"];

fn turned(whole: &str) -> Option<(&str, &str)> {
    turned_after_any(whole).filter(|(last, _)| !last.contains(js::is_space))
}

fn turned_after_any(whole: &str) -> Option<(&str, &str)> {
    let (last, first) = whole.split_once(',').map(|(last, first)| (js::trim(last), js::trim(first)))?;
    let words: Vec<&str> = first.split(js::is_space).filter(|w| !w.is_empty()).collect();
    let letters = |w: &&str| w.chars().any(char::is_alphabetic) && !w.contains(|c: char| c.is_ascii_punctuation() && !matches!(c, '.' | '-' | '\''));
    let added = |w: &&str| AFTER_NAMES.contains(&folded(w).as_str());
    let named = matches!(words.len(), 1 | 2) && words.iter().all(letters) && !words.first().is_some_and(added);
    (named && !last.is_empty()).then_some((last, first))
}

fn name_words(whole: &str) -> (Vec<&str>, bool) {
    let (first, last) = turned(whole).map_or((whole, ""), |(last, first)| (first, last));
    let all = || first.split(js::is_space).chain(last.split(js::is_space)).filter(|w| !w.is_empty());
    let words: Vec<&str> = all().skip_while(|w| TITLES.contains(&folded(w).as_str())).collect();
    let titled = words.len() < all().count();
    (words, titled)
}

pub fn last_name_first(whole: &str) -> bool {
    turned(whole).is_some()
}

pub fn split_listed_name(whole: &str) -> Option<SplitName> {
    let (last, first) = turned_after_any(whole).filter(|(_, first)| !FIRMS.contains(&folded(first).as_str()))?;
    Some(SplitName { first_name: Some(name_words(first).0.join(" ")).filter(|first| !first.is_empty()), last_name: Some(last.to_owned()) })
}

pub fn split_name(whole: &str) -> SplitName {
    if let Some((last, first)) = turned(whole) {
        return SplitName { first_name: Some(name_words(first).0.join(" ")).filter(|first| !first.is_empty()), last_name: Some(last.to_owned()) };
    }
    let (words, titled) = name_words(whole);
    let Some((first, rest)) = words.split_first() else { return SplitName::default() };
    if titled && rest.is_empty() {
        return SplitName { first_name: None, last_name: Some((*first).to_owned()) };
    }
    SplitName { first_name: Some((*first).to_owned()), last_name: (!rest.is_empty()).then(|| rest.join(" ")) }
}

pub fn untitled(first: Option<String>, last: Option<String>) -> (Option<String>, Option<String>) {
    match first.as_deref().map(name_words) {
        Some((words, true)) if last.is_some() => ((!words.is_empty()).then(|| words.join(" ")), last),
        Some((_, true)) => {
            let split = split_name(first.as_deref().unwrap_or(""));
            (split.first_name, split.last_name)
        }
        _ => (first, last),
    }
}

pub fn folded(text: &str) -> String {
    let lower = js::to_lower(&MARKS.replace_all(&js::nfd(text), ""));
    NOT_WORD.replace_all(&lower, "").into_owned()
}

pub fn another_name(held: &str, name: &str) -> bool {
    let words = |name: &str| name_words(name).0.into_iter().map(folded).filter(|w| !w.is_empty()).collect::<Vec<_>>();
    let (a, b) = (words(held), words(name));
    if a.concat() == b.concat() || (a.len() == 1 && a.first() == b.first()) {
        return false;
    }
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    let last = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    let (first, other) = (a[..a.len() - last].concat(), b[..b.len() - last].concat());
    let agree = last > 0 && !first.is_empty() && !other.is_empty() && (first.starts_with(&other) || other.starts_with(&first));
    !agree && (short.len() == 1 || !short.iter().all(|w| long.contains(w)))
}

pub fn same_person(a: &str, b: &str) -> bool {
    let words = |name: &str| name_words(name).0.into_iter().map(folded).filter(|w| !w.is_empty()).collect::<Vec<_>>();
    let (a, b) = (words(a), words(b));
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    let goes_on = !short.is_empty() && long.starts_with(short) && !long[short.len()..].iter().any(|w| w.parse::<u64>().is_ok());
    goes_on || a.concat() == b.concat()
}

pub fn person_named<'a>(name: &str, holders: &'a [(String, String)]) -> Option<&'a String> {
    let fitting: Vec<_> = holders.iter().filter(|(_, held)| !another_name(held, name)).collect();
    let name = folded(name);
    let exact = fitting.iter().find(|(_, held)| folded(held) == name);
    exact.or(fitting.first().filter(|_| fitting.len() == 1 || name.is_empty())).map(|(id, _)| id)
}

fn unseen(c: char) -> bool {
    c.is_control() && !c.is_whitespace() || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

fn joins(before: Option<char>, c: char, after: Option<char>) -> bool {
    let letter = |c: Option<char>| c.is_some_and(|c| matches!(c, '\u{620}'..='\u{dff}'));
    matches!(c, '\u{200c}' | '\u{200d}') && letter(before) && letter(after)
}

pub fn one_line(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let shown = |(i, c): (usize, &char)| (!unseen(*c) || joins(i.checked_sub(1).map(|i| chars[i]), *c, chars.get(i + 1).copied())).then_some(*c);
    let line = chars.iter().enumerate().filter_map(shown).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(NAME_SHOWN) {
        None => line,
        Some((at, _)) => format!("{}\u{2026}", &line[..at]),
    }
}

pub fn heard_name(name: &str) -> Option<String> {
    Some(one_line(name)).filter(|name| !name.is_empty())
}

pub fn quote(name: &str) -> String {
    format!("\u{201c}{}\u{201d}", one_line(name).replace(['\u{201c}', '\u{201d}', '\u{201e}', '\u{201f}', '"'], "'"))
}
