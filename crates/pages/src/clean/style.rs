// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::js::{SPACE_CLASS, trim_start};
use regex::Regex;

const PROPERTIES: &[&str] = &[
    "color",
    "background-color",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "line-height",
    "letter-spacing",
    "text-align",
    "text-decoration",
    "text-transform",
    "vertical-align",
    "white-space",
    "direction",
    "display",
    "width",
    "height",
    "max-width",
    "min-width",
    "margin",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "padding",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "border",
    "border-top",
    "border-right",
    "border-bottom",
    "border-left",
    "border-color",
    "border-width",
    "border-style",
    "border-radius",
    "border-collapse",
];

static FORBIDDEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^[^\n\r\x{{2028}}\x{{2029}}]*(?:(?i-u:url|expression){SPACE_CLASS}*\(|(?i-u:javascript:|vbscript:|@import|\\|behavior|binding))")).expect("style value")
});

fn space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 12)
}

fn trivia(token: &str) -> bool {
    space(token.as_bytes()[0]) || token.starts_with("/*")
}

fn quoted_end(input: &[u8], end: u8) -> Option<usize> {
    let mut i = 1;
    while i < input.len() {
        match input[i] {
            c if c == end => return Some(i + 1),
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
    None
}

fn next<'a>(input: &mut &'a str, url: bool) -> Option<&'a str> {
    let bytes = input.as_bytes();
    let end = match bytes[0] {
        c if space(c) => bytes.iter().take_while(|c| space(**c)).count(),
        b'/' if input.starts_with("/*") => input[2..].find("*/")? + 4,
        c @ (b'"' | b'\'') => quoted_end(bytes, c)?,
        b'(' if url && bytes.get(1).is_some_and(|&c| !space(c) && !matches!(c, b'"' | b'\'')) => quoted_end(bytes, b')')?,
        b'(' => {
            let end = bytes[1..].iter().position(|c| matches!(*c, b')' | b'\r' | b'\n' | b'"' | b'\'' | b'(' | b'/' | b'\\'))? + 1;
            if bytes[end] == b')' { end + 1 } else { 1 }
        }
        b')' | b'[' | b']' | b'{' | b'}' | b';' | b':' => 1,
        b'\\' => {
            let c = *bytes.get(1)?;
            if space(c) || c == b'/' {
                1
            } else if c.is_ascii_hexdigit() {
                let end = 1 + bytes[1..].iter().take_while(|c| c.is_ascii_hexdigit()).count();
                end + usize::from(bytes.get(end) == Some(&b' '))
            } else {
                1 + input[1..].chars().next()?.len_utf8()
            }
        }
        first => (1..bytes.len())
            .find(|&i| {
                let c = bytes[i];
                space(c)
                    || matches!(c, b'"' | b'\'' | b'#' | b'(' | b')' | b';' | b'[' | b'\\' | b']' | b'{' | b'}')
                    || if first == b'@' { c == b'/' } else { matches!(c, b'!' | b':' | b'@') || (c == b'/' && bytes.get(i + 1) == Some(&b'*')) }
            })
            .unwrap_or(bytes.len()),
    };
    let (token, rest) = input.split_at(end);
    *input = rest;
    Some(token)
}

fn word(token: &str) -> bool {
    !trivia(token) && !token.starts_with(['"', '\'', '(', ')', '[', ']', '{', '}', ':', ';', '@'])
}

fn important<'a>(tokens: &'a [&'a str]) -> (&'a [&'a str], bool) {
    let Some(last) = tokens.iter().rposition(|token| !trivia(token)) else { return (tokens, false) };
    let mut at = last;
    if tokens[last].eq_ignore_ascii_case("important") {
        let mut bang = false;
        at = tokens.len();
        for i in (1..=last).rev() {
            if bang && !space(tokens[i].as_bytes()[0]) {
                break;
            }
            at -= 1;
            let prefix = trim_start(tokens[at]);
            if !prefix.is_empty() {
                bang = prefix.starts_with('!');
            }
        }
        return if bang { (&tokens[..at], true) } else { (tokens, false) };
    }
    if !tokens[last].eq_ignore_ascii_case("!important") {
        return (tokens, false);
    }
    while at > 0 && space(tokens[at - 1].as_bytes()[0]) {
        at -= 1;
    }
    (&tokens[..at], true)
}

fn declaration(out: &mut String, tokens: &[&str], final_item: bool) -> Option<()> {
    let Some(start) = tokens.iter().position(|t| !trivia(t)) else { return Some(()) };
    if tokens[start].starts_with('@') {
        return (tokens[start] != "@").then_some(());
    }
    let mut nested = 0;
    let colon = tokens.iter().position(|t| match *t {
        "(" | "[" => {
            nested += 1;
            false
        }
        ")" | "]" if nested > 0 => {
            nested -= 1;
            false
        }
        ":" => nested == 0,
        _ => false,
    })?;
    let at = tokens.iter().position(|t| word(t))?;
    if at > colon {
        return Some(());
    }
    let end = (at..colon).find(|&n| trivia(tokens[n])).unwrap_or(colon);
    if tokens[end..colon].iter().any(|t| word(t) && t.bytes().any(|c| c.is_ascii_alphanumeric() || c == b'_')) {
        return None;
    }
    let name = tokens[at..end].concat();
    if name.starts_with("--") {
        return Some(());
    }
    let property = name.strip_prefix(['*', '_']).unwrap_or(&name);
    let mut values = &tokens[colon + 1..];
    if final_item {
        while values.last().is_some_and(|t| trivia(t)) {
            values = &values[..values.len() - 1];
        }
    }
    let (before, rest) = values.split_at(values.iter().take_while(|t| trivia(t)).count());
    let (values, important) = important(rest);
    let values = if values.is_empty() { before } else { values };
    let mut depth = 0;
    let mut value = String::new();
    for (i, &token) in values.iter().enumerate() {
        match token {
            "(" => depth += 1,
            ")" => depth -= 1,
            ":" if depth == 0 && (i == 0 || values[i - 1] != "progid") => return None,
            _ if token.starts_with("/*") => {
                if i == 0 || i + 1 == values.len() || value.ends_with(',') || space(values[i - 1].as_bytes()[0]) || space(values[i + 1].as_bytes()[0]) {
                    continue;
                }
            }
            _ if space(token.as_bytes()[0]) && i + 1 == values.len() => continue,
            _ => {}
        }
        value.push_str(token);
    }
    if PROPERTIES.contains(&property) && !value.contains([';', '{', '}', '<', '>']) && !FORBIDDEN.is_match(&value) {
        if !out.is_empty() {
            out.push(';');
        }
        out.push_str(property);
        out.push(':');
        out.push_str(&value);
        if important {
            out.push_str(" !important");
        }
    }
    Some(())
}

pub(super) fn filter(mut input: &str) -> Option<String> {
    let mut out = String::new();
    let mut tokens: Vec<&str> = Vec::new();
    let mut brackets = Vec::new();
    let mut depth = 1usize;
    let mut first = true;
    let mut url = false;
    let mut custom = false;
    while !input.is_empty() {
        let token = next(&mut input, url)?;
        if word(token) {
            url = token == "url";
        } else if token.starts_with('(') {
            url = false;
        }
        if tokens.is_empty() && trivia(token) {
            continue;
        }
        match token {
            "(" => brackets.push(")"),
            "[" => brackets.push("]"),
            ":" if brackets.is_empty() && tokens.first().is_some_and(|t| t.starts_with("--")) => custom = true,
            "{" if custom => brackets.push("}"),
            "{" if brackets.is_empty() => {
                depth += 1;
                tokens.clear();
                continue;
            }
            "}" | ";" if brackets.is_empty() => {
                let mut discarded = String::new();
                declaration(if first && depth == 1 { &mut out } else { &mut discarded }, &tokens, token == "}")?;
                tokens.clear();
                custom = false;
                if token == "}" {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        first = false;
                    }
                }
                continue;
            }
            _ if brackets.last() == Some(&token) => {
                brackets.pop();
            }
            _ => {}
        }
        tokens.push(token);
    }
    if depth != 1 || !brackets.is_empty() {
        return None;
    }
    let mut discarded = String::new();
    declaration(if first { &mut out } else { &mut discarded }, &tokens, true)?;
    (!out.is_empty()).then_some(out)
}
