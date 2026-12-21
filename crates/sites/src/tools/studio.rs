// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::json::stringify;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, not_found, place_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use madops_base::Module;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::ai_draft::DRAFT;
use crate::deps::{deps, now_iso, project_out};
use crate::format::{Problem, page_of};
use crate::import::import_page;
use crate::save::refuse;
use crate::schemas::project;
use crate::seo_site::business_data;
use crate::store::{LoadOptions, MODULE, require_project};
use crate::studio::StudioAnswer;
use crate::studio_run::{AskOptions, AskedBy, HistoryLine, StudioState, apply_studio, is_studio, judge_studio, prepare_studio, run_studio, stale_version, studio_progress};
use crate::tools::editor::{check_locks, project_of_input};
use crate::tools::generate::{GenerationRow, end_studio_run, generation_out, require_generation, start_studio_run};

static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?-u:\b)(?i-u:https?)://[^\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}<>"')]+"#).expect("address"));
const REQUEST_MODEL_MS: i64 = 25_000;
const STEP_TOOL: &str = "sites.generations.step";

fn run_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("status", z::enumeration(&["running", "done", "failed", "discarded"])),
        ("doing", z::string()),
        ("since", z::string().nullable()),
        ("error", z::string().nullable()),
    ])
}

fn out_schema() -> Schema {
    z::object([
        ("reply", z::string()),
        ("question", z::object([("text", z::string()), ("options", z::array(z::string()))]).nullable()),
        ("missing", z::array(z::string())),
        ("changes", z::array(z::object([("path", z::string()), ("label", z::string())]))),
        ("before", z::number().int()),
        ("project", project()),
        ("run", run_schema().nullable()),
    ])
}

fn run_out() -> Schema {
    z::object([("run", run_schema()), ("result", out_schema().omit(&["project", "run"]).nullable())])
}

fn run_of(row: &GenerationRow) -> Result<Value, Error> {
    let out = generation_out(row, None)?;
    let since = match studio_state_of(row) {
        Some(state) if row.status == "running" => studio_progress(&state).since,
        _ => None,
    };
    Ok(json!({ "id": row.id, "status": row.status, "doing": out.get("doing").cloned().unwrap_or(Value::Null), "since": since, "error": row.error }))
}

fn studio_state_of(row: &GenerationRow) -> Option<StudioState> {
    if !is_studio(&row.state) {
        return None;
    }
    serde_json::from_value(row.state.clone()).ok()
}

fn result_of(row: &GenerationRow) -> Value {
    row.state.get("result").cloned().unwrap_or(Value::Null)
}

fn edit() -> Permission {
    Permission { module: MODULE, action: RoleAction::Edit }
}

fn text(input: &Value, key: &str) -> String {
    input.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn strings(input: &Value, key: &str) -> Vec<String> {
    input.get(key).and_then(Value::as_array).map(|list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

async fn ask(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let db = db_of(&ctx)?;
    let project_id = text(&input, "projectId");
    let page_id = text(&input, "pageId");
    let version = input.get("version").and_then(Value::as_i64).unwrap_or(0);
    let request = text(&input, "request");
    let read = require_project(db, &place, &project_id, &now, LoadOptions::default()).await?;
    if read.draft_version != version {
        return Err(stale_version(&format!("The Site changed since this page was opened (it is at version {}): reload it and ask again.", read.draft_version)));
    }
    let Some(page) = page_of(&read.files, &page_id) else {
        return Err(refuse(&[Problem { path: "pageId".to_owned(), message: "This Site has no such page.".to_owned() }]));
    };
    check_locks(&ctx, db, &place, &read.id, std::slice::from_ref(&page_id), &now, None).await?;
    let reference = match ADDRESS.find(&request).map(|m| m.as_str().to_owned()) {
        None => None,
        Some(address) => Some(match import_page(&ctx, &address).await? {
            Ok((_, pages)) => {
                let shown: Vec<Value> = pages
                    .iter()
                    .map(|p| {
                        let mut one = Map::new();
                        one.insert("name".into(), json!(p.name));
                        if let Some(body) = p.file.get("body") {
                            one.insert("body".into(), body.clone());
                        }
                        Value::Object(one)
                    })
                    .collect();
                stringify(&Value::Array(shown))
            }
            Err(problem) => format!("(The page could not be read: {problem})"),
        }),
    };
    let client = if place.sub_account_id.is_empty() { None } else { Some(ctx.tools().call("clients.get", json!({ "id": place.sub_account_id })).await?) };
    let business = match client {
        Some(CallResult::Ok { data: client, .. }) => {
            let hours = match ctx.tools().call("settings.business-hours.get", json!({})).await? {
                CallResult::Ok { data, .. } => Some(data),
                CallResult::Err(_) => None,
            };
            business_data(&client, hours.as_ref())
        }
        _ => None,
    };
    let type_ = if ["funnel", "store", "blog"].contains(&read.type_.as_str()) { read.type_.clone() } else { "website".to_owned() };
    let history = input
        .get("history")
        .and_then(Value::as_array)
        .map(|list| list.iter().map(|h| HistoryLine { role: text(h, "role"), text: text(h, "text") }).collect())
        .unwrap_or_default();
    let state = StudioState {
        kind: "studio".to_owned(),
        type_,
        project_id: read.id.clone(),
        project_name: read.name.clone(),
        page_id: page_id.clone(),
        version,
        request: request.clone(),
        picked: strings(&input, "picked"),
        answer: input.get("answer").and_then(Value::as_str).map(str::to_owned),
        history,
        file_ids: strings(&input, "fileIds"),
        profile: business.as_ref().map_or_else(String::new, stringify),
        reference,
        asked_by: AskedBy { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() },
        result: None,
        stage: None,
        stage_at: None,
        attempt: None,
        problems: None,
        claim: None,
        saved_version: None,
        undone: None,
    };
    let images: Vec<Value> = input.get("images").and_then(Value::as_array).cloned().unwrap_or_default();
    let body_length = page.get("body").and_then(Value::as_array).map_or(0, Vec::len);
    let whole = state.picked.is_empty() && (body_length <= 2 || body_length > 3);
    let long = images.is_empty() && (input.get("background").and_then(Value::as_bool) == Some(true) || whole || !state.file_ids.is_empty() || state.reference.is_some());
    let hand_on = || async {
        let run = start_studio_run(&ctx, &place, &state).await?;
        Ok::<Value, Error>(json!({ "reply": "", "question": null, "missing": [], "changes": [], "before": read.draft_version, "project": project_out(&all, &read).await?, "run": run_of(&run)? }))
    };
    if long {
        return hand_on().await;
    }
    let options = if images.is_empty() { AskOptions { timeout_ms: Some(REQUEST_MODEL_MS), ..AskOptions::default() } } else { AskOptions { images: images.clone(), ..AskOptions::default() } };
    match run_studio(&ctx, &all, &place, &state, &options).await {
        Ok((result, project)) => {
            let mut out = serde_json::to_value(&result).map_err(|error| Error::other(error.to_string()))?;
            if let Some(object) = out.as_object_mut() {
                object.insert("project".into(), project_out(&all, &project).await?);
                object.insert("run".into(), Value::Null);
            }
            Ok(out)
        }
        Err(error) if images.is_empty() && error.as_tool().is_some_and(|t| t.code == ErrorCode::Internal) => hand_on().await,
        Err(error) => Err(error),
    }
}

async fn run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = require_generation(db_of(&ctx)?, &place, &text(&input, "id"), true).await?;
    if before.status != "running" || !is_studio(&before.state) {
        return Err(not_found().into());
    }
    let state: StudioState = serde_json::from_value(before.state.clone()).map_err(|error| Error::other(format!("an AI studio run's state does not read: {error}")))?;
    let answer: StudioAnswer = serde_json::from_str(&text(&input, "answer")).map_err(|error| Error::other(error.to_string()))?;
    let fixing = input.get("fixing").and_then(Value::as_bool) == Some(true);
    let prep = prepare_studio(&ctx, &all, &place, &state, 0).await?;
    let settled = judge_studio(&all, &prep, &state, &answer, fixing).await?;
    let (result, project) = apply_studio(&ctx, &all, &place, &state, &prep, &answer, settled).await?;
    let saved_version = if result.changes.is_empty() { Value::Null } else { json!(project.draft_version) };
    let mut ended = state.clone();
    ended.result = Some(result);
    ended.claim = Some(Value::Null);
    ended.saved_version = Some(saved_version);
    end_studio_run(&ctx, &place, &before, &ended).await?;
    let done = json!({ "ok": true });
    Ok(if ctx.activity.recorded() { done } else { kept(&ctx, done) })
}

async fn project_run(db: &Db, place: &Place, project_id: &str, run_id: &str) -> Result<GenerationRow, Error> {
    let row = require_generation(db, place, run_id, false).await?;
    if !is_studio(&row.state) || row.state.get("projectId").and_then(Value::as_str) != Some(project_id) {
        return Err(not_found().into());
    }
    Ok(row)
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = project_run(db_of(&ctx)?, &place_of(&ctx.tenant)?, &text(&input, "projectId"), &text(&input, "runId")).await?;
    Ok(json!({ "run": run_of(&row)?, "result": result_of(&row) }))
}

async fn discard(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let row = project_run(db_of(&ctx)?, &place, &text(&input, "projectId"), &text(&input, "runId")).await?;
    if row.status != "running" {
        return Ok(kept(&ctx, json!({ "run": run_of(&row)?, "result": result_of(&row) })));
    }
    if let CallResult::Err(error) = ctx.tools().call("sites.generations.discard", json!({ "id": row.id })).await? {
        return Err(error.into());
    }
    let after = require_generation(db_of(&ctx)?, &place, &row.id, false).await?;
    Ok(json!({ "run": run_of(&after)?, "result": null }))
}

fn project_run_input() -> Schema {
    z::object([("projectId", ID.clone()), ("runId", ID.clone())])
}

fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "sites.studio.ask",
            title: "Ask the AI studio to change a Site",
            description: "Changes a Site's files as one version from a person's ask about the page in view: words, sections, styles, new pages, or components of any complexity it writes. picked names the parts the person selected, by their place in the page (\"1.0\": the first child of the second top-level part). It never makes up a fact only the business knows (quotes, prices, figures, contact details, booking links): it leaves a labelled placeholder and lists it in missing, or asks one question (question, with options; nothing changes until answered with answer). An ask naming a web address rebuilds that page with the Site's own parts; pictures (fileIds from the media library, or images given inline) are built from. A long ask (or one asked with background) goes on in the background and answers run: read it with sites.studio.runs.get, stop it with sites.studio.runs.discard. version is the draft version the ask was made on; a draft changed since is refused. Undo with sites.versions.restore of before, or by undoing its Activity log entry (a run still going is taken away); what its model calls cost stays charged.",
            input: z::object([
                ("projectId", ID.clone()),
                ("pageId", ID.clone()),
                ("version", z::number().int().positive()),
                ("request", z::string().trim().min(1).max(4000)),
                ("picked", z::array(z::string().regex(r"^\d+(\.\d+){0,15}$", None)).max(10).optional()),
                ("answer", z::string().trim().max(500).optional()),
                ("history", z::array(z::object([("role", z::enumeration(&["you", "ai"])), ("text", z::string().max(2000))])).max(10).optional()),
                ("fileIds", z::array(ID.clone()).max(2).optional()),
                ("images", z::array(z::object([("contentType", z::string().max(100)), ("contentBase64", z::string().max(9_800_000))])).max(2).optional()),
                ("background", z::boolean().optional()),
            ]),
            output: out_schema(),
            tables: vec!["sites_projects", "sites_versions", "sites_generations", "engine.scheduled_event"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            includes: vec![DRAFT, "clients.get", "settings.business-hours.get"],
            limited_object: project_of_input(),
            examples: vec![json!({ "projectId": EXAMPLE_ID, "pageId": EXAMPLE_ID, "version": 1, "request": "Make the first section say we are open on Saturdays" })],
            handler: handler(ask),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.studio.run",
            title: "Work an AI studio ask in the background",
            description: "Only as part of the generations' step: saves what the model answered an AI studio ask going on in the background (the step asked it, holding no transaction), as one version of the files, and keeps what it came to on its run. One that cannot be saved undoes all of it.",
            input: z::object([("id", ID.clone()), ("answer", z::string().max(2_000_000)), ("fixing", z::boolean())]),
            output: z::object([("ok", z::boolean())]),
            tables: vec!["sites_generations", "sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            nested_in: Some(vec![STEP_TOOL]),
            examples: vec![json!({ "id": EXAMPLE_ID, "answer": "{\"reply\":\"\",\"question\":null,\"missing\":[],\"edits\":[],\"claims\":[]}", "fixing": false })],
            handler: handler(run),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.studio.runs.get",
            title: "Read an AI studio ask going on",
            description: "How an AI studio ask that went on in the background stands: running (what it is doing), done (what it came to: its reply, question, changes and what is still missing), failed (why) or discarded.",
            input: project_run_input(),
            output: run_out(),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            limited_object: project_of_input(),
            examples: vec![json!({ "projectId": EXAMPLE_ID, "runId": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.studio.runs.discard",
            title: "Stop an AI studio ask going on",
            description: "Stops an AI studio ask going on in the background: nothing it asked changes the Site or is charged. A done one is a version of its own (undo it with sites.versions.restore).",
            input: project_run_input(),
            output: run_out(),
            tables: vec!["sites_generations", "engine.scheduled_event"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Ask again with sites.studio.ask."),
            permission: edit(),
            limited_object: project_of_input(),
            includes: vec!["sites.generations.discard"],
            examples: vec![json!({ "projectId": EXAMPLE_ID, "runId": EXAMPLE_ID })],
            handler: handler(discard),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
