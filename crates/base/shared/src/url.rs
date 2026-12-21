// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const WEB_SCHEMES: &[&str] = &["http", "https"];
pub const LINK_SCHEMES: &[&str] = &["http", "https", "mailto", "tel"];

fn without_control_ends(text: &str) -> &str {
    text.trim_matches(|c: char| c <= '\u{20}')
}

fn scheme_of(value: &str) -> Option<String> {
    let colon = value.find(':')?;
    let scheme = &value[..colon];
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

pub fn safe_url(raw: &str, schemes: &[&str]) -> Option<String> {
    let stripped: String = raw.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
    let value = without_control_ends(&stripped);
    let scheme = scheme_of(value)?;
    if !schemes.contains(&scheme.as_str()) {
        return None;
    }
    if scheme == "http" || scheme == "https" {
        let rest = &value[scheme.len() + 1..];
        let Some(after) = rest.strip_prefix("//") else { return None };
        let Some(first) = after.chars().next() else { return None };
        if matches!(first, '/' | '?' | '#') || crate::js::is_space(first) {
            return None;
        }
    }
    Some(value.to_owned())
}

pub fn safe_web_url(raw: &str) -> Option<String> {
    safe_url(raw, WEB_SCHEMES)
}
