// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

#[derive(Clone, Debug)]
pub struct PathPattern {
    regex: Regex,
    names: Vec<String>,
}

fn decode_with(text: &str, keep: &[u8]) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
            match hex {
                Some(byte) if !keep.contains(&byte) => {
                    out.push(byte);
                    i += 3;
                    continue;
                }
                Some(_) => {}
                None => return text.to_owned(),
            }
        } else if bytes[i] == b'%' {
            return text.to_owned();
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

pub fn decode_uri_component(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    decode_with(text, &[])
}

pub fn decode_uri(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    decode_with(text, b";/?:@&=+$,#")
}

fn decode_runs<'a>(text: &'a str, keep: &[u8]) -> Cow<'a, str> {
    static ESCAPES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:%[0-9a-fA-F]{2})+").expect("percent escapes"));
    ESCAPES.replace_all(text, |part: &regex::Captures<'_>| decode_with(&part[0], keep))
}

pub(crate) fn route_param(value: &str) -> Cow<'_, str> {
    decode_runs(value, &[])
}

pub(crate) fn route_path(path: &str) -> Cow<'_, str> {
    const KEEP: &[u8] = b";/?:@&=+$,#%";
    if !path.contains('%') {
        return Cow::Borrowed(path);
    }
    let decoded = decode_runs(path, KEEP);
    let mut quoted = String::new();
    let mut from = 0;
    for (at, _) in path.match_indices('%') {
        if !path.as_bytes().get(at + 1..at + 3).is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit)) {
            quoted.push_str(&path[from..=at]);
            quoted.push_str("25");
            from = at + 1;
        }
    }
    if from != 0 {
        let mut rewritten = reqwest::Url::parse("http://localhost").expect("valid base URL");
        rewritten.set_path(&decoded.replace('\\', "%5C").replace('\t', "%09").replace('\n', "%0A").replace('\r', "%0D"));
        if decode_runs(rewritten.path(), KEEP) != decoded {
            quoted.push_str(&path[from..]);
            return Cow::Owned(decode_runs(&quoted, KEEP).into_owned());
        }
    }
    decoded
}

impl PathPattern {
    pub fn of(path: &str) -> Self {
        let path = if path.starts_with('/') { path.to_owned() } else { format!("/{path}") };
        let chars: Vec<char> = path.chars().collect();
        let mut out = String::from("^");
        let mut names = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == ':' {
                let mut j = i + 1;
                while j < chars.len() && !matches!(chars[j], '/' | '{' | '?') {
                    j += 1;
                }
                let name: String = chars[i + 1..j].iter().collect();
                let mut part = "[^/]+".to_owned();
                if chars.get(j) == Some(&'{') {
                    let mut depth = 0;
                    let mut k = j;
                    while k < chars.len() {
                        match chars[k] {
                            '{' => depth += 1,
                            '}' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        k += 1;
                    }
                    part = chars[j + 1..k.min(chars.len())].iter().collect();
                    j = k + 1;
                }
                let optional = chars.get(j) == Some(&'?');
                if optional {
                    j += 1;
                    if out.ends_with('/') {
                        out.pop();
                    }
                    out.push_str(&format!("(?:/({part}))?"));
                } else {
                    out.push_str(&format!("({part})"));
                }
                names.push(name);
                i = j;
                continue;
            }
            if c == '/' && chars.get(i + 1) == Some(&'*') && i + 2 == chars.len() {
                out.push_str("(?:|/.*)");
                i += 2;
                continue;
            }
            if c == '*' {
                out.push_str(".*");
            } else {
                out.push_str(&regex::escape(&c.to_string()));
            }
            i += 1;
        }
        out.push('$');
        Self { regex: Regex::new(&out).unwrap_or_else(|_| Regex::new("^\u{0}$").expect("never pattern")), names }
    }

    pub fn matches(&self, path: &str) -> Option<BTreeMap<String, String>> {
        self.matches_decoded(&route_path(path))
    }

    pub(crate) fn matches_decoded(&self, path: &str) -> Option<BTreeMap<String, String>> {
        let found = self.regex.captures(path)?;
        let mut params = BTreeMap::new();
        for (index, name) in self.names.iter().enumerate() {
            if let Some(value) = found.get(index + 1) {
                params.insert(name.clone(), route_param(value.as_str()).into_owned());
            }
        }
        Some(params)
    }
}
