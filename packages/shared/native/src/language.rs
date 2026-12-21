// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use napi::bindgen_prelude::Buffer;
use napi_derive::napi;

const LANGUAGES: usize = 60;

#[napi]
pub struct LanguageModel {
    bytes: [u8; 256],
    index: Vec<[u8; 10]>,
    weights: Vec<u8>,
    averages: [f64; LANGUAGES],
}

fn offset(entry: &[u8; 10]) -> usize {
    u32::from_le_bytes([entry[6], entry[7], entry[8], entry[9]]) as usize
}

// ELD S60 uses four-byte windows at stride three, plus word boundaries.
fn grams<'a>(text: &str, bytes: &'a [u8]) -> Vec<&'a [u8]> {
    let mut unique = Vec::with_capacity(128);
    let mut start = 1;
    for word in text.split(' ') {
        let end = start + word.len();
        if !word.is_empty() {
            let n = word.len().min(70);
            let mut pos = 0;
            while pos + 4 < n {
                let from = if pos == 0 { start - 1 } else { start + pos };
                unique.push(&bytes[from..start + pos + 4]);
                pos += 3;
            }
            let from = if pos == 0 { start - 1 } else { start + n - 4 };
            unique.push(&bytes[from..=end]);
        }
        if end > 351 {
            break;
        }
        start = end + 1;
    }
    unique.sort_unstable();
    unique.dedup();
    unique
}

#[napi]
impl LanguageModel {
    #[napi(constructor)]
    pub fn new(model: Buffer, length: u32, averages: Vec<f64>) -> napi::Result<Self> {
        let invalid = || napi::Error::from_reason("invalid language model");
        let (bytes, data) = model.split_at_checked(256).ok_or_else(invalid)?;
        let (rows, weights) = data.split_at_checked(length as usize).ok_or_else(invalid)?;
        let (index, rest) = rows.as_chunks::<10>();
        if !rest.is_empty()
            || !weights.len().is_multiple_of(2)
            || weights.iter().step_by(2).any(|&i| i as usize >= LANGUAGES)
            || index
                .iter()
                .any(|entry| !offset(entry).is_multiple_of(2) || offset(entry) > weights.len())
            || !index.is_sorted_by_key(offset)
            || !index.is_sorted()
        {
            return Err(invalid());
        }
        Ok(Self {
            bytes: bytes.try_into().map_err(|_| invalid())?,
            index: index.to_vec(),
            weights: weights.to_vec(),
            averages: averages.try_into().map_err(|_| invalid())?,
        })
    }

    #[napi]
    pub fn detect(&self, text: String) -> Option<u32> {
        // Stop at the first space after byte 350 or the first full character past 380.
        let text = &text[..text.ceil_char_boundary(text.len().min(381))];
        let mut bytes = Vec::with_capacity(text.len() + 2);
        bytes.push(b' ');
        bytes.extend(text.bytes().map(|b| self.bytes[b as usize]));
        bytes.push(b' ');
        let unique = grams(text, &bytes);
        if unique.len() < 3 {
            return None;
        }
        let mut scores = [0_u32; LANGUAGES];
        for word in &unique {
            if word.len() > 6 {
                continue;
            }
            let mut key = [0_u8; 6];
            key[..word.len()].copy_from_slice(word);
            let Ok(pos) = self.index.binary_search_by(|row| row[..6].cmp(&key)) else {
                continue;
            };
            let start = offset(&self.index[pos]);
            let end = self.index.get(pos + 1).map_or(self.weights.len(), offset);
            for pair in self.weights[start..end].as_chunks::<2>().0 {
                scores[pair[0] as usize] += 53 + u32::from(pair[1]);
            }
        }
        let best = (0..LANGUAGES).rev().max_by_key(|&i| scores[i])?;
        let mean = f64::from(scores[best]) / unique.len() as f64;
        (mean / (mean + 25.0) >= self.averages[best] * 0.75).then_some(best as u32)
    }
}
