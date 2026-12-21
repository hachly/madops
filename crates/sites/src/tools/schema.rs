// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::Module;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, db_of, place_of, record_tool};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use regex::Regex;
use serde_json::{Value, json};

use crate::ai_draft::{DRAFT, ModelAsk, ask_model, suggestion_of, unfenced};
use crate::deps::{deps, now_iso};
use crate::format::{Problem, page_of, page_path, write_json};
use crate::jsjson::js_parse;
use crate::json5::syntax_error_at;
use crate::languages::texts_of;
use crate::save::{SaveOptions, refuse, save_files};
use crate::store::{LoadOptions, MODULE, ProjectRow, require_project};

pub const SCHEMA_TYPES: [&str; 6] = ["Organization", "LocalBusiness", "Product", "Article", "Event", "FAQPage"];

static POSITION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"position (\d+)").expect("position"));

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn json_problem(text: &str) -> Option<String> {
    let message = js_parse(text).err()?;
    if let Some(said) = POSITION.captures(&message).and_then(|c| c.get(1)) {
        let at = js::number(said.as_str());
        let before = js::slice(text, 0, Some(at as i64));
        let lines: Vec<&str> = before.split('\n').collect();
        let last = lines.last().map_or(0, |l| units(l).len());
        return Some(format!("position {} (line {}, column {})", madops_base::json::js_number(at), lines.len(), last + 1));
    }
    if let Some((line, column)) = syntax_error_at(text) {
        let lines: Vec<&str> = text.split('\n').collect();
        let skipped: i64 = lines.iter().take((line - 1).max(0) as usize).map(|l| units(l).len() as i64 + 1).sum();
        return Some(format!("position {} (line {line}, column {column})", skipped + column - 1));
    }
    Some(format!("position {} (it is not plain JSON)", units(text).len()))
}

static PROPERTY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(@(context|type|id|graph)|[A-Za-z][A-Za-z0-9]*)$").expect("property"));
static TYPE_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Za-z0-9]*$").expect("type name"));
static CONTEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://schema\.org/?$").expect("context"));

fn in_at(at: &str) -> String {
    if at.is_empty() { String::new() } else { format!(" in {at}") }
}

fn vocabulary_problem(value: &Value, at: &str) -> Option<String> {
    match value {
        Value::Array(items) => items.iter().enumerate().find_map(|(i, item)| vocabulary_problem(item, &format!("{at}[{i}]"))),
        Value::Object(object) => {
            for (key, inner) in object {
                if !PROPERTY.is_match(key) {
                    return Some(format!("\"{key}\"{} is not a schema.org property name.", in_at(at)));
                }
                let named = matches!(inner, Value::String(t) if TYPE_NAME.is_match(t)) || matches!(inner, Value::Array(items) if items.iter().all(Value::is_string));
                if key == "@type" && !named {
                    return Some(format!("\"@type\"{} names a schema.org type, such as LocalBusiness.", in_at(at)));
                }
                if key == "@context" && !matches!(inner, Value::String(t) if CONTEXT.is_match(t)) {
                    return Some(format!("\"@context\"{} is https://schema.org.", in_at(at)));
                }
                let next = if at.is_empty() { key.clone() } else { format!("{at}.{key}") };
                if let Some(problem) = vocabulary_problem(inner, &next) {
                    return Some(problem);
                }
            }
            None
        }
        _ => None,
    }
}

pub fn markup_of(text: &str, path: &str) -> Result<Vec<Value>, Error> {
    if let Some(problem) = json_problem(text) {
        return Err(refuse(&[Problem::new(path, format!("The markup is not valid JSON at {problem}."))]));
    }
    let parsed = js_parse(text).map_err(Error::other)?;
    let items = match parsed {
        Value::Array(items) => items,
        other => vec![other],
    };
    if items.is_empty() || items.iter().any(|item| !item.is_object()) {
        return Err(refuse(&[Problem::new(path, "The markup is a JSON-LD object, or a list of them, each with its \"@type\".")]));
    }
    let many = items.len() > 1;
    for (i, item) in items.iter().enumerate() {
        let named = format!("object {}", i + 1);
        if !matches!(item.get("@type"), Some(Value::String(_) | Value::Array(_))) {
            return Err(refuse(&[Problem::new(path, format!("The markup's {} has no \"@type\", such as LocalBusiness.", if many { named.as_str() } else { "object" }))]));
        }
        if let Some(wrong) = vocabulary_problem(item, if many { &named } else { "" }) {
            return Err(refuse(&[Problem::new(path, wrong)]));
        }
    }
    Ok(items
        .into_iter()
        .map(|item| {
            let mut out = serde_json::Map::new();
            out.insert("@context".into(), json!("https://schema.org"));
            if let Value::Object(fields) = item {
                for (key, value) in fields {
                    out.insert(key, value);
                }
            }
            Value::Object(out)
        })
        .collect())
}

async fn set_markup(ctx: &Ctx, row: &ProjectRow, page_id: &str, markup: Option<&[Value]>, summary: String) -> Result<ProjectRow, Error> {
    let all = deps(ctx)?;
    let Some(page) = page_of(&row.files, page_id) else { return Err(refuse(&[Problem::new("pageId", "This project has no such page.")])) };
    let mut next = page.as_object().cloned().unwrap_or_default();
    match markup {
        None => {
            next.shift_remove("schema");
        }
        Some(markup) => {
            next.insert("schema".into(), Value::Array(markup.to_vec()));
        }
    }
    let mut files = row.files.clone();
    files.insert(page_path(page_id), Value::String(write_json(&Value::Object(next))));
    let db = db_of(ctx)?;
    save_files(ctx, &all.renderer, db, &place_of(&ctx.tenant)?, row, &files, &now_iso(ctx), SaveOptions { summary, ..SaveOptions::default() }).await
}

async fn load(ctx: &Ctx, input: &Value) -> Result<ProjectRow, Error> {
    require_project(db_of(ctx)?, &place_of(&ctx.tenant)?, input["projectId"].as_str().unwrap_or(""), &now_iso(ctx), LoadOptions { lock: true, trash: false }).await
}

async fn set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let markup = markup_of(input["markup"].as_str().unwrap_or(""), "markup")?;
    let row = load(&ctx, &input).await?;
    let page_id = input["pageId"].as_str().unwrap_or("");
    let saved = set_markup(&ctx, &row, page_id, Some(&markup), "Set the structured data of a page".to_owned()).await?;
    Ok(json!({ "pageId": page_id, "markup": markup, "version": saved.draft_version }))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = load(&ctx, &input).await?;
    let page_id = input["pageId"].as_str().unwrap_or("");
    let saved = set_markup(&ctx, &row, page_id, None, "Removed the structured data of a page".to_owned()).await?;
    Ok(json!({ "pageId": page_id, "version": saved.draft_version }))
}

async fn generate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = load(&ctx, &input).await?;
    let page_id = input["pageId"].as_str().unwrap_or("");
    let Some(page) = page_of(&row.files, page_id) else { return Err(refuse(&[Problem::new("pageId", "This project has no such page.")])) };
    let body = page.get("body").and_then(Value::as_array).cloned().unwrap_or_default();
    let texts: Vec<String> = texts_of(&body, "body").values().map(|v| v.as_str().unwrap_or("").to_owned()).collect();
    let words = js::slice(&texts.join("\n"), 0, Some(20_000));
    if js::trim(&words).is_empty() {
        return Err(refuse(&[Problem::new("pageId", "This page has no text to draft markup from yet.")]));
    }
    let kind = input["type"].as_str().unwrap_or("");
    let brief = [
        format!("Write schema.org structured data of type {kind} as JSON-LD for this web page of {}.", row.name),
        "Use only facts the page states. Answer with the JSON alone: no code fences and no words around it.".to_owned(),
        String::new(),
        "The page:".to_owned(),
        words,
    ]
    .join("\n");
    let answer = ask_model(&ctx, &ModelAsk { brief, ..ModelAsk::default() }).await?;
    let markup = markup_of(&unfenced(suggestion_of(&answer)), "type")?;
    set_markup(&ctx, &row, page_id, Some(&markup), format!("Drafted {kind} structured data for a page")).await?;
    let cost = answer.get("usage").and_then(|u| u.get("cost")).filter(|c| !c.is_null()).cloned().unwrap_or_else(|| json!({ "amountMicros": 0, "currency": "USD" }));
    Ok(json!({ "pageId": page_id, "markup": markup, "cost": cost }))
}

fn out() -> Schema {
    z::object([("pageId", ID.clone()), ("markup", z::array(z::record(z::string(), z::unknown()))), ("version", z::number().int())])
}

pub fn tools() -> Vec<Tool> {
    let edit = || Permission { module: MODULE, action: RoleAction::Edit };
    vec![
        record_tool(Tool {
            name: "sites.schema.set",
            title: "Set a page's structured data",
            description: "Sets a page's structured data: schema.org markup as JSON-LD text (one object or a list, each with its @type, such as LocalBusiness, Product, Article, Event or FAQPage). It is checked as JSON, naming the position of an error, and as the vocabulary's shape, naming the property; the published page carries it for search engines.",
            input: z::object([("projectId", ID.clone()), ("pageId", ID.clone()), ("markup", z::string().max(100_000))]),
            output: out(),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            examples: vec![json!({ "projectId": EXAMPLE_ID, "pageId": EXAMPLE_ID, "markup": "{\"@context\":\"https://schema.org\",\"@type\":\"LocalBusiness\",\"name\":\"Acme Plumbing\"}" })],
            handler: handler(set),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.schema.delete",
            title: "Remove a page's structured data",
            description: "Removes a page's structured data from the draft; the published page drops it when published again. Undo brings it back.",
            input: z::object([("projectId", ID.clone()), ("pageId", ID.clone())]),
            output: z::object([("pageId", ID.clone()), ("version", z::number().int())]),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            examples: vec![json!({ "projectId": EXAMPLE_ID, "pageId": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.schema.generate",
            title: "Draft a page's structured data with AI",
            description: "Drafts schema.org markup of a type (Organization, LocalBusiness, Product, Article, Event or FAQPage) from the page's own text with AI, charged to the Wallet, and puts it on the draft page, checked as sites.schema.set checks it. Review it in a preview before publishing.",
            input: z::object([("projectId", ID.clone()), ("pageId", ID.clone()), ("type", z::enumeration(&SCHEMA_TYPES))]),
            output: z::object([("pageId", ID.clone()), ("markup", z::array(z::record(z::string(), z::unknown()))), ("cost", z::object([("amountMicros", z::number().int()), ("currency", z::string())]))]),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            includes: vec![DRAFT],
            examples: vec![json!({ "projectId": EXAMPLE_ID, "pageId": EXAMPLE_ID, "type": "FAQPage" })],
            handler: handler(generate),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
