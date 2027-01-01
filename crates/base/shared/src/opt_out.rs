// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;

use crate::js;

pub const TEXT_STOPS: [&str; 10] = ["stop all", "stopall", "stop", "unsubscribe", "cancel", "end", "revoke", "optout", "opt out", "quit"];
pub const STOPS: [&str; 2] = ["stop", "unsubscribe"];
const STARTS: [&str; 3] = ["start", "unstop", "yes"];
pub const POLITE: [&str; 7] = ["please", "pls", "now", "thanks", "thank", "you", "thx"];
const MESSAGING_ME: [&str; 7] = ["texting", "emailing", "messaging", "me", "all", "messages", "texts"];

static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{P}\p{S}\p{Z}\p{M}\t\n\x0B\x0C\r\x{FEFF}]+").unwrap_or_else(|_| unreachable!()));

pub fn reply_key(reply: &str) -> String {
    let composed = js::nfkc(reply);
    js::trim(&SEPARATORS.replace_all(&js::to_lower(&composed), " ")).to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyMeaning {
    OptOut { everything: bool },
    OptIn,
    None,
}

pub fn reply_meaning(reply: &str, texts: bool) -> ReplyMeaning {
    let key = reply_key(reply);
    let words: Vec<&str> = key.split(' ').collect();
    let asked = words.iter().any(|w| STOPS.contains(w)) && words.iter().all(|w| STOPS.contains(w) || MESSAGING_ME.contains(w) || POLITE.contains(w));
    let everything = key == "stopall" || (asked && words.windows(2).any(|w| STOPS.contains(&w[0]) && w[1] == "all"));
    if asked || everything || (texts && TEXT_STOPS.contains(&key.as_str())) {
        return ReplyMeaning::OptOut { everything };
    }
    if STARTS.contains(&words[0]) && words[1..].iter().all(|w| POLITE.contains(w)) { ReplyMeaning::OptIn } else { ReplyMeaning::None }
}

static ASKED: LazyLock<Regex> = LazyLock::new(|| {
    let words = TEXT_STOPS.join("|");
    Regex::new(&format!(r#"(?i)(?:\b(?:reply|respond|answer|text|txt|send)\b(?P<way>[^.!?\n]{{0,60}}?)["'“‘]?\b(?P<word>{words})\b["'”’]?(?P<then>[^.!?\n]{{0,60}})|\bor\s+["'“‘]?(?P<last>{words})["'”’]?\s*\?)"#)).unwrap_or_else(|_| unreachable!())
});
static LEAVING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(?:(?:to|2)\s+(?:opt|unsub|be removed|(?:stop|end|quit|cancel)\s*$)|.*\b(?:texts?|messages?|sms|alerts?|updates|reminders|receiving|hearing)\b)").unwrap_or_else(|_| unreachable!()));

pub fn asks_for_opt_out(text: &str) -> Option<String> {
    ASKED.captures_iter(text).find_map(|found| {
        if let Some(last) = found.name("last") {
            return Some(last.as_str().to_owned());
        }
        let part = |name: &str| found.name(name).map_or("", |m| m.as_str());
        let (way, then) = (part("way").trim_end(), part("then"));
        let choice = way.ends_with([',', '/']) || way.ends_with(" or");
        let named = choice || way.is_empty() || [" with", " back", " us", " me"].iter().any(|word| way.ends_with(word));
        let after = then.trim_start().to_lowercase();
        let means = ["to ", "if ", "and "].iter().any(|word| after.starts_with(word)) || (choice && (after.is_empty() || after.starts_with([',', '/']) || after.starts_with("or ")));
        (named && means && !LEAVING.is_match(then)).then(|| part("word").to_owned())
    })
}
