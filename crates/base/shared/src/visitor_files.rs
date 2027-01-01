// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const VISITOR_FILES_AT_ONCE: usize = 5;
pub const VISITOR_FILE_BYTES: usize = 10 * 1024 * 1024;

pub fn picture_or_pdf(bytes: &[u8]) -> Option<&'static str> {
    let at = |from: usize, mark: &[u8]| bytes.get(from..from + mark.len()) == Some(mark);
    if at(0, b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if at(0, b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if at(0, b"GIF87a") || at(0, b"GIF89a") {
        return Some("image/gif");
    }
    if at(0, b"RIFF") && at(8, b"WEBP") {
        return Some("image/webp");
    }
    if at(4, b"ftyp") && [b"heic", b"heix", b"heif", b"mif1", b"msf1"].iter().any(|brand| at(8, *brand)) {
        return Some("image/heic");
    }
    at(0, b"%PDF-").then_some("application/pdf")
}
