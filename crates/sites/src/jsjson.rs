// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::json::{js_ordered, num};
use serde_json::{Map, Value};

const CONTEXT: usize = 10;
const DEEPEST: usize = 512;
const SHORT: usize = CONTEXT * 2 + 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    String,
    Number,
    Other,
    Eos,
}

struct Parser<'a> {
    units: &'a [u16],
    at: usize,
    depth: usize,
}

pub fn js_parse(text: &str) -> Result<Value, String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut parser = Parser { units: &units, at: 0, depth: 0 };
    let value = parser.value()?;
    parser.skip_space();
    if parser.at < units.len() {
        let (line, column) = parser.location();
        return Err(format!("Unexpected non-whitespace character after JSON at position {} (line {line} column {column})", parser.at));
    }
    Ok(js_ordered(value))
}

fn token_of(unit: Option<u16>) -> Token {
    match unit {
        None => Token::Eos,
        Some(c) if c == u16::from(b'"') => Token::String,
        Some(c) if c == u16::from(b'-') || (u16::from(b'0')..=u16::from(b'9')).contains(&c) => Token::Number,
        Some(_) => Token::Other,
    }
}

impl Parser<'_> {
    fn peek(&self) -> Option<u16> {
        self.units.get(self.at).copied()
    }

    fn skip_space(&mut self) {
        while let Some(c) = self.peek() {
            if c == 0x20 || c == 0x09 || c == 0x0a || c == 0x0d {
                self.at += 1;
            } else {
                break;
            }
        }
    }

    fn location(&self) -> (usize, usize) {
        let mut line = 1;
        let mut last_break = 0;
        let mut i = 0;
        let end = self.at.min(self.units.len());
        while i < end {
            if self.units[i] == 0x0d && i + 1 < end && self.units[i + 1] == 0x0a {
                i += 1;
            }
            if self.units[i] == 0x0d || self.units[i] == 0x0a {
                line += 1;
                last_break = i + 1;
            }
            i += 1;
        }
        (line, 1 + i - last_break)
    }

    fn positioned(&self, message: &str) -> String {
        let (line, column) = self.location();
        format!("{message} in JSON at position {} (line {line} column {column})", self.at)
    }

    fn source(&self, from: usize, to: usize) -> String {
        String::from_utf16_lossy(&self.units[from.min(self.units.len())..to.min(self.units.len())])
    }

    fn unexpected(&self, message: Option<&str>) -> String {
        if let Some(message) = message {
            return self.positioned(message);
        }
        match token_of(self.peek()) {
            Token::Eos => "Unexpected end of JSON input".to_owned(),
            Token::Number => self.positioned("Unexpected number"),
            Token::String => self.positioned("Unexpected string"),
            Token::Other => {
                let whole = self.source(0, self.units.len());
                if ["[object Object]", "undefined", "Infinity", "NaN"].contains(&whole.as_str()) {
                    return format!("\"{whole}\" is not valid JSON");
                }
                let token = self.source(self.at, self.at + 1);
                let length = self.units.len();
                let pos = self.at;
                if length < SHORT {
                    format!("Unexpected token '{token}', \"{whole}\" is not valid JSON")
                } else if pos < CONTEXT {
                    format!("Unexpected token '{token}', \"{}\"... is not valid JSON", self.source(0, pos + CONTEXT))
                } else if pos >= length - CONTEXT {
                    format!("Unexpected token '{token}', ...\"{}\" is not valid JSON", self.source(pos - CONTEXT, length))
                } else {
                    format!("Unexpected token '{token}', ...\"{}\"... is not valid JSON", self.source(pos - CONTEXT, pos + CONTEXT))
                }
            }
        }
    }

    fn expect(&mut self, unit: u8, message: &str) -> Result<(), String> {
        self.skip_space();
        if self.peek() == Some(u16::from(unit)) {
            self.at += 1;
            Ok(())
        } else {
            Err(self.unexpected(Some(message)))
        }
    }

    fn value(&mut self) -> Result<Value, String> {
        self.skip_space();
        let Some(c) = self.peek() else { return Err(self.unexpected(None)) };
        if (c == u16::from(b'{') || c == u16::from(b'[')) && self.depth >= DEEPEST {
            return Err("Maximum call stack size exceeded".to_owned());
        }
        match u8::try_from(c).unwrap_or(0) {
            b'{' => {
                self.depth += 1;
                let value = self.object();
                self.depth -= 1;
                value
            }
            b'[' => {
                self.depth += 1;
                let value = self.array();
                self.depth -= 1;
                value
            }
            b'"' => Ok(Value::String(self.string()?)),
            b'-' | b'0'..=b'9' => self.number(),
            b't' => self.literal("true", Value::Bool(true)),
            b'f' => self.literal("false", Value::Bool(false)),
            b'n' => self.literal("null", Value::Null),
            _ => Err(self.unexpected(None)),
        }
    }

    fn object(&mut self) -> Result<Value, String> {
        self.at += 1;
        let mut map = Map::new();
        self.skip_space();
        if self.peek() == Some(u16::from(b'}')) {
            self.at += 1;
            return Ok(Value::Object(map));
        }
        self.skip_space();
        if self.peek() != Some(u16::from(b'"')) {
            return Err(self.unexpected(Some("Expected property name or '}'")));
        }
        loop {
            let key = self.string()?;
            self.expect(b':', "Expected ':' after property name")?;
            let value = self.value()?;
            map.insert(key, value);
            self.skip_space();
            if self.peek() == Some(u16::from(b',')) {
                self.at += 1;
                self.skip_space();
                if self.peek() != Some(u16::from(b'"')) {
                    return Err(self.unexpected(Some("Expected double-quoted property name")));
                }
                continue;
            }
            self.expect(b'}', "Expected ',' or '}' after property value")?;
            return Ok(Value::Object(map));
        }
    }

    fn array(&mut self) -> Result<Value, String> {
        self.at += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.peek() == Some(u16::from(b']')) {
            self.at += 1;
            return Ok(Value::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.skip_space();
            if self.peek() == Some(u16::from(b',')) {
                self.at += 1;
                continue;
            }
            self.expect(b']', "Expected ',' or ']' after array element")?;
            return Ok(Value::Array(items));
        }
    }

    fn literal(&mut self, word: &str, value: Value) -> Result<Value, String> {
        for expected in word.encode_utf16() {
            match self.peek() {
                Some(c) if c == expected => self.at += 1,
                _ => return Err(self.unexpected(None)),
            }
        }
        Ok(value)
    }

    fn string(&mut self) -> Result<String, String> {
        self.at += 1;
        let mut out: Vec<u16> = Vec::new();
        loop {
            let Some(c) = self.peek() else { return Err(self.positioned("Unterminated string")) };
            if c == u16::from(b'"') {
                self.at += 1;
                return Ok(String::from_utf16_lossy(&out));
            }
            if c < 0x20 {
                return Err(self.positioned("Bad control character in string literal"));
            }
            if c != u16::from(b'\\') {
                out.push(c);
                self.at += 1;
                continue;
            }
            self.at += 1;
            let Some(escaped) = self.peek() else { return Err(self.unexpected(None)) };
            if escaped > 0xff {
                return Err(self.unexpected(None));
            }
            let simple = match u8::try_from(escaped).unwrap_or(0) {
                b'"' => Some(u16::from(b'"')),
                b'\\' => Some(u16::from(b'\\')),
                b'/' => Some(u16::from(b'/')),
                b'b' => Some(0x08),
                b'f' => Some(0x0c),
                b'n' => Some(0x0a),
                b'r' => Some(0x0d),
                b't' => Some(0x09),
                _ => None,
            };
            if let Some(unit) = simple {
                out.push(unit);
                self.at += 1;
                continue;
            }
            if escaped != u16::from(b'u') {
                return Err(self.positioned("Bad escaped character"));
            }
            self.at += 1;
            let mut code: u16 = 0;
            for _ in 0..4 {
                let digit = self.peek().and_then(|d| char::from_u32(u32::from(d))).and_then(|d| d.to_digit(16));
                let Some(digit) = digit else { return Err(self.positioned("Bad Unicode escape")) };
                code = code * 16 + u16::try_from(digit).unwrap_or(0);
                self.at += 1;
            }
            out.push(code);
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.peek().is_some_and(|c| (u16::from(b'0')..=u16::from(b'9')).contains(&c)) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Result<Value, String> {
        let start = self.at;
        if self.peek() == Some(u16::from(b'-')) {
            self.at += 1;
            if !self.peek().is_some_and(|c| (u16::from(b'0')..=u16::from(b'9')).contains(&c)) {
                return Err(self.positioned("No number after minus sign"));
            }
        }
        if self.peek() == Some(u16::from(b'0')) {
            self.at += 1;
            if self.peek().is_some_and(|c| (u16::from(b'0')..=u16::from(b'9')).contains(&c)) {
                return Err(self.unexpected(None));
            }
        } else {
            self.digits();
        }
        if self.peek() == Some(u16::from(b'.')) {
            self.at += 1;
            if self.digits() == 0 {
                return Err(self.positioned("Unterminated fractional number"));
            }
        }
        if self.peek().is_some_and(|c| c == u16::from(b'e') || c == u16::from(b'E')) {
            self.at += 1;
            if self.peek().is_some_and(|c| c == u16::from(b'+') || c == u16::from(b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return Err(self.positioned("Exponent part is missing a number"));
            }
        }
        let text = self.source(start, self.at);
        let number: f64 = text.parse().unwrap_or(0.0);
        Ok(num(number))
    }
}

pub use madops_base::json::{stringify, stringify_pretty};
