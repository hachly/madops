// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use chrono::{DateTime, Datelike, Timelike};
use madops_base::error::Error;
use madops_base::front::compression::{crc32, deflate_raw};
use madops_base::json::js_cmp;

pub fn zip_of(files: &[(String, Vec<u8>)], at_ms: i64) -> Result<Vec<u8>, Error> {
    let at = DateTime::from_timestamp_millis(at_ms).unwrap_or_default();
    let time = ((at.hour() << 11) | (at.minute() << 5) | (at.second() >> 1)) & 0xffff;
    let date = ((((at.year().max(1980) - 1980) as u32) << 9) | (at.month() << 5) | at.day()) & 0xffff;
    let (time, date) = (time as u16, date as u16);
    let mut entries: Vec<&(String, Vec<u8>)> = files.iter().collect();
    entries.sort_by(|a, b| js_cmp(&a.0, &b.0));
    let mut parts: Vec<u8> = Vec::new();
    let mut directory: Vec<u8> = Vec::new();
    let mut offset: u32 = 0;
    for (path, data) in &entries {
        let name = path.as_bytes();
        let packed = deflate_raw(data).map_err(|e| Error::other(e.to_string()))?;
        let crc = crc32(data);
        let start = parts.len();
        parts.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        parts.extend_from_slice(&20u16.to_le_bytes());
        parts.extend_from_slice(&0x0800u16.to_le_bytes());
        parts.extend_from_slice(&8u16.to_le_bytes());
        parts.extend_from_slice(&time.to_le_bytes());
        parts.extend_from_slice(&date.to_le_bytes());
        parts.extend_from_slice(&crc.to_le_bytes());
        parts.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        parts.extend_from_slice(&(data.len() as u32).to_le_bytes());
        parts.extend_from_slice(&(name.len() as u16).to_le_bytes());
        parts.extend_from_slice(&0u16.to_le_bytes());
        parts.extend_from_slice(name);
        parts.extend_from_slice(&packed);
        directory.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        directory.extend_from_slice(&20u16.to_le_bytes());
        directory.extend_from_slice(&20u16.to_le_bytes());
        directory.extend_from_slice(&0x0800u16.to_le_bytes());
        directory.extend_from_slice(&8u16.to_le_bytes());
        directory.extend_from_slice(&time.to_le_bytes());
        directory.extend_from_slice(&date.to_le_bytes());
        directory.extend_from_slice(&crc.to_le_bytes());
        directory.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        directory.extend_from_slice(&(data.len() as u32).to_le_bytes());
        directory.extend_from_slice(&(name.len() as u16).to_le_bytes());
        directory.extend_from_slice(&[0u8; 12]);
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name);
        offset = offset.wrapping_add((parts.len() - start) as u32);
    }
    let mut out = parts;
    let listed = directory.len() as u32;
    out.extend(directory);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&listed.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(&[0u8; 2]);
    Ok(out)
}
