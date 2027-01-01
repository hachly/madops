// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::borrow::Cow;
use std::fmt;

use madops_base_core::json;
use madops_base_shared::{js, native};
use serde_json::Value;

const BOM: [u8; 3] = [0xef, 0xbb, 0xbf];
const REPLACEMENT: [u8; 3] = [0xef, 0xbf, 0xbd];
const STREAM_HELD: usize = 15;

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

const FROM_128: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

fn windows_text(content: &[u8]) -> Option<String> {
    let strange = |b: &u8| matches!(b, 0x81 | 0x8d | 0x8f | 0x90 | 0x9d | 0x7f) || (*b < 0x20 && !b"\t\r\n".contains(b));
    let mut words = content.split(|b| !(b.is_ascii_alphabetic() || *b >= 0xc0));
    if content.iter().any(strange) || words.any(|w| w.len() > 1 && w.iter().all(|b| *b >= 0xc0)) {
        return None;
    }
    Some(content.iter().map(|&b| if (0x80..0xa0).contains(&b) { FROM_128[b as usize - 0x80] } else { b as char }).collect())
}

fn separator(data: &[u8]) -> u8 {
    let (mut quoted, mut semicolons, mut tabs) = (false, 0, 0);
    for &b in data.trim_ascii_start() {
        match b {
            b'"' => quoted = !quoted,
            _ if quoted => (),
            b',' => return b',',
            b'\r' | b'\n' => break,
            b';' => semicolons += 1,
            b'\t' => tabs += 1,
            _ => (),
        }
    }
    if semicolons + tabs == 0 {
        b','
    } else if tabs > semicolons {
        b'\t'
    } else {
        b';'
    }
}

fn csv_data(content: &[u8]) -> Option<Cow<'_, [u8]>> {
    if content.contains(&0) || content.starts_with(b"PK") || content.starts_with(b"%PDF") || contains(content, &REPLACEMENT) {
        return None;
    }
    let data = match std::str::from_utf8(content) {
        Ok(_) => Cow::Borrowed(content.strip_prefix(&BOM).unwrap_or(content)),
        Err(_) => Cow::Owned(windows_text(content)?.into_bytes()),
    };
    let between = separator(&data);
    if between == b',' {
        return Some(data);
    }
    let (rows, closed) = relaxed_rows(&data, between);
    let cell = |c: &String| if c.contains(['"', ',', '\r', '\n']) { format!("\"{}\"", c.replace('"', "\"\"")) } else { c.clone() };
    closed.then(|| Cow::Owned(rows.iter().map(|row| row.iter().map(cell).collect::<Vec<_>>().join(",") + "\n").collect::<String>().into_bytes()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsvIndex {
    pub ends: Vec<usize>,
    pub count: i64,
}

pub fn csv_index(content: &[u8], size: i64) -> Option<CsvIndex> {
    if !(1..=0xffff_ffff).contains(&size) || (content.len() as i64) < 2 * size {
        return None;
    }
    let Cow::Borrowed(data) = csv_data(content)? else { return None };
    let ends = native::csv_batches(data, size as u32, Some(true))?;
    if ends.len() < 4 || native::parse_csv(&data[..ends[0] as usize]).map(|rows| rows.len()) != Some(1) {
        return None;
    }
    let last = native::csv_batches(&data[ends[ends.len() - 2] as usize..], 1, None)?;
    if last.is_empty() {
        return None;
    }
    let bom = content.len() - data.len();
    Some(CsvIndex { ends: ends.iter().map(|&end| end as usize + bom).collect(), count: (ends.len() as i64 - 2) * size + last.len() as i64 })
}

fn unpack(line: &str) -> Vec<String> {
    line.split('\0').map(str::to_owned).collect()
}

fn record_end(data: &[u8], at: usize) -> usize {
    match data.get(at) {
        Some(b'\r') if data.get(at + 1) == Some(&b'\n') => 2,
        Some(b'\r' | b'\n') => 1,
        _ => 0,
    }
}

fn relaxed_rows(data: &[u8], between: u8) -> (Vec<Vec<String>>, bool) {
    let mut rows = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field: Vec<u8> = Vec::new();
    let (mut quoting, mut was_quoting, mut escaping) = (false, false, false);
    let take = |field: &mut Vec<u8>| String::from_utf8_lossy(&std::mem::take(field)).into_owned();
    let mut pos = 0;
    while pos < data.len() {
        let chr = data[pos];
        if escaping {
            escaping = false;
            field.push(chr);
            pos += 1;
            continue;
        }
        if quoting && chr == b'"' && data.get(pos + 1) == Some(&b'"') {
            escaping = true;
            pos += 1;
            continue;
        }
        if chr == b'"' {
            if quoting {
                let next = data.get(pos + 1);
                quoting = false;
                was_quoting = true;
                if next.is_none_or(|b| *b == between) || record_end(data, pos + 1) > 0 {
                    pos += 1;
                    continue;
                }
                field.insert(0, b'"');
            } else if field.is_empty() {
                quoting = true;
                pos += 1;
                continue;
            }
        }
        if !quoting {
            let end = record_end(data, pos);
            if end > 0 {
                record.push(take(&mut field));
                was_quoting = false;
                rows.push(std::mem::take(&mut record));
                pos += end;
                continue;
            }
            if chr == between {
                record.push(take(&mut field));
                was_quoting = false;
                pos += 1;
                continue;
            }
        }
        field.push(chr);
        pos += 1;
    }
    if quoting {
        return (rows, false);
    }
    if was_quoting || !record.is_empty() || !field.is_empty() {
        record.push(take(&mut field));
        rows.push(record);
    }
    (rows, true)
}

fn blank_row(row: &[String]) -> bool {
    row.iter().all(|value| js::trim(value).is_empty())
}

pub fn parse_csv(content: &[u8], plain_data: bool) -> Option<Vec<Vec<String>>> {
    let data = csv_data(content)?;
    if let Some(fast) = native::csv_records(&data, plain_data.then_some(1), None) {
        return Some(fast.iter().map(|line| unpack(line)).collect());
    }
    let (rows, closed) = relaxed_rows(&data, b',');
    if !closed {
        return None;
    }
    let kept: Vec<Vec<String>> = rows.into_iter().filter(|r| !blank_row(r)).collect();
    Some(if plain_data {
        kept.into_iter().enumerate().map(|(i, row)| if i == 0 { row } else { row.iter().map(|c| plain_cell(c)).collect() }).collect()
    } else {
        kept
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotCsv;

impl fmt::Display for NotCsv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a CSV file")
    }
}

impl std::error::Error for NotCsv {}

#[derive(Clone, Copy, Debug, Default)]
pub struct CsvRowsOptions {
    pub plain_data: bool,
    pub column: Option<usize>,
}

enum RowsState {
    Start,
    Native { ends: Vec<u32>, at: usize, start: usize },
    Fallback { batches: std::vec::IntoIter<Vec<Vec<String>>>, broken: bool },
    Done,
}

pub struct CsvRows {
    content: Vec<u8>,
    size: i64,
    options: CsvRowsOptions,
    state: RowsState,
}

pub fn csv_rows(content: &[u8], size: Option<i64>, options: CsvRowsOptions) -> CsvRows {
    CsvRows { content: content.to_vec(), size: size.unwrap_or(10_000), options, state: RowsState::Start }
}

impl CsvRows {
    fn fallback(&self) -> RowsState {
        let (mut rows, closed) = relaxed_rows(&self.content, b',');
        if !closed {
            rows.truncate(rows.len().saturating_sub(STREAM_HELD));
        }
        let size = self.size.max(1) as usize;
        let mut batches = Vec::new();
        let mut batch: Vec<Vec<String>> = Vec::new();
        let mut header = true;
        for row in rows {
            if blank_row(&row) {
                continue;
            }
            let cells = match self.options.column {
                None => row,
                Some(column) => vec![row.get(column).cloned().unwrap_or_default()],
            };
            batch.push(if self.options.plain_data && !header { cells.iter().map(|c| plain_cell(c)).collect() } else { cells });
            header = false;
            if batch.len() >= size {
                batches.push(std::mem::take(&mut batch));
            }
        }
        if closed && !batch.is_empty() {
            batches.push(batch);
        }
        RowsState::Fallback { batches: batches.into_iter(), broken: !closed }
    }

    pub fn next(&mut self) -> Result<Option<Vec<Vec<String>>>, NotCsv> {
        loop {
            match &mut self.state {
                RowsState::Start => {
                    let Some(data) = csv_data(&self.content) else {
                        self.state = RowsState::Done;
                        return Err(NotCsv);
                    };
                    self.content = data.into_owned();
                    let ends = if (1..=0xffff_ffff).contains(&self.size) { native::csv_batches(&self.content, self.size as u32, None) } else { None };
                    self.state = match ends {
                        Some(ends) => RowsState::Native { ends, at: 0, start: 0 },
                        None => self.fallback(),
                    };
                }
                RowsState::Native { ends, at, start } => {
                    let Some(&end) = ends.get(*at) else {
                        self.state = RowsState::Done;
                        return Ok(None);
                    };
                    let (from, end) = (*start, end as usize);
                    *at += 1;
                    *start = end;
                    let plain_from = self.options.plain_data.then_some(if from == 0 { 1 } else { 0 });
                    let column = self.options.column.map(|c| c as u32);
                    let Some(lines) = native::csv_records(&self.content[from..end], plain_from, column) else {
                        self.state = RowsState::Done;
                        return Err(NotCsv);
                    };
                    return Ok(Some(lines.iter().map(|line| unpack(line)).collect()));
                }
                RowsState::Fallback { batches, broken } => {
                    if let Some(batch) = batches.next() {
                        return Ok(Some(batch));
                    }
                    let broken = *broken;
                    self.state = RowsState::Done;
                    return if broken { Err(NotCsv) } else { Ok(None) };
                }
                RowsState::Done => return Ok(None),
            }
        }
    }
}

fn starts_formula(text: &str) -> bool {
    text.trim_start_matches([' ', '\u{a0}', '"']).starts_with(['=', '+', '-', '@', '\t', '\r'])
}

fn plain_number(text: &str) -> bool {
    let digits = |v: &str| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit());
    let body = text.strip_prefix('-').unwrap_or(text);
    match body.split_once('.') {
        Some((whole, fraction)) => digits(whole) && digits(fraction),
        None => digits(body),
    }
}

fn plain_phone(text: &str) -> bool {
    text.strip_prefix('+').is_some_and(|rest| (7..=15).contains(&rest.len()) && !rest.starts_with('0') && rest.bytes().all(|b| b.is_ascii_digit()))
}

pub fn inert_cell(value: &str) -> String {
    if !starts_formula(value) || plain_number(value) || plain_phone(value) {
        return value.to_owned();
    }
    format!("'{value}")
}

pub fn plain_cell(value: &str) -> String {
    match value.strip_prefix('\'') {
        Some(rest) if starts_formula(rest) => rest.to_owned(),
        _ => value.to_owned(),
    }
}

fn quoted_cell(value: &Value) -> String {
    let cell = inert_cell(&csv_cell(value));
    if cell.contains(['"', ',', '\r', '\n']) { format!("\"{}\"", cell.replace('"', "\"\"")) } else { cell }
}

const MARK: &str = "\u{feff}";

pub fn to_csv(rows: &[Vec<Value>]) -> String {
    std::iter::once(MARK.to_owned()).chain(rows.iter().map(|row| row.iter().map(quoted_cell).collect::<Vec<_>>().join(",") + "\n")).collect()
}

fn strings_csv(rows: &[Vec<String>]) -> String {
    rows.iter().map(|row| row.iter().map(|c| quoted_cell(&Value::String(c.clone()))).collect::<Vec<_>>().join(",") + "\n").collect()
}

pub fn header_csv(columns: &[String]) -> String {
    format!("{MARK}{}", strings_csv(&[columns.to_vec()]))
}

pub fn csv_bytes(rows: &[Vec<String>]) -> Vec<u8> {
    let width = rows.first().map_or(0, Vec::len);
    if width == 0 || rows.len() < 64 || rows.iter().any(|row| row.len() != width || row.iter().any(|cell| cell.contains('\0'))) {
        return strings_csv(rows).into_bytes();
    }
    let joined = rows.iter().map(|row| row.join("\0")).collect::<Vec<_>>().join("\0");
    native::encode_csv(&joined, width as u32).unwrap_or_else(|_| strings_csv(rows).into_bytes())
}

pub fn csv_file<T>(columns: &[String], rows: &[T], cells: impl Fn(&T) -> Vec<String>) -> Vec<u8> {
    let mut out = header_csv(columns).into_bytes();
    let size = if columns.is_empty() { 1_024 } else { (16_384 / columns.len()).clamp(64, 1_024) };
    for chunk in rows.chunks(size) {
        out.extend(csv_bytes(&chunk.iter().map(&cells).collect::<Vec<_>>()));
    }
    out
}

pub fn csv_cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Array(items) => items.iter().map(csv_cell).collect::<Vec<_>>().join("; "),
        Value::String(text) => text.clone(),
        Value::Number(n) => js::number_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::Bool(b) => b.to_string(),
        Value::Object(_) => json::stringify(value),
    }
}
