// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE


fn blank(c: char) -> bool {
    c == '\u{feff}' || (c != '\u{85}' && c.is_whitespace())
}

fn scan(text: &str, mut visit: impl FnMut(&str, bool, Option<(usize, bool)>)) -> Option<()> {
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let mut empty = true;
        loop {
            let mut escaped = false;
            let value = if bytes.get(at) == Some(&b'"') {
                at += 1;
                let from = at;
                loop {
                    at += bytes[at..].iter().position(|&b| b == b'"')? + 1;
                    if bytes.get(at) != Some(&b'"') {
                        break;
                    }
                    escaped = true;
                    at += 1;
                }
                &text[from..at - 1]
            } else {
                let from = at;
                while let Some(&ch) = bytes.get(at) {
                    match ch {
                        b',' | b'\r' | b'\n' => break,
                        b'"' => return None,
                        _ => at += 1,
                    }
                }
                &text[from..at]
            };
            empty = empty && value.chars().all(blank);
            match bytes.get(at) {
                Some(b',') => {
                    visit(value, escaped, None);
                    at += 1;
                    continue;
                }
                Some(b'\r') => {
                    at += 1;
                    if bytes.get(at) == Some(&b'\n') {
                        at += 1;
                    }
                }
                Some(b'\n') => at += 1,
                None => (),
                _ => return None,
            }
            visit(value, escaped, Some((at, empty)));
            break;
        }
    }
    Some(())
}

fn batches(text: &str, size: u32, header: bool) -> Option<Vec<u32>> {
    let mut ends = Vec::new();
    let mut count = 0;
    scan(text, |_, _, row| {
        if let Some((end, false)) = row {
            count += 1;
            if count == size || (header && ends.is_empty()) {
                ends.push(end as u32);
                count = 0;
            }
        }
    })?;
    if count > 0 {
        ends.push(text.len() as u32);
    }
    Some(ends)
}

pub fn csv_batches(data: &[u8], size: u32, header: Option<bool>) -> Option<Vec<u32>> {
    if u32::try_from(data.len()).is_err() || size == 0 {
        return None;
    }
    str::from_utf8(data).ok().and_then(|text| batches(text, size, header.unwrap_or(false)))
}

pub fn parse_csv(data: &[u8]) -> Option<Vec<Vec<String>>> {
    rows(str::from_utf8(data).ok()?)
}
fn rows(text: &str) -> Option<Vec<Vec<String>>> {
    let mut records = Vec::new();
    let mut fields = Vec::new();
    scan(text, |value, escaped, row| {
        fields.push(if escaped {
            value.replace("\"\"", "\"")
        } else {
            value.to_owned()
        });
        if let Some((_, empty)) = row {
            if empty {
                fields.clear();
            } else {
                records.push(std::mem::take(&mut fields));
            }
        }
    })?;
    Some(records)
}

fn starts_formula(text: &str) -> bool {
    text.trim_start_matches([' ', '\u{a0}', '"'])
        .starts_with(['=', '+', '-', '@', '\t', '\r'])
}

fn packed(text: &str, plain_from: Option<u32>, column: Option<u32>) -> Option<Vec<String>> {
    let mut records = Vec::new();
    let mut line = String::new();
    let mut index = 0_usize;
    scan(text, |mut value, escaped, row| {
        if column.is_none_or(|col| index == col as usize) {
            if column.is_none() && index > 0 {
                line.push('\0');
            }
            if plain_from.is_some_and(|start| records.len() >= start as usize)
                && let Some(rest) = value.strip_prefix('\'')
                && starts_formula(rest)
            {
                value = rest;
            }
            if escaped {
                line.push_str(&value.replace("\"\"", "\""));
            } else {
                line.push_str(value);
            }
        }
        index += 1;
        if let Some((_, empty)) = row {
            if empty {
                line.clear();
            } else {
                let next = String::with_capacity(line.len().min(1024));
                records.push(std::mem::replace(&mut line, next));
            }
            index = 0;
        }
    })?;
    Some(records)
}

pub fn csv_records(data: &[u8], plain_from: Option<u32>, column: Option<u32>) -> Option<Vec<String>> {
    packed(str::from_utf8(data).ok()?, plain_from, column)
}

fn needs_prefix(text: &str) -> bool {
    if !starts_formula(text) {
        return false;
    }
    let digits = |value: &str| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
    if let Some(number) = text.strip_prefix('-') {
        return !number.split_once('.').map_or_else(
            || digits(number),
            |(whole, fraction)| digits(whole) && digits(fraction),
        );
    }
    if let Some(phone) = text.strip_prefix('+') {
        return !(matches!(phone.len(), 7..=15) && !phone.starts_with('0') && digits(phone));
    }
    true
}

fn encode(text: &str, width: u32) -> Option<Vec<u8>> {
    if width == 0 {
        return None;
    }
    let mut output = Vec::with_capacity(text.len() + 1);
    let mut column = 0;
    for cell in text.split('\0') {
        let quoted = cell.contains(['"', ',', '\r', '\n']);
        if quoted {
            output.push(b'"');
        }
        if needs_prefix(cell) {
            output.push(b'\'');
        }
        if quoted {
            for part in cell.split_inclusive('"') {
                output.extend_from_slice(part.as_bytes());
                if part.ends_with('"') {
                    output.push(b'"');
                }
            }
            output.push(b'"');
        } else {
            output.extend_from_slice(cell.as_bytes());
        }
        column += 1;
        if column == width {
            column = 0;
            output.push(b'\n');
        } else {
            output.push(b',');
        }
    }
    (column == 0).then_some(output)
}

pub fn encode_csv(text: &str, width: u32) -> Result<Vec<u8>, String> {
    encode(text, width).ok_or_else(|| "Incomplete CSV row".to_owned())
}
