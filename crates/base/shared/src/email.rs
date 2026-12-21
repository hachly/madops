// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::js;

const NOT_ADDRESS: &str = r#"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}\p{Cc}<>"(),;:\[\]\\"#;

static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^[^@{NOT_ADDRESS}]+@[^@{NOT_ADDRESS}.]+(\.[^@{NOT_ADDRESS}.]+)+$")).expect("address pattern")
});
static INVISIBLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Cf}").expect("invisible pattern"));
const MAX_LENGTH: usize = 320;

pub fn normalise_email(raw: &str) -> Option<String> {
    let visible = INVISIBLE.replace_all(raw, "");
    let composed: String = visible.nfc().collect();
    let value = js::trim(&composed).to_lowercase();
    (js::len16(&value) <= MAX_LENGTH && ADDRESS.is_match(&value)).then_some(value)
}

pub fn is_email(raw: &str) -> bool {
    normalise_email(raw).is_some()
}

pub fn is_email_shaped(text: &str) -> bool {
    if text.chars().any(js::is_space) {
        return false;
    }
    let Some(at) = text.find('@') else { return false };
    if at < 1 || text[at + 1..].contains('@') {
        return false;
    }
    let rest = &text[at + 1..];
    let Some(first) = rest.chars().next() else { return false };
    let from = at + 1 + first.len_utf8();
    match text[from..].find('.') {
        Some(dot) => from + dot + 1 < text.len(),
        None => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSpan {
    pub start: usize,
    pub end: usize,
}

fn default_stop(c: char) -> bool {
    js::is_space(c) || matches!(c, '@' | '<' | '>')
}

pub struct EmailsInText<'a> {
    pub stops: Option<&'a dyn Fn(char) -> bool>,
    pub dotted: bool,
}

impl Default for EmailsInText<'_> {
    fn default() -> Self {
        Self { stops: None, dotted: true }
    }
}

pub fn emails_in(text: &str, options: &EmailsInText<'_>) -> Vec<TextSpan> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let stop = |c: char| options.stops.map_or_else(|| default_stop(c), |f| f(c));
    let in_address = |i: usize| i < chars.len() && chars[i].1 != '@' && !stop(chars[i].1);
    let byte = |i: usize| chars.get(i).map_or(text.len(), |(b, _)| *b);
    let mut found = Vec::new();
    let mut taken = 0usize;
    let mut at = 0usize;
    while let Some(offset) = chars[at..].iter().position(|(_, c)| *c == '@') {
        let a = at + offset;
        let mut start = a;
        while start > taken && in_address(start - 1) {
            start -= 1;
        }
        let mut end = a + 1;
        while in_address(end) {
            end += 1;
        }
        let dot_ok = end > a + 2 && chars[a + 2..end - 1].iter().any(|(_, c)| *c == '.');
        at = a + 1;
        if start == a || end == a + 1 || (options.dotted && !dot_ok) {
            continue;
        }
        found.push(TextSpan { start: byte(start), end: byte(end) });
        taken = end;
    }
    found
}

pub fn holds_email(text: &str, options: &EmailsInText<'_>) -> bool {
    !emails_in(text, options).is_empty()
}

pub fn replace_emails(text: &str, by: &str, options: &EmailsInText<'_>) -> String {
    let mut out = String::new();
    let mut at = 0;
    for span in emails_in(text, options) {
        out.push_str(&text[at..span.start]);
        out.push_str(by);
        at = span.end;
    }
    if at == 0 { text.to_owned() } else { out + &text[at..] }
}

pub const EMAIL_VERDICTS: [&str; 4] = ["pass", "fail", "gray", "processing-failed"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EmailVerdict {
    Pass,
    Fail,
    Gray,
    ProcessingFailed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SenderAuthentication {
    pub spf: Option<EmailVerdict>,
    pub dkim: Option<EmailVerdict>,
    pub dmarc: Option<EmailVerdict>,
}

pub fn sender_proven(found: Option<&SenderAuthentication>) -> bool {
    let Some(f) = found else { return false };
    f.dmarc == Some(EmailVerdict::Pass) || (f.dmarc != Some(EmailVerdict::Fail) && f.spf == Some(EmailVerdict::Pass) && f.dkim == Some(EmailVerdict::Pass))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub name: String,
    pub value: String,
}

pub fn sent_by_machine(headers: &[Header]) -> bool {
    headers.iter().any(|h| {
        let key = js::trim(&h.name).to_lowercase();
        let said = js::trim(&h.value).to_lowercase();
        match key.as_str() {
            "auto-submitted" => !said.is_empty() && js::trim(said.split(';').next().unwrap_or("")) != "no",
            "x-autoreply" | "x-autorespond" => !said.is_empty() && said != "no",
            "precedence" => matches!(said.as_str(), "auto_reply" | "bulk" | "junk"),
            _ => false,
        }
    })
}

pub const AUTO_GENERATED: (&str, &str) = ("Auto-Submitted", "auto-generated");
