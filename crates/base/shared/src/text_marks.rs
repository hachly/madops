// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::js;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkRun {
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub italic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MarkPart {
    Lines { lines: Vec<Vec<MarkRun>> },
    Bullets { items: Vec<Vec<MarkRun>> },
    Numbers { items: Vec<Vec<MarkRun>> },
}

fn spaces() -> &'static str {
    js::SPACE_CLASS.trim_start_matches('[').trim_end_matches(']')
}

pub static INLINE_MARKS: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    let s = spaces();
    fancy_regex::Regex::new(&format!(
        r"\*\*([^*\n]+?)\*\*|(?<![A-Za-z0-9_*])\*([^*{s}][^*\n]*?)\*(?![A-Za-z0-9_*])|(?<![A-Za-z0-9_])_([^_{s}][^_\n]*?)_(?![A-Za-z0-9_])|\[([^\]\n]+)\]\(([^){s}]+)\)"
    ))
    .expect("inline marks pattern")
});

pub fn mark_runs(line: &str) -> Vec<MarkRun> {
    let mut out = Vec::new();
    let mut at = 0;
    for caps in INLINE_MARKS.captures_iter(line).flatten() {
        let Some(whole) = caps.get(0) else { continue };
        if whole.start() > at {
            out.push(MarkRun { text: line[at..whole.start()].to_owned(), ..MarkRun::default() });
        }
        let group = |i: usize| caps.get(i).map(|m| m.as_str().to_owned());
        if let Some(bold) = group(1) {
            out.push(MarkRun { text: bold, bold: true, ..MarkRun::default() });
        } else if let Some(italic) = group(2).or_else(|| group(3)) {
            out.push(MarkRun { text: italic, italic: true, ..MarkRun::default() });
        } else if let (Some(words), Some(href)) = (group(4), group(5)) {
            out.push(MarkRun { text: words, href: Some(href), ..MarkRun::default() });
        }
        at = whole.end();
    }
    if at < line.len() {
        out.push(MarkRun { text: line[at..].to_owned(), ..MarkRun::default() });
    }
    out
}

static BULLET: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^{0}*[-*]{0}+([^\n\r\x{{2028}}\x{{2029}}]*)$", js::SPACE_CLASS)).expect("bullet pattern"));
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^{0}*[0-9]{{1,3}}[.)]{0}+([^\n\r\x{{2028}}\x{{2029}}]*)$", js::SPACE_CLASS)).expect("number pattern"));

pub fn mark_parts(text: &str) -> Vec<MarkPart> {
    let mut parts: Vec<MarkPart> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let bullet = BULLET.captures(line);
        let number = if bullet.is_some() { None } else { NUMBER.captures(line) };
        let body = bullet.as_ref().or(number.as_ref()).and_then(|c| c.get(1)).map_or(line, |m| m.as_str());
        let runs = mark_runs(body);
        match (bullet.is_some(), number.is_some(), parts.last_mut()) {
            (false, false, Some(MarkPart::Lines { lines })) => lines.push(runs),
            (false, false, _) => parts.push(MarkPart::Lines { lines: vec![runs] }),
            (true, _, Some(MarkPart::Bullets { items })) | (false, true, Some(MarkPart::Numbers { items })) => items.push(runs),
            (true, _, _) => parts.push(MarkPart::Bullets { items: vec![runs] }),
            (false, true, _) => parts.push(MarkPart::Numbers { items: vec![runs] }),
        }
    }
    parts
}

static BARE_ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^(?:[a-zA-Z0-9](?:[a-zA-Z0-9-]*[a-zA-Z0-9])?\.)+[a-zA-Z]{{2,}}(?::[0-9]{{1,5}})?(?:[/?#]{}*)?$", js::NOT_SPACE_CLASS)).expect("bare address pattern")
});

pub fn mark_link(href: &str) -> String {
    let written = js::trim(href);
    if !written.contains("{{") && BARE_ADDRESS.is_match(written) { format!("https://{written}") } else { written.to_owned() }
}
