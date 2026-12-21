// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE


struct Term {
    text: String,
    units: Vec<u16>,
    limit: usize,
    prefix: bool,
}

impl Term {
    fn new(text: String) -> Self {
        let units: Vec<_> = text.encode_utf16().collect();
        let limit = match units.len() {
            0..=4 => 0,
            5..=8 => 1,
            _ => 2,
        };
        Self {
            text,
            units,
            limit,
            prefix: true,
        }
    }

    fn message(text: String) -> Self {
        let units: Vec<_> = text.encode_utf16().collect();
        let limit = if units.len() <= 4 { 1 } else { 2 };
        Self {
            text,
            units,
            limit,
            prefix: false,
        }
    }

    fn matches(&self, word: &str, scratch: &mut Vec<u16>) -> bool {
        if self.prefix && word.starts_with(&self.text) {
            return true;
        }
        if self.limit == 0 || word.len() + self.limit < self.units.len() {
            return false;
        }
        if self.text.is_ascii() && word.is_ascii() {
            return close(
                self.text.as_bytes(),
                word.as_bytes(),
                self.limit,
                self.prefix,
            );
        }
        scratch.clear();
        scratch.extend(word.encode_utf16().take(self.units.len() + self.limit + 1));
        close(&self.units, scratch, self.limit, self.prefix)
    }
}

// Keep only the diagonals reachable with at most two edits, plus a sentinel on either side.
fn close<T: Eq>(query: &[T], word: &[T], limit: usize, prefix: bool) -> bool {
    let n = query.len();
    let m = word.len();
    if m + limit < n || (!prefix && m > n + limit) {
        return false;
    }
    let center = limit + 1;
    let mut previous = [3; 7];
    for j in 0..=limit.min(m) {
        previous[center + j] = j;
    }
    for i in 1..=n {
        let mut next = [3; 7];
        let mut best = 3;
        for j in i.saturating_sub(limit)..=m.min(i + limit) {
            let at = center + j - i;
            let distance = if j == 0 {
                i
            } else {
                (previous[at + 1] + 1)
                    .min(next[at - 1] + 1)
                    .min(previous[at] + usize::from(query[i - 1] != word[j - 1]))
            };
            next[at] = distance;
            best = best.min(distance);
        }
        if best > limit {
            return false;
        }
        previous = next;
    }
    // Only CRM search also checks the prefix of exactly the query length.
    (prefix && m >= n && previous[center] <= limit)
        || (m <= n + limit && previous[center + m - n] <= limit)
}

fn matching(terms: &[Term], mut records: Vec<String>) -> Vec<bool> {
    let mut scratch = Vec::new();
    records
        .iter_mut()
        .map(|text| {
            text.make_ascii_lowercase();
            let mut words = None;
            terms.iter().all(|term| {
                if !term.prefix && text.contains(&term.text) {
                    return true;
                }
                words
                    .get_or_insert_with(|| {
                        text.split(|c: char| c.is_ascii() && !c.is_ascii_alphanumeric())
                            .filter(|word| !word.is_empty())
                            .collect::<Vec<_>>()
                    })
                    .iter()
                    .any(|word| term.matches(word, &mut scratch))
            })
        })
        .collect()
}

pub fn match_records(terms: Vec<String>, records: Vec<String>) -> Vec<bool> {
    matching(&terms.into_iter().map(Term::new).collect::<Vec<_>>(), records)
}

pub fn match_messages(terms: Vec<String>, records: Vec<String>) -> Vec<bool> {
    matching(&terms.into_iter().map(Term::message).collect::<Vec<_>>(), records)
}
