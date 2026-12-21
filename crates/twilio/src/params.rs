// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::js::{is_space, len16};
use madops_base::z;
use regex::Regex;
use serde_json::Value;

use crate::messages::E164;
use crate::paths::{RECORDING_PATH, TEXT_STATUS_PATH, TEXTS_PATH, TRANSCRIPTION_PATH};

static SID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Z]{2}[0-9a-f]{32}$").unwrap());
static SENT_FROM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9 &+_.-]{1,11}$").unwrap());
static PARTY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:\+?[0-9]{1,20}|client:[A-Za-z0-9_]{1,121}|anonymous|Anonymous|restricted|unknown|)$").unwrap());
static MEDIA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Media(ContentType|Url)[0-9]+$").unwrap());

fn valid(name: &str, text: &str, path: &str) -> bool {
    match name {
        "From" if path == TEXT_STATUS_PATH => E164.is_match(text) || (SENT_FROM.is_match(text) && text.bytes().any(|b| b.is_ascii_alphabetic())),
        "From" | "To" if path == TEXTS_PATH => E164.is_match(text),
        "From" | "To" => {
            PARTY.is_match(text)
                || text
                    .strip_prefix("sip:")
                    .is_some_and(|s| (1..=256).contains(&len16(s)) && !s.chars().any(|c| is_space(c) || matches!(c, '<' | '>' | '"')))
        }
        "CallDuration" | "DialCallDuration" | "ErrorCode" | "RecordingDuration" => (1..=6).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()),
        "MessageStatus" | "CallStatus" | "AnsweredBy" | "DialCallStatus" | "RecordingStatus" | "TranscriptionEvent" => {
            (name != "TranscriptionEvent" || !text.is_empty())
                && text.len() <= 64
                && text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        }
        "Digits" => text.len() <= 64 && text.bytes().all(|b| b.is_ascii_digit() || b"*#wW".contains(&b)),
        "ErrorMessage" => len16(text) <= 500,
        "RecordingUrl" => text
            .strip_prefix("https://")
            .is_some_and(|s| (1..=2000).contains(&len16(s)) && !s.chars().any(is_space)),
        "NumMedia" => text == "10" || (text.len() == 1 && text.as_bytes()[0].is_ascii_digit()),
        _ => SID.is_match(text),
    }
}

pub fn schema(path: &str) -> z::Schema {
    let (required, forms): (&[&str], &[&str]) = match path {
        TEXTS_PATH => (
            &["MessageSid", "AccountSid", "From", "To"],
            &["MessageSid", "AccountSid", "From", "To", "NumMedia"],
        ),
        TEXT_STATUS_PATH => (
            &["MessageSid", "AccountSid", "From", "MessageStatus"],
            &["MessageSid", "AccountSid", "From", "MessageStatus"],
        ),
        TRANSCRIPTION_PATH => (
            &["AccountSid", "CallSid", "TranscriptionEvent"],
            &["AccountSid", "CallSid", "TranscriptionEvent"],
        ),
        _ => (
            if path == RECORDING_PATH {
                &["AccountSid", "RecordingSid"]
            } else {
                &["CallSid", "AccountSid"]
            },
            &[
                "CallSid",
                "AccountSid",
                "ParentCallSid",
                "From",
                "To",
                "CallStatus",
                "CallDuration",
                "AnsweredBy",
                "Digits",
                "DialCallSid",
                "DialCallStatus",
                "DialCallDuration",
                "ErrorCode",
                "ErrorMessage",
                "RecordingSid",
                "RecordingUrl",
                "RecordingDuration",
                "RecordingStatus",
                "ConferenceSid",
            ],
        ),
    };
    let path = path.to_owned();
    z::record(z::string(), z::string()).super_refine(move |params, ctx| {
        for &name in required {
            if params.get(name).is_none() {
                ctx.add_issue(z::Issue::custom(format!("without {name}")));
            }
        }
        for &name in forms {
            if let Some(text) = params[name].as_str()
                && !valid(name, text, &path)
            {
                ctx.add_issue(z::Issue::custom(format!("{name} is not in its form")));
            }
        }
    })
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
                    | "FromCity"
                    | "FromState"
                    | "FromZip"
                    | "FromCountry"
                    | "ToCity"
                    | "ToState"
                    | "ToZip"
                    | "ToCountry"
                    | "OptOutType"
            ) || (!status && (name == "NumMedia" || MEDIA.is_match(name)))
        });
    }
    params
}
