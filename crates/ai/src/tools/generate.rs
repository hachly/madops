// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, CopyRule, CostEstimate, GuidePrice, Permission, RoleAction, Spends, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use madops_base::context::{CallResult, kept};
use madops_base::error::{ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::record::place_of;
use madops_base::seams::declared::ai::NOT_STATED;
use madops_base::record::access::may_do;
use madops_base::tool::estimate_at;
use crate::agents::actions::{WRITER_READS, chat_writer};
use crate::agents::prompt::{business_zone, it_is};
use crate::gateway::{GatewayAnswer, GatewayRequest, IMAGE_ITEM, VIDEO_ITEM, video_seconds};
use crate::ports::{ModelFile, ModelMessage};
use crate::refusals::{OUTSIDE_IS_DATA, js_len, js_slice};
use crate::shapes::{image_estimate, js_trim, reply_estimate, video_estimate};
use crate::tools::conversation::{Said, conversation_said, files_of, messages_of, read, said_text, str_of, unanswered};
use crate::tools::draft::{language_name, record_for};

const TEXT_LIMIT: usize = 20_000;
const CONVERSATION_MESSAGES: usize = 30;

fn cut(text: &str) -> String {
    let kept = js_slice(text, TEXT_LIMIT);
    if js_len(text) > TEXT_LIMIT { format!("{kept}\n[The rest is too long to show.]") } else { kept }
}

fn extension(content_type: &str) -> Option<&'static str> {
    match content_type {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "video/mp4" => Some("mp4"),
        "video/webm" => Some("webm"),
        _ => None,
    }
}

fn system_words() -> String {
    format!("You do one task inside a business's workflow, about one of its records. Answer with only what the task asks for. {OUTSIDE_IS_DATA}")
}

async fn conversations_of(ctx: &Ctx, contact_id: &str) -> Result<Vec<String>, Error> {
    let data = read(ctx, "conversations.list", json!({ "filter": { "contactId": contact_id }, "limit": 10, "typedKnown": false })).await?;
    Ok(data.get("conversations").and_then(Value::as_array).into_iter().flatten().filter(|c| c.is_object()).map(|c| str_of(&c["id"])).filter(|id| !id.is_empty()).collect())
}

async fn latest_message(ctx: &Ctx, conversations: &[String]) -> Result<Option<Said>, Error> {
    let mut latest: Option<Said> = None;
    for id in conversations {
        for m in messages_of(ctx, id).await? {
            if m.direction != "inbound" || m.kind != "message" {
                continue;
            }
            if latest.as_ref().is_none_or(|l| madops_base::json::js_cmp(&m.at, &l.at).is_ge()) {
                latest = Some(m);
            }
        }
    }
    Ok(latest)
}

async fn latest_conversation(ctx: &Ctx, conversations: &[String]) -> Result<Vec<Said>, Error> {
    let Some(newest) = conversations.first() else { return Ok(Vec::new()) };
    conversation_said(ctx, newest, CONVERSATION_MESSAGES).await
}

fn branches_of(input: &Value) -> Vec<(String, Option<String>)> {
    input.get("branches").and_then(Value::as_array).into_iter().flatten().map(|b| (str_of(&b["id"]), b.get("name").and_then(Value::as_str).map(str::to_owned))).collect()
}

fn media_mode(input: &Value) -> Option<&str> {
    input.get("media").and_then(|m| m.get("mode")).and_then(Value::as_str)
}

fn label(branch: &(String, Option<String>)) -> &str {
    branch.1.as_deref().filter(|name| !name.is_empty()).unwrap_or(&branch.0)
}

fn decides(input: &Value) -> bool {
    matches!(input["task"].as_str(), Some("classify" | "decide")) && !branches_of(input).is_empty()
}

fn answer_schema(input: &Value) -> Option<Value> {
    if decides(input) {
        let mut choices: Vec<Value> = branches_of(input).iter().map(|b| json!(label(b))).collect();
        choices.push(Value::Null);
        return Some(json!({
            "type": "object",
            "properties": {
                "reason": { "type": "string", "description": "Why, in one sentence." },
                "branch": { "type": ["string", "null"], "enum": choices, "description": "The one that fits; null when none does." },
            },
            "required": ["reason", "branch"],
        }));
    }
    if input["task"] != "extract" {
        return None;
    }
    let mut properties = serde_json::Map::new();
    for field in input.get("fields").and_then(Value::as_array).into_iter().flatten() {
        let (kind, what) = match field["type"].as_str().unwrap_or_default() {
            "date" => ("string", "A date as YYYY-MM-DD."),
            "money" => ("number", "An amount of money."),
            "number" => ("number", "A number."),
            _ => ("string", "Text."),
        };
        properties.insert(str_of(&field["name"]), json!({ "type": [kind, "null"], "description": format!("{what} Null when the material does not state it.") }));
    }
    let required: Vec<&String> = properties.keys().collect();
    (!properties.is_empty()).then(|| json!({ "type": "object", "properties": properties, "required": required }))
}

fn task_words(input: &Value, language: Option<&str>) -> String {
    match input["task"].as_str().unwrap_or_default() {
        "summarise" => "Summarise the material below in a few sentences.".into(),
        "translate" => format!("Translate the message below into {}.", language.unwrap_or("English")),
        "classify" if !decides(input) => "Classify the material below in a few words.".into(),
        "classify" => "Classify the material below.".into(),
        "decide" => "Decide which branch the material below fits.".into(),
        "extract" => "Extract the values asked for from the material below.".into(),
        "write" => "Write what the instructions ask for.".into(),
        _ => {
            if media_mode(input) == Some("describe") {
                "Answer the question about the attached file in a few words.".into()
            } else {
                "Make what the instructions describe.".into()
            }
        }
    }
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

enum Fitted {
    Value(Value),
    Problem(String),
}

fn fitted(name: &str, kind: &str, value: Option<&Value>) -> Option<Fitted> {
    let value = value?;
    if value.is_null() || value.as_str().is_some_and(|s| js_trim(s).is_empty()) {
        return None;
    }
    let shown = match value {
        Value::String(s) => format!("\"{s}\""),
        other => madops_base::json::stringify(other),
    };
    Some(match kind {
        "text" => match value {
            Value::String(s) => Fitted::Value(json!(s)),
            Value::Number(n) => Fitted::Value(json!(madops_base::json::js_number(n.as_f64().unwrap_or(0.0)))),
            Value::Bool(b) => Fitted::Value(json!(b.to_string())),
            _ => Fitted::Problem(format!("{name}: {shown} is not text, so it was left empty.")),
        },
        "number" | "money" => {
            if value.is_number() {
                Fitted::Value(value.clone())
            } else {
                Fitted::Problem(format!("{name}: {shown} is not {}, so it was left empty.", if kind == "money" { "an amount" } else { "a number" }))
            }
        }
        _ => {
            let text = value.as_str().map(js_trim).unwrap_or_default();
            let b = text.as_bytes();
            let iso = b.len() >= 10 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'-' && b[5..7].iter().all(u8::is_ascii_digit) && b[7] == b'-' && b[8..10].iter().all(u8::is_ascii_digit);
            if iso {
                let year: i64 = text[..4].parse().unwrap_or(0);
                let month: i64 = text[5..7].parse().unwrap_or(0);
                let day: i64 = text[8..10].parse().unwrap_or(0);
                if (1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month) {
                    return Some(Fitted::Value(json!(text[..10].to_owned())));
                }
            }
            Fitted::Problem(format!("{name}: {shown} is not a date, so it was left empty."))
        }
    })
}

fn output(base: &serde_json::Map<String, Value>, extra: Value) -> Value {
    let mut out = base.clone();
    for (k, v) in extra.as_object().into_iter().flatten() {
        out.insert(k.clone(), v.clone());
    }
    Value::Object(out)
}

async fn ai_generate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ai = crate::state::ai_of(&ctx)?;
    ai.gateway.require_feature(&ctx, "workflow-steps").await?;
    let mut none = crate::shapes::obj(json!({ "outcome": "done", "answer": null, "branch": null, "reason": null, "values": null, "problems": [], "file": null, "untrusted": [], "usage": null, "cost": null }));
    let task = input["task"].as_str().unwrap_or_default();
    let mode = media_mode(&input);
    let early = |none: &serde_json::Map<String, Value>, reason: &str| kept(&ctx, output(none, json!({ "outcome": "failed", "reason": reason })));
    if task == "agent" {
        return Err(ToolError::invalid("An agent task runs through live-ai-agents.run, with the tools it may use.").with_field("task", "Use live-ai-agents.run.").into());
    }
    let mut material: Vec<String> = Vec::new();
    let mut files: Vec<ModelFile> = Vec::new();
    let reads = task != "media" || mode == Some("describe");
    let contact_id = input.get("recordId").and_then(Value::as_str);
    let by_default = decides(&input) && input.get("source").is_none() && input.get("text").is_none();
    let source = if by_default { Some("latest-conversation") } else { input.get("source").and_then(Value::as_str) };
    if let Some(text) = input.get("text").and_then(Value::as_str).filter(|t| !js_trim(t).is_empty()) {
        material.push(cut(text));
    }
    let asks_messages = !by_default && source.is_some_and(|s| s != "record");
    let sees_messages = match (source, contact_id) {
        (Some(source), Some(_)) if source != "record" => may_do(&ctx, &place_of(&ctx.tenant)?, "conversations", RoleAction::View).await?,
        _ => false,
    };
    let chat = match contact_id {
        Some(id) => chat_writer(&ctx, Some(id), input.get("answers").and_then(Value::as_str), None).await?,
        None => None,
    };
    let stranger = chat.as_ref().is_some_and(|(_, proven)| !proven);
    let mut conversations: Vec<String> = chat.into_iter().map(|(id, _)| id).filter(|id| !id.is_empty()).collect();
    if let Some(id) = contact_id.filter(|_| sees_messages && !stranger) {
        let rest = conversations_of(&ctx, id).await?;
        conversations.retain(|chat| !rest.contains(chat));
        conversations.extend(rest);
    }
    let mut no_messages = false;
    if sees_messages && source == Some("latest-message") {
        let latest = latest_message(&ctx, &conversations).await?;
        if reads && let Some(latest) = &latest {
            let missing;
            (files, missing) = files_of(&ctx, std::slice::from_ref(latest)).await?;
            if task == "media" && files.is_empty() && !missing.is_empty() {
                return Ok(early(&none, &format!("{} Nothing was charged.", missing.join(" "))));
            }
            if !files.is_empty() {
                material.push("The files attached came with the Contact's latest message.".to_owned());
            }
            material.extend(missing);
        }
        if let Some(latest) = latest.as_ref().filter(|l| !js_trim(&l.body).is_empty()) {
            material.push(format!("The Contact's latest message:\n{}", cut(js_trim(&latest.body))));
        }
        if let Some(latest) = latest.as_ref().filter(|l| l.untrusted) {
            none.insert("untrusted".into(), json!([latest.id]));
        }
    } else if sees_messages && source == Some("latest-conversation") {
        let said = latest_conversation(&ctx, &conversations).await?;
        let text = said_text(&said);
        no_messages = text.is_empty();
        let untrusted: Vec<&String> = said.iter().filter(|m| m.untrusted).map(|m| &m.id).collect();
        if reads {
            let missing;
            (files, missing) = files_of(&ctx, unanswered(&said)).await?;
            material.extend(missing);
        }
        if !text.is_empty() {
            let tail = if js_len(&text) > TEXT_LIMIT { format!("[Earlier messages are too long to show.]\n{}", madops_base::shared::js::slice(&text, -(TEXT_LIMIT as i64), None)) } else { text.clone() };
            material.push(format!("The Contact's latest conversation, oldest first:\n{tail}"));
        }
        none.insert("untrusted".into(), json!(untrusted));
    }
    if asks_messages && material.is_empty() && files.is_empty() && !["write", "media"].contains(&task) {
        let why = if contact_id.is_some() && !sees_messages { "This step may not read the Contact's conversations" } else { "The Contact has sent no message to read" };
        return Ok(early(&none, &format!("{why}; nothing was charged.")));
    }
    let about_record = contact_id.is_some() && !stranger && task != "translate" && !(task == "media" && mode != Some("describe"));
    if let (true, Some(record_id)) = (about_record, contact_id) {
        match record_for(&ctx, record_id, false).await {
            Ok(Some(record)) => {
                if record.visitor_data {
                    none.insert("visitorData".into(), json!(true));
                }
                if by_default && record.kind == "contact" && (no_messages || !sees_messages) {
                    material.push(if sees_messages { "There are no messages with this Contact." } else { "This step may not read the Contact's messages, so do not say there are none." }.to_owned());
                }
                material.push(format!("The {} this is about:\n{}", record.kind, record.text));
            }
            Ok(None) => {}
            Err(error) => {
                if error.as_tool().is_none_or(|e| e.code == ErrorCode::Internal) {
                    return Err(error);
                }
            }
        }
    }
    if task == "media" && mode == Some("describe") && files.is_empty() {
        return Ok(early(&none, "There is no file to read; nothing was charged."));
    }
    let instructed = input.get("prompt").and_then(Value::as_str).is_some_and(|p| !js_trim(p).is_empty());
    if reads && task != "write" && material.is_empty() && !instructed {
        return Ok(early(&none, "There is nothing to read; nothing was charged."));
    }
    let mut language: Option<String> = None;
    if task == "translate" {
        let mut code = input.get("language").and_then(Value::as_str).unwrap_or_default().to_owned();
        if code.is_empty() {
            code = match ctx.tools().call("settings.get", json!({ "key": "general.language" })).await? {
                CallResult::Ok { data, .. } if data.is_object() => str_of(&data["value"]),
                _ => String::new(),
            };
        }
        language = if code.is_empty() {
            None
        } else {
            match language_name(&code)? {
                Some(name) => Some(name),
                None => language_name(code.split('-').next().unwrap_or_default())?,
            }
        };
    }
    let mut parts = vec![task_words(&input, language.as_deref())];
    if let Some(prompt) = input.get("prompt").and_then(Value::as_str).map(js_trim).filter(|p| !p.is_empty()) {
        parts.push(format!("Instructions from the workflow's author:\n{prompt}"));
    }
    parts.extend(material);
    if let Some(memory) = input.get("memory").and_then(Value::as_array).filter(|m| !m.is_empty() && !stranger) {
        parts.push(format!("What this step answered for this record before, oldest first:\n{}", memory.iter().map(|m| format!("- {}", m.as_str().unwrap_or_default())).collect::<Vec<_>>().join("\n")));
    }
    parts.push(it_is(ctx.now(), &business_zone(&ctx).await?));
    let messages = vec![ModelMessage::new("system", system_words()), ModelMessage::new("user", parts.join("\n\n"))];
    let making = if task == "media" && matches!(mode, Some("image") | Some("video")) { mode } else { None };
    if let Some(making) = making {
        let prompt = input.get("prompt").and_then(Value::as_str).map(js_trim).unwrap_or_default();
        if prompt.is_empty() {
            return Err(ToolError::invalid(format!("Say what the {making} should show.")).with_field("prompt", "Empty.").into());
        }
        let seconds = (making == "video").then(|| input["media"].get("seconds").and_then(Value::as_f64)).flatten();
        let request = GatewayRequest { feature: "workflow-steps".into(), kind: Some(making.to_owned()), messages: vec![ModelMessage::new("user", prompt)], seconds, ..GatewayRequest::default() };
        let answer = ai.gateway.call(&ctx, &request, false).await?;
        let made = match answer.reply.kind() {
            "image" => answer.reply.0["image"].clone(),
            "video" => answer.reply.0["video"].clone(),
            _ => return Err(ToolError::new(ErrorCode::Internal, format!("AI could not make the {making} just now. Nothing was saved; please try again in a moment.")).into()),
        };
        let usage = answer.usage.to_value();
        let Some(record_id) = contact_id else {
            return Ok(output(&none, json!({ "usage": usage, "cost": usage["cost"] })));
        };
        let content_type = str_of(&made["contentType"]);
        let ext = extension(&content_type).unwrap_or(if making == "video" { "mp4" } else { "png" });
        let id = new_id();
        let tail = &id[id.len() - 8..];
        let saved = match ctx.tools().call("records.files.upload", json!({ "recordId": record_id, "name": format!("{making}-{tail}.{ext}"), "contentType": content_type, "contentBase64": made["contentBase64"] })).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) => return Err(error.into()),
        };
        return Ok(output(&none, json!({ "file": { "id": str_of(&saved["id"]), "name": str_of(&saved["name"]), "contentType": content_type }, "usage": usage, "cost": usage["cost"] })));
    }
    let request = GatewayRequest { feature: "workflow-steps".into(), messages, response_schema: answer_schema(&input), files: (!files.is_empty()).then_some(files), ..GatewayRequest::default() };
    let answer = ai.gateway.call(&ctx, &request, false).await?;
    Ok(finished(&input, &answer, &none))
}

fn finished(input: &Value, answer: &GatewayAnswer, none: &serde_json::Map<String, Value>) -> Value {
    let usage = answer.usage.to_value();
    let base = crate::shapes::obj(output(none, json!({ "usage": usage, "cost": usage["cost"] })));
    let text = if answer.reply.kind() == "text" { js_trim(answer.reply.text().unwrap_or_default()).to_owned() } else { String::new() };
    let task = input["task"].as_str().unwrap_or_default();
    let answer_or_null = if text.is_empty() { Value::Null } else { json!(text) };
    let said = || serde_json::from_str::<Value>(&text).map(madops_base::json::normalize_numbers).unwrap_or_default();
    if task == "decide" || decides(input) {
        let said = said();
        let chosen = said["branch"].as_str();
        let Some((branch, _)) = branches_of(input).into_iter().find(|b| chosen == Some(label(b)) || chosen == Some(&b.0)) else {
            return output(&base, json!({ "answer": answer_or_null, "reason": "The model did not choose one of the branches." }));
        };
        let reason = said["reason"].as_str().map(js_trim).filter(|r| !r.is_empty());
        return output(&base, json!({ "answer": text, "branch": branch, "reason": reason }));
    }
    if task == "extract" {
        let said = said();
        let mut values = serde_json::Map::new();
        let mut problems: Vec<String> = Vec::new();
        for field in input.get("fields").and_then(Value::as_array).into_iter().flatten() {
            let name = str_of(&field["name"]);
            match fitted(&name, field["type"].as_str().unwrap_or_default(), said.get(&name)) {
                None => {
                    values.insert(name.clone(), Value::Null);
                    problems.push(format!("{name}: {NOT_STATED}"));
                }
                Some(Fitted::Problem(problem)) => {
                    values.insert(name, Value::Null);
                    problems.push(problem);
                }
                Some(Fitted::Value(value)) => {
                    values.insert(name, value);
                }
            }
        }
        return output(&base, json!({ "answer": answer_or_null, "values": values, "problems": problems }));
    }
    if text.is_empty() {
        return output(&base, json!({ "outcome": "failed", "reason": "The model answered with something this step cannot use." }));
    }
    output(&base, json!({ "answer": text }))
}

fn ai_generate_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let task = input.get("task").and_then(Value::as_str);
    match (task, media_mode(input)) {
        (Some("media"), Some("video")) => estimate_at(price, &[(VIDEO_ITEM, video_seconds(input["media"].get("seconds").and_then(Value::as_f64)) as f64)], video_estimate()),
        (Some("media"), Some("image")) => estimate_at(price, &[(IMAGE_ITEM, 1.0)], image_estimate()),
        _ => estimate_at(price, &[(madops_base::pricing::NEON_ITEM, 1.0)], reply_estimate()),
    }
}

fn ai_generate_input() -> Schema {
    z::object([
        ("task", z::enumeration(&["summarise", "translate", "classify", "extract", "decide", "write", "agent", "media"])),
        ("prompt", z::string().max(20000).optional()),
        ("recordId", z::uuid().optional()),
        ("source", z::enumeration(&["latest-message", "latest-conversation", "record"]).optional()),
        ("text", z::string().max(20000).optional()),
        ("language", z::string().max(35).optional()),
        ("branches", z::array(z::object([("id", z::string().min(1).max(64)), ("name", z::string().max(200).optional())])).max(50).optional()),
        ("fields", z::array(z::object([("name", z::string().min(1).max(100)), ("type", z::enumeration(&["text", "number", "date", "money"]))])).max(50).optional()),
        ("answers", z::platform_field(z::uuid()).optional().describe("The message that started the run.")),
        ("memory", z::array(z::string().max(20000)).max(20).optional()),
        ("media", z::object([("mode", z::enumeration(&["image", "video", "describe"])), ("seconds", z::int().gte(1).lte(60).optional())]).optional()),
    ])
}

fn ai_generate_output() -> Schema {
    z::object([
        ("outcome", z::enumeration(&["done", "failed"])),
        ("answer", z::string().nullable()),
        ("branch", z::string().nullable()),
        ("reason", z::string().nullable()),
        ("values", z::record(z::string(), z::unknown()).nullable()),
        ("problems", z::array(z::string())),
        ("file", z::object([("id", z::string()), ("name", z::string()), ("contentType", z::string())]).nullable()),
        ("untrusted", z::array(z::string())),
        ("visitorData", z::literal(json!(true)).optional()),
        ("usage", crate::schemas::usage().nullable()),
        ("cost", z::object([("amountMicros", z::int()), ("currency", z::string())]).nullable()),
    ])
}

fn ai_generate_tool() -> Tool {
    Tool {
        name: "ai.generate",
        title: "Ask AI to do a task about a Record",
        description: "Asks AI to summarise, translate, classify, extract, decide or write about one Record, from its latest message or conversation, or the Record itself (a decision with neither \"source\" nor \"text\" reads the latest conversation and the Record); to make an image or a video for it (saved in the Record's files) or describe a file. An agent task with tools goes through live-ai-agents.run. Answers the text, the branch it chose and why, or the values it pulled out (each checked against its type, never guessed). It is what a workflow AI step acts through. Charged to the Wallet as AI, and refused when workflow AI steps are switched off.",
        input: ai_generate_input(),
        output: ai_generate_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_calls", "ai_cache", "record_files"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A model call cannot be taken back; what it cost stays charged."),
        spends: Some(Spends { estimate: Arc::new(ai_generate_estimate), reserve: None, when_refused: None, named: None }),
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
        examples: vec![
            json!({ "task": "summarise", "text": "Hi, what does the gold plan cost and can I pay monthly?" }),
            json!({ "task": "decide", "text": "can we meet on Tuesday", "branches": [{ "id": "wants-to-book", "name": "wants to book" }, { "id": "not-interested", "name": "not interested" }] }),
        ],
        includes: [&["contacts.get", "companies.get", "opportunities.get", "tasks.get", "projects.get", "settings.get", "records.files.content"][..], &WRITER_READS].concat(),
        calls: Some(Calls::Only(vec!["records.files.upload"])),
        handler: handler(ai_generate),
        ..Tool::default()
    }
}

pub fn generate_tools() -> Vec<Tool> {
    vec![ai_generate_tool()]
}
