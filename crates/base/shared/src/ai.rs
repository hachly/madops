// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;
use madops_base_schema::{self as z, Schema};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::email::{EmailsInText, holds_email};
use crate::js;

pub const AI_FEATURES: [&str; 8] = ["assistant", "live-agents", "workflow-steps", "routines", "drafting", "call-summaries", "computer-use", "web-search"];

pub const AI_FEATURE_NAMES: [(&str, &str); 8] = [
    ("assistant", "the assistant"),
    ("live-agents", "AI agents"),
    ("workflow-steps", "workflow AI steps"),
    ("routines", "Routines"),
    ("drafting", "drafting"),
    ("call-summaries", "call summaries"),
    ("computer-use", "computer use"),
    ("web-search", "web search"),
];

pub fn ai_feature_name(feature: &str) -> Option<&'static str> {
    AI_FEATURE_NAMES.iter().find(|(k, _)| *k == feature).map(|(_, v)| *v)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AiReplyEstimate {
    pub amount_micros: i64,
    pub currency: &'static str,
    pub description: &'static str,
}

pub const AI_REPLY_ESTIMATE: AiReplyEstimate = AiReplyEstimate { amount_micros: 30_000, currency: "USD", description: "One AI reply, at most a few cents" };

static NOT_MODEL_PARTS: LazyLock<Regex> = LazyLock::new(|| {
    let s = js::SPACE_CLASS.trim_start_matches('[').trim_end_matches(']');
    Regex::new(&format!(r"(?i)[0-9a-f]{{8}}-(?:[0-9a-f]{{4}}-){{3}}[0-9a-f]{{12}}|\+[0-9][0-9{s}().-]{{5,}}[0-9]|^[0-9{s}().-]{{7,}}$")).expect("not model pattern")
});

pub fn not_model_words(value: &str) -> bool {
    let stop = |c: char| js::is_space(c);
    NOT_MODEL_PARTS.is_match(value) || holds_email(value, &EmailsInText { stops: Some(&stop), dotted: true })
}

pub fn ai_switch_key(feature: &str) -> String {
    format!("ai.{feature}")
}

pub fn is_ai_feature(value: Option<&str>) -> bool {
    value.is_some_and(|v| AI_FEATURES.contains(&v))
}

pub const AI_FEATURES_SWITCHED: &str = "clients.ai-features.switched";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSwitch {
    pub feature: String,
    pub on: bool,
    pub set_by: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiFeaturesSwitched {
    pub sub_account_id: String,
    pub switches: Vec<AiSwitch>,
}

pub fn ai_features_switched_of(data: &Value) -> Option<AiFeaturesSwitched> {
    let obj = data.as_object()?;
    let sub_account_id = obj.get("subAccountId")?.as_str()?.to_owned();
    let switches = obj.get("switches")?.as_array()?;
    let mut out = Vec::new();
    for item in switches {
        let feature = item.get("feature").and_then(Value::as_str);
        let on = item.get("on").and_then(Value::as_bool);
        let set_by = item.get("setBy").and_then(Value::as_str);
        match (feature, on, set_by) {
            (Some(f), Some(on), Some(by)) if is_ai_feature(Some(f)) && (by == "account" || by == "sub-account") => {
                out.push(AiSwitch { feature: f.to_owned(), on, set_by: by.to_owned() });
            }
            _ => return None,
        }
    }
    Some(AiFeaturesSwitched { sub_account_id, switches: out })
}

pub const DICTATION_NAME_MAX: usize = 255;
pub const DICTATION_CONTENT_TYPE_MAX: usize = 100;
pub const DICTATION_CONTENT_TYPE_SOURCE: &str = r"^audio\/(webm|ogg|mp4|mpeg|wav|x-wav)(;.*)?$";
pub const DICTATION_BASE64_MAX: usize = 9_786_714;
pub const DICTATION_BASE64_SOURCE: &str = r"^[A-Za-z0-9+/]+={0,2}$";
pub const DICTATION_BASE64_MESSAGE: &str = "A recording, as base64 of at least one byte.";

pub fn dictation_audio() -> Schema {
    z::object([
        ("name", z::string().min(1).max(DICTATION_NAME_MAX)),
        ("contentType", z::string().max(DICTATION_CONTENT_TYPE_MAX).regex(DICTATION_CONTENT_TYPE_SOURCE, None)),
        (
            "contentBase64",
            z::string()
                .max(DICTATION_BASE64_MAX)
                .regex(DICTATION_BASE64_SOURCE, None)
                .refine(|b64| b64.as_str().is_some_and(|b| js::len16(b) >= 4 && js::len16(b) % 4 == 0), DICTATION_BASE64_MESSAGE),
        ),
    ])
}
