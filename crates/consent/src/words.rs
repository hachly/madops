// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::js;
use madops_base::z::JsRegex;
use regex::Regex;

const OPT_OUT: [&str; 15] =
    ["stop", "stopall", "stop all", "quit", "end", "revoke", "opt out", "optout", "opt me out", "cancel", "unsubscribe", "no more texts", "no more messages", "no more emails", "no more reminders"];
const OPT_IN: [&str; 3] = ["start", "unstop", "yes"];
const LOCAL_OPT_OUT: [&str; 16] =
    ["stopp", "abmelden", "abbestellen", "arret", "desabonner", "baja", "parar", "sair", "cancelar", "afmelden", "stoppen", "afmeld", "avsluta", "lopeta", "wypisz", "odhlasit"];

const FILLER: [&str; 7] = ["please", "pls", "now", "thanks", "thank", "you", "thx"];
const OPT_OUT_FILLER: [&str; 66] = [
    "please", "pls", "now", "thanks", "thank", "you", "thx", "plz", "ty", "me", "the", "these", "your", "from", "list", "could", "can", "would", "will", "kindly", "i", "want", "to",
    "d", "like", "texting", "messaging", "sending", "emailing", "contacting", "text", "texts", "message", "messages", "sms", "email", "emails", "reminders", "notifications",
    "alerts", "bitte", "danke", "svp", "stp", "merci", "s", "il", "vous", "te", "plait", "por", "favor", "gracias", "obrigado", "obrigada", "alsjeblieft", "aub", "bedankt", "tak",
    "tack", "kiitos", "prosze", "dziekuje", "prosim", "dekuji", "dakujem",
];
const ONLY_ALONE: [&str; 3] = ["cancel", "end", "cancelar"];

static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{P}\p{S}\p{Z}\t\n\x0B\x0C\r\x{FEFF}]+").unwrap_or_else(|_| unreachable!()));
static MARKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{M}").unwrap_or_else(|_| unreachable!()));

pub fn reply_key(reply: &str) -> String {
    let composed = js::nfkc(reply);
    js::trim(&SEPARATORS.replace_all(&js::to_lower(&composed), " ")).to_owned()
}

struct Leading {
    word: String,
    rest: Vec<String>,
}

fn split_words(text: &str) -> Vec<String> {
    text.split(' ').filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

fn leading(key: &str, words: &[&str]) -> Option<Leading> {
    let mut sorted = words.to_vec();
    sorted.sort_by_key(|w| std::cmp::Reverse(js::len16(w)));
    for word in sorted {
        if key == word || key.starts_with(&format!("{word} ")) {
            return Some(Leading { word: word.to_owned(), rest: split_words(&key[word.len()..]) });
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyMeaning {
    OptOut { everything: bool },
    OptIn,
    None,
}

struct OptOutAt {
    word: String,
    before: usize,
    rest: Vec<String>,
}

pub fn reply_meaning(reply: &str) -> ReplyMeaning {
    let key = reply_key(reply);
    let out = opt_out_at(&key);
    if let Some(out) = &out {
        let alone = out.before == 0 && out.rest.is_empty();
        if out.rest.iter().all(|w| OPT_OUT_FILLER.contains(&w.as_str())) && (alone || !ONLY_ALONE.contains(&out.word.as_str())) {
            return ReplyMeaning::OptOut { everything: out.word == "stopall" || out.word == "stop all" };
        }
    }
    if let Some(into) = leading(&key, &OPT_IN) {
        if into.rest.iter().all(|w| FILLER.contains(&w.as_str())) {
            return ReplyMeaning::OptIn;
        }
    }
    ReplyMeaning::None
}

fn opt_out_at(key: &str) -> Option<OptOutAt> {
    let words = split_words(&MARKS.replace_all(&js::nfd(key), ""));
    let from = words.iter().position(|w| !OPT_OUT_FILLER.contains(&w.as_str()))?;
    if let Some(head) = leading(&words[from..].join(" "), &OPT_OUT) {
        return Some(OptOutAt { word: head.word, before: from, rest: head.rest });
    }
    let local = words[from].clone();
    LOCAL_OPT_OUT.contains(&local.as_str()).then(|| OptOutAt { word: local, before: from, rest: words[from + 1..].to_vec() })
}

pub fn email_meaning(own: &str) -> ReplyMeaning {
    let read = reply_meaning(own);
    if read != ReplyMeaning::None {
        return read;
    }
    let first = own.split('\n').find(|line| !js::trim(line).is_empty()).unwrap_or("");
    let top = reply_meaning(first);
    if matches!(top, ReplyMeaning::OptOut { .. }) { top } else { read }
}

pub fn starts_with_opt_out(reply: &str) -> bool {
    reply_meaning(reply) == ReplyMeaning::None && opt_out_at(&reply_key(reply)).is_some()
}

static QUOTE_RULE: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::with_flags(r"^(-{2,}\s*(original message|forwarded message|ursprüngliche nachricht|message d'origine|mensaje original|mensagem original)\s*-{2,}|_{8,})$", "i")
});
static WROTE: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::with_flags(
        r"\b(wrote|schrieb|a écrit|escribió|escreveu|schreef|skrev|kirjoitti|napisał(?:\(a\))?|napsal(?:a)?)(?:\s+[^:<>]{0,120}<\s*[^<>\s@]+@[^<>\s]+\s*>)?\s*:$",
        "i",
    )
});
static WROTE_START: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::with_flags(r"^(on|am|le|el|em|op|den|il|dne|w dniu)\s", "i"));
static WROTE_NAME: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::with_flags(r"\b(wrote|schrieb|a écrit|escribió|escreveu|schreef|skrev|kirjoitti|napisał(?:\(a\))?|napsal(?:a)?)\s+[^:<>]{1,120}:$", "i")
});
static FROM_LINE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::with_flags(r"^(from|von|de|van|från|od):\s", "i"));
static HEADER_LINE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::with_flags(r"^(sent|date|to|subject|gesendet|an|betreff|envoyé|enviado|para|asunto):\s", "i"));

fn attribution(line: &str) -> bool {
    WROTE.test(line) || (WROTE_START.test(line) && WROTE_NAME.test(line))
}

pub fn own_words(reply: &str) -> String {
    let joined = reply.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = joined.split('\n').collect();
    let mut out: Vec<&str> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = js::trim(line);
        let next = lines.get(i + 1).map_or("", |n| js::trim(n));
        if QUOTE_RULE.test(t) || attribution(t) || (WROTE_START.test(t) && attribution(&format!("{t} {next}"))) {
            break;
        }
        if FROM_LINE.test(t) && lines.iter().skip(i + 1).take(3).any(|n| HEADER_LINE.test(js::trim(n))) {
            break;
        }
        if t.starts_with('>') {
            continue;
        }
        out.push(line);
    }
    js::trim(&out.join("\n")).to_owned()
}
