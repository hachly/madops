// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::js::{NOT_SPACE_CLASS, SPACE_CLASS};

const DOT: &str = r"[^\n\r\x{2028}\x{2029}]";
const WORD: &str = "A-Za-z0-9_";
const DIGIT: &str = "0-9";

fn spaces() -> &'static str {
    SPACE_CLASS.trim_start_matches('[').trim_end_matches(']')
}

fn hex(chars: &[char], at: usize, count: usize) -> Option<u32> {
    let digits: String = chars.get(at..at + count)?.iter().collect();
    (digits.len() == count && digits.chars().all(|c| c.is_ascii_hexdigit())).then(|| u32::from_str_radix(&digits, 16).ok()).flatten()
}

fn literal(c: char) -> String {
    format!(r"\x{{{:x}}}", u32::from(c))
}

struct Escape {
    text: String,
    used: usize,
}

fn escape(chars: &[char], i: usize, unicode: bool, in_class: bool) -> Result<Escape, String> {
    let Some(&c) = chars.get(i + 1) else { return Err("\\ at end of pattern".to_owned()) };
    let simple = |text: &str, _: bool| Ok(Escape { text: text.to_owned(), used: 2 });
    match c {
        'd' => simple(if in_class { DIGIT } else { "[0-9]" }, true),
        'D' => simple("[^0-9]", true),
        'w' => simple(if in_class { WORD } else { "[A-Za-z0-9_]" }, true),
        'W' => simple("[^A-Za-z0-9_]", true),
        's' => Ok(Escape { text: if in_class { spaces().to_owned() } else { SPACE_CLASS.to_owned() }, used: 2 }),
        'S' => Ok(Escape { text: NOT_SPACE_CLASS.to_owned(), used: 2 }),
        'b' if in_class => simple(r"\x{8}", false),
        'b' if !in_class => simple(r"(?:(?<=[A-Za-z0-9_])(?![A-Za-z0-9_])|(?<![A-Za-z0-9_])(?=[A-Za-z0-9_]))", false),
        'B' if !in_class => simple(r"(?:(?<=[A-Za-z0-9_])(?=[A-Za-z0-9_])|(?<![A-Za-z0-9_])(?![A-Za-z0-9_]))", false),
        'n' => simple(r"\n", false),
        'r' => simple(r"\r", false),
        't' => simple(r"\t", false),
        'v' => simple(r"\x{b}", false),
        'f' => simple(r"\x{c}", false),
        '0' if !chars.get(i + 2).is_some_and(char::is_ascii_digit) => simple(r"\x{0}", false),
        'c' if chars.get(i + 2).is_some_and(char::is_ascii_alphabetic) => Ok(Escape { text: literal(char::from(u8::try_from(u32::from(chars[i + 2]) % 32).unwrap_or(0))), used: 3 }),
        'x' => match hex(chars, i + 2, 2) {
            Some(n) => Ok(Escape { text: format!(r"\x{{{n:x}}}"), used: 4 }),
            None if !unicode => simple("x", false),
            None => Err("bad \\x escape".to_owned()),
        },
        'u' => {
            if unicode && chars.get(i + 2) == Some(&'{') {
                let end = chars[i + 3..].iter().position(|c| *c == '}').map(|p| p + i + 3).ok_or("bad \\u escape")?;
                let digits: String = chars[i + 3..end].iter().collect();
                let n = u32::from_str_radix(&digits, 16).map_err(|_| "bad \\u escape".to_owned())?;
                char::from_u32(n).ok_or("bad \\u escape")?;
                return Ok(Escape { text: format!(r"\x{{{n:x}}}"), used: end - i + 1 });
            }
            match hex(chars, i + 2, 4) {
                Some(high)
                    if (0xD800..0xDC00).contains(&high)
                        && chars.get(i + 6) == Some(&'\\')
                        && chars.get(i + 7) == Some(&'u')
                        && hex(chars, i + 8, 4).is_some_and(|low| (0xDC00..0xE000).contains(&low)) =>
                {
                    let low = hex(chars, i + 8, 4).unwrap_or(0xDC00);
                    Ok(Escape { text: format!(r"\x{{{:x}}}", 0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)), used: 12 })
                }
                Some(n) if (0xD800..0xE000).contains(&n) => Ok(Escape { text: String::new(), used: 6 }),
                Some(n) => Ok(Escape { text: format!(r"\x{{{n:x}}}"), used: 6 }),
                None if !unicode => simple("u", false),
                None => Err("bad \\u escape".to_owned()),
            }
        }
        'p' | 'P' if unicode => {
            if chars.get(i + 2) != Some(&'{') {
                return Err("bad property escape".to_owned());
            }
            let end = chars[i + 3..].iter().position(|c| *c == '}').map(|p| p + i + 3).ok_or("bad property escape")?;
            let name: String = chars[i + 3..end].iter().collect();
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '=') {
                return Err("bad property escape".to_owned());
            }
            Ok(Escape { text: format!(r"\{c}{{{name}}}"), used: end - i + 1 })
        }
        '1'..='9' if !in_class => {
            let digits: String = chars[i + 1..].iter().take_while(|d| d.is_ascii_digit()).collect();
            Ok(Escape { text: format!(r"\{digits}"), used: 1 + digits.len() })
        }
        'k' if !in_class && chars.get(i + 2) == Some(&'<') => {
            let end = chars[i + 3..].iter().position(|c| *c == '>').map(|p| p + i + 3).ok_or("bad group reference")?;
            let name: String = chars[i + 3..end].iter().collect();
            Ok(Escape { text: format!(r"\k<{}>", name.replace('$', "_")), used: end - i + 1 })
        }
        '-' if in_class => simple(r"\-", false),
        _ if unicode && "^$\\.*+?()[]{}|/".contains(c) => Ok(Escape { text: literal(c), used: 2 }),
        _ if unicode => Err(format!("invalid escape \\{c}")),
        _ if c.is_ascii_punctuation() || c == ' ' => Ok(Escape { text: literal(c), used: 2 }),
        _ => Ok(Escape { text: literal(c), used: 2 }),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Last {
    Start,
    Atom,
    Assertion,
    Quantifier,
    Lazy,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Plain,
    Ahead,
    Behind,
}

const NOTHING: &str = r"[\x{10ffff}&&[^\x{10ffff}]]";

fn quantifier_at(chars: &[char], i: usize) -> Option<usize> {
    let mut j = i + 1;
    let start = j;
    while chars.get(j).is_some_and(char::is_ascii_digit) {
        j += 1;
    }
    if j == start {
        return None;
    }
    if chars.get(j) == Some(&',') {
        j += 1;
        while chars.get(j).is_some_and(char::is_ascii_digit) {
            j += 1;
        }
    }
    (chars.get(j) == Some(&'}')).then_some(j + 1 - i)
}

fn swap_case(c: char) -> char {
    if c.is_ascii_lowercase() { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() }
}

pub fn translate_js_regex(source: &str, flags: &str) -> Result<String, String> {
    let unicode = flags.contains('u') || flags.contains('v');
    let ascii_case = !unicode && flags.contains('i') && source.is_ascii();
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut in_class = false;
    let mut class_start = false;
    let mut depth = 0i32;
    let mut last = Last::Start;
    let mut groups: Vec<Group> = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if !in_class {
            let quantifier = match c {
                '*' | '+' => Some(1),
                '?' => Some(1),
                '{' => quantifier_at(&chars, i),
                _ => None,
            };
            if let Some(len) = quantifier {
                match last {
                    Last::Atom => last = Last::Quantifier,
                    Last::Quantifier if c == '?' => last = Last::Lazy,
                    Last::Quantifier | Last::Lazy | Last::Start | Last::Assertion => return Err("nothing to repeat".to_owned()),
                }
                out.push_str(&chars[i..i + len].iter().collect::<String>());
                i += len;
                continue;
            }
            last = match c {
                '(' | '|' => Last::Start,
                '^' | '$' => Last::Assertion,
                '\\' if matches!(chars.get(i + 1), Some('b' | 'B')) => Last::Assertion,
                ')' => match groups.last() {
                    Some(Group::Behind) => Last::Assertion,
                    Some(Group::Ahead) if unicode => Last::Assertion,
                    _ => Last::Atom,
                },
                _ => Last::Atom,
            };
        }
        let c = chars[i];
        if in_class {
            if c == ']' && !class_start {
                in_class = false;
                if out.ends_with('[') || out.ends_with("[^") {
                    out.push_str(r"\x{10ffff}&&[^\x{10ffff}]");
                }
                out.push(']');
                if ascii_case { out.push(')'); }
                i += 1;
                continue;
            }
            if c == ']' && class_start {
                out.push_str(r"\x{10ffff}&&[^\x{10ffff}]]");
                in_class = false;
                class_start = false;
                if ascii_case { out.push(')'); }
                i += 1;
                continue;
            }
            class_start = false;
            match c {
                '\\' => {
                    let e = escape(&chars, i, unicode, true)?;
                    out.push_str(&e.text);
                    i += e.used;
                }
                _ if ascii_case && c.is_ascii_alphabetic() => {
                    if chars.get(i + 1) == Some(&'-') && chars.get(i + 2).is_some_and(char::is_ascii_alphabetic) {
                        let last = chars[i + 2];
                        out.extend([c, '-', last]);
                        if c.is_ascii_lowercase() == last.is_ascii_lowercase() {
                            out.extend([swap_case(c), '-', swap_case(last)]);
                        }
                        i += 3;
                    } else {
                        out.extend([c, swap_case(c)]);
                        i += 1;
                    }
                }
                '[' | '&' | '~' => {
                    out.push_str(&literal(c));
                    i += 1;
                }
                '-' if chars.get(i + 1) == Some(&'-') => {
                    out.push_str(r"\-");
                    i += 1;
                }
                _ => {
                    out.push(c);
                    i += 1;
                }
            }
            continue;
        }
        match c {
            '\\' => {
                let e = escape(&chars, i, unicode, false)?;
                if ascii_case && matches!(chars[i + 1], 'w' | 'W' | 'b' | 'B') {
                    out.push_str(&format!("(?-i:{})", e.text));
                } else {
                    out.push_str(if e.text.is_empty() { NOTHING } else { &e.text });
                }
                i += e.used;
            }
            '[' => {
                in_class = true;
                class_start = true;
                if ascii_case { out.push_str("(?-i:"); }
                out.push('[');
                i += 1;
                if chars.get(i) == Some(&'^') {
                    if chars.get(i + 1) == Some(&']') {
                        out.pop();
                        out.push_str(r"(?s:.)");
                        in_class = false;
                        if ascii_case { out.push(')'); }
                        i += 2;
                        continue;
                    }
                    out.push('^');
                    i += 1;
                }
            }
            '.' => {
                out.push_str(if flags.contains('s') { "(?s:.)" } else { DOT });
                i += 1;
            }
            '(' => {
                depth += 1;
                if chars.get(i + 1) == Some(&'?') {
                    match chars.get(i + 2) {
                        Some(':' | '=' | '!') => {
                            groups.push(if chars[i + 2] == ':' { Group::Plain } else { Group::Ahead });
                            out.push_str(&chars[i..i + 3].iter().collect::<String>());
                            i += 3;
                        }
                        Some('<') if matches!(chars.get(i + 3), Some('=' | '!')) => {
                            groups.push(Group::Behind);
                            out.push_str(&chars[i..i + 4].iter().collect::<String>());
                            i += 4;
                        }
                        Some('<') => {
                            let end = chars[i + 3..].iter().position(|c| *c == '>').map(|p| p + i + 3).ok_or("bad group name")?;
                            let name: String = chars[i + 3..end].iter().collect();
                            if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') {
                                return Err("bad group name".to_owned());
                            }
                            groups.push(Group::Plain);
                            out.push_str(&format!("(?<{}>", name.replace('$', "_")));
                            i = end + 1;
                        }
                        _ => return Err("invalid group".to_owned()),
                    }
                } else {
                    groups.push(Group::Plain);
                    out.push('(');
                    i += 1;
                }
            }
            ')' => {
                groups.pop();
                depth -= 1;
                if depth < 0 {
                    return Err("unmatched )".to_owned());
                }
                out.push(')');
                i += 1;
            }
            '{' if unicode => return Err("lone {".to_owned()),
            '{' => {
                out.push_str(r"\{");
                i += 1;
            }
            '}' | ']' if unicode => return Err(format!("lone {c}")),
            '}' | ']' => {
                out.push_str(&literal(c));
                i += 1;
            }
            '^' if flags.contains('m') => {
                out.push_str(r"(?:^|(?<=[\r\x{2028}\x{2029}]))");
                i += 1;
            }
            's' | 'S' | 'k' | 'K' if ascii_case => {
                out.push_str(&format!("(?-i:[{c}{}])", swap_case(c)));
                i += 1;
            }
            '$' => {
                out.push_str(if flags.contains('m') { r"(?:$|(?=[\r\x{2028}\x{2029}]))" } else { "$" });
                i += 1;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    if in_class {
        return Err("unterminated character class".to_owned());
    }
    if depth != 0 {
        return Err("unterminated group".to_owned());
    }
    let mut prefix = String::new();
    if flags.contains('i') {
        prefix.push_str("(?i)");
    }
    if flags.contains('m') {
        prefix.push_str("(?m)");
    }
    Ok(format!("{prefix}{out}"))
}

pub fn js_regex(source: &str, flags: &str) -> Result<fancy_regex::Regex, String> {
    let translated = translate_js_regex(source, flags)?;
    fancy_regex::Regex::new(&translated).map_err(|e| e.to_string())
}
