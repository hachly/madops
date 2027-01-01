// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::paths::{RECORDING_PATH, TEXT_STATUS_PATH, TEXTS_PATH, TRANSCRIPTION_PATH};

static SID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Z]{2}[0-9a-f]{32}$").unwrap());
static MEDIA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Media(ContentType|Url)[0-9]+$").unwrap());

pub fn lacking(params: &mut Value, path: &str) -> Option<&'static str> {
    if let Some(fields) = params.as_object_mut() {
        fields.retain(|name, value| !name.ends_with("Sid") || value.as_str().is_some_and(|sid| SID.is_match(sid)));
    }
    let needed: &[&str] = match path {
        TEXTS_PATH => &["MessageSid", "From", "To"],
        TEXT_STATUS_PATH => &["MessageSid", "From", "MessageStatus"],
        TRANSCRIPTION_PATH => &["CallSid", "TranscriptionEvent"],
        RECORDING_PATH => &["RecordingSid"],
        _ => &["CallSid"],
    };
    needed.iter().find(|name| params[**name].as_str().is_none_or(str::is_empty)).copied()
}

pub fn for_conversations(mut params: Value, status: bool) -> Value {
    if let Some(fields) = params.as_object_mut() {
        fields.retain(|name, _| {
            matches!(
                name.as_str(),
                "MessageSid"
                    | "AccountSid"
                    | "From"
                    | "To"
                    | "Body"
                    | "MessageStatus"
                    | "ApiVersion"
                    | "SmsSid"
                    | "SmsMessageSid"
                    | "MessagingServiceSid"
                    | "SmsStatus"
                    | "NumSegments"
                    | "ErrorCode"
                    | "OptOutType"
            ) || (!status && (name == "NumMedia" || MEDIA.is_match(name)))
        });
        if !status {
            fields.entry("NumMedia").or_insert_with(|| "0".into());
        }
    }
    params
}
