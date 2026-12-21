// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use regex::Regex;
use serde::{Deserialize, Serialize};

pub const SHOWN_TWICE: [(&str, &str); 4] = [("email", "emails"), ("emails", "email"), ("phone", "phones"), ("phones", "phone")];

pub const TOLD_OF: [(&str, &[&str]); 6] = [
    ("email", &["emailStatus", "emailCheckedAt"]),
    ("emails", &["emailStatus", "emailCheckedAt"]),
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
