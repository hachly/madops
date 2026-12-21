// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::{ErrorCode, ToolError, fields_in_words};

const WORDS_SAID: usize = 2_000;
const NOT_FOUND_IS_FINAL: &str = "Nothing here has that id, or it is not yours to see; the same id will answer the same from any tool, so do not try it again. If you were given a name or another detail, search by that once; otherwise say that you could not find it.";

/// The first `n` UTF-16 units of a string, as String.prototype.slice(0, n) gives them.
pub fn js_slice(text: &str, n: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

pub fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub fn refusal_for_model(error: &ToolError) -> String {
    let mut parts = vec![error.message.clone()];
    if error.code == ErrorCode::NotFound {
        parts.push(NOT_FOUND_IS_FINAL.to_owned());
    }
    if let Some(fields) = error.fields.as_ref().and_then(|f| fields_in_words(&error.message, f)) {
        parts.push(fields);
    }
    if let Some(suggestions) = error.suggestions.as_ref().filter(|s| !s.is_empty()) {
        parts.push(format!("Did you mean: {}?", suggestions.iter().take(8).cloned().collect::<Vec<_>>().join(", ")));
    }
    if let Some(next) = error.next.as_ref().filter(|n| !n.is_empty()) {
        parts.push(next.clone());
    }
    if let Some(seconds) = error.retry_after_seconds {
        parts.push(format!("Try again in {seconds} seconds."));
    }
    let words = parts.join(" ");
    if js_len(&words) <= WORDS_SAID { words } else { format!("{}...", js_slice(&words, WORDS_SAID)) }
}
