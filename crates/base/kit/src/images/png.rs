// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use zlib_rs::{Deflate, DeflateFlush, Status, crc32::crc32};

use super::Pixels;

fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(crc32(0, tag), data).to_be_bytes());
}

pub(super) fn complete(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut at = 8;
    while let Some(header) = bytes.get(at..at + 8) {
        let size = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
        at = at.checked_add(size)?.checked_add(12)?;
        if &header[4..] == b"IDAT" && bytes.get(at..)?.len() < 8 {
            let mut out = bytes[..at].to_vec();
            chunk(&mut out, b"IEND", &[]);
            return Some(out);
        }
    }
    None
}

pub(super) fn encode(image: &Pixels) -> Option<Vec<u8>> {
    let (width, height) = image.dimensions();
    let mut out = Vec::from(b"\x89PNG\r\n\x1a\n");
    let mut header = [0; 13];
    header[..4].copy_from_slice(&width.to_be_bytes());
    header[4..8].copy_from_slice(&height.to_be_bytes());
    header[8..10].copy_from_slice(&[8, 6]);
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"pHYs", &[0, 0, 3, 232, 0, 0, 3, 232, 1]);

    let stride = width as usize * 4;
    let size = (stride + 1) * height as usize;
    let window = ((size - 1).ilog2() + 1).clamp(8, 15);
    let mut encoder = Deflate::new(6, true, 15);
    let mut block = [0; 8192];
    let mut filled = 0;
    for (i, row) in image.chunks_exact(stride).enumerate() {
        for (bytes, last) in [(&[0][..], false), (row, i + 1 == height as usize)] {
            let flush = if last { DeflateFlush::Finish } else { DeflateFlush::NoFlush };
            let mut input = bytes;
            loop {
                let (start, end) = (encoder.total_in(), encoder.total_out());
                let status = encoder.compress(input, &mut block[filled..], flush).ok()?;
                if status == Status::BufError {
                    return None;
                }
                input = &input[(encoder.total_in() - start) as usize..];
                filled += (encoder.total_out() - end) as usize;
                if filled == block.len() || status == Status::StreamEnd {
                    if encoder.total_out() == filled as u64 {
                        let cmf = ((window - 8) << 4) | 8;
                        let flg = 128 + 31 - ((cmf << 8) + 128) % 31;
                        block[..2].copy_from_slice(&[cmf as u8, flg as u8]);
                    }
                    chunk(&mut out, b"IDAT", &block[..filled]);
                    filled = 0;
                }
                if status == Status::StreamEnd || (!last && input.is_empty()) {
                    break;
                }
            }
        }
    }
    chunk(&mut out, b"IEND", &[]);
    Some(out)
}
