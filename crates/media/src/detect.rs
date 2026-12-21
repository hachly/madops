// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::ToolError;
use madops_base::js::node_base64;
use madops_base::record::invalid;
use madops_base::shared::js;

const HEAD_BYTES: usize = 4096;
const HEAD_CHARS: usize = HEAD_BYTES.div_ceil(3) * 4;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Image,
    Video,
    Audio,
    Document,
    Other,
}

use Kind::*;

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Image => "image",
            Video => "video",
            Audio => "audio",
            Document => "document",
            Other => "other",
        }
    }

    fn words(self) -> &'static str {
        match self {
            Image => "an image",
            Video => "a video",
            Audio => "an audio file",
            Document => "a document",
            Other => "a file",
        }
    }

    fn limit(self) -> (usize, &'static str) {
        match self {
            Image => (25, "images"),
            Video => (500, "videos"),
            Audio => (100, "audio files"),
            Document => (25, "documents"),
            Other => (25, "files"),
        }
    }
}

pub struct Upload<'a> {
    pub kind: Kind,
    pub content_type: &'a str,
    pub content: Vec<u8>,
}

fn extension(name: &str) -> String {
    js::trim(name).rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).unwrap_or_default()
}

fn claimed_kind(name: &str, content_type: &str) -> Option<Kind> {
    let mime = js::trim(content_type.split(';').next().unwrap_or_default()).to_ascii_lowercase();
    if mime.starts_with("image/") {
        return Some(Image);
    }
    if mime.starts_with("video/") {
        return Some(Video);
    }
    if mime.starts_with("audio/") {
        return Some(Audio);
    }
    if mime == "application/pdf" {
        return Some(Document);
    }
    match extension(name).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "avif" | "heic" | "ico" | "tif" | "tiff" => Some(Image),
        "mp4" | "mov" | "webm" | "mkv" | "avi" | "m4v" | "3gp" => Some(Video),
        "mp3" | "wav" | "ogg" | "oga" | "flac" | "m4a" | "aac" => Some(Audio),
        "pdf" => Some(Document),
        _ => None,
    }
}

fn after_comments(text: &str, starts: impl Fn(&str) -> bool) -> bool {
    starts(text)
        || text
            .strip_prefix("<!--")
            .is_some_and(|body| body.match_indices("-->").any(|(i, _)| starts(js::trim_start(&body[i + 3..]))))
}

fn tag(text: &str, prefix: &str) -> bool {
    text.strip_prefix(prefix)
        .and_then(|after| after.chars().next())
        .is_some_and(|c| c == '>' || js::is_space(c))
}

fn skip_tag<'a>(text: &'a str, prefix: &str) -> &'a str {
    text.strip_prefix(prefix)
        .and_then(|rest| rest.split_once('>'))
        .map(|(_, rest)| js::trim_start(rest))
        .unwrap_or(text)
}

pub fn diagram_svg(content: &str) -> bool {
    let content = js::trim_start(content);
    let after = if content.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("<?xml")) {
        skip_tag(content, &content[..5])
    } else {
        content
    };
    after.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("<svg") && tag(after, s))
}

type Detected = (Kind, &'static str, bool);

fn text_kind(bytes: &[u8], name: &str) -> Detected {
    let text = String::from_utf8_lossy(bytes);
    let bad = text.matches('\u{fffd}').count();
    if bad > 0 && !(bad == 1 && bytes.len() >= HEAD_BYTES && text.ends_with('\u{fffd}')) {
        return (Other, "application/octet-stream", false);
    }
    let head = js::to_lower(&js::slice(js::trim_start(&text), 0, Some(1024)));
    if head.starts_with("#!") {
        return (Other, "text/x-script", true);
    }
    if after_comments(skip_tag(&head, "<?xml"), |s| tag(skip_tag(s, "<!doctype svg"), "<svg")) {
        return (Image, "image/svg+xml", false);
    }
    let mime = if after_comments(&head, |s| {
        s.starts_with("<!doctype html") || ["<html", "<head", "<body", "<script"].iter().any(|prefix| tag(s, prefix))
    }) {
        "text/html"
    } else if head.starts_with("<?xml") {
        "application/xml"
    } else if head.starts_with("{\\rtf") {
        "application/rtf"
    } else if name.to_ascii_lowercase().ends_with(".csv") {
        "text/csv"
    } else {
        "text/plain"
    };
    (Document, mime, false)
}

fn detect(bytes: &[u8], name: &str) -> Detected {
    let program = |mime| (Other, mime, true);
    let image = |mime| (Image, mime, false);
    let video = |mime| (Video, mime, false);
    let audio = |mime| (Audio, mime, false);
    let document = |mime| (Document, mime, false);
    match bytes {
        [b'M', b'Z', ..] => program("application/vnd.microsoft.portable-executable"),
        [0x7f, b'E', b'L', b'F', ..] => program("application/x-elf"),
        [0xfe, 0xed, 0xfa, 0xce | 0xcf, ..] | [0xce | 0xcf, 0xfa, 0xed, 0xfe, ..] => program("application/x-mach-binary"),
        [0xca, 0xfe, 0xba, 0xbe, ..] => program("application/java-vm"),
        [0, b'a', b's', b'm', ..] => program("application/wasm"),
        _ if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => image("image/png"),
        [0xff, 0xd8, 0xff, ..] => image("image/jpeg"),
        _ if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") => image("image/gif"),
        _ if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => image("image/webp"),
        [b'B', b'M', ..] if bytes.len() >= 26 && u32::from_le_bytes(bytes[14..18].try_into().unwrap()) >= 12 => image("image/bmp"),
        [0, 0, 1, 0, x, y, ..] if *x != 0 || *y != 0 => image("image/x-icon"),
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => image("image/tiff"),
        _ if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" => match &bytes[8..12] {
            b"avif" | b"avis" => image("image/avif"),
            b"heic" | b"heix" | b"heim" | b"heis" | b"mif1" | b"msf1" => image("image/heic"),
            [b'M', b'4', b'A', _] | b"M4B " => audio("audio/mp4"),
            b"qt  " => video("video/quicktime"),
            [b'3', b'g', ..] => video("video/3gpp"),
            _ => video("video/mp4"),
        },
        [0x1a, 0x45, 0xdf, 0xa3, ..] => video(if extension(name) == "mkv" { "video/x-matroska" } else { "video/webm" }),
        _ if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"AVI ") => video("video/x-msvideo"),
        _ if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") => audio("audio/wav"),
        [b'I', b'D', b'3', ..] => audio("audio/mpeg"),
        [0xff, second, ..] if second & 0xe0 == 0xe0 && second & 6 != 0 => audio("audio/mpeg"),
        [0xff, second, ..] if second & 0xf6 == 0xf0 => audio("audio/aac"),
        _ if bytes.starts_with(b"OggS") => audio("audio/ogg"),
        _ if bytes.starts_with(b"fLaC") => audio("audio/flac"),
        _ if bytes.starts_with(b"%PDF-") => document("application/pdf"),
        [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, ..] => document(match extension(name).as_str() {
            "doc" => "application/msword",
            "xls" => "application/vnd.ms-excel",
            "ppt" => "application/vnd.ms-powerpoint",
            _ => "application/x-ole-storage",
        }),
        [b'P', b'K', 3, 4, ..] | [b'P', b'K', 5, 6, ..] => match extension(name).as_str() {
            "docx" => document("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
            "xlsx" => document("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
            "pptx" => document("application/vnd.openxmlformats-officedocument.presentationml.presentation"),
            "odt" => document("application/vnd.oasis.opendocument.text"),
            "ods" => document("application/vnd.oasis.opendocument.spreadsheet"),
            "odp" => document("application/vnd.oasis.opendocument.presentation"),
            "epub" => document("application/epub+zip"),
            "apk" | "jar" | "msix" | "appx" | "xpi" | "crx" => program("application/zip"),
            _ => (Other, "application/zip", false),
        },
        _ if !bytes.is_empty() && !bytes.contains(&0) => text_kind(bytes, name),
        _ => (Other, "application/octet-stream", false),
    }
}

pub fn read_upload(name: &str, content_type: &str, mut clean: String) -> Result<Upload<'static>, ToolError> {
    clean.retain(|c| !js::is_space(c));
    let data = clean.trim_end_matches('=');
    let padding = clean.len() - data.len();
    if padding > 2 || clean.len() % 4 == 1 || !data.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')) {
        return Err(invalid("contentBase64", "The content must be the file in base64."));
    }
    let head = node_base64(&clean[..clean.len().min(HEAD_CHARS)]);
    let claimed = claimed_kind(name, content_type);
    let (kind, content_type, program) = detect(&head, name);
    let (limit, plural) = claimed.unwrap_or(kind).limit();
    let size = data.len() * 3 / 4;
    if size > limit * 1024 * 1024 {
        return Err(invalid("contentBase64", format!("This file is above the {limit} MB limit for {plural}.")));
    }
    if let Some(claimed) = claimed.filter(|c| *c != kind) {
        return Err(invalid(
            "contentBase64",
            format!(
                "Its content is not {}, whatever its name or type says: its bytes are {}.",
                claimed.words(),
                kind.words()
            ),
        ));
    }
    if program {
        return Err(invalid(
            "contentBase64",
            "Its content is a program, and the media library does not take programs.",
        ));
    }
    if size == 0 {
        return Err(invalid("contentBase64", "The file is empty."));
    }
    let mut content = head;
    if clean.len() > HEAD_CHARS {
        content.reserve(size.saturating_sub(content.len()));
        for block in clean.as_bytes()[HEAD_CHARS..].chunks(256 * 1024) {
            content.extend(node_base64(std::str::from_utf8(block).unwrap()));
        }
    }
    Ok(Upload { kind, content_type, content })
}
