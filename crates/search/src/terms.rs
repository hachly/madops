// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::js::{nfkd, to_lower};
use regex::Regex;

pub const MAX_TERMS: usize = 10;

static MARKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{M}+").expect("marks"));
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+").expect("word"));

fn normalize(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    to_lower(&MARKS.replace_all(&nfkd(text), ""))
}

pub fn for_each_word(text: &str, mut add: impl FnMut(&str)) {
    if text.is_ascii() {
        for word in text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()) {
            if word.bytes().any(|b| b.is_ascii_uppercase()) {
                add(&word.to_ascii_lowercase());
            } else {
                add(word);
            }
        }
    } else {
        for word in WORD.find_iter(&normalize(text)) {
            add(word.as_str());
        }
    }
}

#[derive(Clone)]
pub struct Term {
    pub text: String,
    pub prefix: bool,
    pub negative: bool,
    pub phrase: Option<usize>,
    pub edits: usize,
    chars: Vec<char>,
}

pub fn terms(query: &str) -> Vec<Term> {
    let query = normalize(query);
    let mut out = Vec::new();
    let mut start = 0;
    let mut phrase = None;
    let mut exclude_phrase = false;
    for word in WORD.find_iter(&query) {
        let gap = &query[start..word.start()];
        for (offset, _) in gap.match_indices('"') {
            if phrase.is_some() {
                phrase = None;
                exclude_phrase = false;
            } else {
                phrase = Some(start + offset);
                exclude_phrase = gap[..offset].ends_with('-');
            }
        }
        let negative = exclude_phrase || (phrase.is_none() && gap.ends_with('-') && (gap.len() > 1 || start == 0));
        let text = word.as_str();
        let chars = text.chars().collect::<Vec<_>>();
        let prefix = !negative && phrase.is_none() && word.end() == query.len();
        let edits = if negative || phrase.is_some() || text.bytes().all(|b| b.is_ascii_digit()) {
            0
        } else {
            match chars.len() {
                0..=4 => 0,
                5..=8 => 1,
                _ => 2,
            }
        };
        out.push(Term {
            text: text.to_owned(),
            negative,
            phrase,
            prefix,
            edits,
            chars,
        });
        start = word.end();
        if out.len() == MAX_TERMS {
            break;
        }
    }
    out
}

impl Term {
    pub fn literal(word: &str, phrase: Option<usize>) -> Self {
        Self {
            text: word.to_owned(),
            prefix: false,
            negative: false,
            phrase,
            edits: 0,
            chars: word.chars().collect(),
        }
    }

    pub fn cost(&self, word: &str) -> Option<usize> {
        if self.text == word || (self.prefix && word.starts_with(&self.text)) {
            Some(0)
        } else if self.edits == 0 {
            None
        } else {
            self.distance(word).ok().filter(|&cost| cost <= self.edits)
        }
    }

    // An over-budget prefix rules out the entire range of words with that prefix.
    pub fn distance(&self, word: &str) -> Result<usize, usize> {
        let n = self.chars.len();
        let max = self.edits;
        let center = max + 1;
        let mut previous = [3; 7];
        let mut older = previous;
        let mut last = None;
        let mut best = max + 1;
        let mut m = 0;
        for j in 0..=max.min(n) {
            previous[center + j] = j;
        }
        for (i, (offset, ch)) in word.char_indices().enumerate() {
            m = i + 1;
            if m == 1 && ch != self.chars[0] && max < 2 {
                return Err(ch.len_utf8());
            }
            let mut current = [3; 7];
            let mut nearest = max + 1;
            for j in m.saturating_sub(max)..=n.min(m + max) {
                let k = center + j - m;
                let mut cost = if j == 0 {
                    m
                } else {
                    (previous[k + 1] + 1)
                        .min(current[k - 1] + 1)
                        .min(previous[k] + usize::from(ch != self.chars[j - 1]))
                };
                if j >= 2 && last == Some(self.chars[j - 1]) && ch == self.chars[j - 2] {
                    cost = cost.min(older[k] + 1);
                }
                current[k] = cost;
                nearest = nearest.min(cost);
            }
            if m.abs_diff(n) <= max {
                best = best.min(current[center + n - m]);
            }
            if nearest > max || m == n + max {
                if self.prefix && best <= max {
                    break;
                }
                if nearest > max {
                    return Err(offset + ch.len_utf8());
                }
            }
            older = previous;
            previous = current;
            last = Some(ch);
        }
        let mut cost = if self.prefix {
            best
        } else if m.abs_diff(n) <= max {
            previous[center + n - m]
        } else {
            max + 1
        };
        if !word.starts_with(self.chars[0]) {
            cost += 1;
        }
        Ok(cost)
    }
}

pub fn after_prefix(prefix: &str) -> Option<String> {
    for (i, c) in prefix.char_indices().rev() {
        if let Some(next) = char::from_u32(c as u32 + 1).or_else(|| char::from_u32(c as u32 + 2)) {
            let mut s = prefix[..i].to_owned();
            s.push(next);
            return Some(s);
        }
    }
    None
}
