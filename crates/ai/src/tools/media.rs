// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use crate::gateway::{GatewayRequest, IMAGE_ITEM, VIDEO_ITEM};
use crate::ports::{ModelFile, ModelMessage, ModelReply};
use crate::refusals::js_slice;
use crate::shapes::{called, image_estimate};
use crate::voice::parts::{minute_prices, money};
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::error::{ErrorCode, ToolError};
use madops_base::record::slug;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::estimate_at;
use madops_base::tool::{ActionClass, CopyRule, CostEstimate, GuidePrice, Permission, RoleAction, Spends, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

pub const AI_MEDIA_LIMIT_BYTES: i64 = 20 * 1024 * 1024;
const EDITABLE: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];

fn image_of(reply: &ModelReply) -> Result<Value, Error> {
    if reply.kind() != "image" {
        return Err(ToolError::new(ErrorCode::Internal, "AI could not make an image just now. Nothing was saved; please try again in a moment.").into());
    }
    Ok(reply.0["image"].clone())
}

fn text_of(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn extension_of(content_type: &str) -> &'static str {
    match content_type {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        _ => "png",
    }
}

fn image_request(prompt: &str, files: Option<Vec<ModelFile>>) -> GatewayRequest {
    GatewayRequest { feature: "media".into(), kind: Some("image".into()), messages: vec![ModelMessage::new("user", prompt)], files, ..GatewayRequest::default() }
}

async fn ai_media_generate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = crate::state::ai_of(&ctx)?;
    ai.gateway.require_feature(&ctx, "media").await?;
    if let Some(folder_id) = input.get("folderId").and_then(Value::as_str) {
        called(&ctx, "media.files.list", json!({ "folderId": folder_id, "limit": 1 })).await?;
    }
    let prompt = input["prompt"].as_str().unwrap_or_default();
    let answer = ai.gateway.call(&ctx, &image_request(prompt, None), false).await?;
    let image = image_of(&answer.reply)?;
    let content_type = text_of(&image["contentType"]);
    let name = match input.get("name").and_then(Value::as_str) {
        Some(name) => name.to_owned(),
        None => {
            let base = js_slice(&slug(prompt), 60);
            format!("{}.{}", if base.is_empty() { "image" } else { &base }, extension_of(&content_type))
        }
    };
    let file = match input.get("recordId").and_then(Value::as_str) {
        None => {
            let mut upload = json!({ "name": name, "contentType": content_type, "contentBase64": image["contentBase64"] });
            if let Some(folder_id) = input.get("folderId") {
                upload["folderId"] = folder_id.clone();
            }
            called(&ctx, "media.files.upload", upload).await?
        }
        Some(record_id) => called(&ctx, "records.files.upload", json!({ "recordId": record_id, "name": name, "contentType": content_type, "contentBase64": image["contentBase64"] })).await?,
    };
    let mut out = serde_json::Map::new();
    out.insert("kind".into(), json!("image"));
    for (k, v) in file.as_object().into_iter().flatten() {
        out.insert(k.clone(), v.clone());
    }
    let usage = answer.usage.to_value();
    Ok(json!({ "file": out, "cost": usage["cost"], "usage": usage }))
}

fn ai_media_generate_estimate(_input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    estimate_at(price, &[("ai.image", 1.0)], image_estimate())
}

async fn ai_media_edit(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = crate::state::ai_of(&ctx)?;
    ai.gateway.require_feature(&ctx, "media").await?;
    let file_id = input["fileId"].as_str().unwrap_or_default();
    let source = called(&ctx, "media.files.get", json!({ "id": file_id })).await?;
    let size = source.get("size").and_then(Value::as_f64).unwrap_or(0.0);
    let mb = AI_MEDIA_LIMIT_BYTES / 1024 / 1024;
    if size > AI_MEDIA_LIMIT_BYTES as f64 {
        return Err(ToolError::invalid(format!("The file is too big for the image model: at most {mb} MB. Nothing was charged.")).with_field("fileId", format!("Above {mb} MB.")).into());
    }
    let content_type = text_of(&source["contentType"]);
    if !EDITABLE.contains(&content_type.as_str()) {
        return Err(ToolError::invalid("The image model edits only PNG, JPEG and WebP images. Nothing was charged.").with_field("fileId", "Not a PNG, JPEG or WebP image.").into());
    }
    let bytes = called(&ctx, "media.files.content", json!({ "id": file_id })).await?;
    let name = Some(text_of(&bytes["name"])).filter(|n| !n.is_empty()).unwrap_or_else(|| "image".to_owned());
    let files = vec![ModelFile { name: Some(name.clone()), content_type: content_type.clone(), content_base64: text_of(&bytes["contentBase64"]) }];
    let answer = ai.gateway.call(&ctx, &image_request(input["prompt"].as_str().unwrap_or_default(), Some(files)), false).await?;
    let image = image_of(&answer.reply)?;
    let base = match name.rfind('.') {
        Some(i) if i + 1 < name.len() => name[..i].to_owned(),
        _ => name.clone(),
    };
    let mut upload =
        json!({ "name": format!("{base} (edited).{}", extension_of(image["contentType"].as_str().unwrap_or_default())), "contentType": image["contentType"], "contentBase64": image["contentBase64"] });
    if let Some(folder_id) = source.get("folderId").filter(|f| f.is_string()) {
        upload["folderId"] = folder_id.clone();
    }
    let file = called(&ctx, "media.files.upload", upload).await?;
    let usage = answer.usage.to_value();
    Ok(json!({ "file": file, "sourceFileId": file_id, "cost": usage["cost"], "usage": usage }))
}

fn ai_media_edit_estimate(_input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    estimate_at(price, &[("ai.image", 1.0)], image_estimate())
}

fn file() -> Schema {
    z::object([("id", z::uuid()), ("name", z::string()), ("kind", z::string())]).passthrough()
}

fn ai_media_generate_input() -> Schema {
    z::object([("prompt", z::string().trim().min(1).max(4000)), ("name", z::string().trim().min(1).max(255).optional()), ("folderId", z::uuid().optional()), ("recordId", z::uuid().optional())])
}

fn ai_media_generate_output() -> Schema {
    z::object([("file", file()), ("cost", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()), ("usage", crate::schemas::usage())])
}

fn ai_media_generate_tool() -> Tool {
    Tool {
        name: "ai.media.generate",
        title: "Make an image with AI",
        description: "Makes an image from a prompt and saves it in the media library (in a folder when given), or in a Record's files with recordId. Nothing is published. It shows what it cost, which the Wallet holds before the model runs.",
        input: ai_media_generate_input(),
        output: ai_media_generate_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_calls", "media_files", "media_file_versions", "record_files"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The image's cost stays charged; delete the file to remove it."),
        spends: Some(Spends { estimate: Arc::new(ai_media_generate_estimate), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "media", action: RoleAction::Create },
        principals: vec![
            PrincipalKind::User,
            PrincipalKind::ConnectedAssistant,
            PrincipalKind::InAppAssistant,
            PrincipalKind::LiveAiAgent,
            PrincipalKind::Routine,
            PrincipalKind::WorkflowAiStep,
            PrincipalKind::Workflow,
            PrincipalKind::App,
        ],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "prompt": "A clean, bright kitchen in the morning light" })],
        handler: handler(ai_media_generate),
        ..Tool::default()
    }
}

fn ai_media_edit_input() -> Schema {
    z::object([("fileId", z::uuid()), ("prompt", z::string().trim().min(1).max(4000))])
}

fn ai_media_edit_output() -> Schema {
    z::object([("file", file()), ("sourceFileId", z::uuid()), ("cost", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()), ("usage", crate::schemas::usage())])
}

fn ai_media_edit_tool() -> Tool {
    Tool {
        name: "ai.media.edit",
        title: "Edit an image with AI",
        description: "Edits an image of the media library from a prompt and saves the result as a new file beside it; the image itself stays as it was. Images up to 20 MB in PNG, JPEG or WebP; anything else is refused before anything is charged.",
        input: ai_media_edit_input(),
        output: ai_media_edit_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_calls", "media_files", "media_file_versions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The edit's cost stays charged; delete the new file to remove it."),
        spends: Some(Spends { estimate: Arc::new(ai_media_edit_estimate), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "media", action: RoleAction::Create },
        principals: vec![
            PrincipalKind::User,
            PrincipalKind::ConnectedAssistant,
            PrincipalKind::InAppAssistant,
            PrincipalKind::LiveAiAgent,
            PrincipalKind::Routine,
            PrincipalKind::WorkflowAiStep,
            PrincipalKind::Workflow,
            PrincipalKind::App,
        ],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "fileId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "prompt": "Put it on a white background" })],
        handler: handler(ai_media_edit),
        ..Tool::default()
    }
}

async fn ai_prices_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let prices = minute_prices(&ctx, &[IMAGE_ITEM.to_owned(), VIDEO_ITEM.to_owned()]).await?;
    Ok(json!({ "picture": money(prices.get(IMAGE_ITEM)), "videoSecond": money(prices.get(VIDEO_ITEM)) }))
}

fn ai_prices_get_tool() -> Tool {
    let price = || z::object([("amountMicros", z::int()), ("currency", z::string())]).nullable();
    Tool {
        name: "ai.prices.get",
        title: "See what AI pictures and videos cost",
        description: "Use this to say what one picture made with AI and one second of a video made with AI cost here now, before making any. A price is null when it is not shown here.",
        input: z::object([]),
        output: z::object([("picture", price()), ("videoSecond", price())]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![
            PrincipalKind::User,
            PrincipalKind::ConnectedAssistant,
            PrincipalKind::InAppAssistant,
            PrincipalKind::LiveAiAgent,
            PrincipalKind::Routine,
            PrincipalKind::WorkflowAiStep,
            PrincipalKind::Workflow,
            PrincipalKind::App,
        ],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        handler: handler(ai_prices_get),
        ..Tool::default()
    }
}

pub fn media_tools() -> Vec<Tool> {
    vec![ai_media_generate_tool(), ai_media_edit_tool(), ai_prices_get_tool()]
}
