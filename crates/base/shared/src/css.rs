// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;

use crate::js;

const BAD_URL: &str = "a url( holds a quote, \"(\", a space or a control character";
const STRING_NEW_LINE: &str = "a string runs past the end of its line";
const STRING_EOF: &str = "a string is not closed";
const COMMENT_EOF: &str = "a comment is not closed";
const URL_EOF: &str = "a url( is not closed";
const ESCAPE_EOF: &str = "an escape ends the CSS";
const ESCAPES_NOTHING: &str = "a \"\\\" escapes nothing";
const REPLACEMENT: u32 = 0xFFFD;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Comment,
    AtKeyword,
    BadString,
    BadUrl,
    Cdc,
    Cdo,
    Colon,
    Comma,
    Delim,
    Dimension,
    Function,
    Hash,
    Ident,
    Number,
    Percentage,
    Semicolon,
    Str,
    Url,
    Whitespace,
    OpenParen,
    CloseParen,
    OpenSquare,
    CloseSquare,
    OpenCurly,
    CloseCurly,
}

struct Token {
    kind: Kind,
    start: usize,
    value: Option<String>,
    error: Option<&'static str>,
}

struct Tokenizer {
    css: Vec<u16>,
    m: usize,
    error: Option<&'static str>,
}

fn is_new_line(c: i64) -> bool {
    c == 10 || c == 13 || c == 12
}

fn is_whitespace(c: i64) -> bool {
    c == 32 || c == 10 || c == 9 || c == 13 || c == 12
}

fn is_hex(c: i64) -> bool {
    (48..=57).contains(&c) || (97..=102).contains(&c) || (65..=70).contains(&c)
}

fn is_surrogate(c: i64) -> bool {
    (0xD800..=0xDFFF).contains(&c)
}

fn is_non_ascii_ident(e: i64) -> bool {
    if e < 183 {
        return e == 0;
    }
    e == 183
        || e == 8204
        || e == 8205
        || e == 8255
        || e == 8256
        || (192..=214).contains(&e)
        || (216..=246).contains(&e)
        || (248..=893).contains(&e)
        || (895..=8191).contains(&e)
        || (8304..=8591).contains(&e)
        || (11264..=12271).contains(&e)
        || (12289..=55295).contains(&e)
        || (63744..=64975).contains(&e)
        || (65008..=65533).contains(&e)
        || is_surrogate(e)
        || e >= 65536
}

fn is_ident_start(e: i64) -> bool {
    (97..=122).contains(&e) || (65..=90).contains(&e) || e == 95 || is_non_ascii_ident(e)
}

fn is_ascii_ident(e: i64) -> bool {
    (65..=90).contains(&e) || (97..=122).contains(&e) || (48..=57).contains(&e) || e == 45 || e == 95
}

fn is_non_printable(e: i64) -> bool {
    e == 11 || e == 127 || (0..=8).contains(&e) || (14..=31).contains(&e)
}

fn push_point(out: &mut String, point: u32) {
    out.push(char::from_u32(point).unwrap_or('\u{FFFD}'));
}

impl Tokenizer {
    fn unit(&self, at: usize) -> i64 {
        self.css.get(at).map_or(-1, |u| i64::from(*u))
    }

    fn point(&self, at: usize) -> Option<i64> {
        let first = i64::from(*self.css.get(at)?);
        if (0xD800..0xDC00).contains(&first)
            && let Some(second) = self.css.get(at + 1).map(|u| i64::from(*u))
            && (0xDC00..0xE000).contains(&second)
        {
            return Some(0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00));
        }
        Some(first)
    }

    fn point_or(&self, at: usize) -> i64 {
        self.point(at).unwrap_or(-1)
    }

    fn fail(&mut self, message: &'static str) {
        self.error.get_or_insert(message);
    }

    fn step(point: i64) -> usize {
        if point > 65535 { 2 } else { 1 }
    }

    fn slice(&self, from: usize, to: usize) -> String {
        String::from_utf16_lossy(&self.css[from..to.min(self.css.len())])
    }

    fn escaped(&mut self) -> u32 {
        let Some(n) = self.point(self.m) else {
            self.fail(ESCAPE_EOF);
            return REPLACEMENT;
        };
        self.m += Self::step(n);
        if is_hex(n) {
            let mut digits = vec![n];
            while let Some(o) = self.point(self.m)
                && is_hex(o)
                && digits.len() < 6
            {
                digits.push(o);
                self.m += 1;
            }
            if is_whitespace(self.point_or(self.m)) {
                if self.point_or(self.m) == 13 && self.point_or(self.m + 1) == 10 {
                    self.m += 1;
                }
                self.m += 1;
            }
            let text: String = digits.iter().filter_map(|d| char::from_u32(u32::try_from(*d).unwrap_or(0))).collect();
            let value = i64::from_str_radix(&text, 16).unwrap_or(0);
            return if value == 0 || is_surrogate(value) || value > 0x10FFFF { REPLACEMENT } else { u32::try_from(value).unwrap_or(REPLACEMENT) };
        }
        if n == 0 || is_surrogate(n) { REPLACEMENT } else { u32::try_from(n).unwrap_or(REPLACEMENT) }
    }

    fn ident_sequence(&mut self) -> String {
        let begin = self.m;
        loop {
            let e = self.unit(self.m);
            if is_ascii_ident(e) {
                self.m += 1;
                continue;
            }
            let n = self.point_or(self.m);
            if n == 0 || is_surrogate(n) || (n == 92 && !is_new_line(self.point_or(self.m + 1))) {
                break;
            }
            if !is_non_ascii_ident(n) {
                break;
            }
            self.m += Self::step(n);
        }
        let n = self.point_or(self.m);
        if n != 0 && !is_surrogate(n) && (n != 92 || is_new_line(self.point_or(self.m + 1))) {
            return self.slice(begin, self.m);
        }
        self.m = begin;
        let mut out = String::new();
        loop {
            let e = self.point_or(self.m);
            if e == 0 || is_surrogate(e) {
                out.push('\u{FFFD}');
                self.m += Self::step(e);
            } else if is_ascii_ident(e) || is_non_ascii_ident(e) {
                push_point(&mut out, u32::try_from(e).unwrap_or(REPLACEMENT));
                self.m += Self::step(e);
            } else {
                if self.point(self.m) != Some(92) || is_new_line(self.point_or(self.m + 1)) {
                    return out;
                }
                self.m += 1;
                let point = self.escaped();
                push_point(&mut out, point);
            }
        }
    }

    fn bad_url(&mut self) {
        loop {
            let Some(e) = self.point(self.m) else { return };
            if e == 41 {
                self.m += 1;
                return;
            }
            if e == 92 && !is_new_line(self.point_or(self.m + 1)) {
                self.m += 1;
                self.escaped();
            } else {
                self.m += 1;
            }
        }
    }

    fn comment(&mut self) -> Kind {
        self.m += 2;
        loop {
            let Some(n) = self.point(self.m) else {
                self.fail(COMMENT_EOF);
                return Kind::Comment;
            };
            self.m += 1;
            if n == 42 && self.point(self.m) == Some(47) {
                self.m += 1;
                return Kind::Comment;
            }
        }
    }

    fn string(&mut self) -> (Kind, Option<String>) {
        let mut out = String::new();
        let quote = self.point_or(self.m);
        self.m += 1;
        loop {
            let i = self.unit(self.m);
            if self.m >= self.css.len() {
                self.fail(STRING_EOF);
                return (Kind::Str, Some(out));
            }
            self.m += 1;
            if is_new_line(i) {
                self.m -= 1;
                self.fail(STRING_NEW_LINE);
                return (Kind::BadString, None);
            }
            if i == quote {
                return (Kind::Str, Some(out));
            }
            if i != 92 {
                if i == 0 {
                    out.push('\u{FFFD}');
                } else if is_surrogate(i) {
                    let e = self.point_or(self.m - 1);
                    if e >= 65536 {
                        push_point(&mut out, u32::try_from(e).unwrap_or(REPLACEMENT));
                        self.m += 1;
                    } else {
                        out.push('\u{FFFD}');
                    }
                } else {
                    push_point(&mut out, u32::try_from(i).unwrap_or(REPLACEMENT));
                }
                continue;
            }
            let Some(next) = self.point(self.m) else { continue };
            if is_new_line(next) {
                if next == 13 && self.point_or(self.m + 1) == 10 {
                    self.m += 1;
                }
                self.m += 1;
                continue;
            }
            let point = self.escaped();
            push_point(&mut out, point);
        }
    }

    fn url(&mut self) -> (Kind, Option<String>) {
        while is_whitespace(self.point_or(self.m)) {
            self.m += 1;
        }
        let mut out = String::new();
        loop {
            let Some(t) = self.point(self.m) else {
                self.fail(URL_EOF);
                return (Kind::Url, Some(out));
            };
            if t == 41 {
                self.m += 1;
                return (Kind::Url, Some(out));
            }
            if is_whitespace(t) {
                self.m += 1;
                while is_whitespace(self.point_or(self.m)) {
                    self.m += 1;
                }
                if self.point(self.m).is_none() {
                    self.fail(URL_EOF);
                    return (Kind::Url, Some(out));
                }
                if self.point(self.m) == Some(41) {
                    self.m += 1;
                    return (Kind::Url, Some(out));
                }
                self.bad_url();
                return (Kind::BadUrl, None);
            }
            if t == 34 || t == 39 || t == 40 || is_non_printable(t) {
                self.bad_url();
                self.fail(BAD_URL);
                return (Kind::BadUrl, None);
            }
            if t == 92 {
                if !is_new_line(self.point_or(self.m + 1)) {
                    self.m += 1;
                    let point = self.escaped();
                    push_point(&mut out, point);
                    continue;
                }
                self.bad_url();
                self.fail(BAD_URL);
                return (Kind::BadUrl, None);
            }
            if t == 0 || is_surrogate(t) {
                out.push('\u{FFFD}');
                self.m += 1;
            } else {
                push_point(&mut out, u32::try_from(t).unwrap_or(REPLACEMENT));
                self.m += Self::step(t);
            }
        }
    }

    fn starts_ident(&self, first: i64) -> bool {
        let m = self.m;
        if first == 45 {
            self.unit(m + 1) == 45 || is_ident_start(self.unit(m + 1)) || (self.unit(m + 1) == 92 && !is_new_line(self.unit(m + 2)))
        } else {
            is_ident_start(first) || (self.unit(m) == 92 && !is_new_line(self.unit(m + 1)))
        }
    }

    fn starts_number(&self, e: i64) -> bool {
        let m = self.m;
        let digit = |c: i64| (48..=57).contains(&c);
        if e == 43 || e == 45 {
            digit(self.unit(m + 1)) || (self.unit(m + 1) == 46 && digit(self.unit(m + 2)))
        } else if e == 46 {
            digit(self.unit(m + 1))
        } else {
            digit(e)
        }
    }

    fn digits(&mut self) {
        while (48..=57).contains(&self.unit(self.m)) {
            self.m += 1;
        }
    }

    fn numeric(&mut self) -> Kind {
        let digit = |c: i64| (48..=57).contains(&c);
        if matches!(self.unit(self.m), 43 | 45) {
            self.m += 1;
        }
        self.digits();
        if self.unit(self.m) == 46 && digit(self.unit(self.m + 1)) {
            self.m += 2;
            self.digits();
        }
        if matches!(self.unit(self.m), 101 | 69) {
            let e = self.unit(self.m + 1);
            if digit(e) {
                self.m += 2;
                self.digits();
            } else if (e == 45 || e == 43) && digit(self.unit(self.m + 2)) {
                self.m += 3;
                self.digits();
            }
        }
        if self.starts_ident(self.unit(self.m)) {
            self.ident_sequence();
            return Kind::Dimension;
        }
        if self.unit(self.m) == 37 {
            self.m += 1;
            return Kind::Percentage;
        }
        Kind::Number
    }

    fn ident_like(&mut self) -> (Kind, Option<String>) {
        let name = self.ident_sequence();
        if self.unit(self.m) != 40 {
            return (Kind::Ident, Some(name));
        }
        if name.eq_ignore_ascii_case("url") && name.len() == 3 {
            self.m += 1;
            let mut spaces = 0;
            while is_whitespace(self.unit(self.m)) {
                spaces += 1;
                self.m += 1;
            }
            let t = self.unit(self.m);
            if t == 34 || t == 39 {
                self.m -= spaces;
                return (Kind::Function, Some(name));
            }
            return self.url();
        }
        self.m += 1;
        (Kind::Function, Some(name))
    }

    fn next(&mut self) -> Option<Token> {
        let start = self.m;
        self.error = None;
        if self.m >= self.css.len() {
            return None;
        }
        let e = self.unit(self.m);
        let single = |t: &mut Self, kind: Kind| {
            t.m += 1;
            (kind, None)
        };
        let (kind, value) = if e == 47 && self.unit(self.m + 1) == 42 {
            (self.comment(), None)
        } else if is_ident_start(e) {
            self.ident_like()
        } else if (48..=57).contains(&e) {
            (self.numeric(), None)
        } else {
            match e {
                44 => single(self, Kind::Comma),
                58 => single(self, Kind::Colon),
                59 => single(self, Kind::Semicolon),
                40 => single(self, Kind::OpenParen),
                41 => single(self, Kind::CloseParen),
                91 => single(self, Kind::OpenSquare),
                93 => single(self, Kind::CloseSquare),
                123 => single(self, Kind::OpenCurly),
                125 => single(self, Kind::CloseCurly),
                39 | 34 => self.string(),
                35 => {
                    self.m += 1;
                    let c = self.unit(self.m);
                    if is_ascii_ident(c) || is_non_ascii_ident(c) || (c == 92 && !is_new_line(self.point_or(self.m + 1))) {
                        self.ident_sequence();
                        (Kind::Hash, None)
                    } else {
                        (Kind::Delim, None)
                    }
                }
                43 | 46 => {
                    if self.starts_number(e) {
                        (self.numeric(), None)
                    } else {
                        single(self, Kind::Delim)
                    }
                }
                13 | 10 | 12 | 9 | 32 => {
                    while is_whitespace(self.unit(self.m)) {
                        self.m += 1;
                    }
                    (Kind::Whitespace, None)
                }
                45 => {
                    if self.starts_number(e) {
                        (self.numeric(), None)
                    } else if self.unit(self.m + 1) == 45 && self.unit(self.m + 2) == 62 {
                        self.m += 3;
                        (Kind::Cdc, None)
                    } else if self.starts_ident(e) {
                        self.ident_like()
                    } else {
                        single(self, Kind::Delim)
                    }
                }
                60 => {
                    if self.unit(self.m + 1) == 33 && self.unit(self.m + 2) == 45 && self.unit(self.m + 3) == 45 {
                        self.m += 4;
                        (Kind::Cdo, None)
                    } else {
                        single(self, Kind::Delim)
                    }
                }
                64 => {
                    self.m += 1;
                    if self.starts_ident(self.unit(self.m)) {
                        (Kind::AtKeyword, Some(self.ident_sequence()))
                    } else {
                        (Kind::Delim, None)
                    }
                }
                92 => {
                    if is_new_line(self.unit(self.m + 1)) {
                        self.m += 1;
                        self.fail(ESCAPES_NOTHING);
                        (Kind::Delim, None)
                    } else {
                        self.ident_like()
                    }
                }
                _ => single(self, Kind::Delim),
            }
        };
        Some(Token { kind, start, value, error: self.error.take() })
    }
}

fn tokens(css: &str) -> Vec<Token> {
    let mut tokenizer = Tokenizer { css: css.encode_utf16().collect(), m: 0, error: None };
    std::iter::from_fn(|| tokenizer.next()).collect()
}

struct Lines<'a> {
    css: &'a [u16],
    at: usize,
    line: usize,
}

impl<'a> Lines<'a> {
    fn new(css: &'a [u16]) -> Self {
        Self { css, at: 0, line: 1 }
    }

    fn at(&mut self, index: usize) -> usize {
        while self.at < index.min(self.css.len()) {
            let c = self.css[self.at];
            if c == 10 || c == 12 || (c == 13 && self.css.get(self.at + 1) != Some(&10)) {
                self.line += 1;
            }
            self.at += 1;
        }
        self.line
    }
}

fn closer(kind: Kind) -> Option<Kind> {
    match kind {
        Kind::OpenCurly => Some(Kind::CloseCurly),
        Kind::OpenParen | Kind::Function => Some(Kind::CloseParen),
        Kind::OpenSquare => Some(Kind::CloseSquare),
        _ => None,
    }
}

fn closer_text(kind: Kind) -> &'static str {
    match kind {
        Kind::CloseCurly => "}",
        Kind::CloseParen => ")",
        Kind::CloseSquare => "]",
        _ => "",
    }
}

pub fn scoped_css_problem(css: &str) -> Option<String> {
    let units: Vec<u16> = css.encode_utf16().collect();
    if let Some(lt) = units.iter().position(|u| *u == 60) {
        return Some(format!("line {}: \"<\" has no place in CSS", Lines::new(&units).at(lt)));
    }
    let mut lines = Lines::new(&units);
    let mut open: Vec<(Kind, usize)> = Vec::new();
    for token in tokens(css) {
        let line = lines.at(token.start);
        let error = token.error.or((token.kind == Kind::BadUrl).then_some(BAD_URL));
        if let Some(error) = error {
            return Some(format!("line {line}: {error}"));
        }
        match token.kind {
            Kind::Cdo => return Some(format!("line {line}: \"<!--\" has no place in CSS")),
            Kind::Cdc => return Some(format!("line {line}: \"-->\" has no place in CSS")),
            Kind::CloseCurly | Kind::CloseParen | Kind::CloseSquare => {
                let text = closer_text(token.kind);
                let Some((expected, _)) = open.pop() else { return Some(format!("line {line}: a \"{text}\" closes nothing")) };
                if expected != token.kind {
                    return Some(format!("line {line}: a \"{text}\" closes nothing; the \"{}\" it stands for is missing", closer_text(expected)));
                }
            }
            kind => {
                if let Some(expected) = closer(kind) {
                    open.push((expected, line));
                }
            }
        }
    }
    open.last().map(|(expected, line)| format!("line {line}: a block opened here is never closed (a \"{}\" is missing)", closer_text(*expected)))
}

fn is_data(address: &str) -> bool {
    let a = address.replace(['\t', '\n', '\r'], "").to_lowercase();
    a.trim_start_matches(|c: char| u32::from(c) <= 0x20).starts_with("data:")
}

static LOADS_A_STRING: LazyLock<Regex> = LazyLock::new(|| Regex::new("^(-[a-z]+-)?(image-set|image|src|filter)$").expect("pattern"));

pub fn app_css_problem(css: &str) -> Option<String> {
    if let Some(problem) = scoped_css_problem(css) {
        return Some(problem);
    }
    let units: Vec<u16> = css.encode_utf16().collect();
    let mut lines = Lines::new(&units);
    let mut open: Vec<String> = Vec::new();
    for token in tokens(css) {
        let value = token.value.as_deref();
        if token.kind == Kind::AtKeyword && value.is_some_and(|v| v.to_lowercase() == "import") {
            return Some(format!("line {}: @import has no place here: put the rules themselves in", lines.at(token.start)));
        }
        match token.kind {
            Kind::Function => {
                let name = value.map(str::to_lowercase).unwrap_or_default();
                if LOADS_A_STRING.is_match(&name) {
                    return Some(format!("line {}: {name}() has no place here: use url() with a data: address", lines.at(token.start)));
                }
                open.push(name);
            }
            Kind::OpenCurly | Kind::OpenParen | Kind::OpenSquare => open.push(String::new()),
            Kind::CloseCurly | Kind::CloseParen | Kind::CloseSquare => {
                open.pop();
            }
            Kind::Url | Kind::Str if (token.kind == Kind::Url || open.last().is_some_and(|o| o == "url")) => {
                if let Some(address) = value
                    && !is_data(address)
                {
                    return Some(format!("line {}: \"{}\" loads from an address; only a data: address can be used here", lines.at(token.start), js::slice(address, 0, Some(80))));
                }
            }
            _ => {}
        }
    }
    None
}
