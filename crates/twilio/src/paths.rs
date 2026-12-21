// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::{Value, json};

pub const TEXTS_PATH: &str = "/twilio/messages";
pub const TEXT_STATUS_PATH: &str = "/twilio/messages/status";
pub const MEDIA_PATH: &str = "/twilio/media";
pub const VOICE_PATH: &str = "/twilio/voice";
pub const VOICE_STATUS_PATH: &str = "/twilio/voice/status";
pub const RECORDING_PATH: &str = "/twilio/voice/recording";
pub const TRANSCRIPTION_PATH: &str = "/twilio/voice/transcription";
pub const REVIEWS_PATH: &str = "/twilio/reviews";
pub const ASKED_AGAIN: &str = "#rc=3&rp=ct,5xx,rt";

pub fn number_hooks(base: &str) -> Value {
    let base = base.trim_end_matches('/');
    json!({
        "SmsUrl": format!("{base}{TEXTS_PATH}{ASKED_AGAIN}"),
        "SmsMethod": "POST",
        "VoiceUrl": format!("{base}{VOICE_PATH}{ASKED_AGAIN}"),
        "VoiceMethod": "POST",
        "StatusCallback": format!("{base}{VOICE_STATUS_PATH}{ASKED_AGAIN}"),
        "StatusCallbackMethod": "POST",
    })
}
