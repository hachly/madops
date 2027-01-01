// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::io::{self, Read};

use axum::body::Bytes;
use cw_zlib::{Deflater, Flush, HashVariant};
use flate2::{Crc, Decompress, FlushDecompress, Status};

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(data);
    crc.sum()
}

fn compress(data: &[u8], window: i32) -> io::Result<Vec<u8>> {
    let mut encoder = Deflater::new(6, window, 8, 0, HashVariant::Chromium).map_err(|e| io::Error::other(e.message()))?;
    match encoder.deflate(data, usize::MAX, Flush::Finish).map_err(|e| io::Error::other(e.message()))? {
        (bytes, cw_zlib::Status::StreamEnd) => Ok(bytes),
        _ => Err(io::Error::other("unfinished deflate stream")),
    }
}

pub fn deflate_raw(data: &[u8]) -> io::Result<Vec<u8>> {
    compress(data, -15)
}

pub fn deflate(data: &[u8]) -> io::Result<Vec<u8>> {
    compress(data, 15)
}

pub fn gzip(data: &[u8]) -> io::Result<Vec<u8>> {
    compress(data, 31)
}

pub struct GzipEnd {
    deflated: Bytes,
    crc: Crc,
}

impl GzipEnd {
    pub fn new(end: &[u8]) -> io::Result<Self> {
        let mut crc = Crc::new();
        crc.update(end);
        Ok(Self { deflated: deflate_raw(end)?.into(), crc })
    }

    pub fn after(&self, start: &[u8]) -> [Bytes; 3] {
        let mut opening = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
        for block in start.chunks(usize::from(u16::MAX)) {
            let length = block.len() as u16;
            opening.push(0);
            opening.extend_from_slice(&length.to_le_bytes());
            opening.extend_from_slice(&(!length).to_le_bytes());
            opening.extend_from_slice(block);
        }
        let mut crc = Crc::new();
        crc.update(start);
        crc.combine(&self.crc);
        let closing = [crc.sum().to_le_bytes(), crc.amount().to_le_bytes()].concat();
        [opening.into(), self.deflated.clone(), closing.into()]
    }
}

pub fn inflate_raw(data: &[u8], max_output_length: usize) -> io::Result<Vec<u8>> {
    decompress(data, false, max_output_length)
}

pub fn inflate(data: &[u8], max_output_length: usize) -> io::Result<Vec<u8>> {
    decompress(data, true, max_output_length)
}

fn too_large(limit: usize) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("Cannot create a Buffer larger than {limit} bytes"))
}

fn decompress(data: &[u8], zlib: bool, limit: usize) -> io::Result<Vec<u8>> {
    let mut stream = Decompress::new(zlib);
    let mut buffer = [0; 16_384];
    let mut bytes = Vec::new();
    loop {
        let start = stream.total_in();
        let status = stream.decompress(&data[start as usize..], &mut buffer, FlushDecompress::None)?;
        let size = stream.total_out() as usize;
        if size > limit {
            return Err(too_large(limit));
        }
        if status != Status::StreamEnd && start == stream.total_in() && size == bytes.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "unexpected end of file"));
        }
        bytes.extend_from_slice(&buffer[..size - bytes.len()]);
        if status == Status::StreamEnd {
            return Ok(bytes);
        }
    }
}

pub fn brotli_decompress(data: &[u8], max_output_length: usize) -> io::Result<Vec<u8>> {
    let reader = brotli::Decompressor::new(data, 4096);
    let mut bytes = Vec::new();
    reader.take((max_output_length as u64).saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() > max_output_length {
        return Err(too_large(max_output_length));
    }
    Ok(bytes)
}
