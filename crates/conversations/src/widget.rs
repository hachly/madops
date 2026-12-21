// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::schemas::widget_settings;
use crate::sla::{BusinessHours, is_open_at};
use crate::util::Row;

pub const DEFAULT_AWAY_MESSAGE: &str =
    "Thanks for your message. We're away right now, and we'll reply as soon as we're back.";
pub const AFTER_HOURS: &str = "Written after hours, while the team was away.";

pub fn unconfigured() -> Value {
    json!({
        "allowedHosts": [],
        "preChat": [],
        "greeting": null,
        "officeHours": null,
        "awayMessage": DEFAULT_AWAY_MESSAGE,
        "agentMode": "off",
        "aiNotice": null,
        "color": null,
        "attachments": true,
        "rating": true,
        "consent": null,
        "voiceNotes": false,
        "spam": false,
        "spamAction": "tag",
    })
}

pub const SPAM_TAG: &str = "Chat spam review";

pub fn spam_dnd(action: &str) -> &'static [&'static str] {
    match action {
        "tag-dnd-sms" => &["sms"],
        "tag-dnd-email" => &["email"],
        "tag-dnd-both" => &["sms", "email"],
        _ => &[],
    }
}

pub const VISITOR_FILE_TYPES: [&str; 6] = [
    "image/jpeg",
    "image/png",
    "image/gif",
    "image/webp",
    "image/heic",
    "application/pdf",
];
pub const VOICE_NOTE_TYPES: [&str; 5] = [
    "audio/webm",
    "audio/ogg",
    "audio/mp4",
    "audio/mpeg",
    "audio/wav",
];
pub const VISITOR_FILES_PER_MESSAGE: usize = 5;
pub const VISITOR_FILES_BYTES: usize = 10 * 1024 * 1024;

fn ascii(bytes: &[u8], from: usize, to: usize) -> String {
    let end = to.min(bytes.len());
    let start = from.min(end);
    bytes[start..end].iter().map(|b| char::from(*b)).collect()
}

pub fn visitor_file_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.first() == Some(&0xff) && bytes.get(1) == Some(&0xd8) && bytes.get(2) == Some(&0xff) {
        return Some("image/jpeg");
    }
    if ascii(bytes, 0, 8) == "\u{89}PNG\r\n\u{1a}\n" {
        return Some("image/png");
    }
    let six = ascii(bytes, 0, 6);
    if six == "GIF87a" || six == "GIF89a" {
        return Some("image/gif");
    }
    if ascii(bytes, 0, 4) == "RIFF" && ascii(bytes, 8, 12) == "WEBP" {
        return Some("image/webp");
    }
    if ascii(bytes, 4, 8) == "ftyp"
        && ["heic", "heix", "heif", "mif1", "msf1"].contains(&ascii(bytes, 8, 12).as_str())
    {
        return Some("image/heic");
    }
    if ascii(bytes, 0, 5) == "%PDF-" {
        return Some("application/pdf");
    }
    voice_note_type(bytes)
}

pub fn voice_note_type(bytes: &[u8]) -> Option<&'static str> {
    let head = &bytes[..bytes.len().min(64)];
    if bytes.first() == Some(&0x1a)
        && bytes.get(1) == Some(&0x45)
        && bytes.get(2) == Some(&0xdf)
        && bytes.get(3) == Some(&0xa3)
        && head.windows(4).any(|w| w == b"webm")
    {
        return Some("audio/webm");
    }
    if ascii(bytes, 0, 4) == "OggS" {
        return Some("audio/ogg");
    }
    if ascii(bytes, 4, 8) == "ftyp"
        && ["M4A ", "isom", "iso5", "iso6", "mp42", "mp41", "dash"]
            .contains(&ascii(bytes, 8, 12).as_str())
    {
        return Some("audio/mp4");
    }
    if ascii(bytes, 0, 3) == "ID3" {
        return Some("audio/mpeg");
    }
    if ascii(bytes, 0, 4) == "RIFF" && ascii(bytes, 8, 12) == "WAVE" {
        return Some("audio/wav");
    }
    None
}

pub fn is_voice_note(kind: &str) -> bool {
    VOICE_NOTE_TYPES.contains(&kind)
}

pub fn widget_of(row: &Row) -> Value {
    let saved = row.get("widget");
    let merged = match saved {
        Some(Value::Object(saved)) => {
            let mut all: Map<String, Value> =
                unconfigured().as_object().cloned().unwrap_or_default();
            for (k, v) in saved {
                all.insert(k.clone(), v.clone());
            }
            Value::Object(all)
        }
        Some(Value::Array(saved)) => {
            let mut all: Map<String, Value> =
                unconfigured().as_object().cloned().unwrap_or_default();
            for (i, v) in saved.iter().enumerate() {
                all.insert(i.to_string(), v.clone());
            }
            Value::Object(all)
        }
        _ => unconfigured(),
    };
    widget_settings()
        .parse(&merged)
        .unwrap_or_else(|_| unconfigured())
}

static SCHEME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9+.-]*://").expect("scheme pattern"));

pub fn host_of(text: &str) -> Option<String> {
    let trimmed = madops_base::shared::js::to_lower(madops_base::shared::js::trim(text));
    if trimmed.is_empty() {
        return None;
    }
    let address = if SCHEME.is_match(&trimmed) {
        trimmed
    } else {
        format!("https://{trimmed}")
    };
    madops_base::front::start::whatwg_url(&address)
        .map(|u| u.hostname)
        .filter(|h| !h.is_empty())
}

pub fn allows_host(settings: &Value, host: Option<&str>) -> bool {
    let allowed = settings.get("allowedHosts").and_then(Value::as_array);
    let Some(allowed) = allowed.filter(|a| !a.is_empty()) else {
        return true;
    };
    host.is_some_and(|h| allowed.iter().any(|a| a.as_str() == Some(h)))
}

pub fn closed_at(settings: &Value, at: i64) -> bool {
    match settings.get("officeHours") {
        Some(hours) if !hours.is_null() => !is_open_at(at, &BusinessHours::from_value(hours)),
        _ => false,
    }
}

pub fn agent_answers_at(settings: &Value, at: i64) -> bool {
    match settings.get("agentMode").and_then(Value::as_str) {
        Some("always") => true,
        Some("outside-hours") => closed_at(settings, at),
        _ => false,
    }
}
