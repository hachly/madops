// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::CallResult;
use madops_base::error::ErrorCode;
use madops_base::shared::ai::AI_REPLY_ESTIMATE;
use madops_base::tool::CostEstimate;
use madops_base::json::strings;
use serde_json::Value;
pub use madops_base::json::object_of as obj;

pub const MODULE: &str = "ai";

fn estimate(amount_micros: i64, description: &str) -> CostEstimate {
    CostEstimate { amount_micros, currency: "USD".into(), description: description.into() }
}

pub fn reply_estimate() -> CostEstimate {
    estimate(AI_REPLY_ESTIMATE.amount_micros, AI_REPLY_ESTIMATE.description)
}

pub fn image_estimate() -> CostEstimate {
    estimate(40_000, "One AI image")
}

pub fn video_estimate() -> CostEstimate {
    estimate(2_000_000, "A short AI video, a few seconds long")
}

pub fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

pub fn number_of(text: Option<&str>) -> Value {
    madops_base::json::num(text.map(madops_base::shared::js::number).unwrap_or(0.0))
}

pub async fn called(ctx: &madops_base::context::Ctx, tool: &str, input: Value) -> Result<Value, madops_base::error::Error> {
    match ctx.tools().call(tool, input).await? {
        madops_base::context::CallResult::Ok { data, .. } => Ok(if data.is_null() { Value::Object(serde_json::Map::new()) } else { data }),
        madops_base::context::CallResult::Err(error) => Err(error.into()),
    }
}

pub fn js_to_fixed(value: f64, digits: usize) -> String {
    let negative = value < 0.0;
    let x = value.abs();
    let long = format!("{:.*}", digits + 40, x);
    let tail = &long[long.len() - 40..];
    let tie = tail.starts_with('5') && tail[1..].bytes().all(|b| b == b'0');
    let text = if tie {
        let kept = &long[..long.len() - 40];
        let mut bytes: Vec<u8> = kept.trim_end_matches('.').bytes().collect();
        let mut i = bytes.len();
        loop {
            if i == 0 {
                bytes.insert(0, b'1');
                break;
            }
            i -= 1;
            match bytes[i] {
                b'.' => continue,
                b'9' => bytes[i] = b'0',
                d => {
                    bytes[i] = d + 1;
                    break;
                }
            }
        }
        String::from_utf8(bytes).unwrap_or_default()
    } else {
        format!("{:.*}", digits, x)
    };
    if negative { format!("-{text}") } else { text }
}

pub fn js_trim(text: &str) -> &str {
    madops_base::shared::js::trim(text)
}

pub fn js_words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_space = false;
    for (i, c) in text.char_indices() {
        let space = madops_base::shared::js::is_space(c);
        if space && !in_space {
            out.push(&text[start..i]);
        }
        if !space && in_space {
            start = i;
        }
        in_space = space;
    }
    if !in_space {
        out.push(&text[start..]);
    } else {
        out.push("");
    }
    out
}

pub fn js_collapse_space(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if madops_base::shared::js::is_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

pub(crate) fn unique(values: Option<&Value>) -> Vec<String> {
    madops_base::ids::unique(strings(values))
}

pub(crate) fn approval_of(result: &CallResult) -> Option<String> {
    match result {
        CallResult::Err(error) if error.code == ErrorCode::ApprovalRequired => error.approval.as_ref().map(|a| a.id.clone()),
        _ => None,
    }
}
