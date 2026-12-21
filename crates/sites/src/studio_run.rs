// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::LazyLock;

use madops_base::context::{Caller, Ctx};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::record::{Place, db_of};
use madops_base::shared::js;
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::ai_draft::{ModelAsk, Turn, ask_model_by, suggestion_of};
use crate::deps::{Deps, now_iso};
use crate::format::{Files, Problem, check_files};
use crate::library::{Library, library};
use crate::save::{SaveOptions, refuse, save_files};
use crate::store::{LoadOptions, ProjectRow, require_project};
use crate::studio::{BriefInput, Change, Question, Sources, StudioAnswer, answer_of, apply_edits, drop_unsourced, fix_menu_links, guard_facts, studio_brief, studio_schema};
use crate::tools::editor::{MadeFor, check_locks, pages_touched};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StudioResult {
    pub reply: String,
    pub question: Option<Question>,
    pub missing: Vec<String>,
    pub changes: Vec<ChangeOut>,
    pub before: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChangeOut {
    pub path: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct HistoryLine {
    pub role: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AskedBy {
    pub kind: String,
    pub id: String,
}

fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioState {
    pub kind: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub project_id: String,
    pub project_name: String,
    pub page_id: String,
    pub version: i64,
    pub request: String,
    pub picked: Vec<String>,
    pub answer: Option<String>,
    pub history: Vec<HistoryLine>,
    pub file_ids: Vec<String>,
    pub profile: String,
    pub reference: Option<String>,
    pub asked_by: AskedBy,
    pub result: Option<StudioResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problems: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub claim: Option<Value>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub saved_version: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undone: Option<bool>,
}

pub fn studio_turn(run_id: &str) -> String {
    format!("sites.studio:{run_id}")
}

pub fn is_studio(state: &Value) -> bool {
    state.get("kind").and_then(Value::as_str) == Some("studio")
}

pub fn studio_of(state: &Value) -> Option<StudioState> {
    if !is_studio(state) {
        return None;
    }
    serde_json::from_value(state.clone()).ok()
}

pub struct Progress {
    pub done: i64,
    pub total: i64,
    pub doing: String,
    pub since: Option<String>,
}

pub fn studio_progress(state: &StudioState) -> Progress {
    let at = |doing: &str, since: Option<String>| Progress { done: 0, total: 1, doing: doing.to_owned(), since };
    if state.result.is_some() {
        return Progress { done: 1, total: 1, doing: "Done".to_owned(), since: None };
    }
    match state.stage.as_deref() {
        Some("fixing") => at("Fixing what did not fit", state.stage_at.clone()),
        Some("writing") => at("Writing the change", state.stage_at.clone()),
        _ => at("Waiting to start", None),
    }
}

pub fn stale_version(message: &str) -> Error {
    let mut error = ToolError::new(ErrorCode::InvalidInput, message);
    error.fields = Some(vec![FieldProblem { path: "version".to_owned(), message: message.to_owned() }]);
    error.next = Some("Read the project with sites.projects.get for its current version, then ask again with that version.".to_owned());
    error.into()
}

static WORDS4: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z]{4,}").expect("words4"));

fn degenerate(answer: &StudioAnswer) -> bool {
    if answer.question.is_some() || !answer.edits.is_empty() {
        return false;
    }
    let lower = js::to_lower(&answer.reply);
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for w in WORDS4.find_iter(&lower) {
        *counts.entry(w.as_str()).or_default() += 1;
    }
    js::len16(&answer.reply) > 3000 || counts.values().any(|n| *n > 20)
}

pub struct Settled {
    pub files: Files,
    pub changes: Vec<Change>,
    pub problems: Vec<String>,
    pub missing: Vec<String>,
}

pub struct StudioPrep {
    pub read: ProjectRow,
    pub said: String,
    pub ask: String,
    pub profile: String,
    pub site: String,
    pub pictures: bool,
    pub count: usize,
    pub library: &'static Library,
}

async fn settle(all: &Deps, files: &Files, page_id: &str, answer: &StudioAnswer, prep: &StudioPrep) -> Result<Settled, Error> {
    if answer.question.is_some() {
        return Ok(Settled { files: files.clone(), changes: Vec::new(), problems: Vec::new(), missing: Vec::new() });
    }
    let applied = apply_edits(prep.library, files, page_id, &answer.edits);
    let (guarded, replaced) = guard_facts(files, &applied.files, &prep.said);
    let sources = Sources { ask: &prep.ask, profile: &prep.profile, site: &prep.site, pictures: prep.pictures };
    let (claimed, left_out) = drop_unsourced(files, &guarded, &answer.claims, &sources);
    let (linked, dropped) = fix_menu_links(files, &claimed);
    let (_, problems) = check_files(&all.renderer, &linked).await?;
    let mut all_problems = applied.problems;
    all_problems.extend(problems.iter().map(|p| format!("{}: {}", p.path, p.message)));
    let mut missing = replaced;
    missing.extend(left_out.iter().map(|claim| format!("Add if true: {claim}")));
    missing.extend(dropped.iter().map(|label| format!("A \"{label}\" section, to link it from the menu again")));
    Ok(Settled { files: linked, changes: applied.changes, problems: all_problems, missing })
}

pub async fn prepare_studio(ctx: &Ctx, all: &Deps, place: &Place, state: &StudioState, pictures: usize) -> Result<StudioPrep, Error> {
    let read = require_project(db_of(ctx)?, place, &state.project_id, &now_iso(ctx), LoadOptions::default()).await?;
    if read.draft_version != state.version {
        return Err(stale_version(&format!("The Site changed since this page was opened (it is at version {}): reload it and ask again.", read.draft_version)));
    }
    let mut asked: Vec<String> = vec![state.request.clone(), state.answer.clone().unwrap_or_default()];
    asked.extend(state.history.iter().filter(|h| h.role == "you").map(|h| h.text.clone()));
    asked.push(state.reference.clone().unwrap_or_default());
    let asked = asked.join("\n");
    let count = state.file_ids.len() + pictures;
    let site = read.files.values().map(|v| v.as_str().unwrap_or("").to_owned()).collect::<Vec<_>>().join("\n");
    let library = library(&all.renderer).await?;
    Ok(StudioPrep { said: format!("{asked}\n{}", state.profile), ask: asked, profile: state.profile.clone(), site, pictures: count > 0, count, read, library })
}

pub fn brief_of(prep: &StudioPrep, state: &StudioState, problems: Option<&[String]>) -> String {
    let selected: Vec<String> = state.picked.iter().map(|p| format!("n{p}")).collect();
    let history: Vec<(String, String)> = state.history.iter().map(|h| (h.role.clone(), h.text.clone())).collect();
    studio_brief(
        prep.library,
        &BriefInput {
            files: &prep.read.files,
            project_name: &state.project_name,
            page_id: &state.page_id,
            request: &state.request,
            selected: &selected,
            history: &history,
            answer: state.answer.as_deref(),
            problems: problems.unwrap_or(&[]),
            reference: state.reference.as_deref(),
            profile: Some(state.profile.as_str()),
            pictures: prep.count,
        },
    )
}

#[derive(Clone, Default)]
pub struct AskOptions {
    pub images: Vec<Value>,
    pub timeout_ms: Option<i64>,
    pub turn: Option<(String, i64)>,
    pub key: Option<String>,
}

pub fn studio_ask(prep: &StudioPrep, state: &StudioState, problems: Option<&[String]>, options: &AskOptions) -> ModelAsk {
    let mut ask = ModelAsk { brief: brief_of(prep, state, problems), schema: Some(studio_schema()), file_ids: state.file_ids.clone(), timeout_ms: options.timeout_ms, key: options.key.clone(), ..ModelAsk::default() };
    match &options.turn {
        Some((id, max_calls)) => {
            ask.turn = Some(Turn { id: id.clone(), max_calls: *max_calls, hold: None });
            ask.platform = true;
        }
        None => ask.images = options.images.clone(),
    }
    ask
}

pub fn empty_answer() -> StudioAnswer {
    StudioAnswer { reply: String::new(), question: None, missing: Vec::new(), claims: Vec::new(), edits: Vec::new() }
}

pub async fn ask_studio(tools: &Caller, ask: &ModelAsk) -> Result<StudioAnswer, Error> {
    let drafted = ask_model_by(tools, ask).await?;
    Ok(answer_of(suggestion_of(&drafted)).unwrap_or_else(empty_answer))
}

pub async fn judge_studio(all: &Deps, prep: &StudioPrep, state: &StudioState, answer: &StudioAnswer, second: bool) -> Result<Settled, Error> {
    if degenerate(answer) {
        let problem = if second { "The AI answered with no change twice." } else { "The answer held no change and repeated itself: give the edits the ask needs." };
        return Ok(Settled { files: prep.read.files.clone(), changes: Vec::new(), problems: vec![problem.to_owned()], missing: Vec::new() });
    }
    settle(all, &prep.read.files, &state.page_id, answer, prep).await
}

pub async fn apply_studio(ctx: &Ctx, deps: &Deps, place: &Place, state: &StudioState, prep: &StudioPrep, answer: &StudioAnswer, settled: Settled) -> Result<(StudioResult, ProjectRow), Error> {
    if !settled.problems.is_empty() {
        let shown = settled.problems.iter().take(5).cloned().collect::<Vec<_>>().join(" ");
        return Err(refuse(&[Problem { path: "request".to_owned(), message: format!("The AI's change could not be saved, so nothing changed: {shown}") }]));
    }
    let db = db_of(ctx)?;
    let now = now_iso(ctx);
    let row = require_project(db, place, &state.project_id, &now, LoadOptions { lock: true, ..LoadOptions::default() }).await?;
    if row.draft_version != prep.read.draft_version {
        return Err(stale_version("The Site changed while the AI worked, so its change was not saved: reload and ask again."));
    }
    let mut missing: Vec<String> = Vec::new();
    for m in answer.missing.iter().chain(settled.missing.iter()) {
        if !missing.contains(m) {
            missing.push(m.clone());
        }
    }
    if answer.question.is_some() || settled.changes.is_empty() {
        return Ok((StudioResult { reply: answer.reply.clone(), question: answer.question.clone(), missing, changes: Vec::new(), before: row.draft_version }, row));
    }
    let made_for = MadeFor { kind: state.asked_by.kind.clone(), id: state.asked_by.id.clone() };
    check_locks(ctx, db, place, &row.id, &pages_touched(&row.files, &settled.files), &now, Some(&made_for)).await?;
    let summary = format!("AI studio: {}", js::slice(&state.request, 0, Some(120)));
    let saved = save_files(
        ctx,
        &deps.renderer,
        db,
        place,
        &row,
        &settled.files,
        &now,
        SaveOptions { summary, upload: false, name: None, restored_from: None, map: None, expected_version: Some(state.version) },
    )
    .await?;
    let changes = settled.changes.into_iter().map(|c| ChangeOut { path: c.path, label: c.label }).collect();
    Ok((StudioResult { reply: answer.reply.clone(), question: None, missing, changes, before: row.draft_version }, saved))
}

pub async fn run_studio(ctx: &Ctx, all: &Deps, place: &Place, state: &StudioState, options: &AskOptions) -> Result<(StudioResult, ProjectRow), Error> {
    let tools = ctx.tools();
    let prep = prepare_studio(ctx, all, place, state, options.images.len()).await?;
    let mut answer = ask_studio(&tools, &studio_ask(&prep, state, None, options)).await?;
    let mut settled = judge_studio(all, &prep, state, &answer, false).await?;
    if !settled.problems.is_empty() && answer.question.is_none() {
        answer = ask_studio(&tools, &studio_ask(&prep, state, Some(&settled.problems), options)).await?;
        settled = judge_studio(all, &prep, state, &answer, true).await?;
    }
    apply_studio(ctx, all, place, state, &prep, &answer, settled).await
}
