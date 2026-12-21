// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::Module;
use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, db_of, place_of, record_tool};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::deps::{deps, now_iso, project_out};
use crate::format::{Problem, SITE_FILE, site_of, write_json};
use crate::save::{SaveOptions, refuse, save_files};
use crate::schemas::project;
use crate::store::{LoadOptions, MODULE, require_project};

pub const LANGUAGE_CODES: [&str; 48] = [
    "ar", "bg", "bn", "ca", "cs", "cy", "da", "de", "el", "en", "es", "et", "fa", "fi", "fil", "fr", "ga", "he", "hi", "hr", "hu", "id", "is", "it", "ja", "ko", "lt", "lv", "ms", "mt", "nb", "nl", "pl", "pt", "ro", "ru",
    "sk", "sl", "sr", "sv", "sw", "ta", "th", "tr", "uk", "ur", "vi", "zh",
];

static DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "Adds a language (an ISO 639-1 code: {}) to a project: each page can then hold its text in it (sites.pages.update with language), served under /<code>/ with the default language's text wherever a part is not translated yet, and each page names its other languages for search engines and in its language switcher. Adding one it has changes nothing.",
        LANGUAGE_CODES.join(", ")
    )
});

async fn add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let given = input["language"].as_str().unwrap_or("");
    let code = js::to_lower(given);
    if !LANGUAGE_CODES.contains(&code.as_str()) {
        return Err(refuse(&[Problem::new("language", format!("There is no language \"{given}\" to add. The codes are: {}.", LANGUAGE_CODES.join(", ")))]));
    }
    let row = require_project(db, &place, input["projectId"].as_str().unwrap_or(""), &now, LoadOptions { lock: true, trash: false }).await?;
    let site = site_of(&row.files);
    let languages = &site["languages"];
    let others: Vec<Value> = languages["others"].as_array().cloned().unwrap_or_default();
    if languages["default"].as_str() == Some(code.as_str()) || others.iter().any(|o| o.as_str() == Some(code.as_str())) {
        return Ok(kept(&ctx, project_out(&all, &row).await?));
    }
    let mut next = site.clone();
    let mut more = others;
    more.push(json!(code));
    next["languages"]["others"] = Value::Array(more);
    let mut files = row.files.clone();
    files.insert(SITE_FILE.to_owned(), Value::String(write_json(&next)));
    let saved = save_files(
        &ctx,
        &all.renderer,
        db,
        &place,
        &row,
        &files,
        &now,
        SaveOptions { summary: format!("Added the language {code}"), expected_version: input.get("expectedVersion").and_then(Value::as_i64), ..SaveOptions::default() },
    )
    .await?;
    project_out(&all, &saved).await
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "sites.languages.add",
        title: "Add a language to a project",
        description: DESCRIPTION.as_str(),
        input: z::object([("projectId", ID.clone()), ("language", z::string().trim().max(10)), ("expectedVersion", z::number().int().positive().optional())]),
        output: project(),
        tables: vec!["sites_projects", "sites_versions"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "projectId": EXAMPLE_ID, "language": "fr" })],
        handler: handler(add),
        ..Tool::default()
    })]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
