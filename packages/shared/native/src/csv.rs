// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use napi::bindgen_prelude::{AsyncTask, Buffer, BufferSlice};
use napi::{Env, Task};
use napi_derive::napi;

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

pub struct ScanFile {
    bytes: Vec<u8>,
    size: u32,
    header: bool,
}

impl Task for ScanFile {
    type Output = Option<Vec<u32>>;
    type JsValue = Self::Output;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        let data = std::mem::take(&mut self.bytes);
        Ok(str::from_utf8(&data)
            .ok()
            .and_then(|text| batches(text, self.size, self.header)))
    }

    fn resolve(&mut self, _env: Env, result: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(result)
    }
}

#[napi]
pub fn csv_batches(
    data: BufferSlice<'_>,
    size: u32,
    header: Option<bool>,
) -> Option<AsyncTask<ScanFile>> {
    if data.len() > u32::MAX as usize || size == 0 {
        return None;
    }
    Some(AsyncTask::new(ScanFile {
        bytes: data.to_vec(),
        size,
        header: header.unwrap_or(false),
    }))
}

#[napi]
pub fn parse_csv(data: BufferSlice<'_>) -> Option<Vec<Vec<String>>> {
    rows(str::from_utf8(&data).ok()?)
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

// CSV inputs reject NUL, so one string can carry all of a record's cells across N-API.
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

#[napi]
pub fn csv_records(
    data: BufferSlice<'_>,
    plain_from: Option<u32>,
    column: Option<u32>,
) -> Option<Vec<String>> {
    packed(str::from_utf8(&data).ok()?, plain_from, column)
}

pub struct ReadRecords {
    bytes: Vec<u8>,
    plain_from: Option<u32>,
    column: Option<u32>,
}

impl Task for ReadRecords {
    type Output = Option<Vec<String>>;
    type JsValue = Self::Output;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        let bytes = std::mem::take(&mut self.bytes);
        Ok(str::from_utf8(&bytes)
            .ok()
            .and_then(|data| packed(data, self.plain_from, self.column)))
    }

    fn resolve(&mut self, _env: Env, rows: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(rows)
    }
}

#[napi]
pub fn read_csv_records(
    data: BufferSlice<'_>,
    plain_from: Option<u32>,
    column: Option<u32>,
) -> AsyncTask<ReadRecords> {
    AsyncTask::new(ReadRecords {
        bytes: data.to_vec(),
        plain_from,
        column,
    })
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

pub struct WriteCsv {
    text: String,
    width: u32,
}

impl Task for WriteCsv {
    type Output = Vec<u8>;
    type JsValue = Buffer;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        encode(&std::mem::take(&mut self.text), self.width)
            .ok_or_else(|| napi::Error::from_reason("Incomplete CSV row"))
    }

    fn resolve(&mut self, _env: Env, result: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(result.into())
    }
}

#[napi]
pub fn encode_csv(text: String, width: u32) -> AsyncTask<WriteCsv> {
    AsyncTask::new(WriteCsv { text, width })
}

#[cfg(test)]
mod tests {
    use super::{batches, encode, rows};

    #[test]
    fn quoted_text_numbers_and_phones() {
        let cells = [
            "-1.25",
            "+1234567",
            "-.20",
            "+01234567",
            " \u{a0}\"=2",
            "😀,\r\n",
            "\"\"",
            "",
        ];
        let file = encode(&cells.join("\0"), 4).unwrap();
        assert_eq!(
            String::from_utf8(file).unwrap(),
            "-1.25,+1234567,'-.20,'+01234567\n\"' \u{a0}\"\"=2\",\"😀,\r\n\",\"\"\"\"\"\",\n"
        );
        assert_eq!(encode("a\0b", 0), None);
        assert_eq!(encode("a\0b", 3), None);
        assert_eq!(encode("", 1), Some(vec![b'\n']));
    }

    #[test]
    fn packed_imports_preserve_the_header_and_project_only_the_selected_column() {
        let text = "\r\n'=first,tag,\r\n,'+1,\n\t, ,\r";
        assert_eq!(
            super::packed(text, Some(1), None).unwrap(),
            ["'=first\0tag\0", "\0+1\0"]
        );
        let records = "a,\"two\nlines\",t\r\na\rb,\"'\"\"=sum\"\"\"\n";
        assert_eq!(
            super::packed(records, Some(0), Some(1)).unwrap(),
            ["two\nlines", "", "\"=sum\""]
        );
        for data in [
            text,
            records,
            "a,,\r\n,,c\nß,😃",
            "a,b\"quote",
            "unfinished,\"abc",
        ] {
            let unpacked = super::packed(data, None, None).map(|group| {
                group
                    .into_iter()
                    .map(|line| line.split('\0').map(String::from).collect())
                    .collect()
            });
            assert_eq!(unpacked, rows(data));
        }
    }

    #[test]
    fn mixed_separators_quoted_newlines_and_empty_records() {
        let data = "a,b\r\n\"c\nd\",\"say \"\"hi\"\"\"\r  , \ne,";
        assert_eq!(
            batches(data, 1, false),
            Some(vec![5, 24, data.len() as u32])
        );
        assert_eq!(
            rows(data).unwrap(),
            vec![vec!["a", "b"], vec!["c\nd", "say \"hi\""], vec!["e", ""]]
        );
    }

    #[test]
    fn header_has_its_own_boundary() {
        let data = "\r\nname,no\rBob,1\n\"a\nb\",2\r\n,,\nx,3";
        assert_eq!(
            batches(data, 2, true),
            Some(vec![10, 25, data.len() as u32])
        );
        assert_eq!(batches(data, 2, false), Some(vec![16, data.len() as u32]));
        assert_eq!(batches("   ,  \n", 100, true), Some(vec![]));
    }

    #[test]
    fn defer_irregular_quotes() {
        assert_eq!(rows("a,\"b"), None);
        assert_eq!(rows("a,\"b\"c"), None);
        assert_eq!(batches("a\nb\"c", 1, false), None);
    }
}
