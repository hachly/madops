// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

fn unquoted(value: &str) -> String {
    value.trim().split("\" \"").collect::<String>().trim_matches('"').trim().to_owned()
}

pub fn existing(txt: &[String]) -> Option<String> {
    txt.iter().map(|v| unquoted(v)).find(|v| v.to_ascii_lowercase().starts_with("v=spf1"))
}

pub fn includes(record: &str, include: &str) -> bool {
    let wanted = format!("include:{include}").to_ascii_lowercase();
    record.split_whitespace().any(|part| part.to_ascii_lowercase() == wanted)
}

pub fn with_include(record: &str, include: &str) -> String {
    let mut parts: Vec<String> = record.split_whitespace().map(str::to_owned).collect();
    if includes(record, include) {
        return parts.join(" ");
    }
    let last = parts.iter().position(|part| {
        let lower = part.to_ascii_lowercase();
        lower.trim_start_matches(['+', '-', '~', '?']) == "all" || lower.starts_with("redirect=")
    });
    parts.insert(last.unwrap_or(parts.len()).max(1), format!("include:{include}"));
    parts.join(" ")
}
