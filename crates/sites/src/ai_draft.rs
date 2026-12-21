// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::{CallResult, Caller, Ctx, NestedCallOptions};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::kit::{UsageWhere, record_usage};
use madops_base::seams::declared::wallet::{UnitsAsk, UsagePricing};
use madops_base::shared::js;
use madops_base::tool::{CostEstimate, GuidePrice, HeldReservation, ReserveRequest, estimate_at};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::jsjson::js_parse;

pub const DRAFT: &str = "ai.text.draft";
pub const TURN_DRAFT: &str = "ai.turns.draft";
const REPLY_MICROS: i64 = 30_000;
const IMAGE_MICROS: i64 = 40_000;
use madops_base::pricing::{NEON_ITEM, text_item};

fn items(text: &'static str, answers: i64, images: i64) -> Vec<(&'static str, f64)> {
    let mut asks = vec![(text, answers as f64)];
    if images > 0 {
        asks.push(("ai.image", images as f64));
    }
    asks
}

pub fn draft_estimate(answers: i64, images: i64, description: String, price: Option<&GuidePrice>) -> CostEstimate {
    let guide = CostEstimate { amount_micros: answers * REPLY_MICROS + images * IMAGE_MICROS, currency: "USD".into(), description };
    estimate_at(price, &items(NEON_ITEM, answers, images), guide)
}

pub async fn draft_cost(ctx: &Ctx, answers: i64, images: i64) -> Result<Value, Error> {
    let guide = draft_estimate(answers, images, String::new(), None);
    let fallback = json!({ "amountMicros": guide.amount_micros, "currency": guide.currency });
    let Some(pricing) = ctx.services.seams().find::<dyn UsagePricing>() else { return Ok(fallback) };
    let asks: Vec<_> = items(text_item(ctx).await?, answers, images).into_iter().map(|(item, units)| UnitsAsk { item: item.into(), units }).collect();
    let ours = pricing.ours(&ctx.tenant.account_id, &asks).await?.into_iter().map(|p| p.map(|n| (n as i64, "USD".to_owned()))).collect();
    let held: Vec<_> = asks.into_iter().map(|a| (a.item, a.units)).collect();
    let Some(shown) = ctx.services.shown_prices(&held, ours).await? else { return Ok(fallback) };
    let Some(Some((_, currency))) = shown.first() else { return Ok(fallback) };
    let mut total = 0;
    for amount in &shown {
        let Some((micros, _)) = amount.as_ref().filter(|(_, c)| c == currency) else { return Ok(fallback) };
        total += micros;
    }
    Ok(json!({ "amountMicros": total, "currency": currency }))
}

pub async fn hold_run(ctx: &Ctx, answers: i64) -> Result<Option<String>, Error> {
    let held = ctx.services.reserve(ReserveRequest { item: text_item(ctx).await?.to_owned(), units: answers as f64, sub_account_id: None, hold_days: None }).await?;
    match held {
        Some(HeldReservation::Refused { message, .. }) => Err(ToolError::new(ErrorCode::QuotaExceeded, message).into()),
        Some(HeldReservation::Reserved { id, .. }) => Ok(Some(id)),
        None => Ok(None),
    }
}

pub async fn release_run(ctx: &Ctx, key: &str, hold_id: Option<&str>) -> Result<(), Error> {
    if let Some(hold) = hold_id {
        record_usage(&ctx.activity, &json!({ "key": format!("sites:{key}"), "item": text_item(ctx).await?, "quantity": 0, "reservationId": hold }), UsageWhere::default())?;
    }
    Ok(())
}

pub fn page_schema(least: i64, most: i64) -> Value {
    let section = json!({ "type": "object", "properties": { "heading": { "type": "string" }, "text": { "type": "string" } }, "required": ["heading", "text"], "additionalProperties": false });
    json!({ "type": "object", "properties": { "title": { "type": "string" }, "sections": { "type": "array", "items": section, "minItems": least, "maxItems": most } }, "required": ["title", "sections"], "additionalProperties": false })
}

#[derive(Clone, Debug)]
pub struct Turn {
    pub id: String,
    pub max_calls: i64,
    pub hold: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct ModelAsk {
    pub brief: String,
    pub schema: Option<Value>,
    pub turn: Option<Turn>,
    pub platform: bool,
    pub file_ids: Vec<String>,
    pub images: Vec<Value>,
    pub timeout_ms: Option<i64>,
    pub thinking: Option<&'static str>,
    pub key: Option<String>,
}

pub async fn ask_model(ctx: &Ctx, ask: &ModelAsk) -> Result<Value, Error> {
    ask_model_by(&ctx.tools(), ask).await
}

pub async fn ask_model_by(tools: &Caller, ask: &ModelAsk) -> Result<Value, Error> {
    let mut input = Map::new();
    input.insert("brief".into(), json!(ask.brief));
    if let Some(schema) = &ask.schema {
        input.insert("responseSchema".into(), schema.clone());
    }
    if !ask.file_ids.is_empty() {
        input.insert("fileIds".into(), json!(ask.file_ids));
    }
    if let Some(ms) = ask.timeout_ms {
        input.insert("timeoutMs".into(), json!(ms));
    }
    if let Some(thinking) = ask.thinking {
        input.insert("thinking".into(), json!(thinking));
    }
    if ask.platform && ask.turn.is_none() {
        return Err(Error::other("a background step asks the model only on its held turn"));
    }
    let (tool, sent) = match (&ask.turn, ask.platform) {
        (Some(turn), true) => {
            let mut sent = input;
            sent.insert("turn".into(), json!({ "id": turn.id, "maxCalls": turn.max_calls }));
            (TURN_DRAFT, sent)
        }
        _ => {
            let mut sent = Map::new();
            sent.insert("action".into(), json!("draft"));
            sent.extend(input);
            if !ask.images.is_empty() {
                sent.insert("images".into(), Value::Array(ask.images.clone()));
            }
            if let Some(turn) = &ask.turn {
                let mut given = Map::new();
                given.insert("id".into(), json!(turn.id));
                given.insert("maxCalls".into(), json!(turn.max_calls));
                if let Some(hold) = turn.hold {
                    given.insert("hold".into(), json!(hold));
                }
                sent.insert("turn".into(), Value::Object(given));
            }
            (DRAFT, sent)
        }
    };
    let options = NestedCallOptions { key: ask.key.clone(), ..NestedCallOptions::default() };
    match tools.call_with(tool, Value::Object(sent), options).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub fn suggestion_of(answer: &Value) -> &str {
    answer.get("suggestion").and_then(Value::as_str).unwrap_or("")
}

pub async fn ask_draft(ctx: &Ctx, ask: &ModelAsk) -> Result<Value, Error> {
    answer_json(suggestion_of(&ask_model(ctx, ask).await?))
}

pub async fn draft_json(ctx: &Ctx, brief: &str, schema: Value, turn: Option<Turn>) -> Result<Value, Error> {
    let ask = ModelAsk { brief: brief.to_owned(), schema: Some(schema), turn, ..ModelAsk::default() };
    let answer = match ask_model(ctx, &ask).await {
        Ok(answer) => answer,
        Err(error) => return Err(match error.as_tool() {
            Some(body) => draft_refusal(body).into(),
            None => error,
        }),
    };
    answer_json(suggestion_of(&answer))
}

pub fn draft_refusal(error: &ToolError) -> ToolError {
    if matches!(error.code, ErrorCode::QuotaExceeded | ErrorCode::Forbidden | ErrorCode::ApprovalRequired) {
        return error.clone();
    }
    ToolError::new(ErrorCode::Internal, "The generation failed: the AI could not answer. Nothing was kept and nothing was charged; try again in a moment.")
}

const JS_SPACE: &str = r"[\t\n\x0B\x0C\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}]";
static FENCE_OPEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^```(?:[jJ][sS][oO][nN])?{JS_SPACE}*")).expect("fence open"));
static FENCE_CLOSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"{JS_SPACE}*```$")).expect("fence close"));

pub fn unfenced(suggestion: &str) -> String {
    let trimmed = js::trim(suggestion);
    let opened = FENCE_OPEN.replace(trimmed, "").into_owned();
    FENCE_CLOSE.replace(&opened, "").into_owned()
}

pub fn answer_json(suggestion: &str) -> Result<Value, Error> {
    js_parse(&unfenced(suggestion)).map_err(|_| ToolError::new(ErrorCode::Internal, "The generation failed: the AI did not answer in the form asked. Nothing was kept and nothing was charged; try again.").into())
}

#[derive(Clone, Debug)]
pub struct DraftedPage {
    pub title: String,
    pub sections: Vec<(String, String)>,
}

fn trimmed_text(value: Option<&Value>, most: i64) -> String {
    match value {
        Some(Value::String(text)) => js::slice(js::trim(text), 0, Some(most)),
        _ => String::new(),
    }
}

pub fn drafted_page(value: &Value) -> Result<DraftedPage, Error> {
    let sections = value.get("sections").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let read: Vec<(String, String)> = sections.iter().map(|s| (trimmed_text(s.get("heading"), 300), trimmed_text(s.get("text"), 5000))).filter(|(h, t)| !h.is_empty() || !t.is_empty()).collect();
    let title = trimmed_text(value.get("title"), 300);
    if title.is_empty() || read.is_empty() {
        return Err(ToolError::new(ErrorCode::Internal, "The generation failed: the AI answered a page with no title or sections. Nothing was kept and nothing was charged; try again.").into());
    }
    Ok(DraftedPage { title, sections: read.into_iter().take(20).collect() })
}

pub fn body_of(page: &DraftedPage, first_heading: i64) -> Vec<Value> {
    page.sections
        .iter()
        .enumerate()
        .map(|(i, (heading, text))| {
            let mut children = Vec::new();
            if !heading.is_empty() {
                children.push(json!({ "type": "heading", "props": { "text": heading, "level": if i == 0 { first_heading } else { 2 } } }));
            }
            if !text.is_empty() {
                children.push(json!({ "type": "text", "props": { "text": text } }));
            }
            json!({ "type": "section", "children": children })
        })
        .collect()
}
