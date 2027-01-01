// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::OnceLock;

use madops_base_shared::js;
use madops_base_shared::person_name::folded;

use crate::fields::FieldDef;

fn between(c: char) -> bool {
    matches!(c, ',' | ';' | '\n' | '\r')
}

pub(crate) fn names_nothing(text: &str) -> bool {
    text.chars().all(|c| between(c) || js::is_space(c))
}

fn is_currency(c: char) -> bool {
    matches!(c, '$' | '¢' | '£' | '¤' | '¥' | '฿' | '₿' | '﷼' | '\u{20a0}'..='\u{20cf}')
}

fn loosened(text: &str) -> (String, String) {
    let chars: Vec<char> = text.chars().map(|c| if matches!(c, '\u{2010}'..='\u{2015}' | '\u{2212}') { '-' } else { c }).collect();
    let digit = |c: Option<&char>| c.is_some_and(char::is_ascii_digit);
    let word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric());
    let nothing = |c: &&char| !js::is_space(**c) && !is_currency(**c);
    let mut out = String::new();
    let mut plain = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let (before, after) = (&chars[..i], &chars[i + 1..]);
        let says = match c {
            '+' | '#' | '%' | '<' | '>' | '=' | '±' | '≤' | '≥' => true,
            '-' => {
                let number = digit(after.iter().find(nothing));
                number && (digit(before.iter().rfind(nothing)) || before.iter().all(|c| js::is_space(*c))) || word(before.last()) && !word(after.first())
            }
            '.' | ',' => digit(before.last()) && digit(after.first()) && after.iter().take_while(|c| c.is_ascii_digit()).count() != 3,
            '/' | ':' => digit(before.last()) && digit(after.first()),
            _ => false,
        };
        if says {
            out.push_str(&folded(&plain));
            plain.clear();
            out.push(if c == ',' { '.' } else { c });
        } else {
            plain.push(c);
        }
    }
    out.push_str(&folded(&plain));
    (out, chars.into_iter().filter(|c| is_currency(*c)).collect())
}

#[derive(Default)]
pub struct Names {
    all: Vec<(String, usize)>,
    exact: HashMap<String, usize>,
    lower: HashMap<String, usize>,
    loose: OnceLock<HashMap<String, Vec<(usize, String)>>>,
    most: usize,
}

impl Names {
    pub fn new<'a>(names: impl IntoIterator<Item = (&'a str, usize)>) -> Self {
        let mut all = Self::default();
        for (name, at) in names {
            all.exact.entry(name.to_owned()).or_insert(at);
            all.lower.entry(js::to_lower(name)).or_insert(at);
            all.most = all.most.max(name.matches(between).count());
            all.all.push((name.to_owned(), at));
        }
        all
    }

    fn called(&self, text: &str) -> Option<usize> {
        self.exact.get(text).or_else(|| self.lower.get(&js::to_lower(text))).copied()
    }

    pub fn find(&self, text: &str) -> Option<usize> {
        let text = js::trim(text);
        let loose = || {
            let mut loose: HashMap<String, Vec<(usize, String)>> = HashMap::new();
            for (name, at) in &self.all {
                let (name, money) = loosened(name);
                loose.entry(name).or_default().push((*at, money));
            }
            loose.remove("");
            loose
        };
        let cuts = |text: &str| text.matches([';', '\n', '\r']).count();
        self.called(text).or_else(|| {
            let (name, money) = loosened(text);
            let mut fits = self.loose.get_or_init(loose).get(&name)?.iter().filter(|(_, held)| held.is_empty() || money.is_empty() || *held == money).map(|(at, _)| *at);
            let found = fits.next()?;
            if fits.any(|at| at != found) {
                return None;
            }
            self.all.iter().any(|(name, at)| *at == found && cuts(name) >= cuts(text)).then_some(found)
        })
    }

    pub fn read<'t>(&self, text: &'t str) -> Vec<Result<usize, &'t str>> {
        self.pieces(text, false)
    }

    pub fn read_typed<'t>(&self, text: &'t str) -> Vec<Result<usize, &'t str>> {
        let written = self.read(text);
        if written.iter().all(Result::is_ok) {
            return written;
        }
        self.find(text).map_or_else(|| self.pieces(text, true), |name| vec![Ok(name)])
    }

    fn pieces<'t>(&self, text: &'t str, loose: bool) -> Vec<Result<usize, &'t str>> {
        let gap = |c: char| between(c) || js::is_space(c);
        let mut out = Vec::new();
        let mut unknown = None;
        let mut at = 0;
        loop {
            at += text[at..].len() - text[at..].trim_start_matches(gap).len();
            let rest = &text[at..];
            if rest.is_empty() {
                break;
            }
            let ends: Vec<usize> = rest.match_indices(between).map(|(end, _)| end).chain([rest.len()]).take(self.most + if loose { 8 } else { 1 }).collect();
            let found = |find: &dyn Fn(&str) -> Option<usize>| ends.iter().rev().find_map(|end| Some((find(js::trim(&rest[..*end]))?, *end)));
            match found(&|name| self.called(name)).or_else(|| if loose { found(&|name| self.find(name)) } else { None }) {
                Some((name, end)) => {
                    out.extend(unknown.take().map(|from: usize| Err(text[from..at].trim_end_matches(gap))));
                    out.push(Ok(name));
                    at += end;
                }
                None => {
                    unknown.get_or_insert(at);
                    at += ends[0];
                }
            }
        }
        out.extend(unknown.map(|from| Err(text[from..].trim_end_matches(gap))));
        out
    }
}

impl FieldDef {
    fn choice_names(&self) -> Names {
        let now = |name: &str| self.options.iter().position(|option| option == name);
        let taken = |old: &str| self.options.iter().any(|option| js::to_lower(option) == js::to_lower(old));
        let former = self.former_options.iter().filter(|(old, _)| !taken(old)).filter_map(|(old, name)| Some((old.as_str(), now(name.as_str()?)?)));
        Names::new(self.options.iter().map(String::as_str).zip(0..).chain(former))
    }

    fn choices_of(&self, text: &str, pieces: Vec<Result<usize, &str>>) -> Vec<String> {
        if pieces.is_empty() {
            return vec![text.to_owned()];
        }
        pieces.into_iter().map(|piece| piece.map_or_else(str::to_owned, |at| self.options[at].clone())).collect()
    }

    pub fn choices(&self, text: &str) -> Vec<String> {
        self.choices_of(text, self.choice_names().read(text))
    }

    pub fn typed_choices(&self, cell: &str) -> Vec<String> {
        self.choices_of(cell, self.choice_names().read_typed(cell))
    }

    pub fn typed_choice(&self, cell: &str) -> String {
        self.choice_names().find(cell).map_or_else(|| js::trim(cell).to_owned(), |at| self.options[at].clone())
    }
}
