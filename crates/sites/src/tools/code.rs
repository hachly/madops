// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Module;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, db_of, place_of, record_tool};
use madops_base::shared::css::scoped_css_problem;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::deps::{deps, now_iso, project_out};
use crate::format::{Problem, SCRIPT_PURPOSES, SITE_FILE, page_of, page_path, site_of, write_json};
use crate::save::{SaveOptions, refuse, save_files};
use crate::schemas::project;
use crate::store::{LoadOptions, MODULE, require_project};

fn script_in() -> Schema {
    z::object([
        ("name", z::string().trim().min(1).max(120)),
        ("placement", z::enumeration(&["head", "body"])),
        ("code", z::string()),
        ("purpose", z::enumeration(&SCRIPT_PURPOSES).nullable().optional()),
        ("tracking", z::boolean().optional()),
    ])
}

fn script_out_schema() -> Schema {
    z::object([("name", z::string()), ("placement", z::enumeration(&["head", "body"])), ("code", z::string()), ("purpose", z::enumeration(&SCRIPT_PURPOSES).nullable()), ("tracking", z::boolean())])
}

fn script_out(s: &Value) -> Value {
    json!({
        "name": s.get("name").cloned().unwrap_or(Value::Null),
        "placement": s.get("placement").cloned().unwrap_or(Value::Null),
        "code": s.get("code").cloned().unwrap_or(Value::Null),
        "purpose": s.get("purpose").cloned().unwrap_or(Value::Null),
        "tracking": s.get("tracking") == Some(&Value::Bool(true)),
    })
}

fn code_out(code: &Map<String, Value>) -> (Value, Value) {
    let css = code.get("css").and_then(Value::as_str).unwrap_or("").to_owned();
    let scripts: Vec<Value> = code.get("scripts").and_then(Value::as_array).map(|s| s.iter().map(script_out).collect()).unwrap_or_default();
    (json!(css), Value::Array(scripts))
}

fn no_page() -> Error {
    refuse(&[Problem::new("pageId", "This project has no such page.")])
}

fn apply(input: &Value, code: &Map<String, Value>) -> Map<String, Value> {
    let mut next = code.clone();
    if let Some(css) = input.get("css").and_then(Value::as_str) {
        if css.is_empty() {
            next.shift_remove("css");
        } else {
            next.insert("css".into(), json!(css));
        }
    }
    if let Some(given) = input.get("scripts").and_then(Value::as_array) {
        let scripts: Vec<Value> = given
            .iter()
            .map(|s| {
                let mut out = Map::new();
                out.insert("name".into(), s.get("name").cloned().unwrap_or(Value::Null));
                out.insert("placement".into(), s.get("placement").cloned().unwrap_or(Value::Null));
                out.insert("code".into(), s.get("code").cloned().unwrap_or(Value::Null));
                out.insert("purpose".into(), s.get("purpose").cloned().unwrap_or(Value::Null));
                if let Some(tracking) = s.get("tracking") {
                    out.insert("tracking".into(), tracking.clone());
                }
                Value::Object(out)
            })
            .collect();
        if scripts.is_empty() {
            next.shift_remove("scripts");
        } else {
            next.insert("scripts".into(), Value::Array(scripts));
        }
    }
    next
}

fn map(problem: Problem) -> Problem {
    match problem.path.find("#code.") {
        None => problem,
        Some(at) => Problem::new(&problem.path[at + "#code.".len()..], problem.message),
    }
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, input["projectId"].as_str().unwrap_or(""), &now, LoadOptions { lock: true, trash: false }).await?;
    if let Some(css) = input.get("css").and_then(Value::as_str)
        && let Some(problem) = scoped_css_problem(css)
    {
        return Err(refuse(&[Problem::new("css", format!("The CSS cannot be read: {problem}."))]));
    }
    let page_id = input.get("pageId").and_then(Value::as_str);
    let mut files = row.files.clone();
    let code = match page_id {
        None => {
            let site = site_of(&row.files);
            let code = apply(&input, site.get("code").and_then(Value::as_object).unwrap_or(&Map::new()));
            let mut next = site.as_object().cloned().unwrap_or_default();
            next.insert("code".into(), Value::Object(code.clone()));
            files.insert(SITE_FILE.to_owned(), Value::String(write_json(&Value::Object(next))));
            code
        }
        Some(id) => {
            let Some(page) = page_of(&row.files, id) else { return Err(no_page()) };
            let code = apply(&input, page.get("code").and_then(Value::as_object).unwrap_or(&Map::new()));
            let mut rest = page.as_object().cloned().unwrap_or_default();
            rest.shift_remove("code");
            if !code.is_empty() {
                rest.insert("code".into(), Value::Object(code.clone()));
            }
            files.insert(page_path(id), Value::String(write_json(&Value::Object(rest))));
            code
        }
    };
    let summary = if page_id.is_some_and(|p| !p.is_empty()) { "Changed the custom code of a page" } else { "Changed the custom code" };
    let saved = save_files(
        &ctx,
        &all.renderer,
        db,
        &place,
        &row,
        &files,
        &now,
        SaveOptions { summary: summary.to_owned(), map: Some(&map), expected_version: input.get("expectedVersion").and_then(Value::as_i64), ..SaveOptions::default() },
    )
    .await?;
    let (css, scripts) = code_out(&code);
    Ok(json!({ "project": project_out(&all, &saved).await?, "css": css, "scripts": scripts }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = require_project(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["projectId"].as_str().unwrap_or(""), &now_iso(&ctx), LoadOptions::default()).await?;
    let mut code = site_of(&row.files).get("code").and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(id) = input.get("pageId").and_then(Value::as_str) {
        let Some(page) = page_of(&row.files, id) else { return Err(no_page()) };
        code = page.get("code").and_then(Value::as_object).cloned().unwrap_or_default();
    }
    let (css, scripts) = code_out(&code);
    Ok(json!({ "css": css, "scripts": scripts }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "sites.code.update",
            title: "Change a project's custom code",
            description: "Sets custom CSS and scripts for one page (pageId) or the whole project: each script runs in the head or at the end of the body, with its purpose (necessary, preferences, analytics or marketing) for the consent banner, and whether it tracks visitors. What is left out stays as it is. Custom code runs only on the published site and in the sandboxed preview, never in the editor or the app; publish to put it live. Each change is a new version, undone as one.",
            input: z::object([
                ("projectId", ID.clone()),
                ("pageId", ID.clone().nullable().optional()),
                ("css", z::string().optional()),
                ("scripts", z::array(script_in()).max(50).optional()),
                ("expectedVersion", z::number().int().positive().optional()),
            ]),
            output: z::object([("project", project()), ("css", z::string()), ("scripts", z::array(script_out_schema()))]),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![
                json!({ "projectId": EXAMPLE_ID, "css": ".site-footer { display: none; }" }),
                json!({ "projectId": EXAMPLE_ID, "scripts": [{ "name": "Analytics", "placement": "head", "code": "console.log(\"hi\")", "purpose": "analytics", "tracking": true }] }),
            ],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.code.get",
            title: "Read a project's custom code",
            description: "The custom CSS and scripts of a project's draft (or one page of it: pageId), each script with where it runs, its purpose for the consent banner and whether it tracks visitors, as sites.code.update sets them.",
            input: z::object([("projectId", ID.clone()), ("pageId", ID.clone().optional())]),
            output: z::object([("css", z::string()), ("scripts", z::array(script_out_schema()))]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
