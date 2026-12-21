// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::{Map, Value};
use std::fmt;

pub(crate) type Opt = Option<Value>;

pub fn number_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if x == 0.0 {
        return "0".into();
    }
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    let n = exp + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let sign = if e >= 0 { "+" } else { "-" };
        if k == 1 { format!("{digits}e{sign}{}", e.abs()) } else { format!("{}.{}e{sign}{}", &digits[..1], &digits[1..], e.abs()) }
    };
    if x < 0.0 { format!("-{body}") } else { body }
}

pub fn number_value(x: f64) -> Value {
    if x.is_finite() && x.fract() == 0.0 && x.abs() <= 9_007_199_254_740_992.0 {
        return Value::from(x as i64);
    }
    serde_json::Number::from_f64(x).map(Value::Number).unwrap_or(Value::Null)
}

pub(crate) fn as_number(v: &Value) -> Option<f64> {
    v.as_f64()
}

pub(crate) fn is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

pub fn trim(s: &str) -> &str {
    s.trim_matches(is_whitespace)
}

fn radix_number(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    let mut out = 0.0f64;
    for c in digits.chars() {
        match c.to_digit(radix) {
            Some(d) => out = out * radix as f64 + d as f64,
            None => return f64::NAN,
        }
    }
    out
}

fn decimal_literal(t: &str) -> bool {
    let body = t.strip_prefix(['+', '-']).unwrap_or(t);
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(i) => (&body[..i], Some(&body[i + 1..])),
        None => (body, None),
    };
    let (int, frac) = match mantissa.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (mantissa, None),
    };
    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    if !digits(int) || !frac.is_none_or(digits) || (int.is_empty() && frac.is_none_or(str::is_empty)) {
        return false;
    }
    match exponent {
        None => true,
        Some(e) => {
            let e = e.strip_prefix(['+', '-']).unwrap_or(e);
            !e.is_empty() && digits(e)
        }
    }
}

pub fn string_to_number(s: &str) -> f64 {
    let t = trim(s);
    if t.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(rest) = t.strip_prefix(prefix) {
            return radix_number(rest, radix);
        }
    }
    match t {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if !decimal_literal(t) {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

pub(crate) fn to_number(v: &Opt) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => string_to_number(s),
        Some(Value::Array(_)) => string_to_number(&to_string(v)),
        Some(Value::Object(_)) => f64::NAN,
    }
}

pub(crate) fn to_string(v: &Opt) -> String {
    match v {
        None => "undefined".into(),
        Some(value) => value_string(value),
    }
}

pub fn value_string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => value_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

pub(crate) fn truthy(v: &Opt) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

pub(crate) fn same_value_zero(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Null, Value::Null) => true,
        _ => false,
    }
}

pub(crate) fn code_points(s: &str) -> usize {
    s.chars().count()
}

const WHITESPACE_CLASS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";
const WORD_CLASS: &str = "0-9A-Za-z_";

pub struct JsRegex {
    pub source: String,
    pub flags: String,
    compiled: fancy_regex::Regex,
}

impl fmt::Debug for JsRegex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}/{}", self.source, self.flags)
    }
}

impl fmt::Display for JsRegex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}/{}", self.source, self.flags)
    }
}

impl JsRegex {
    pub fn new(source: &str) -> Self {
        Self::with_flags(source, "")
    }

    pub fn with_flags(source: &str, flags: &str) -> Self {
        let translated = translate(source, flags);
        let compiled = fancy_regex::Regex::new(&translated).unwrap_or_else(|e| panic!("invalid pattern /{source}/{flags}: {e}"));
        Self { source: source.into(), flags: flags.into(), compiled }
    }

    pub fn test(&self, text: &str) -> bool {
        self.compiled.is_match(text).unwrap_or(false)
    }
}

fn quantifier_end(chars: &[char], at: usize) -> Option<usize> {
    let mut i = at + 1;
    let start = i;
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None;
    }
    if i < chars.len() && chars[i] == ',' {
        i += 1;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
    }
    (i < chars.len() && chars[i] == '}').then_some(i)
}

fn hex_run(chars: &[char], from: usize, len: usize) -> Option<String> {
    let run: String = chars.get(from..from + len)?.iter().collect();
    run.chars().all(|c| c.is_ascii_hexdigit()).then_some(run)
}

fn literal(c: char) -> String {
    format!("\\x{{{:X}}}", c as u32)
}

fn translate(source: &str, flags: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let dot_all = flags.contains('s');
    let unicode = flags.contains('u') || flags.contains('v');
    let mut out = String::new();
    if flags.contains('i') {
        out.push_str("(?i)");
    }
    if flags.contains('m') {
        out.push_str("(?m)");
    }
    let mut in_class = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let n = chars[i + 1];
            i += 2;
            let shorthand = |set: &str, negated: bool| if negated { format!("[^{set}]") } else if in_class { set.to_string() } else { format!("[{set}]") };
            match n {
                'd' => out.push_str(&shorthand("0-9", false)),
                'D' => out.push_str(&shorthand("0-9", true)),
                'w' => out.push_str(&shorthand(WORD_CLASS, false)),
                'W' => out.push_str(&shorthand(WORD_CLASS, true)),
                's' => out.push_str(&shorthand(WHITESPACE_CLASS, false)),
                'S' => out.push_str(&shorthand(WHITESPACE_CLASS, true)),
                'b' if in_class => out.push_str(r"\x08"),
                'b' => out.push_str("(?:(?<=[0-9A-Za-z_])(?![0-9A-Za-z_])|(?<![0-9A-Za-z_])(?=[0-9A-Za-z_]))"),
                'B' => out.push_str("(?:(?<=[0-9A-Za-z_])(?=[0-9A-Za-z_])|(?<![0-9A-Za-z_])(?![0-9A-Za-z_]))"),
                'p' | 'P' if unicode && chars.get(i) == Some(&'{') => match chars[i..].iter().position(|c| *c == '}') {
                    Some(end) => {
                        out.push('\\');
                        out.push(n);
                        out.extend(&chars[i..=i + end]);
                        i += end + 1;
                    }
                    None => out.push_str(&literal(n)),
                },
                'u' if unicode && chars.get(i) == Some(&'{') => {
                    let end = chars[i..].iter().position(|c| *c == '}').map(|p| p + i);
                    match end {
                        Some(end) => {
                            let hex: String = chars[i + 1..end].iter().collect();
                            out.push_str(&format!("\\x{{{hex}}}"));
                            i = end + 1;
                        }
                        None => out.push('u'),
                    }
                }
                'u' => match hex_run(&chars, i, 4) {
                    Some(hex) => {
                        out.push_str(&format!("\\x{{{hex}}}"));
                        i += 4;
                    }
                    None => out.push('u'),
                },
                'x' => match hex_run(&chars, i, 2) {
                    Some(hex) => {
                        out.push_str(&format!("\\x{{{hex}}}"));
                        i += 2;
                    }
                    None => out.push('x'),
                },
                'c' if chars.get(i).is_some_and(|c| c.is_ascii_alphabetic()) => {
                    out.push_str(&literal(char::from((chars[i] as u8) % 32)));
                    i += 1;
                }
                '0' if !chars.get(i).is_some_and(|c| c.is_ascii_digit()) => out.push_str(r"\x00"),
                '1'..='9' => {
                    out.push('\\');
                    out.push(n);
                }
                'k' => out.push_str("\\k"),
                'n' => out.push_str(r"\n"),
                'r' => out.push_str(r"\r"),
                't' => out.push_str(r"\t"),
                'f' => out.push_str(r"\x0C"),
                'v' => out.push_str(r"\x0B"),
                other => out.push_str(&literal(other)),
            }
            continue;
        }
        if in_class {
            match c {
                ']' => {
                    in_class = false;
                    out.push(']');
                }
                '[' | '&' | '~' => out.push_str(&literal(c)),
                _ => out.push(c),
            }
            i += 1;
            continue;
        }
        match c {
            '[' => {
                if chars.get(i + 1) == Some(&'^') && chars.get(i + 2) == Some(&']') {
                    out.push_str(r"[\x{0}-\x{10FFFF}]");
                    i += 3;
                    continue;
                }
                if chars.get(i + 1) == Some(&']') {
                    out.push_str(r"[^\x{0}-\x{10FFFF}]");
                    i += 2;
                    continue;
                }
                in_class = true;
                out.push('[');
                if chars.get(i + 1) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                if chars.get(i + 1) == Some(&']') {
                    out.push_str(r"\]");
                    i += 1;
                }
            }
            '.' => out.push_str(if dot_all { r"[\x{0}-\x{10FFFF}]" } else { r"[^\n\r\x{2028}\x{2029}]" }),
            '{' => match quantifier_end(&chars, i) {
                Some(end) => {
                    out.extend(&chars[i..=end]);
                    i = end;
                }
                None => out.push_str(r"\{"),
            },
            '}' => out.push_str(r"\}"),
            '#' | ' ' => out.push_str(&literal(c)),
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

pub(crate) fn escape_regex(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) || !key.bytes().all(|b| b.is_ascii_digit()) || key.len() > 10 {
        return None;
    }
    let n: u64 = key.parse().ok()?;
    (n < 4_294_967_295).then_some(n as u32)
}

pub fn ordered_keys(map: &Map<String, Value>) -> Vec<&String> {
    let mut indexed: Vec<(u32, &String)> = Vec::new();
    let mut named = Vec::new();
    for key in map.keys() {
        match array_index(key) {
            Some(n) => indexed.push((n, key)),
            None => named.push(key),
        }
    }
    if indexed.is_empty() {
        return named;
    }
    indexed.sort_by_key(|(n, _)| *n);
    indexed.into_iter().map(|(_, k)| k).chain(named).collect()
}

pub fn js_ordered(map: Map<String, Value>) -> Map<String, Value> {
    if !map.keys().any(|k| array_index(k).is_some()) {
        return map;
    }
    let order: Vec<String> = ordered_keys(&map).into_iter().cloned().collect();
    let mut map = map;
    let mut out = Map::new();
    for key in order {
        if let Some(v) = map.remove(&key) {
            out.insert(key, v);
        }
    }
    out
}

pub(crate) fn utf16_includes(text: &str, needle: &str, position: Option<usize>) -> bool {
    let hay: Vec<u16> = text.encode_utf16().collect();
    let needle: Vec<u16> = needle.encode_utf16().collect();
    let start = position.unwrap_or(0).min(hay.len());
    if needle.is_empty() {
        return true;
    }
    hay[start..].windows(needle.len()).any(|w| w == needle.as_slice())
}

pub(crate) fn is_base64(text: &str) -> bool {
    if text.is_empty() {
        return true;
    }
    if text.chars().any(is_whitespace) || !text.encode_utf16().count().is_multiple_of(4) {
        return false;
    }
    let body = text.strip_suffix("==").or_else(|| text.strip_suffix('=')).unwrap_or(text);
    body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/') && body.len() % 4 != 1
}
