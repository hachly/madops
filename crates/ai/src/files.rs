// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Caller, Ctx};
use madops_base::error::Error;
use madops_base::js::node_base64;
use madops_base::record::invalid;
use madops_base::shared::js::to_lower;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::assistant::shapes::ASSISTANT_FILE_LIMIT_BYTES;
use crate::ports::ModelFile;
use crate::shapes::{called, js_trim};

pub const OPEN_FILE: &str = "ai.files.open";
pub const MOST_FILES: usize = 30;

const WORDS: [&str; 6] = ["application/json", "application/xml", "application/csv", "application/rtf", "application/x-ndjson", "image/svg+xml"];

fn office_type(ending: &str) -> Option<&'static str> {
    Some(match ending {
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "doc" => "application/msword",
        "xls" => "application/vnd.ms-excel",
        "ppt" => "application/vnd.ms-powerpoint",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        _ => return None,
    })
}

pub fn is_office(content_type: &str) -> bool {
    ["application/vnd.openxmlformats-officedocument.", "application/vnd.oasis.opendocument.", "application/vnd.ms-", "application/msword"].iter().any(|start| content_type.starts_with(start))
}

pub fn read_as(name: &str, content_type: &str) -> Option<String> {
    let given = to_lower(js_trim(content_type.split(';').next().unwrap_or_default()));
    let name = to_lower(name);
    let ending = name.rsplit_once('.').map_or("", |(_, ending)| ending);
    if given == "application/pdf" || ending == "pdf" {
        return Some("application/pdf".into());
    }
    if WORDS.contains(&given.as_str()) || ["md", "txt", "csv", "json", "xml", "htm", "html"].contains(&ending) {
        return Some("text/plain".into());
    }
    if is_office(&given) || ["text/", "image/", "audio/", "video/"].iter().any(|start| given.starts_with(start)) {
        return Some(given);
    }
    let by_name = match ending {
        "png" | "webp" | "gif" | "heic" | "heif" | "avif" | "bmp" => format!("image/{ending}"),
        "jpg" | "jpeg" => "image/jpeg".into(),
        "mp3" => "audio/mpeg".into(),
        "m4a" => "audio/mp4".into(),
        "wav" | "ogg" | "aac" | "flac" | "opus" => format!("audio/{ending}"),
        "mp4" | "webm" => format!("video/{ending}"),
        "mov" => "video/quicktime".into(),
        _ => office_type(ending)?.into(),
    };
    Some(by_name)
}

pub fn readable(name: &str, content_type: &str) -> bool {
    read_as(name, content_type).is_some()
}

pub fn unreadable(name: &str) -> String {
    format!("The AI can't read {name}. It reads PDFs, text, Word, Excel and PowerPoint files, pictures, audio and video.")
}

pub fn given(name: &str, content_type: &str, content_base64: &str) -> Option<ModelFile> {
    Some(ModelFile { name: Some(name.to_owned()), content_type: read_as(name, content_type)?, content_base64: content_base64.to_owned() })
}

pub fn as_words(file: &ModelFile) -> Option<Value> {
    let text = file.content_type.starts_with("text/").then(|| node_base64(&file.content_base64))?;
    Some(json!({ "file": file.name.as_deref().unwrap_or("text"), "text": String::from_utf8_lossy(&text) }))
}

const CONTENT: [&str; 2] = ["contentBase64", "csv"];

pub fn content_by_name(schema: &mut Value) {
    match schema {
        Value::Object(map) => {
            for key in CONTENT {
                if let Some(field) = map.get_mut("properties").and_then(|p| p.get_mut(key)?.as_object_mut()) {
                    field.insert("description".into(), json!("To send a file of this chat, its name, such as prices.csv: the whole file goes. Otherwise the content itself."));
                }
            }
            map.values_mut().for_each(content_by_name);
        }
        Value::Array(list) => list.iter_mut().for_each(content_by_name),
        _ => {}
    }
}

pub fn filled_in(input: &mut Value, files: &[&ModelFile]) -> Result<(), String> {
    match input {
        Value::Object(map) => map.iter_mut().try_for_each(|(key, value)| match value.as_str().filter(|_| CONTENT.contains(&key.as_str())) {
            Some(name) => {
                if let Some(file) = files.iter().rev().find(|f| f.name.as_deref() == Some(js_trim(name))) {
                    *value = if key == "csv" { json!(String::from_utf8_lossy(&node_base64(&file.content_base64))) } else { json!(file.content_base64) };
                } else if name.contains('.') && !name.contains([',', '\n']) {
                    let held: Vec<&str> = files.iter().filter_map(|f| f.name.as_deref()).collect();
                    return Err(format!("There is no file {name} in this chat, so nothing was done.{}", if held.is_empty() { String::new() } else { format!(" It has {}.", held.join(", ")) }));
                }
                Ok(())
            }
            None => filled_in(value, files),
        }),
        Value::Array(list) => list.iter_mut().try_for_each(|value| filled_in(value, files)),
        _ => Ok(()),
    }
}

pub fn taken_out(tool: &str, data: &mut Value, files: &mut Vec<ModelFile>) {
    if tool != OPEN_FILE {
        return;
    }
    let Ok(file) = serde_json::from_value::<ModelFile>(data.take()) else { return };
    *data = json!({ "fileNames": [file.name], "note": "The file can be read until this work ends. After that it has to be opened again." });
    files.retain(|f| *f != file);
    files.push(file);
    if files.len() > MOST_FILES {
        files.remove(0);
    }
}

pub fn opened_in<'a>(answers: impl Iterator<Item = &'a str>) -> Vec<Value> {
    let calls = answers.filter_map(|said| serde_json::from_str::<Vec<Value>>(said).ok()).flatten();
    calls.filter(|call| call["tool"] == OPEN_FILE).map(|call| call["input"].clone()).collect()
}

pub async fn check_files(ctx: &Ctx, ids: &[String], before: &Value) -> Result<(), Error> {
    let had = |id: &str| before.as_array().is_some_and(|b| b.iter().any(|b| b == id));
    let fresh: Vec<&str> = ids.iter().map(String::as_str).filter(|id| !had(id)).collect();
    let found = library_files(&ctx.tools(), &fresh).await?;
    for id in fresh {
        let path = format!("fileIds.{}", ids.iter().position(|i| i == id).unwrap_or_default());
        let Some(file) = found.iter().find(|f| f["id"] == id) else {
            return Err(invalid(path, "That file is not in the media library, or you may not open it.").into());
        };
        openable(file).map_err(|why| invalid(path, why))?;
    }
    Ok(())
}

pub fn openable(file: &Value) -> Result<(), String> {
    let name = file["name"].as_str().unwrap_or_default();
    if !readable(name, file["contentType"].as_str().unwrap_or_default()) {
        return Err(unreadable(name));
    }
    if file["size"].as_f64().unwrap_or_default() > ASSISTANT_FILE_LIMIT_BYTES {
        return Err(format!("{name} is above the 25 MB limit for a file the AI reads."));
    }
    Ok(())
}

async fn ai_files_open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let file = called(&ctx, "media.files.content", json!({ "id": input["id"] })).await?;
    openable(&file).map_err(|why| invalid("id", why))?;
    Ok(json!(given(file["name"].as_str().unwrap_or_default(), file["contentType"].as_str().unwrap_or_default(), file["contentBase64"].as_str().unwrap_or_default())))
}

pub fn open_file_tool() -> Tool {
    Tool {
        name: OPEN_FILE,
        title: "Open a file to read it",
        description: "Opens one file of the media library so that the AI can read it: a PDF, a document, a picture, a recording or a video, of at most 25 MB.",
        input: z::object([("id", z::uuid())]),
        output: z::object([("name", z::string()), ("contentType", z::string()), ("contentBase64", z::string())]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "media", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Reading a file keeps nothing.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(ai_files_open),
        ..Tool::default()
    }
}

pub async fn project_files(tools: &Caller, ids: &Value) -> Result<Option<String>, Error> {
    let ids: Vec<&str> = ids.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if ids.is_empty() {
        return Ok(None);
    }
    let found = library_files(tools, &ids).await?;
    let names: Vec<String> = found.iter().map(|f| format!("\n- \"{}\" (id {})", f["name"].as_str().unwrap_or_default(), f["id"].as_str().unwrap_or_default())).collect();
    let closed = match ids.len() - found.len() {
        0 => String::new(),
        n => format!("\n- {n} more that are deleted, or that this User may not open"),
    };
    Ok(Some(format!("The project's files. Open one with {OPEN_FILE} whenever it may hold what the User asks about:{}{closed}", names.concat())))
}

pub async fn library_files(tools: &Caller, ids: &[&str]) -> Result<Vec<Value>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(match tools.call("media.files.list", json!({ "ids": ids })).await? {
        CallResult::Ok { data, .. } => {
            let files = data["files"].as_array().cloned().unwrap_or_default();
            ids.iter().filter_map(|id| files.iter().find(|f| f["id"] == **id).cloned()).collect()
        }
        CallResult::Err(_) => Vec::new(),
    })
}
