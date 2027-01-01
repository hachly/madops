// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::Module;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Database, Db, Param, Row};
use madops_base::error::{ErrorCode, Error, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::js::node_base64;
use madops_base::json::{js_cmp, same_value, stringify};
use madops_base::kit::ingress::{HmacIngressOptions, hmac_ingress};
use madops_base::kit::{AppReach, ConnectionGate, NewProviderConnection, add_provider_connection, event_job_input, find_provider_connection, not_a_guess, put_app_reach, revoke_app_reach, revoke_provider_connection, secrets};
use madops_base::secrets::PutSecret;
use madops_base::params;
use madops_base::record::schemas::ID;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::util::{acting_user, forbidden};
use madops_base::record::{EXAMPLE_ID, Place, changed, db_of, invalid, one, place_of, record_tool};
use madops_base::runtime::CallOptions;
use madops_base::seams::declared::sites::{GitProvider, OrderedGitRead, GitToken, GitWrite, OrderedGitWriteAsk, CheckOutcome, CheckState, git};
use madops_base::seams::networks::{SignInPlace};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, IngressRequest, PerformedAction, Permission, RoleAction, Sensitivity, SensitiveKind, Surface, Tool, UndoRule, handler, WhenPaused};
use madops_base::z::{self, Schema};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::deps::{deps, now_iso};
use crate::format::{FileKind, Files, MANIFEST_FILE, UPLOADED, file_kind, visible_file};
use crate::git::{PROJECT_SHAPE, app_tenant, connection_ref, files_of, git_sign_in, link_stands, merge_files, repository_files, text_files, platform_of};
use crate::git_bundle::{BundleCommit, BundleWriter};
use crate::schemas::instant;
use crate::store::{LoadOptions, MODULE, PROJECT_KIND, ProjectRow, require_project};
use crate::tools::publish::uploaded_files;
use crate::zip::zip_of;
use madops_base::json::text_of as text;

pub const LINK_KIND: &str = "sites-git-link";
const TOKEN_PURPOSE: &str = "sites.git-token";
const APPLY: &str = "sites.git.apply";
const WRITE: &str = "sites.files.write";
const APPLIED: &str = "sites.git.applied";
const PUSH_DUE: &str = crate::save::PUSH_DUE;
const MOST_EXPORT_BYTES: usize = 25_000_000;

fn gate() -> ConnectionGate {
    ConnectionGate { add: "public.sites_git_connection_add".to_owned(), change: "public.sites_git_connection_change".to_owned() }
}

fn manage() -> Permission {
    Permission { module: MODULE, action: RoleAction::ManageSettings }
}

fn view() -> Permission {
    Permission { module: MODULE, action: RoleAction::View }
}

fn repository_schema() -> Schema {
    z::string().min(1).max(150.0).regex("^[A-Za-z0-9][A-Za-z0-9._/-]*$", Some("Write the repository as its provider names it, such as acme/home."))
}

fn branch_schema() -> Schema {
    z::string().min(1).max(40.0).regex("^[A-Za-z0-9][A-Za-z0-9._/-]*$", Some("Write a branch name such as main."))
}

fn link_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("projectId", ID.clone()),
        ("provider", z::string()),
        ("repository", z::string()),
        ("branch", z::string()),
        ("appId", ID.clone()),
        ("status", z::enumeration(&["linked", "unlinked"])),
        ("publishOnPush", z::boolean()),
        ("lastCommit", z::string().nullable()),
        ("pending", z::object([("commit", z::string()), ("state", z::enumeration(&["refused", "waiting"])), ("problems", z::array(problem_schema()))]).nullable()),
        ("lastSyncedAt", instant().nullable()),
        ("linkedAt", instant()),
    ]
}

fn link_schema() -> Schema {
    z::object(link_fields())
}

fn problem_schema() -> Schema {
    z::object([("path", z::string()), ("message", z::string())])
}

fn applied_schema() -> Schema {
    z::object([("commit", z::string().nullable()), ("applied", z::boolean()), ("version", z::number().int().nullable()), ("problems", z::array(problem_schema())), ("conflicts", z::array(z::string()))])
}

#[derive(Clone)]
pub struct LinkRow {
    id: String,
    project_id: String,
    provider: String,
    repository: String,
    branch: String,
    app_id: String,
    status: String,
    token_secret_id: Option<String>,
    connection_id: Option<String>,
    last_commit: Option<String>,
    pending: Value,
    pushed_version: Option<i64>,
    publish_on_push: bool,
    landed_commit: Option<String>,
    landed_version: Option<i64>,
    synced_at: Option<String>,
    version: String,
    linked_at: String,
}

const SELECT: &str = "SELECT id, project_id, provider, repository, branch, app_id, status, token_secret_id, connection_id,
    CASE WHEN last_commit IS NULL THEN NULL ELSE coalesce((SELECT c.commit FROM sites_git_commits c
      WHERE c.sub_account_id = sites_git_links.sub_account_id AND c.account_id = sites_git_links.account_id AND c.project_id = sites_git_links.project_id AND c.repository = sites_git_links.repository
      ORDER BY (c.commit = sites_git_links.last_commit) DESC, c.recorded_at DESC, c.version DESC LIMIT 1), last_commit) END AS last_commit,
    pending, pushed_version, publish_on_push, landed_commit, landed_version, synced_at, version::text AS version, linked_at FROM sites_git_links";

fn link_row(row: &Row) -> LinkRow {
    LinkRow {
        id: row.string("id"),
        project_id: row.string("project_id"),
        provider: row.string("provider"),
        repository: row.string("repository"),
        branch: row.string("branch"),
        app_id: row.string("app_id"),
        status: row.string("status"),
        token_secret_id: row.str("token_secret_id"),
        connection_id: row.str("connection_id"),
        last_commit: row.str("last_commit"),
        pending: row.value("pending"),
        pushed_version: row.i64("pushed_version"),
        publish_on_push: row.bool("publish_on_push").unwrap_or(false),
        landed_commit: row.str("landed_commit"),
        landed_version: row.i64("landed_version"),
        synced_at: row.str("synced_at"),
        version: row.string("version"),
        linked_at: row.string("linked_at"),
    }
}

pub async fn live_link(db: &Db, place: &Place, project_id: &str, lock: bool) -> Result<Option<LinkRow>, Error> {
    let sql = format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND status = 'linked' {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, params![&place.sub_account_id, &place.account_id, project_id]).await?.as_ref().map(link_row))
}

fn out(row: &LinkRow) -> Value {
    let pending = if row.pending.is_null() { Value::Null } else { json!({ "commit": row.pending["commit"], "state": row.pending["state"], "problems": row.pending["problems"] }) };
    json!({
        "projectId": row.project_id,
        "provider": row.provider,
        "repository": row.repository,
        "branch": row.branch,
        "appId": row.app_id,
        "status": row.status,
        "publishOnPush": row.publish_on_push,
        "lastCommit": row.last_commit,
        "pending": pending,
        "lastSyncedAt": row.synced_at,
        "linkedAt": row.linked_at,
    })
}

async fn newest_link(db: &Db, place: &Place, project_id: &str) -> Result<Option<LinkRow>, Error> {
    let sql = format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 ORDER BY linked_at DESC, id DESC LIMIT 1");
    Ok(one(db, &sql, params![&place.sub_account_id, &place.account_id, project_id]).await?.as_ref().map(link_row))
}

fn snapshot(row: &LinkRow) -> Value {
    json!({ "projectId": row.project_id, "provider": row.provider, "repository": row.repository, "branch": row.branch, "appId": row.app_id, "status": row.status, "publishOnPush": row.publish_on_push })
}

fn attention_key(project_id: &str) -> String {
    format!("sites-git:{project_id}")
}

fn conflict_key(project_id: &str) -> String {
    format!("sites-git-conflict:{project_id}")
}

fn build_key(project_id: &str) -> String {
    format!("sites-git-build:{project_id}")
}

pub struct LinkTarget;

#[async_trait]
impl RecordUndoTarget for LinkTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM sites_git_links WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, record_id]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            return Err(Error::other("a repository link is unlinked with sites.git.disconnect, never undone"));
        }
        let on = state.get("publishOnPush") == Some(&Value::Bool(true));
        let saved = one(
            db,
            "UPDATE sites_git_links SET publish_on_push = $4, version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            params![&place.sub_account_id, &place.account_id, record_id, on],
        )
        .await?;
        Ok(Restored { version: saved.and_then(|r| r.i64("version")).unwrap_or(0), ..Restored::default() })
    }
}

pub fn git_undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(LINK_KIND, Arc::new(LinkTarget))]
}

fn provider_of(ctx: &Ctx, name: &str, path: &str) -> Result<Arc<dyn GitProvider>, Error> {
    let Some(setup) = git(&ctx.services.seams()) else { return Err(invalid(path, "No repository provider is set up on this installation.").into()) };
    if setup.name != name {
        return Err(invalid(path, format!("The repository provider here is {}.", setup.name)).into());
    }
    Ok(setup.provider.clone())
}

fn provider_named(ctx: &Ctx, name: &str) -> Option<Arc<dyn GitProvider>> {
    git(&ctx.services.seams()).filter(|setup| setup.name == name).map(|setup| setup.provider.clone())
}

async fn token_of(db: &Db, link: &LinkRow) -> Result<Option<String>, Error> {
    match &link.token_secret_id {
        None => Ok(None),
        Some(id) => secrets::get(db, id, TOKEN_PURPOSE).await,
    }
}

static WRITE_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(files|remove)\.(\d+)").expect("write path"));

fn problems_of(fields: Option<&Vec<FieldProblem>>, message: &str, written: &[String], removed: &[String]) -> Vec<Value> {
    let Some(fields) = fields.filter(|f| !f.is_empty()) else { return vec![json!({ "path": "", "message": message })] };
    fields
        .iter()
        .map(|field| {
            let path = match WRITE_PATH.captures(&field.path) {
                Some(m) => {
                    let list = if &m[1] == "files" { written } else { removed };
                    m[2].parse::<usize>().ok().and_then(|n| list.get(n)).cloned().unwrap_or_else(|| field.path.clone())
                }
                None if matches!(field.path.as_str(), "expectedVersion" | "projectId" | "files" | "remove") => String::new(),
                None => field.path.clone(),
            };
            let message = if field.message.starts_with(&path) { field.message.clone() } else { format!("{path}: {}", field.message) };
            json!({ "path": path, "message": message })
        })
        .collect()
}

fn problem_text(problems: &[Value]) -> String {
    problems
        .iter()
        .map(|p| {
            let (path, message) = (p["path"].as_str().unwrap_or(""), p["message"].as_str().unwrap_or(""));
            if message.starts_with(path) { message.to_owned() } else { format!("{path}: {message}") }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn sorted(mut list: Vec<String>) -> Vec<String> {
    list.sort_by(|a, b| js_cmp(a, b));
    list
}

fn writes_of(ours: &Files, next: &Files) -> (Vec<String>, Vec<String>) {
    let written = sorted(next.keys().filter(|path| ours.get(*path) != next.get(*path)).cloned().collect());
    let removed = sorted(ours.keys().filter(|path| !next.contains_key(*path)).cloned().collect());
    (written, removed.into_iter().filter(|path| path != MANIFEST_FILE).collect())
}

fn short(commit: &str) -> String {
    commit.chars().take(12).collect()
}

async fn record_commit(db: &Db, place: &Place, project_id: &str, version: i64, commit: &str, repository: &str, came_from: &str) -> Result<(), Error> {
    db.execute(
        "INSERT INTO sites_git_commits (sub_account_id, account_id, project_id, version, commit, repository, came_from) VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING",
        params![&place.sub_account_id, &place.account_id, project_id, version, commit, repository, came_from],
    )
    .await?;
    Ok(())
}

fn kind_words(kind: &str) -> &'static str {
    match kind {
        "connected-assistant" => "an AI assistant",
        "in-app-assistant" => "the AI assistant",
        "live-ai-agent" => "a Live AI agent",
        "routine" => "a Routine",
        "workflow-ai-step" => "a workflow AI step",
        "workflow" => "a workflow",
        "app" => "an App",
        "operator" => "support staff",
        "import" => "an import",
        "system" => "the platform",
        _ => "an agent",
    }
}

type Names = BTreeMap<String, Option<String>>;

async fn who_saved(ctx: &Ctx, link: Option<&LinkRow>, kind: &str, id: &str, on_behalf_of: Option<&str>, names: &mut Names) -> Result<String, Error> {
    if kind == "app" && link.is_some_and(|l| l.app_id == id) {
        return Ok("the repository".to_owned());
    }
    let person = if kind == "user" { Some(id) } else { on_behalf_of };
    let mut name: Option<String> = None;
    if let Some(person) = person {
        if !names.contains_key(person) {
            let named = match ctx.tools().call("users.get", json!({ "id": person })).await? {
                CallResult::Ok { data, .. } => data.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).map(str::to_owned),
                CallResult::Err(_) => None,
            };
            names.insert(person.to_owned(), named);
        }
        name = names.get(person).cloned().flatten();
    }
    if kind == "user" {
        return Ok(name.unwrap_or_else(|| "a person".to_owned()));
    }
    let what = kind_words(kind);
    Ok(match name {
        None => what.to_owned(),
        Some(name) => format!("{what} for {name}"),
    })
}

async fn message_for(ctx: &Ctx, db: &Db, place: &Place, row: &ProjectRow, link: Option<&LinkRow>, since: Option<i64>) -> Result<String, Error> {
    let mut found = db
        .query(
            "SELECT version, note, changed, saved_by_kind, saved_by_id, on_behalf_of FROM sites_versions
        WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND version > $4 AND version <= $5 AND deleted_at IS NULL ORDER BY version DESC LIMIT 20",
            params![&place.sub_account_id, &place.account_id, &row.id, since.unwrap_or(0), row.draft_version],
        )
        .await?;
    found.reverse();
    let mut names = Names::new();
    let mut lines = Vec::new();
    for v in &found {
        let who = who_saved(ctx, link, &v.string("saved_by_kind"), &v.string("saved_by_id"), v.str("on_behalf_of").as_deref(), &mut names).await?;
        let mut files: Vec<String> = Vec::new();
        for path in v.value("changed").as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str) {
            let shown = if visible_file(path) { path.to_owned() } else { MANIFEST_FILE.to_owned() };
            if !files.contains(&shown) {
                files.push(shown);
            }
        }
        let listed = if files.is_empty() {
            String::new()
        } else {
            let more = if files.len() > 10 { format!(", and {} more", files.len() - 10) } else { String::new() };
            format!(" ({}{more})", files.iter().take(10).cloned().collect::<Vec<_>>().join(", "))
        };
        lines.push(format!("Version {}, by {who}: {}{listed}", v.i64("version").unwrap_or(0), v.string("note")));
    }
    let (Some(first), Some(last)) = (found.first(), found.last()) else { return Ok(format!("{}: version {}", row.name, row.draft_version)) };
    let subject = if found.len() == 1 {
        format!("{}: {} (version {})", row.name, first.string("note"), first.i64("version").unwrap_or(0))
    } else {
        format!("{}: versions {} to {}", row.name, first.i64("version").unwrap_or(0), last.i64("version").unwrap_or(0))
    };
    Ok(format!("{subject}\n\n{}\n", lines.join("\n")))
}

async fn apply_all_as_apps(ctx: &Ctx, place: &Place, links: &[LinkRow]) -> Result<Vec<Value>, Error> {
    let platform = deps(ctx)?.platform.clone();
    let jobs: Vec<(String, madops_base::tenant::TenantContext)> = links.iter().map(|link| (link.project_id.clone(), app_tenant(&place.account_id, &place.sub_account_id, &link.app_id))).collect();
    let answered = ctx
        .services
        .outside(
            Box::new(move |_caller| {
                Box::pin(async move {
                    let mut done = Vec::new();
                    for (project_id, tenant) in jobs {
                        let result = platform.runtime().run(APPLY, json!({ "projectId": project_id }), CallOptions::new(tenant, Surface::Rest)).await;
                        done.push(match result {
                            CallResult::Ok { data, .. } => json!({ "ok": true, "data": data }),
                            CallResult::Err(error) => json!({ "ok": false, "error": serde_json::to_value(&error).unwrap_or(Value::Null) }),
                        });
                    }
                    Ok(Value::Array(done))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::ChecksFirst) }),
        )
        .await?;
    let mut out = Vec::new();
    for result in answered.as_array().cloned().unwrap_or_default() {
        if result["ok"] != Value::Bool(true) {
            let error: ToolError = serde_json::from_value(result["error"].clone()).map_err(|e| Error::other(e.to_string()))?;
            return Err(error.into());
        }
        out.push(result["data"].clone());
    }
    Ok(out)
}

async fn apply_as_app(ctx: &Ctx, place: &Place, link: &LinkRow) -> Result<Value, Error> {
    apply_all_as_apps(ctx, place, std::slice::from_ref(link)).await?.into_iter().next().ok_or_else(|| Error::other("the repository link answered nothing"))
}

fn sign_in_place(place: &Place, started_by: Option<String>) -> SignInPlace {
    SignInPlace { sub_account_id: place.sub_account_id.clone(), user_id: None, started_by }
}

async fn connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let provider_name = text(&input, "provider");
    let provider = provider_of(&ctx, provider_name, "provider")?;
    let Some(user) = acting_user(&ctx.tenant) else { return Err(forbidden("Only a User, or an agent acting for one, links a repository.", None).into()) };
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions { lock: true, ..LoadOptions::default() }).await?;
    let sign_in = git_sign_in(&ctx)?;
    if !sign_in.check(text(&input, "state"), &sign_in_place(&place, None), provider_name, Some(&row.id)) {
        return Err(invalid("state", "This approval was not started for this Site, or it expired. Start linking again from the Site's Repository part.").into());
    }
    let repository_asked = text(&input, "repository");
    let branch = text(&input, "branch");
    if let Some(existing) = live_link(db, &place, &row.id, true).await? {
        if existing.provider == provider_name && existing.repository.to_lowercase() == repository_asked.to_lowercase() && existing.branch == branch {
            let mut answer = out(&existing);
            answer["imported"] = Value::Null;
            return Ok(kept(&ctx, answer));
        }
        return Err(invalid("repository", format!("This Site is linked to {} ({}); unlink it first.", existing.repository, existing.branch)).into());
    }
    let code = text(&input, "code");
    let granted = if input.get("create") == Some(&Value::Bool(true)) {
        match provider.create(code, repository_asked).await {
            None => return Err(invalid("create", format!("{provider_name} does not make repositories here: make it there, then link it.")).into()),
            Some(answer) => answer?,
        }
    } else {
        provider.exchange(code, repository_asked).await?
    };
    let Some(granted) = granted else { return Err(invalid("code", format!("{provider_name} did not give access to {repository_asked}. Try again from its approval screen.")).into()) };
    let (token, repository) = match granted {
        GitToken::Refused { refused } => return Err(invalid("repository", refused).into()),
        GitToken::Token { token, repository } => (token, repository.unwrap_or_else(|| repository_asked.to_owned())),
    };
    let reference = connection_ref(&repository, branch);
    let signing_secret = provider.signing_secret();
    let shared = match &signing_secret {
        None => None,
        Some(_) => find_provider_connection(db, provider_name, &reference).await?,
    };
    if let Some(shared) = &shared
        && (shared.account_id != place.account_id || shared.sub_account_id.as_deref() != Some(place.sub_account_id.as_str()))
    {
        return Err(invalid("branch", format!("The branch {branch} of {repository} is linked in another Sub-account; unlink it there first.")).into());
    }
    let ours = repository_files(&row.files);
    let ours_text = text_files(&ours).collect();
    let head = match provider.read_ordered(&token, &repository, branch, &PROJECT_SHAPE, Some(&ours_text)).await? {
        OrderedGitRead::Revoked { .. } => return Err(invalid("code", format!("{provider_name} took its access to {repository} back. Try again from its approval screen.")).into()),
        OrderedGitRead::Files(files) => files,
    };
    let theirs = files_of(head.files);
    let held: Vec<&String> = theirs.keys().collect();
    let importing = head.commit.is_some() && held.iter().any(|path| matches!(file_kind(path), Some(FileKind::Style) | Some(FileKind::Page)));
    if !importing && !held.is_empty() {
        let named = held.iter().take(3).map(|p| p.as_str()).collect::<Vec<_>>().join(", ");
        let more = if held.len() > 3 { " and more" } else { "" };
        return Err(invalid("branch", format!("The branch {branch} of {repository} holds {named}{more} but no Site (styles.json and pages/), so nothing was linked. Link an empty branch, or one holding a Site.")).into());
    }
    let mut commit = head.commit.clone();
    if !importing {
        let message = format!("{}: linked at version {}\n", row.name, row.draft_version);
        let files = text_files(&ours).collect::<Vec<_>>();
        let pushed = provider.write_ordered(OrderedGitWriteAsk { token: &token, repository: &repository, branch, files: &files, message: &message, parent: head.commit.as_deref() }, &PROJECT_SHAPE).await?;
        match pushed {
            GitWrite::Revoked { .. } => return Err(invalid("code", format!("{provider_name} took its access to {repository} back. Try again from its approval screen.")).into()),
            GitWrite::Moved { .. } => return Err(invalid("branch", format!("Someone pushed to {branch} as it was being linked. Link it again.")).into()),
            GitWrite::Commit { commit: made } => {
                record_commit(db, &place, &row.id, row.draft_version, &made, &repository, "site").await?;
                commit = Some(made);
            }
        }
    }
    let token_id = secrets::put(db, PutSecret { purpose: TOKEN_PURPOSE.to_owned(), value: token.clone(), sub_account_id: None }).await?;
    let connection_id = match &signing_secret {
        None => None,
        Some(secret) => match &shared {
            Some(shared) => Some(shared.id.clone()),
            None => Some(add_provider_connection(db, &NewProviderConnection { id: None, provider: provider_name.to_owned(), reference: reference.clone(), secrets: vec![secret.clone()] }, Some(&gate())).await?),
        },
    };
    let app_id = new_id();
    if let Err(refused) = put_app_reach(db, &AppReach { app_id: app_id.clone(), sub_account_ids: Some(vec![place.sub_account_id.clone()]) }).await? {
        return Err(Error::other(refused.0));
    }
    let id = new_id();
    db.execute(
        "INSERT INTO sites_git_links (sub_account_id, account_id, id, project_id, provider, repository, branch, app_id, linked_by, status, token_secret_id, connection_id, last_commit, pushed_version, synced_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'linked', $10, $11, $12, $13, now())",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(row.id.as_str()),
            Param::from(provider_name),
            Param::from(repository.as_str()),
            Param::from(branch),
            Param::from(app_id.as_str()),
            Param::from(user.as_str()),
            Param::from(token_id.as_str()),
            connection_id.as_deref().map_or(Param::Null, Param::from),
            commit.as_deref().map_or(Param::Null, Param::from),
            Param::from(row.draft_version),
        ],
    )
    .await?;
    let mut imported = Value::Null;
    if importing && let Some(head_commit) = &head.commit {
        let (written, removed) = writes_of(&ours, &theirs);
        let mut version = row.draft_version;
        if !written.is_empty() || !removed.is_empty() {
            let files: Vec<Value> = written.iter().map(|path| json!({ "path": path, "content": theirs[path] })).collect();
            match ctx.tools().call(WRITE, json!({ "projectId": row.id, "files": files, "remove": removed, "expectedVersion": row.draft_version })).await? {
                CallResult::Err(error) => {
                    if error.code != ErrorCode::InvalidInput && error.code != ErrorCode::NotFound {
                        return Err(error.into());
                    }
                    let problems = problems_of(error.fields.as_ref(), &error.message, &written, &removed);
                    return Err(invalid("repository", format!("The Site on {branch} of {repository} fails our checks, so nothing was linked: {}", problem_text(&problems))).into());
                }
                CallResult::Ok { data, .. } => {
                    version = data.get("version").and_then(Value::as_i64).unwrap_or(version);
                    let now = require_project(db, &place, &row.id, &now_iso(&ctx), LoadOptions::default()).await?;
                    if same_value(&Value::Object(repository_files(&now.files)), &Value::Object(theirs.clone())) {
                        db.execute("UPDATE sites_git_links SET pushed_version = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &id, version]).await?;
                    }
                }
            }
        }
        imported = json!({ "commit": head_commit, "version": version });
        record_commit(db, &place, &row.id, version, head_commit, &repository, "repository").await?;
    }
    let Some(link) = live_link(db, &place, &row.id, false).await? else { return Err(Error::other("the repository link vanished as it was made")) };
    changed(&ctx, LINK_KIND, &link.id, None, (&snapshot(&link), 1));
    let mut data = Map::new();
    data.insert("projectId".into(), json!(row.id));
    data.insert("repository".into(), json!(link.repository));
    data.insert("branch".into(), json!(link.branch));
    data.insert("appId".into(), json!(app_id));
    data.insert("imported".into(), imported.get("version").cloned().unwrap_or(Value::Null));
    let mut event = BusinessEventInput::new("sites.git.linked", data);
    event.record_kind = Some(PROJECT_KIND.to_owned());
    event.record_id = Some(row.id.clone());
    ctx.activity.event(event);
    let mut answer = out(&link);
    answer["imported"] = imported;
    Ok(answer)
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let Some(link) = live_link(db, &place, &row.id, true).await? else {
        return Err(invalid("projectId", "This Site is not linked to a repository: link one with sites.git.connect first.").into());
    };
    let on = input.get("publishOnPush").and_then(Value::as_bool).unwrap_or(false);
    if link.publish_on_push == on {
        return Ok(kept(&ctx, out(&link)));
    }
    let saved = one(
        db,
        "UPDATE sites_git_links SET publish_on_push = $4, version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        params![&place.sub_account_id, &place.account_id, &link.id, on],
    )
    .await?;
    let mut after = link.clone();
    after.publish_on_push = on;
    after.version = saved.map(|r| r.string("version")).unwrap_or_else(|| link.version.clone());
    let num = |text: &str| text.parse::<i64>().unwrap_or(0);
    changed(&ctx, LINK_KIND, &link.id, Some((&snapshot(&link), num(&link.version))), (&snapshot(&after), num(&after.version)));
    Ok(out(&after))
}

async fn disconnect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let Some(link) = live_link(db, &place, &row.id, true).await? else {
        let Some(earlier) = newest_link(db, &place, &row.id).await? else { return Err(invalid("projectId", "This Site is not linked to a repository.").into()) };
        return Ok(kept(&ctx, out(&earlier)));
    };
    let token = token_of(db, &link).await?;
    if let (Some(token), Some(provider)) = (&token, provider_named(&ctx, &link.provider)) {
        let _ = provider.revoke(token).await;
    }
    let after = one(
        db,
        "UPDATE sites_git_links SET status = 'unlinked', pending = NULL, token_secret_id = NULL, connection_id = NULL, version = version + 1, updated_at = now()
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        params![&place.sub_account_id, &place.account_id, &link.id],
    )
    .await?;
    if let Some(secret) = &link.token_secret_id {
        secrets::delete(db, secret).await?;
    }
    if let Some(connection) = &link.connection_id {
        let others = one(db, "SELECT count(*)::text AS n FROM sites_git_links WHERE sub_account_id = $1 AND account_id = $2 AND connection_id = $3 AND status = 'linked'", params![&place.sub_account_id, &place.account_id, connection]).await?;
        if others.and_then(|r| r.i64("n")).unwrap_or(0) == 0 {
            revoke_provider_connection(db, connection, Some(&gate())).await?;
        }
    }
    let _ = revoke_app_reach(db, &link.app_id).await?;
    let mut unlinked = link.clone();
    unlinked.status = "unlinked".to_owned();
    changed(&ctx, LINK_KIND, &link.id, Some((&snapshot(&link), link.version.parse().unwrap_or(0))), (&snapshot(&unlinked), after.and_then(|r| r.i64("version")).unwrap_or(0)));
    let mut data = Map::new();
    data.insert("projectId".into(), json!(row.id));
    data.insert("repository".into(), json!(link.repository));
    data.insert("branch".into(), json!(link.branch));
    data.insert("attentionResolved".into(), json!(attention_key(&row.id)));
    let mut event = BusinessEventInput::new("sites.git.unlinked", data);
    event.record_kind = Some(PROJECT_KIND.to_owned());
    event.record_id = Some(row.id.clone());
    ctx.activity.event(event);
    let Some(now) = newest_link(db, &place, &row.id).await? else { return Err(Error::other("the repository link vanished as it was unlinked")) };
    Ok(out(&now))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let link = live_link(db, &place, &row.id, false).await?;
    Ok(json!({ "link": link.as_ref().map_or(Value::Null, out) }))
}

async fn sync(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db_of(&ctx)?, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let Some(link) = live_link(db_of(&ctx)?, &place, &row.id, false).await? else {
        return Err(invalid("projectId", "This Site is not linked to a repository: link one with sites.git.connect first.").into());
    };
    let done = apply_as_app(&ctx, &place, &link).await?;
    let now = live_link(db_of(&ctx)?, &place, &row.id, false).await?.unwrap_or(link);
    let commit = done.get("commit").and_then(Value::as_str).unwrap_or("").to_owned();
    let applied = if done.get("applied") == Some(&Value::Bool(true)) && done.get("commit").is_some_and(|c| !c.is_null()) { vec![done["commit"].clone()] } else { Vec::new() };
    let refused: Vec<Value> = done.get("problems").and_then(Value::as_array).map_or(&[][..], Vec::as_slice).iter().map(|p| json!({ "commit": commit, "file": p["path"], "reason": p["message"] })).collect();
    Ok(kept(&ctx, json!({ "link": out(&now), "applied": applied, "refused": refused, "conflicts": done.get("conflicts").cloned().unwrap_or_else(|| json!([])) })))
}

fn attention_event(ctx: &Ctx, kind: &'static str, project_id: &str, data: Value) {
    let mut event = BusinessEventInput::new(kind, data.as_object().cloned().unwrap_or_default());
    event.record_kind = Some(PROJECT_KIND.to_owned());
    event.record_id = Some(project_id.to_owned());
    ctx.activity.event(event);
}

fn right() -> Value {
    json!({ "module": MODULE, "action": "manage-settings" })
}

async fn apply(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions { lock: true, ..LoadOptions::default() }).await?;
    let link = live_link(db, &place, &row.id, true).await?;
    let Some(link) = link.filter(|l| l.app_id == ctx.tenant.principal.id) else { return Err(forbidden("Only the repository link of this Site saves its commits.", None).into()) };
    let provider = provider_of(&ctx, &link.provider, "provider")?;
    let Some(token) = token_of(db, &link).await? else { return Err(invalid("projectId", "This link keeps no token; link the repository again.").into()) };
    let revoked = || -> Error { invalid("projectId", format!("{} took its access to {} back: link the repository again.", link.provider, link.repository)).into() };
    let ours = repository_files(&row.files);
    let ours_text = text_files(&ours).collect();
    let head = match provider.read_ordered(&token, &link.repository, &link.branch, &PROJECT_SHAPE, Some(&ours_text)).await? {
        OrderedGitRead::Revoked { .. } => return Err(revoked()),
        OrderedGitRead::Files(files) => files,
    };
    let nothing = |commit: Option<&str>| json!({ "commit": commit, "applied": false, "version": null, "problems": [], "conflicts": [] });
    let Some(commit) = head.commit.clone().filter(|c| Some(c) != link.last_commit.as_ref() || !link.pending.is_null()) else { return Ok(kept(&ctx, nothing(head.commit.as_deref()))) };
    let held = |problems: &Value| json!({ "commit": commit, "applied": false, "version": null, "problems": problems, "conflicts": [] });
    if link.pending["state"] == json!("refused") && link.pending["commit"] == json!(commit) && link.pending["draftVersion"] == json!(row.draft_version) {
        return Ok(kept(&ctx, held(&link.pending["problems"])));
    }
    let base = match &link.last_commit {
        None => Files::new(),
        Some(last) => match provider.read_ordered(&token, &link.repository, last, &PROJECT_SHAPE, Some(&ours_text)).await? {
            OrderedGitRead::Revoked { .. } => return Err(revoked()),
            OrderedGitRead::Files(files) => files_of(files.files),
        },
    };
    let theirs = files_of(head.files);
    let (merged, conflicts) = merge_files(&base, &ours, &theirs);
    let (written, removed) = writes_of(&ours, &merged);
    let mark = |pushed: Option<i64>, landed: Option<i64>| {
        let (sub, account, id, commit) = (place.sub_account_id.clone(), place.account_id.clone(), link.id.clone(), commit.clone());
        async move {
            db.execute(
                "UPDATE sites_git_links SET last_commit = $4, pending = NULL, pushed_version = coalesce($5, pushed_version), landed_commit = CASE WHEN $6::integer IS NULL THEN landed_commit ELSE $4 END, landed_version = coalesce($6, landed_version), synced_at = now(), updated_at = now()
            WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &[Param::from(sub), Param::from(account), Param::from(id), Param::from(commit), pushed.map_or(Param::Null, Param::from), landed.map_or(Param::Null, Param::from)],
            )
            .await
        }
    };
    if written.is_empty() && removed.is_empty() {
        let same = same_value(&Value::Object(ours.clone()), &Value::Object(theirs.clone()));
        mark(same.then_some(row.draft_version), None).await?;
        record_commit(db, &place, &row.id, row.draft_version, &commit, &link.repository, "repository").await?;
        attention_event(&ctx, "sites.git.synced", &row.id, json!({ "projectId": row.id, "commit": commit, "attentionResolved": attention_key(&row.id) }));
        if !same && !link.pending.is_null() {
            attention_event(&ctx, PUSH_DUE, &row.id, json!({ "projectId": row.id, "version": row.draft_version }));
        }
        return Ok(nothing(Some(&commit)));
    }
    let files: Vec<Value> = written.iter().map(|path| json!({ "path": path, "content": merged.get(path).and_then(Value::as_str).unwrap_or("") })).collect();
    let saved = ctx.tools().call(WRITE, json!({ "projectId": row.id, "files": files, "remove": removed, "expectedVersion": row.draft_version })).await?;
    let data = match saved {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => {
            if error.code != ErrorCode::InvalidInput && error.code != ErrorCode::NotFound {
                return Err(error.into());
            }
            let problems = problems_of(error.fields.as_ref(), &error.message, &written, &removed);
            let fields = error.fields.clone().unwrap_or_default();
            let waits = !fields.is_empty() && fields.iter().all(|f| f.path == "expectedVersion");
            let state = if waits { "waiting" } else { "refused" };
            let told = link.pending["commit"] == json!(commit) && link.pending["state"] == json!(state) && link.pending["problems"] == json!(problems);
            let pending = json!({ "commit": commit, "state": state, "problems": problems, "draftVersion": row.draft_version });
            db.execute("UPDATE sites_git_links SET pending = $4, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &link.id, stringify(&pending)]).await?;
            if told {
                return Ok(kept(&ctx, held(&pending["problems"])));
            }
            if waits {
                attention_event(
                    &ctx,
                    "sites.git.waiting",
                    &row.id,
                    json!({
                        "projectId": row.id,
                        "commit": commit,
                        "attention": {
                            "key": attention_key(&row.id),
                            "kind": "sites-git-waiting",
                            "title": format!("A commit to {} waits to come into '{}'", link.repository, row.name),
                            "detail": format!("Commit {} on {} changes a page being edited now: {} It comes in with the next push, or sync it once the page is free.", short(&commit), link.branch, problem_text(&problems)),
                            "fix": { "label": "Bring the commit in now", "tool": "sites.git.sync", "input": { "projectId": row.id }, "url": null },
                            "about": { "kind": PROJECT_KIND, "id": row.id },
                            "right": right(),
                        },
                    }),
                );
                return Ok(held(&pending["problems"]));
            }
            let outcome = CheckOutcome { state: CheckState::Failure, description: format!("Not applied: {}", problem_text(&problems)), url: None };
            let _ = provider.report(&token, &link.repository, &commit, &outcome).await;
            attention_event(
                &ctx,
                "sites.git.refused",
                &row.id,
                json!({
                    "projectId": row.id,
                    "commit": commit,
                    "problems": problems,
                    "attention": {
                        "key": attention_key(&row.id),
                        "kind": "sites-git-refused",
                        "title": format!("A commit to {} was not applied to '{}'", link.repository, row.name),
                        "detail": format!("Commit {} on {} failed our checks, so the draft stays as it was: {} What is saved here goes to the repository once that is fixed there.", short(&commit), link.branch, problem_text(&problems)),
                        "fix": { "label": "Fix the file in the repository and push again", "tool": "sites.git.sync", "input": { "projectId": row.id }, "url": null },
                        "about": { "kind": PROJECT_KIND, "id": row.id },
                        "right": right(),
                    },
                }),
            );
            return Ok(held(&pending["problems"]));
        }
    };
    let version = data.get("version").and_then(Value::as_i64).unwrap_or(0);
    let now = require_project(db, &place, &row.id, &now_iso(&ctx), LoadOptions::default()).await?;
    let same = same_value(&Value::Object(repository_files(&now.files)), &Value::Object(theirs.clone()));
    mark(same.then_some(version), Some(version)).await?;
    record_commit(db, &place, &row.id, version, &commit, &link.repository, "repository").await?;
    let mut applied = Map::new();
    applied.insert("projectId".into(), json!(row.id));
    applied.insert("commit".into(), json!(commit));
    applied.insert("version".into(), json!(version));
    applied.insert("conflicts".into(), json!(conflicts));
    applied.insert("attentionResolved".into(), json!(attention_key(&row.id)));
    attention_event(&ctx, APPLIED, &row.id, Value::Object(applied));
    if !conflicts.is_empty() {
        let more = if conflicts.len() > 10 { format!(", and {} more", conflicts.len() - 10) } else { String::new() };
        let named = format!("{}{more}", conflicts.iter().take(10).cloned().collect::<Vec<_>>().join(", "));
        let one_file = conflicts.len() == 1;
        attention_event(
            &ctx,
            "sites.git.conflict",
            &row.id,
            json!({
                "projectId": row.id,
                "commit": commit,
                "conflicts": conflicts,
                "kept": { "project": row.draft_version, "repository": version },
                "attention": {
                    "key": conflict_key(&row.id),
                    "kind": "sites-git-conflict",
                    "news": true,
                    "title": format!("'{}' and {} both changed the same file{}", row.name, link.repository, if one_file { "" } else { "s" }),
                    "detail": format!("Both this Site and commit {} on {} changed {named}. Both are kept: version {} has this Site's, and version {version}, the draft now, has the repository's with every other change from both sides. To keep this Site's instead, copy {} back from version {}.", short(&commit), link.branch, row.draft_version, if one_file { "that file" } else { "those files" }, row.draft_version),
                    "about": { "kind": PROJECT_KIND, "id": row.id },
                    "right": right(),
                },
            }),
        );
    }
    Ok(json!({ "commit": commit, "applied": true, "version": version, "problems": [], "conflicts": conflicts }))
}

enum Attempt {
    Done(Option<String>),
    Moved(LinkRow),
    Stopped(LinkRow, bool),
}

async fn push_attempt(ctx: &Ctx, place: &Place, project_id: &str) -> Result<Attempt, Error> {
    let db = db_of(ctx)?;
    let Some(link) = live_link(db, place, project_id, true).await? else { return Ok(Attempt::Done(None)) };
    let row = require_project(db, place, &link.project_id, &now_iso(ctx), LoadOptions::default()).await.ok();
    let Some(row) = row.filter(|row| link.pushed_version.is_none_or(|pushed| row.draft_version > pushed)) else { return Ok(Attempt::Done(link.last_commit.clone())) };
    let provider = provider_named(ctx, &link.provider);
    let token = token_of(db, &link).await?;
    let (Some(provider), Some(token)) = (provider, token) else { return Ok(Attempt::Done(link.last_commit.clone())) };
    if !link_stands(&deps(ctx)?.platform, &place.account_id, &place.sub_account_id, &link.app_id).await? {
        return Ok(Attempt::Stopped(link, true));
    }
    let message = message_for(ctx, db, place, &row, Some(&link), link.pushed_version).await?;
    let files = text_files(&repository_files(&row.files)).collect::<Vec<_>>();
    let pushed = provider.write_ordered(OrderedGitWriteAsk { token: &token, repository: &link.repository, branch: &link.branch, files: &files, message: &message, parent: link.last_commit.as_deref() }, &PROJECT_SHAPE).await?;
    let commit = match pushed {
        GitWrite::Revoked { .. } => return Ok(Attempt::Stopped(link, false)),
        GitWrite::Moved { .. } => return Ok(Attempt::Moved(link)),
        GitWrite::Commit { commit } => commit,
    };
    if Some(&commit) != link.last_commit.as_ref() {
        record_commit(db, place, &row.id, row.draft_version, &commit, &link.repository, "site").await?;
    }
    db.execute(
        "UPDATE sites_git_links SET last_commit = $4, pending = NULL, pushed_version = $5, synced_at = now(), updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![&place.sub_account_id, &place.account_id, &link.id, &commit, row.draft_version],
    )
    .await?;
    attention_event(ctx, "sites.git.pushed", &row.id, json!({ "projectId": row.id, "commit": commit, "version": row.draft_version, "attentionResolved": attention_key(&row.id) }));
    Ok(Attempt::Done(Some(commit)))
}

fn stopped(ctx: &Ctx, link: &LinkRow, linker: bool) -> Value {
    let detail = if linker {
        format!("Whoever linked {} no longer works here, so saves no longer go to it and its pushes are not taken. Unlink it and link it again to go on.", link.repository)
    } else {
        format!("{} no longer lets this Site reach {} (its App was uninstalled, or the repository was taken out of it), so saves no longer go to it. Unlink it and link it again to go on.", link.provider, link.repository)
    };
    attention_event(
        ctx,
        "sites.git.stopped",
        &link.project_id,
        json!({
            "projectId": link.project_id,
            "attention": {
                "key": attention_key(&link.project_id),
                "kind": "sites-git-stopped",
                "title": format!("The link to {} stopped", link.repository),
                "detail": detail,
                "fix": { "label": "Unlink it", "tool": "sites.git.disconnect", "input": { "projectId": link.project_id }, "url": null },
                "about": { "kind": PROJECT_KIND, "id": link.project_id },
                "right": right(),
            },
        }),
    );
    json!({ "commit": link.last_commit })
}

async fn push(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(project_id) = input.get("recordId").and_then(Value::as_str).map(str::to_owned) else { return Ok(kept(&ctx, json!({ "commit": null }))) };
    let place = place_of(&ctx.tenant)?;
    let mut attempt = push_attempt(&ctx, &place, &project_id).await?;
    if let Attempt::Moved(link) = attempt {
        apply_as_app(&ctx, &place, &link).await?;
        attempt = push_attempt(&ctx, &place, &project_id).await?;
    }
    match attempt {
        Attempt::Moved(link) if link.pending["state"] != json!("refused") => Err(ToolError::new(ErrorCode::Internal, format!("{} kept moving while the draft was written to it; it is tried again.", link.repository)).into()),
        Attempt::Stopped(link, linker) => Ok(stopped(&ctx, &link, linker)),
        Attempt::Moved(LinkRow { last_commit: commit, .. }) | Attempt::Done(commit) => {
            let out = json!({ "commit": commit });
            Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
        }
    }
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let none = || json!({ "built": false, "published": false });
    let Some(record_id) = input.get("recordId").and_then(Value::as_str) else { return Ok(kept(&ctx, none())) };
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let link = live_link(db, &place, record_id, false).await?;
    let Some(link) = link else { return Ok(kept(&ctx, none())) };
    let (Some(commit), Some(version)) = (link.landed_commit.clone(), link.landed_version) else { return Ok(kept(&ctx, none())) };
    let provider = provider_named(&ctx, &link.provider);
    let token = token_of(db, &link).await?;
    let project_id = link.project_id.clone();
    let tenant = app_tenant(&place.account_id, &place.sub_account_id, &link.app_id);
    let platform = deps(&ctx)?.platform.clone();
    let (repository, publish_on_push) = (link.repository.clone(), link.publish_on_push);
    let work_project = project_id.clone();
    let work_commit = commit.clone();
    let outcome = ctx
        .services
        .outside(
            Box::new(move |_caller| {
                Box::pin(async move {
                    let built = platform.runtime().run("sites.previews.create", json!({ "projectId": work_project, "version": version }), CallOptions::new(tenant.clone(), Surface::Rest)).await;
                    let published = match (&built, publish_on_push) {
                        (CallResult::Ok { .. }, true) => Some(platform.runtime().run("sites.projects.publish", json!({ "id": work_project, "version": version }), CallOptions::new(tenant, Surface::Rest)).await),
                        _ => None,
                    };
                    let live = match &published {
                        None => String::new(),
                        Some(CallResult::Ok { .. }) => " and is live".to_owned(),
                        Some(CallResult::Err(error)) => format!("; not put live: {}", error.message),
                    };
                    let said = match &built {
                        CallResult::Ok { data, .. } => CheckOutcome { state: CheckState::Success, description: format!("Version {version} built{live}. The preview link works for 15 minutes."), url: data.get("url").and_then(Value::as_str).map(str::to_owned) },
                        CallResult::Err(error) => CheckOutcome { state: CheckState::Failure, description: format!("Version {version} did not build: {}", error.message), url: None },
                    };
                    if let (Some(provider), Some(token)) = (&provider, &token) {
                        let _ = provider.report(token, &repository, &work_commit, &said).await;
                    }
                    let error = match &built {
                        CallResult::Ok { .. } => Value::Null,
                        CallResult::Err(error) => json!(error.message),
                    };
                    Ok(json!({ "built": built.ok(), "error": error, "published": matches!(published, Some(CallResult::Ok { .. })) }))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::ChecksFirst) }),
        )
        .await?;
    let built = outcome.get("built") == Some(&Value::Bool(true));
    let published = outcome.get("published") == Some(&Value::Bool(true));
    if built {
        let mut data = Map::new();
        data.insert("projectId".into(), json!(project_id));
        data.insert("commit".into(), json!(commit));
        data.insert("version".into(), json!(version));
        data.insert("published".into(), json!(published));
        data.insert("attentionResolved".into(), json!(build_key(&project_id)));
        attention_event(&ctx, "sites.git.built", &project_id, Value::Object(data));
    } else {
        let error = outcome.get("error").and_then(Value::as_str).unwrap_or("the build failed").to_owned();
        attention_event(
            &ctx,
            "sites.git.build-failed",
            &project_id,
            json!({
                "projectId": project_id,
                "commit": commit,
                "version": version,
                "attention": {
                    "key": build_key(&project_id),
                    "kind": "sites-git-build-failed",
                    "title": format!("Commit {} to {} did not build", short(&commit), link.repository),
                    "detail": format!("{error}. Nothing went live. Fix it in the repository and push again."),
                    "about": { "kind": PROJECT_KIND, "id": project_id },
                    "right": right(),
                },
            }),
        );
    }
    Ok(json!({ "built": built, "published": published }))
}

fn branch_of(reference: &str) -> Option<&str> {
    reference.strip_prefix("refs/heads/")
}

async fn receive(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let full_name = input["repository"]["full_name"].as_str().unwrap_or("").to_owned();
    let branch = if input.get("deleted") == Some(&Value::Bool(true)) { None } else { branch_of(text(&input, "ref")) };
    let links: Vec<LinkRow> = match branch {
        None => Vec::new(),
        Some(branch) => db
            .query(&format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND repository = $3 AND branch = $4 AND status = 'linked' ORDER BY linked_at, id"), params![&place.sub_account_id, &place.account_id, &full_name, branch])
            .await?
            .iter()
            .map(link_row)
            .collect(),
    };
    if links.is_empty() {
        return Ok(kept(&ctx, json!({ "received": true, "applied": false, "commit": null })));
    }
    let live = one(db, "SELECT tenancy.sub_account_live($1, $2) AS live", params![&place.account_id, &place.sub_account_id]).await?;
    if live.and_then(|r| r.bool("live")) != Some(true) {
        return Err(forbidden("This Site's Sub-account is in the trash, so pushes to its repository are not taken.", None).into());
    }
    let platform = deps(&ctx)?.platform.clone();
    let mut standing = Vec::new();
    for link in links {
        if link_stands(&platform, &place.account_id, &place.sub_account_id, &link.app_id).await? {
            standing.push(link);
        }
    }
    if standing.is_empty() {
        return Err(forbidden(format!("The link to {full_name} stopped: whoever linked it no longer works here."), None).into());
    }
    let results = apply_all_as_apps(&ctx, &place, &standing).await?;
    let applied = results.iter().any(|r| r.get("applied") == Some(&Value::Bool(true)));
    let commit = results.iter().find_map(|r| r.get("commit").filter(|c| !c.is_null()).cloned()).unwrap_or(Value::Null);
    Ok(kept(&ctx, json!({ "received": true, "applied": applied, "commit": commit })))
}

async fn approval(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(setup) = git(&ctx.services.seams()) else { return Err(invalid("projectId", "No repository provider is set up on this installation.").into()) };
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let no_screen = || -> Error { invalid("projectId", format!("{} has no approval screen set up here; link with a code from it through sites.git.connect.", setup.name)).into() };
    let sign_in = git_sign_in(&ctx)?;
    let host = one(db, "SELECT current_setting('mados.request_host', true) AS host", &[]).await?.and_then(|r| r.str("host")).filter(|h| !h.is_empty());
    let origin = host.map(|h| format!("https://{h}"));
    let state = sign_in.state(&sign_in_place(&place, acting_user(&ctx.tenant)), &setup.name, origin.as_deref(), Some(&row.id));
    let redirect_uri = sign_in.redirect_uri(&setup.name);
    let Some(url) = setup.provider.approval_url(&state, &redirect_uri, text(&input, "repository")).await else { return Err(no_screen()) };
    let url = url?;
    let callback_origin = crate::url::parse(&redirect_uri).map(|u| u.origin).unwrap_or_default();
    Ok(json!({ "provider": setup.name, "url": url, "state": state, "callbackOrigin": callback_origin, "installUrl": setup.provider.install_url() }))
}

static NOT_SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^a-z0-9]+").expect("not slug"));
static EDGE_DASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new("^-+|-+$").expect("edge dashes"));

fn as_bytes(files: &Files) -> Vec<(String, Vec<u8>)> {
    files
        .iter()
        .map(|(path, content)| {
            let text = content.as_str().unwrap_or("");
            (path.clone(), if file_kind(path) == Some(FileKind::Asset) { node_base64(text) } else { text.as_bytes().to_vec() })
        })
        .collect()
}

async fn kept_files(ctx: &Ctx, held: &Files, files: &Files) -> Result<Vec<(String, Vec<u8>)>, Error> {
    let Some(raw) = held.get(UPLOADED).and_then(Value::as_str) else { return Ok(as_bytes(files)) };
    let own = uploaded_files(ctx, &*deps(ctx)?, raw).await?.0;
    Ok(own.iter().map(|(path, file)| (path.clone(), node_base64(file["body"].as_str().unwrap_or_default()))).collect())
}

async fn export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let lowered = madops_base::shared::js::to_lower(&row.name);
    let slug = EDGE_DASHES.replace_all(&NOT_SLUG.replace_all(&lowered, "-"), "").into_owned();
    let slug = if slug.is_empty() { "site".to_owned() } else { slug };
    if input.get("format").and_then(Value::as_str) == Some("zip") {
        let saved_at = madops_base::js::date_parse(&row.saved_at).unwrap_or(0);
        let zipped = zip_of(&kept_files(&ctx, &row.files, &repository_files(&row.files)).await?, saved_at)?;
        return Ok(json!({ "fileName": format!("{slug}.zip"), "contentType": "application/zip", "content": STANDARD.encode(zipped), "commits": null, "head": null }));
    }
    let link = live_link(db, &place, &row.id, false).await?;
    let mut writer = BundleWriter::new();
    let mut names = Names::new();
    let mut head: Option<String> = None;
    let mut commits = 0i64;
    let mut after = 0i64;
    loop {
        let found = db
            .query(
                "SELECT v.version, v.files, v.note, v.changed, v.restored_from, v.saved_by_kind, v.saved_by_id, v.on_behalf_of, v.saved_at,
                  (SELECT c.commit FROM sites_git_commits c WHERE c.sub_account_id = v.sub_account_id AND c.account_id = v.account_id AND c.project_id = v.project_id AND c.version = v.version ORDER BY c.recorded_at DESC LIMIT 1) AS commit
             FROM sites_versions v
            WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.project_id = $3 AND v.version > $4 AND v.deleted_at IS NULL ORDER BY v.version LIMIT 25",
                params![&place.sub_account_id, &place.account_id, &row.id, after],
            )
            .await?;
        if found.is_empty() {
            break;
        }
        for v in &found {
            after = v.i64("version").unwrap_or(after);
            let kind = v.string("saved_by_kind");
            let id = v.string("saved_by_id");
            let who = who_saved(&ctx, link.as_ref(), &kind, &id, v.str("on_behalf_of").as_deref(), &mut names).await?;
            let changed_paths: Vec<String> = v.value("changed").as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str).map(str::to_owned).collect();
            let changed = if changed_paths.is_empty() { String::new() } else { format!("\n\nChanged {}.", changed_paths.join(", ")) };
            let restored = v.i64("restored_from").map_or_else(String::new, |from| format!(", restored from version {from}"));
            let matched = v.str("commit").map_or_else(String::new, |commit| format!("\n\nRepository-Commit: {commit}"));
            let mut files = v.value("files").as_object().cloned().unwrap_or_default();
            let manifest = repository_files(&files).get(MANIFEST_FILE).cloned().unwrap_or_else(|| json!(""));
            files.insert(MANIFEST_FILE.to_owned(), manifest);
            let message = format!("{} (version {}{restored}){changed}{matched}", v.string("note"), after);
            let email = format!("{id}@{kind}.invalid");
            let at_ms = madops_base::js::date_parse(&v.string("saved_at")).unwrap_or(0);
            head = Some(writer.commit(&BundleCommit { files: kept_files(&ctx, &files, &files).await?, author_name: &who, author_email: &email, at_ms, message: &message }));
            commits += 1;
        }
        if writer.bytes() > MOST_EXPORT_BYTES {
            return Err(invalid("projectId", format!("This Site's history is over {} MB, more than one export answers. Link a repository to keep its history there, or download its code as a zip.", MOST_EXPORT_BYTES / 1_000_000)).into());
        }
    }
    let bundle = writer.finish()?;
    Ok(json!({ "fileName": format!("{slug}.bundle"), "contentType": "application/octet-stream", "bundle": bundle.map(|b| STANDARD.encode(b)).unwrap_or_default(), "commits": commits, "head": head }))
}

fn push_schema() -> Schema {
    z::loose_object([
        ("ref", z::string().min(1).max(250.0)),
        ("after", z::string().min(1).max(100.0).optional()),
        ("deleted", z::boolean().optional()),
        ("repository", z::loose_object([("full_name", z::string().min(1).max(150.0))])),
    ])
}

fn ingress() -> madops_base::tool::SignedIngress {
    hmac_ingress(HmacIngressOptions {
        find: Arc::new(|provider: String, reference: String| {
            Box::pin(async move {
                let Some(platform) = platform_of() else { return Ok(None) };
                let db = Database::borrow(&platform.database.app).await?;
                find_provider_connection(&db, &provider, &reference).await
            })
        }),
        connection: Arc::new(|input: &Value, _request: &IngressRequest| {
            let branch = branch_of(input.get("ref").and_then(Value::as_str).unwrap_or(""))?;
            let setup = git(&platform_of()?.seams)?;
            Some((setup.name.clone(), connection_ref(input["repository"]["full_name"].as_str().unwrap_or(""), branch)))
        }),
        accepts: Arc::new(|provider: &str| platform_of().and_then(|p| git(&p.seams)).is_some_and(|setup| setup.name == provider)),
        signed: Arc::new(|_input: &Value, request: &IngressRequest| request.body.clone()),
        signature: Arc::new(|_input: &Value, request: &IngressRequest| request.headers.get("x-hub-signature-256").and_then(|given| given.strip_prefix("sha256=")).map(str::to_owned)),
        event_id: Arc::new(|_signed: &str, input: &Value| {
            let after = input.get("after").and_then(Value::as_str)?;
            Some(format!("{} {} {after}", input["repository"]["full_name"].as_str().unwrap_or(""), input.get("ref").and_then(Value::as_str).unwrap_or("")))
        }),
        algorithm: Default::default(),
        encoding: Default::default(),
        timestamp: None,
        now: None,
        replayed: Some(Arc::new(|saved: Value| {
            let mut saved = saved;
            if let Some(object) = saved.as_object_mut() {
                object.insert("applied".into(), Value::Bool(false));
            }
            saved
        })),
        quota: None,
        after_region_loss: None,
    })
}

fn event_example(kind: &str) -> Value {
    json!({ "eventId": EXAMPLE_ID, "type": kind, "recordKind": PROJECT_KIND, "recordId": EXAMPLE_ID })
}

pub fn tools() -> Vec<Tool> {
    let mut connect_out = link_fields();
    connect_out.push(("imported", z::object([("commit", z::string()), ("version", z::number().int())]).nullable()));
    vec![
        record_tool(Tool {
            name: "sites.git.connect",
            title: "Link a Site to a repository",
            description: "Links a Site to a branch of a repository the business controls, with the code the provider's approval screen gave and the state sites.git.approval made (for this Sub-account and Site, and unexpired; any other is refused). With create, makes the repository first, through the provider's App, as a new private one. A branch that already holds a Site in our format (styles.json, pages/, components/, and pages.json, the pages manifest: names, addresses and redirects) comes in as the Site's next version, after the same checks as any agent's write (imported); any other branch gets the Site's files at once, every other file of it staying as it is. From then on each saved version goes to the branch as a commit naming who changed what, and a commit pushed to the branch comes back as a new version saved by the link's own App, then built and previewed. The provider's token is kept only for this and never shown again. Unlink it any time with sites.git.disconnect.",
            input: z::object([
                ("projectId", ID.clone()),
                ("provider", z::string().min(1).max(64.0)),
                ("repository", repository_schema()),
                ("branch", branch_schema()),
                ("code", not_a_guess(z::string().min(1).max(2000.0))),
                ("state", z::string().min(1).max(2000.0)),
                ("create", z::boolean().optional()),
            ]),
            output: z::object(connect_out),
            tables: vec!["sites_git_links"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("Unlink it with sites.git.disconnect: the token is deleted and later pushes are ignored."),
            sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
            permission: manage(),
            includes: vec![WRITE],
            examples: vec![json!({ "projectId": EXAMPLE_ID, "provider": "git", "repository": "acme/home", "branch": "main", "code": "git-code", "state": "the-state-sites.git.approval-answered" })],
            handler: handler(connect),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.git.approval",
            title: "The repository provider's approval screen",
            description: "The address of the repository provider's approval screen for linking a Site to a branch of a repository, and the state it carries (made for this Sub-account and Site, working an hour), and where the business first installs the provider's App on the account that holds the repository (installUrl, when it has one). The screen sends the person back to our page, which hands the code and state to the page that asked; sites.git.connect then links with both.",
            input: z::object([("projectId", ID.clone()), ("repository", repository_schema()), ("branch", branch_schema())]),
            output: z::object([("provider", z::string()), ("url", z::url()), ("state", z::string()), ("callbackOrigin", z::string()), ("installUrl", z::url().nullable())]),
            action_class: ActionClass::Read,
            permission: manage(),
            examples: vec![json!({ "projectId": EXAMPLE_ID, "repository": "acme/home", "branch": "main" })],
            handler: handler(approval),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.git.update",
            title: "Change how a Site's repository link publishes",
            description: "Sets whether a push to the linked branch also publishes what it brings (publishOnPush, off until set). Off, a push is saved as a version, built and previewed, and the live site stays as it is. On, the link's App also publishes it, with the same checks and holds as any publish, capped by the Role of whoever linked the repository. Turning it on needs the right to publish in Sites.",
            input: z::object([("projectId", ID.clone()), ("publishOnPush", z::boolean())]),
            output: link_schema(),
            tables: vec!["sites_git_links"],
            action_class: ActionClass::Reversible,
            permission: manage(),
            performs: Some(Arc::new(|input: &Value| {
                if input.get("publishOnPush") == Some(&Value::Bool(true)) {
                    vec![PerformedAction { tool: "sites.projects.publish".to_owned(), input: json!({ "id": input.get("projectId").cloned().unwrap_or(Value::Null) }) }]
                } else {
                    Vec::new()
                }
            })),
            examples: vec![json!({ "projectId": EXAMPLE_ID, "publishOnPush": true })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.git.disconnect",
            title: "Unlink a Site from its repository",
            description: "Unlinks a Site from its repository: the token is deleted, the link's App ends, and commits pushed later are ignored. The Site keeps every version and keeps publishing; what is in the repository stays there.",
            input: z::object([("projectId", ID.clone())]),
            output: link_schema(),
            tables: vec!["sites_git_links"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The token is deleted; linking again needs the provider's approval."),
            permission: manage(),
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(disconnect),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.git.get",
            title: "Read a Site's repository link",
            description: "Whether a Site is linked to a repository: the provider, repository and branch, the link's App, whether it publishes on push, the newest commit both sides hold, and pending: a newer commit that is not in yet, refused by our checks (with each file and why) or waiting for a page someone is editing. Never the token.",
            input: z::object([("projectId", ID.clone())]),
            output: z::object([("link", link_schema().nullable())]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.git.sync",
            title: "Bring in a repository's newest commit now",
            description: "Reads the linked branch now and brings its newest commit in as a new version, saved by the link's App, as a push would: merged with what changed here since, a file both sides changed taking the repository's (conflicts names them; the version before keeps this Site's). A commit that fails our checks is not applied: the answer and Needs attention say which file and why, what it changed comes in with the commit that fixes it, and no save here goes over it until then.",
            input: z::object([("projectId", ID.clone())]),
            output: z::object([
                ("link", link_schema()),
                ("applied", z::array(z::string())),
                ("refused", z::array(z::object([("commit", z::string()), ("file", z::string()), ("reason", z::string())]))),
                ("conflicts", z::array(z::string())),
            ]),
            tables: vec!["sites_git_links"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What a commit brings is a version of its own, undone through its own entry."),
            permission: manage(),
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(sync),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: APPLY,
            title: "Save a repository's newest commit",
            description: "For a repository link's own App only: reads the linked branch and saves its newest commit as the Site's next version through sites.files.write, with the same checks as any agent's write, merged file by file with what changed here since the commit both last held (a file both changed takes the repository's and is named). A commit that fails the checks is not applied and Needs attention says which file and why; one that changes a page someone is editing waits for the next push or sync.",
            input: z::object([("projectId", ID.clone())]),
            output: applied_schema(),
            tables: vec!["sites_git_links"],
            action_class: ActionClass::Reversible,
            principals: vec![PrincipalKind::App],
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            includes: vec![WRITE],
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(apply),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.git.push",
            title: "Write a saved version to the linked branch",
            description: "The platform's own job: once a linked Site's save commits, writes its draft to the linked branch as a commit naming each version since and who saved it, unless the branch holds that version already (one the branch itself brought). When someone pushed to the branch first, their commit comes in first, merged, and the draft goes on top of it; while our checks refuse that commit, nothing is written over it.",
            input: event_job_input(),
            output: z::object([("commit", z::string().nullable())]),
            tables: vec!["sites_git_links"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A commit in the repository stays there; a later version goes on top of it."),
            principals: vec![PrincipalKind::System],
            permission: view(),
            on_events: vec![PUSH_DUE],
            when_paused: Some(WhenPaused::Hold),
            platform_calls: vec!["users.get"],
            examples: vec![event_example(PUSH_DUE)],
            handler: handler(push),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.git.preview",
            title: "Build what a commit brought",
            description: "The platform's own job: once a commit from the linked branch is saved as a version, builds that version in the sandbox as the link's App and gives a preview link, publishes it when the link publishes on push, and shows the outcome beside the commit on the provider (a commit status with the preview link, which works for 15 minutes). A build that fails says why there and in Needs attention.",
            input: event_job_input(),
            output: z::object([("built", z::boolean()), ("published", z::boolean())]),
            tables: vec!["sites_git_links"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A build and its preview change no file; a publish it made is undone through its own entry."),
            principals: vec![PrincipalKind::System],
            permission: view(),
            on_events: vec![APPLIED],
            when_paused: Some(WhenPaused::Drop),
            examples: vec![event_example(APPLIED)],
            handler: handler(preview),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.git.events.receive",
            title: "Receive a repository's pushes",
            description: "Takes the repository provider's signed push events. A push to a linked branch brings its newest commit in as a new version, saved by the link's App with the same checks as any agent's write and merged with what changed here since; a push to any other branch, a branch deleted, or a push after unlinking changes nothing. Trusted only through the provider's signature; each push applies once.",
            input: push_schema(),
            output: z::object([("received", z::boolean()), ("applied", z::boolean()), ("commit", z::string().nullable())]),
            tables: vec!["sites_git_links"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A commit brought in is a version of its own, undone through its own entry."),
            principals: vec![PrincipalKind::Provider],
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            ingress: Some(ingress()),
            examples: vec![json!({ "ref": "refs/heads/main", "after": "abc123", "repository": { "full_name": "acme/home" } })],
            handler: handler(receive),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.git.export",
            title: "Download a Site's code or history",
            description: "Downloads a Site, whether or not a repository is linked, as a base64 file to save under fileName (bundle for a Git bundle, content for a zip). format bundle (the default): its whole history as a Git bundle, each saved version one commit on main, by whoever saved it and when, with what it changed, holding every file of the Site (site.json, its settings, too; assets as their bytes); clone it with git clone <file>, and the same versions give the same commits every time, so a later export pulls on top of an earlier one. format zip: the draft's code as a zip, the files a linked repository holds (with pages.json, the pages manifest).",
            input: z::object([("projectId", ID.clone()), ("format", z::enumeration(&["bundle", "zip"]).optional())]),
            output: z::object([
                ("fileName", z::string()),
                ("contentType", z::string()),
                ("bundle", z::string().optional()),
                ("content", z::string().optional()),
                ("commits", z::number().int().nullable()),
                ("head", z::string().nullable()),
            ]),
            action_class: ActionClass::Read,
            permission: view(),
            includes: vec!["users.get"],
            examples: vec![json!({ "projectId": EXAMPLE_ID }), json!({ "projectId": EXAMPLE_ID, "format": "zip" })],
            handler: handler(export),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
