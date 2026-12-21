// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use napi::bindgen_prelude::{Float64Array, Uint16Array, Uint32Array};
use napi_derive::napi;
use std::collections::{BTreeMap, HashMap};

#[napi(object)]
pub struct Document {
    pub name: String,
    pub title: String,
    pub description: String,
    pub examples: String,
    pub phrases: Vec<String>,
}

struct Posting {
    id: usize,
    weight: u8,
}

#[napi]
pub struct Catalogue {
    names: Vec<String>,
    words: BTreeMap<String, Vec<Posting>>,
    phrases: HashMap<String, Vec<usize>>,
}

fn tokens(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| {
            let mut word = s.to_ascii_lowercase();
            if word.len() > 3 && word.ends_with('s') && !word.ends_with("ss") {
                word.pop();
            }
            word
        })
}

#[napi]
impl Catalogue {
    #[napi(constructor)]
    pub fn new(documents: Vec<Document>) -> Self {
        let mut index = Self {
            names: Vec::with_capacity(documents.len()),
            words: BTreeMap::new(),
            phrases: HashMap::new(),
        };
        for (id, document) in documents.into_iter().enumerate() {
            let fields = [
                (&document.examples, 4),
                (&document.name, 3),
                (&document.title, 2),
                (&document.description, 1),
            ];
            for (text, weight) in fields {
                for token in tokens(text) {
                    let postings = index.words.entry(token).or_default();
                    if postings.last().is_none_or(|last| last.id != id) {
                        postings.push(Posting { id, weight });
                    }
                }
            }
            for phrase in document.phrases {
                index.phrases.entry(phrase).or_default().push(id);
            }
            index.names.push(document.name);
        }
        index
    }

    #[napi]
    pub fn scores(
        &self,
        ids: Uint32Array,
        terms: Vec<String>,
        prefixes: Vec<String>,
        phrase: String,
        rarity: Float64Array,
    ) -> napi::Result<Float64Array> {
        let count = self.names.len();
        if ids.iter().any(|&id| id as usize >= count)
            || rarity.len() != ids.len() + 1
            || terms.len() != prefixes.len()
        {
            return Err(napi::Error::from_reason("Invalid catalogue selection"));
        }
        let mut copies = vec![0usize; count];
        for &id in ids.iter() {
            copies[id as usize] += 1;
        }
        let mut scores = vec![0.0; count];
        if !phrase.is_empty()
            && let Some(matches) = self.phrases.get(&phrase)
        {
            for &id in matches {
                scores[id] = 1000.0;
            }
        }
        let mut weights = vec![0u8; count];
        let mut hits = Vec::new();
        for (term, prefix) in terms.iter().zip(&prefixes) {
            let mut holding = 0;
            let mut apply = |postings: &[Posting]| {
                for &Posting { id, weight } in postings {
                    if copies[id] == 0 {
                        continue;
                    }
                    if weights[id] == 0 {
                        hits.push(id);
                        holding += copies[id];
                    }
                    weights[id] = weight.max(weights[id]);
                }
            };
            if !prefix.is_empty() {
                for (word, postings) in self.words.range::<String, _>(prefix..) {
                    if !word.starts_with(prefix) {
                        break;
                    }
                    apply(postings);
                }
            }
            if (prefix.is_empty() || !term.starts_with(prefix))
                && let Some(postings) = self.words.get(term)
            {
                apply(postings);
            }
            for id in hits.drain(..) {
                scores[id] += f64::from(weights[id]) * rarity[holding];
                weights[id] = 0;
            }
        }
        Ok(Float64Array::new(
            ids.iter().map(|&id| scores[id as usize]).collect(),
        ))
    }

    #[napi]
    pub fn distances(&self, ids: Uint32Array, query: Uint16Array) -> napi::Result<Uint32Array> {
        let mut row = Vec::new();
        let mut distances = Vec::with_capacity(ids.len());
        for &id in ids.iter() {
            let name = self
                .names
                .get(id as usize)
                .ok_or_else(|| napi::Error::from_reason("Unknown catalogue entry"))?;
            distances.push(distance(&query, name.as_bytes(), &mut row));
        }
        Ok(Uint32Array::new(distances))
    }
}

fn distance(query: &[u16], name: &[u8], row: &mut Vec<u32>) -> u32 {
    row.clear();
    row.extend(0..=name.len() as u32);
    for (i, &unit) in query.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i as u32 + 1;
        for (j, &letter) in name.iter().enumerate() {
            let substitution = diagonal + u32::from(unit != u16::from(letter));
            diagonal = row[j + 1];
            row[j + 1] = substitution.min(1 + diagonal.min(row[j]));
        }
    }
    row[name.len()]
}

#[cfg(test)]
mod tests {
    use super::{distance, tokens};

    #[test]
    fn terms_match_the_word_boundaries_and_plurals_of_the_registry() {
        let terms: Vec<_> = tokens("Brands.get_Voices ÉÝ class GET assign").collect();
        assert_eq!(terms, ["brand", "get", "voice", "class", "get", "assign"]);
    }

    #[test]
    fn closest_uses_utf16_code_units() {
        let mut row = Vec::new();
        for (text, expected) in [
            ("tasks", 0),
            ("tas", 2),
            ("🐱tasks", 2),
            ("tasks!", 1),
            ("", 5),
        ] {
            let query: Vec<_> = text.encode_utf16().collect();
            assert_eq!(distance(&query, b"tasks", &mut row), expected);
        }
    }
}
