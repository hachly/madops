// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};

use crate::phone::{normalise_phone, phone_calling_code};

pub const SHOWN_TWICE: [(&str, &str); 4] = [("email", "emails"), ("emails", "email"), ("phone", "phones"), ("phones", "phone")];

pub const TOLD_OF: [(&str, &[&str]); 8] = [
    ("email", &["emailStatus", "emailCheckedAt", "unconfirmed"]),
    ("emails", &["emailStatus", "emailCheckedAt", "unconfirmed"]),
    ("phone", &["unconfirmed"]),
    ("phones", &["unconfirmed"]),
    ("value", &["weightedValue"]),
    ("expectedCloseDate", &["closeDateSlips", "closeDateSlipDays", "closeDateLast"]),
    ("closedOn", &["statusChangedAt", "daysToWin", "daysSinceStatusChange"]),
    ("statusChangedAt", &["daysSinceStatusChange"]),
];

pub const NEVER_HIDDEN: [(&str, &str); 2] =
    [("start", "an appointment's start time, and appointment times can't be hidden"), ("end", "an appointment's end time, and appointment times can't be hidden")];

pub fn never_hidden(key: &str) -> Option<&'static str> {
    NEVER_HIDDEN.iter().find(|(k, _)| *k == key).map(|(_, why)| *why)
}

pub fn with_other_forms<I, S>(keys: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out: Vec<String> = Vec::new();
    let add = |out: &mut Vec<String>, key: &str| {
        if !out.iter().any(|k| k == key) {
            out.push(key.to_owned());
        }
    };
    for key in keys {
        let key = key.as_ref();
        add(&mut out, key);
        if let Some((_, other)) = SHOWN_TWICE.iter().find(|(k, _)| *k == key) {
            add(&mut out, other);
        }
    }
    for key in out.clone() {
        if let Some((_, told)) = TOLD_OF.iter().find(|(k, _)| *k == key) {
            for t in *told {
                add(&mut out, t);
            }
        }
    }
    out
}

pub fn with_other_forms_set<I, S>(keys: I) -> BTreeSet<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    with_other_forms(keys).into_iter().collect()
}

pub const HIDDEN_ADDRESS: &str = "hidden";
pub const UNSEEN_EMAIL: &str = "an email address you cannot see";
pub const UNSEEN_PHONE: &str = "a phone number you cannot see";

static EMAIL_IN_WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[^\s@<>"(),;:]+@[^\s@<>"(),;:]+\.[^\s@<>"(),;:.]+"#).expect("email pattern"));
static PHONE_IN_WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?:\+|\b00){PHONE_GAP}[0-9](?:{PHONE_GAP}[0-9]){{6,14}}\b")).expect("phone pattern"));
static AFTER_DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9][ \u00a0\u202f.\-/:,]?$").expect("digits pattern"));
const PHONE_GAP: &str = r"[ \u00a0\u202f().\-/]{0,3}";

pub fn unseen_addresses(text: &str) -> String {
    unseen_addresses_of(text, &[])
}

pub fn unseen_addresses_of(text: &str, phones: &[String]) -> String {
    let text = EMAIL_IN_WORDS.replace_all(text, UNSEEN_EMAIL);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(found) = PHONE_IN_WORDS.find_at(&text, at) {
        let end = if found.as_str().starts_with('+') { phone_end(found.as_str()) } else { (!AFTER_DIGITS.is_match(&text[..found.start()]) && is_phone(found.as_str())).then_some(found.len()) };
        let to = found.start() + end.unwrap_or(1);
        out.push_str(&text[at..found.start()]);
        out.push_str(if end.is_some() { UNSEEN_PHONE } else { &text[found.start()..to] });
        at = to;
    }
    out.push_str(&text[at..]);
    phones.iter().filter_map(|phone| written_locally(phone)).fold(out, |out, own| {
        let whole = |found: regex::Match<'_>| !out[..found.start()].ends_with(|c: char| c.is_ascii_digit()) && !out[found.end()..].starts_with(|c: char| c.is_ascii_digit());
        let hide = |found: &Captures<'_>| if found.get(0).is_some_and(whole) { UNSEEN_PHONE.to_owned() } else { found[0].to_owned() };
        own.replace_all(&out, hide).into_owned()
    })
}

fn is_phone(written: &str) -> bool {
    normalise_phone(written, None).is_some()
}

fn phone_end(row: &str) -> Option<usize> {
    if row[1..].bytes().all(|b| b.is_ascii_digit()) {
        return Some(row.len());
    }
    let ends = row.char_indices().filter(|(at, c)| c.is_ascii_digit() && !row[at + 1..].starts_with(|next: char| next.is_ascii_digit())).map(|(at, _)| at + 1);
    ends.collect::<Vec<_>>().into_iter().rev().find(|end| is_phone(&row[..*end]))
}

fn written_locally(phone: &str) -> Option<Regex> {
    let code = phone_calling_code(phone)?;
    let national = phone.strip_prefix('+')?.strip_prefix(&code)?;
    if national.len() < 6 || !national.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits = national.split("").filter(|d| !d.is_empty()).collect::<Vec<_>>().join(PHONE_GAP);
    Regex::new(&format!(r"\(?(?:(?:00{PHONE_GAP})?{code}{PHONE_GAP})?(?:[08]{PHONE_GAP})?{digits}")).ok()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenAddresses {
    pub email: bool,
    pub phone: bool,
}

pub fn hidden_addresses<S: AsRef<str>>(hidden_fields: &[S]) -> HiddenAddresses {
    let hidden = with_other_forms(hidden_fields.iter().map(AsRef::as_ref));
    HiddenAddresses { email: hidden.iter().any(|k| k == "email"), phone: hidden.iter().any(|k| k == "phone") }
}

pub fn hides_any(hidden: &HiddenAddresses) -> bool {
    hidden.email || hidden.phone
}

pub fn without_addresses(text: &str, addresses: &[Option<&str>]) -> String {
    let mut out = text.to_owned();
    for address in addresses.iter().flatten() {
        if !address.is_empty() {
            out = out.split(address).collect::<Vec<_>>().join(HIDDEN_ADDRESS);
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CopyRole {
    Cc,
    Bcc,
}

fn copy_line(role: CopyRole) -> &'static str {
    match role {
        CopyRole::Cc => "Cc",
        CopyRole::Bcc => "Bcc",
    }
}

pub fn copy_stopped(address: &str, why: &str, role: CopyRole) -> String {
    format!("Not sent: {address} can't receive email ({why}). Remove them from {} to send it.", copy_line(role))
}

pub fn without_copy_addresses(text: &str, addresses: &[Option<&str>]) -> String {
    let mut out = text.to_owned();
    for address in addresses.iter().flatten() {
        if address.is_empty() {
            continue;
        }
        let source = format!(
            r"Not sent: {} can't receive email \(([^\n\r\x{{2028}}\x{{2029}}]*?)\)\. Remove them from (Cc|Bcc) to send it\.",
            regex::escape(address)
        );
        if let Ok(sentence) = Regex::new(&source) {
            out = sentence.replace_all(&out, "Not sent: a copy can't receive email (${1}). Remove it from ${2} to send it.").into_owned();
        }
    }
    without_addresses(&out, addresses)
}

static EMAIL_SAID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[^\s@<>"(),;:/]+@[^\s@<>"(),;:]+\.[^\s@<>"(),;:.]+|[^\s@<>"(),;:/?=&]+%40[^\s@<>"(),;:/?=&]+\.[^\s@<>"(),;:/?=&.]+"#).expect("email pattern"));
static PHONE_SAID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\+[1-9][0-9]{6,14}|%2[Bb][1-9](?:(?:%20|[().\-]){0,2}[0-9]){6,14}").expect("phone pattern"));

pub fn words_as_seen(text: &str, hidden: &HiddenAddresses) -> String {
    let text = if hidden.email { EMAIL_SAID.replace_all(text, UNSEEN_EMAIL) } else { text.into() };
    if !hidden.phone {
        return text.into_owned();
    }
    let out = text.split('@').map(unseen_addresses).collect::<Vec<_>>().join("@");
    PHONE_SAID.replace_all(&out, UNSEEN_PHONE).into_owned()
}
