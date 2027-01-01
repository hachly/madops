// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, FieldProblem, ToolError};
use madops_base::json::{js_cmp, same_value};
use madops_base::record::{Place, refuse_new_hidden_calendars};
use serde_json::{Value, json};

use crate::blocks::resolve_saved_blocks;
use crate::drawing::Renderer;
use crate::format::{Checked, Files, Problem, check_files, keys};
use crate::languages::content_from_pages;
use crate::store::{LoadOptions, NewVersion, PROJECT_KIND, ProjectRow, Publisher, change_project, insert_version, require_project, set_settings, state_of, version_of};

pub const PUSH_DUE: &str = "sites.git.push-due";

pub fn refuse(problems: &[Problem]) -> Error {
    let message = match problems {
        [only] => only.message.clone(),
        _ => format!("{} problems, each named with its place.", problems.len()),
    };
    ToolError::invalid(message).with_fields(problems.iter().map(|p| FieldProblem::new(p.path.clone(), p.message.clone())).collect()).into()
}

pub fn refuse_one(path: &str, message: impl Into<String>) -> Error {
    refuse(&[Problem::new(path, message)])
}

pub fn uploaded_as_files() -> Error {
    refuse_one("id", "This Site was uploaded as files. Change those files (sites.files.read, sites.files.write).")
}

pub fn publisher(ctx: &Ctx) -> Publisher {
    let principal = &ctx.tenant.principal;
    Publisher { kind: principal.kind.as_str().to_owned(), id: principal.id.clone(), on_behalf_of: principal.on_behalf_of.clone() }
}

fn paths_of(a: &Files, b: &Files) -> Vec<String> {
    let mut paths: Vec<String> = keys(a);
    for path in keys(b) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths.retain(|path| a.get(path) != b.get(path));
    paths
}

pub async fn changed_since(db: &Db, place: &Place, row: &ProjectRow, version: i64) -> Result<BTreeMap<String, Option<Value>>, Error> {
    if version == row.draft_version {
        return Ok(BTreeMap::new());
    }
    let Some(then) = version_of(db, place, &row.id, version).await? else {
        return Err(refuse_one("expectedVersion", format!("This project has no version {version}: it is at version {} now. Read it again and save from there.", row.draft_version)));
    };
    Ok(paths_of(&then.files, &row.files).into_iter().map(|path| (path.clone(), then.files.get(&path).cloned())).collect())
}

pub async fn any_changed_since(db: &Db, place: &Place, row: &ProjectRow, version: i64, paths: &[String]) -> Result<bool, Error> {
    let theirs = changed_since(db, place, row, version).await?;
    Ok(paths.iter().any(|path| theirs.contains_key(path)))
}

pub type ProblemMap<'a> = &'a (dyn Fn(Problem) -> Problem + Send + Sync);

pub fn place_of_problem(problem: &Problem) -> (String, String) {
    match problem.path.find('#') {
        None => (problem.path.clone(), String::new()),
        Some(hash) => (problem.path[..hash].to_owned(), problem.path[hash + 1..].to_owned()),
    }
}

pub async fn checked(renderer: &Renderer, files: &Files, map: Option<ProblemMap<'_>>) -> Result<Checked, Error> {
    let (checked, problems) = check_files(renderer, files).await?;
    if !problems.is_empty() {
        return Err(match map {
            Some(map) => refuse(&problems.into_iter().map(map).collect::<Vec<_>>()),
            None => refuse(&problems),
        });
    }
    Ok(checked)
}

#[derive(Default)]
pub struct SaveOptions<'a> {
    pub summary: String,
    pub upload: bool,
    pub name: Option<String>,
    pub restored_from: Option<i64>,
    pub map: Option<ProblemMap<'a>>,
    pub expected_version: Option<i64>,
    pub settings: Option<Value>,
}

pub async fn save_files(ctx: &Ctx, renderer: &Renderer, db: &Db, place: &Place, row: &ProjectRow, given: &Files, now: &str, options: SaveOptions<'_>) -> Result<ProjectRow, Error> {
    let files = if row.files.contains_key("static.upload") {
        if !options.upload && options.restored_from.is_none() {
            return Err(uploaded_as_files());
        }
        given.clone()
    } else {
        let files = content_from_pages(&resolve_saved_blocks(db, place, given).await?);
        checked(renderer, &files, options.map).await?;
        files
    };
    refuse_new_hidden_calendars(ctx, place, &Value::Object(row.files.clone()), &Value::Object(files.clone())).await?;
    let name = options.name.clone().unwrap_or_else(|| row.name.clone());
    if name == row.name && same_value(&Value::Object(files.clone()), &Value::Object(row.files.clone())) {
        if let Some(settings) = &options.settings {
            set_settings(ctx, db, place, row, settings, now).await?;
            return require_project(db, place, &row.id, now, LoadOptions::default()).await;
        }
        return Ok(if options.upload { row.clone() } else { madops_base::context::kept(ctx, row.clone()) });
    }
    let mut changed = paths_of(&files, &row.files);
    changed.sort_by(|a, b| js_cmp(a, b));
    if let Some(expected) = options.expected_version
        && any_changed_since(db, place, row, expected, &changed).await?
    {
        return Err(refuse_one(
            "expectedVersion",
            format!("What you are saving changed since version {expected}: the project is at version {} now. Read it again and save from there.", row.draft_version),
        ));
    }
    let version = row.last_version + 1;
    let by = publisher(ctx);
    insert_version(db, place, &row.id, &NewVersion { version, name: &name, files: &files, note: &options.summary, changed: &changed, restored_from: options.restored_from, by: &by, at: now }).await?;
    let linked = db
        .query(
            "SELECT 1 FROM sites_git_links WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND status = 'linked'",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(row.id.as_str())],
        )
        .await?;
    if !linked.is_empty() {
        let data = json!({ "projectId": row.id, "version": version });
        ctx.activity.event(BusinessEventInput {
            record_kind: Some(PROJECT_KIND.to_owned()),
            record_id: Some(row.id.clone()),
            ..BusinessEventInput::new(PUSH_DUE, data.as_object().cloned().unwrap_or_default())
        });
    }
    let mut next = state_of(row);
    next["name"] = json!(name);
    next["draftVersion"] = json!(version);
    next["lastVersion"] = json!(version);
    if let Some(settings) = options.settings {
        next["settings"] = settings;
    }
    change_project(ctx, db, place, row, &next, now).await
}
