// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, FieldProblem, ToolError};
use madops_base::json::{js_cmp, same_value};
use madops_base::record::Place;
use serde_json::{Value, json};

use crate::blocks::resolve_saved_blocks;
use crate::drawing::Renderer;
use crate::format::{Checked, Files, Problem, check_files, keys};
use crate::languages::content_from_pages;
use crate::store::{LoadOptions, NewVersion, PROJECT_KIND, ProjectRow, Publisher, change_project, insert_version, state_of};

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

pub fn publisher(ctx: &Ctx) -> Publisher {
    let principal = &ctx.tenant.principal;
    Publisher { kind: principal.kind.as_str().to_owned(), id: principal.id.clone(), on_behalf_of: principal.on_behalf_of.clone() }
}

fn check_expected(row: &ProjectRow, expected: Option<i64>) -> Result<(), Error> {
    match expected {
        Some(expected) if expected != row.draft_version => Err(refuse_one(
            "expectedVersion",
            format!("This project changed since version {expected}: it is at version {} now. Read it again and save from there.", row.draft_version),
        )),
        _ => Ok(()),
    }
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
}

pub async fn save_files(ctx: &Ctx, renderer: &Renderer, db: &Db, place: &Place, row: &ProjectRow, given: &Files, now: &str, options: SaveOptions<'_>) -> Result<ProjectRow, Error> {
    let files = if row.files.contains_key("static.upload") {
        if !options.upload && options.restored_from.is_none() {
            return Err(refuse_one("id", "Replace this Site with Upload a site."));
        }
        given.clone()
    } else {
        let files = content_from_pages(&resolve_saved_blocks(db, place, given).await?);
        checked(renderer, &files, options.map).await?;
        files
    };
    let name = options.name.clone().unwrap_or_else(|| row.name.clone());
    if name == row.name && same_value(&Value::Object(files.clone()), &Value::Object(row.files.clone())) {
        return Ok(if options.upload { row.clone() } else { madops_base::context::kept(ctx, row.clone()) });
    }
    check_expected(row, options.expected_version)?;
    let mut paths: Vec<String> = keys(&files);
    for path in keys(&row.files) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    let mut changed: Vec<String> = paths.into_iter().filter(|path| files.get(path) != row.files.get(path)).collect();
    changed.sort_by(|a, b| js_cmp(a, b));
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
    change_project(ctx, db, place, row, &next, now).await
}

pub fn load(lock: bool, trash: bool) -> LoadOptions {
    LoadOptions { lock, trash }
}
