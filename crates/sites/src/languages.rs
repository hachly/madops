// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::json::JsonObject;
use serde_json::{Map, Value, json};

use crate::format::{Files, content_file_of, content_of, content_path, keys, page_file_schema, page_of, write_json};
use crate::jsjson::js_parse;

const TRANSLATED: [&str; 7] = ["text", "title", "label", "alt", "src", "message", "html"];

pub fn texts_of(body: &[Value], base: &str) -> JsonObject {
    let mut out = JsonObject::new();
    for (i, node) in body.iter().enumerate() {
        let at = format!("{base}.{i}");
        if let Some(Value::Object(props)) = node.get("props") {
            for name in keys(props) {
                if TRANSLATED.contains(&name.as_str())
                    && let Some(Value::String(value)) = props.get(&name)
                {
                    out.insert(format!("{at}.{name}"), Value::String(value.clone()));
                }
            }
        }
        let children = node.get("children").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        for (key, value) in texts_of(children, &format!("{at}.children")) {
            out.insert(key, value);
        }
    }
    out
}

pub fn translated_body(body: &[Value], texts: &JsonObject, base: &str) -> Vec<Value> {
    body.iter()
        .enumerate()
        .map(|(i, node)| {
            let at = format!("{base}.{i}");
            let Value::Object(node_map) = node else { return node.clone() };
            let mut out = node_map.clone();
            if let Some(props) = node_map.get("props").filter(|p| madops_base::js::truthy(p)) {
                let mut props = props.as_object().cloned().unwrap_or_default();
                for name in keys(&props) {
                    if let Some(text) = texts.get(&format!("{at}.{name}")) {
                        props.insert(name, text.clone());
                    }
                }
                out.insert("props".into(), Value::Object(props));
            }
            if let Some(children) = node_map.get("children").filter(|c| madops_base::js::truthy(c)) {
                let children = children.as_array().map_or(&[][..], Vec::as_slice);
                out.insert("children".into(), Value::Array(translated_body(children, texts, &format!("{at}.children"))));
            }
            Value::Object(out)
        })
        .collect()
}

pub fn translate(files: &Files, page_id: &str, language: &str, document: Option<&[Value]>, seo: Option<&JsonObject>) -> Files {
    let page = page_of(files, page_id);
    let current = content_of(files, language, page_id).unwrap_or_else(|| json!({}));
    let mut texts = current.get("texts").and_then(Value::as_object).cloned().unwrap_or_default();
    if let (Some(document), Some(page)) = (document, page.as_ref()) {
        let base = texts_of(page.get("body").and_then(Value::as_array).map_or(&[][..], Vec::as_slice), "body");
        for (key, value) in texts_of(document, "body") {
            if base.get(&key) != Some(&value) {
                texts.insert(key, value);
            } else {
                texts.shift_remove(&key);
            }
        }
    }
    let mut next = Map::new();
    next.insert("texts".into(), Value::Object(texts));
    let current_seo = current.get("seo").filter(|s| madops_base::js::truthy(s));
    if seo.is_some() || current_seo.is_some() {
        let mut merged = current_seo.and_then(Value::as_object).cloned().unwrap_or_default();
        for (key, value) in seo.into_iter().flatten() {
            merged.insert(key.clone(), value.clone());
        }
        next.insert("seo".into(), Value::Object(merged));
    }
    let mut out = files.clone();
    out.insert(content_path(language, page_id), Value::String(write_json(&Value::Object(next))));
    out
}

pub fn content_from_pages(files: &Files) -> Files {
    let mut out: Option<Files> = None;
    for path in keys(files) {
        let Some((_, page_id)) = content_file_of(&path) else { continue };
        let Some(text) = files.get(&path).and_then(Value::as_str) else { continue };
        let Ok(value) = js_parse(text) else { continue };
        if !value.is_object() || !value.get("body").is_some_and(Value::is_array) {
            continue;
        }
        let document = page_file_schema().parse(&value);
        let page = page_of(files, &page_id);
        let (Ok(document), Some(page)) = (document, page) else { continue };
        let base = texts_of(page.get("body").and_then(Value::as_array).map_or(&[][..], Vec::as_slice), "body");
        let mut texts = JsonObject::new();
        for (key, translated) in texts_of(document.get("body").and_then(Value::as_array).map_or(&[][..], Vec::as_slice), "body") {
            if base.get(&key) != Some(&translated) {
                texts.insert(key, translated);
            }
        }
        let mut content = Map::new();
        content.insert("texts".into(), Value::Object(texts));
        if let Some(seo) = document.get("seo").filter(|s| madops_base::js::truthy(s)) {
            content.insert("seo".into(), seo.clone());
        }
        out.get_or_insert_with(|| files.clone()).insert(path, Value::String(write_json(&Value::Object(content))));
    }
    out.unwrap_or_else(|| files.clone())
}
