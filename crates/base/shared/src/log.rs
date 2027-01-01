// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;

static WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z]+(?:[-_.][a-z]+)*$").expect("words pattern"));

pub fn logged_path(path: &str) -> String {
    let bare = path.split(['?', '#']).next().unwrap_or("");
    bare.split('/')
        .map(|segment| if segment.contains('@') || segment.contains("%40") || (crate::js::len16(segment) >= 12 && !WORDS.is_match(segment)) { ":token" } else { segment })
        .collect::<Vec<_>>()
        .join("/")
}
