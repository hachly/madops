// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard};

use madops_base_schema::Schema;
use madops_base_shared::money_input::MONEY_INPUT_WORDS;

static NOTES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn notes() -> MutexGuard<'static, BTreeSet<String>> {
    let mut held = NOTES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if held.is_empty() {
        held.extend(MONEY_INPUT_WORDS.iter().map(|w| (*w).to_owned()));
    }
    held
}

pub fn model_note(schema: Schema, text: &str) -> Schema {
    notes().insert(text.to_owned());
    schema.describe(text)
}

pub fn is_model_note(text: &str) -> bool {
    notes().contains(text)
}
