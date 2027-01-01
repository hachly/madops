// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_schema::JsRegex;

use crate::js;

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
