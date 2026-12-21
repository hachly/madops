// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cmp::Ordering;
use std::sync::LazyLock;

use icu_collator::options::{CollatorOptions, Strength};
use icu_collator::preferences::CollationNumericOrdering;
use icu_collator::{CollatorBorrowed, CollatorPreferences};

static DEFAULT: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| CollatorBorrowed::try_new(CollatorPreferences::default(), CollatorOptions::default()).expect("root collation data is compiled in"));

static NUMERIC_BASE: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| {
    let mut prefs = CollatorPreferences::default();
    prefs.numeric_ordering = Some(CollationNumericOrdering::True);
    let mut options = CollatorOptions::default();
    options.strength = Some(Strength::Primary);
    CollatorBorrowed::try_new(prefs, options).expect("root collation data is compiled in")
});

pub fn locale_compare(a: &str, b: &str) -> Ordering {
    DEFAULT.compare(a, b)
}

pub fn numeric_base_compare(a: &str, b: &str) -> Ordering {
    NUMERIC_BASE.compare(a, b)
}
