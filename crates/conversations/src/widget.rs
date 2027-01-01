// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::visitor_files::picture_or_pdf;
use serde_json::{Map, Value, json};

use crate::schemas::widget_settings;
use crate::sla::BusinessHours;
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

pub const VOICE_NOTE_TYPES: [&str; 5] = [
    "audio/webm",
    "audio/ogg",
    "audio/mp4",
    "audio/mpeg",
    "audio/wav",
];

fn ascii(bytes: &[u8], from: usize, to: usize) -> String {
    let end = to.min(bytes.len());
    let start = from.min(end);
    bytes[start..end].iter().map(|b| char::from(*b)).collect()
}

pub fn visitor_file_type(bytes: &[u8]) -> Option<&'static str> {
    picture_or_pdf(bytes).or_else(|| voice_note_type(bytes))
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

pub use madops_base::front::start::host_of;

pub fn allows_host(settings: &Value, host: Option<&str>) -> bool {
    let allowed = settings.get("allowedHosts").and_then(Value::as_array);
    let Some(allowed) = allowed.filter(|a| !a.is_empty()) else {
        return true;
    };
    host.is_some_and(|h| allowed.iter().any(|a| a.as_str() == Some(h)))
}

pub fn closed_at(settings: &Value, at: i64) -> bool {
    match settings.get("officeHours") {
        Some(hours) if !hours.is_null() => !BusinessHours::from_value(hours).is_open(at),
        _ => false,
    }
}
