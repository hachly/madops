// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::segment_data::{GRAPHEME, SENTENCE};

pub(super) struct Breaks<const N: usize> {
    pub start: usize,
    pub accept: &'static [bool],
    pub transitions: &'static [[u8; N]],
    pub classes: &'static [(u32, u8)],
}

impl<const N: usize> Breaks<N> {
    fn segments<'a>(&'static self, mut text: &'a str) -> impl Iterator<Item = &'a str> {
        std::iter::from_fn(move || {
            let mut end = text.chars().next()?.len_utf8();
            let mut state = self.start;
            for (index, c) in text.char_indices() {
                let at = self.classes.partition_point(|&(start, _)| start <= c as u32);
                let class = self.classes[at - 1].1;
                state = self.transitions[state][class as usize] as usize;
                if state == 0 {
                    break;
                }
                if self.accept[state] {
                    end = index + c.len_utf8();
                }
            }
            let (part, rest) = text.split_at(end);
            text = rest;
            Some(part)
        })
    }
}

pub fn graphemes(text: &str) -> impl Iterator<Item = &str> {
    GRAPHEME.segments(text)
}

pub fn sentences(text: &str) -> impl Iterator<Item = &str> {
    SENTENCE.segments(text)
}
