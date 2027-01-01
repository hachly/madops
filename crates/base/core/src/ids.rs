// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use uuid::{NoContext, Timestamp, Uuid};

pub fn uuidv7(now_ms: i64) -> String {
    let ms = u64::try_from(now_ms.max(0)).unwrap_or(0);
    let stamp = Timestamp::from_unix(NoContext, ms / 1000, u32::try_from((ms % 1000) * 1_000_000).unwrap_or(0));
    Uuid::new_v7(stamp).to_string()
}

pub fn random_uuid() -> String {
    Uuid::new_v4().to_string()
}

pub fn is_uuid(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| if [8, 13, 18, 23].contains(&i) { *c == b'-' } else { c.is_ascii_digit() || (b'a'..=b'f').contains(c) })
}

pub fn is_uuid_v7(text: &str) -> bool {
    is_uuid(text) && text.as_bytes()[14] == b'7' && matches!(text.as_bytes()[19], b'8' | b'9' | b'a' | b'b')
}

pub fn new_id() -> String {
    Uuid::now_v7().to_string()
}

pub fn uuidv7_time(id: &str) -> Option<i64> {
    let head = id.get(0..8)?;
    let mid = id.get(9..13)?;
    i64::from_str_radix(&format!("{head}{mid}"), 16).ok()
}

pub fn unique(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|id| seen.insert(id.clone())).collect()
}

pub fn unique_of(ids: &[String]) -> Vec<String> {
    unique(ids.iter().cloned())
}
