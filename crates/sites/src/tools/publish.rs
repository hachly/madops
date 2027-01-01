// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::Module;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::js::node_base64;
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::params;
use madops_base::record::attachments::{CreatedBy, FilePut, OwnedFile, add_owned_file};
use madops_base::record::references::WORKFLOW_USAGE;
use madops_base::record::schemas::ID;
use madops_base::record::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, Place, db_of, one, place_of, record_tool, rows};
use madops_base::seams::code_runtime::code_runtime;
use madops_base::seams::declared::records::{FilePlace, require_file_reads};
use madops_base::seams::declared::sites::{BuildFailure, BuildJob, DrawError, SiteDrawing};
use madops_base::tenant::SEND_LIMITED_AGENTS;
use madops_base::tool::{ActionClass, Calls, PerformedAction, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use super::domains::{domain_host, domain_schema, normal_host, plan_domain_check};
use crate::blocks::{drawn_files, names_blocks};
use crate::business_name::BUSINESS;
use crate::components::SITE_PACKAGES;
use crate::deps::{Deps, deps, now_iso, project_out};
use crate::executables::{CodeChange, build_outside, hold_new_code, may_hold_code};
use crate::form_host::with_draft_forms;
use crate::format::{Checked, Files, Problem, UPLOADED, check_files, component_types, content_of, keys, nodes, nodes_of, page_of, site_of};
use crate::languages::translated_body;
use crate::gone::{ADS_USING, anyway, asked_in_use};
use crate::library::library;
use crate::new_project::{NewProject, insert_new_project};
use crate::placeholders::{AS_IT_IS, as_it_is, hold, places_in};
use crate::save::{SaveOptions, place_of_problem, publisher, refuse, refuse_one, save_files};
use crate::schemas::{instant, project};
use crate::static_seo::static_pages;
use crate::seo_site::{business_now, describes_business, hmac_hex, index_now_key, with_site_meta};
use crate::store::{LoadOptions, MODULE, ProjectRow, change_project, require_project, set_settings, start_settings, state_of, version_of};
use crate::split_tests::{SecondPage, running_tests, with_second};
use crate::tools::chat_widgets::chat_scripts;
use crate::tools::editor::project_of_input;
use crate::visitors::consent::{consent_head, gated_scripts_html, with_banner};
use crate::visitors::site::SITE_TOKEN;
use crate::webinars::tell_moved;
pub use madops_base::digest::sha256_hex as hash_token;
use madops_base::json::text_of as text;

pub const PREVIEW_SECONDS: i64 = 15 * 60;
const REUSE_SECONDS: i64 = 10 * 60;
const FORM_UPDATE: &str = "sites.forms.update";

pub fn preview_token(key: &[u8], id: &str) -> String {
    hmac_hex(key, id)[..48].to_owned()
}

fn int(input: &Value, key: &str) -> Option<i64> {
    input.get(key).and_then(Value::as_f64).map(|n| n as i64)
}

pub struct Target {
    pub version: i64,
    pub files: Files,
    pub saved_at: String,
}

pub async fn files_of(ctx: &Ctx, row: &ProjectRow, version: Option<i64>) -> Result<Target, Error> {
    match version {
        None => Ok(Target { version: row.draft_version, files: row.files.clone(), saved_at: row.saved_at.clone() }),
        Some(v) if v == row.draft_version => Ok(Target { version: row.draft_version, files: row.files.clone(), saved_at: row.saved_at.clone() }),
        Some(v) => {
            let found = version_of(db_of(ctx)?, &place_of(&ctx.tenant)?, &row.id, v).await?;
            match found.filter(|f| !f.files.is_empty()) {
                Some(found) => Ok(Target { version: found.version, files: found.files, saved_at: found.saved_at }),
                None => Err(refuse(&[Problem::new("version", format!("This project has no version {v}."))])),
            }
        }
    }
}

fn structured_data(schema: Option<&Value>) -> String {
    let Some(Value::Array(items)) = schema else { return String::new() };
    if items.is_empty() {
        return String::new();
    }
    let value = if items.len() == 1 { items[0].clone() } else { Value::Array(items.clone()) };
    format!("<script type=\"application/ld+json\">{}</script>", stringify(&value).replace('<', "\\u003c"))
}

fn scripts_html(scripts: Option<&Value>, placement: &str) -> String {
    gated_scripts_html(scripts.and_then(Value::as_array).map(Vec::as_slice), placement)
}

fn put_defined(out: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value.filter(|v| !v.is_null()) {
        out.insert(key.to_owned(), value.clone());
    }
}

fn variants_of(result: &Checked, files: &Files, saved_at: &str) -> Vec<Value> {
    let site = &result.site;
    let default = site["languages"]["default"].as_str().unwrap_or("").to_owned();
    let mut languages = vec![default.clone()];
    languages.extend(site["languages"]["others"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
    let prefixed = |language: &str, path: &str| -> String {
        if language == default {
            path.to_owned()
        } else if path == "/" {
            format!("/{language}/")
        } else {
            format!("/{language}{path}")
        }
    };
    let entries = site["pages"].as_array().cloned().unwrap_or_default();
    languages
        .iter()
        .map(|language| {
            let pages: Vec<Value> = entries
                .iter()
                .map(|entry| {
                    let id = entry["id"].as_str().unwrap_or("");
                    let entry_path = entry["path"].as_str().unwrap_or("");
                    let page = result.page(id).cloned().unwrap_or_else(|| json!({ "format": 1, "kind": "web", "body": [] }));
                    let content = if *language == default { None } else { content_of(files, language, id) };
                    let mut seo = page.get("seo").and_then(Value::as_object).cloned().unwrap_or_default();
                    if let Some(Value::Object(extra)) = content.as_ref().and_then(|c| c.get("seo")) {
                        for (k, v) in extra {
                            seo.insert(k.clone(), v.clone());
                        }
                    }
                    let mut seo_out = Map::new();
                    for key in ["title", "description", "image", "canonical"] {
                        put_defined(&mut seo_out, key, seo.get(key));
                    }
                    for key in ["noindex", "nofollow"] {
                        if let Some(v) = seo.get(key) {
                            seo_out.insert(key.to_owned(), v.clone());
                        }
                    }
                    let page_code = page.get("code");
                    let mut code = Map::new();
                    if let Some(css) = page_code.and_then(|c| c.get("css")) {
                        code.insert("css".into(), css.clone());
                    }
                    let scripts = page_code.and_then(|c| c.get("scripts"));
                    code.insert("head".into(), json!(format!("{}{}", structured_data(page.get("schema")), scripts_html(scripts, "head"))));
                    code.insert("body".into(), json!(scripts_html(scripts, "body")));
                    let body = nodes(page.get("body")).to_vec();
                    let body = match content.as_ref().and_then(|c| c.get("texts")).and_then(Value::as_object) {
                        Some(texts) => translated_body(&body, texts, "body"),
                        None => body,
                    };
                    let alternates: Vec<Value> = if languages.len() > 1 { languages.iter().map(|other| json!({ "language": other, "path": prefixed(other, entry_path) })).collect() } else { Vec::new() };
                    json!({
                        "id": id,
                        "name": entry["name"],
                        "path": prefixed(language, entry_path),
                        "alternates": alternates,
                        "savedAt": saved_at,
                        "seo": seo_out,
                        "code": code,
                        "body": body,
                    })
                })
                .collect();
            json!({ "language": language, "pages": pages })
        })
        .collect()
}

fn type_of_path(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

pub enum BuildErr {
    Refused(Error),
    Failure(BuildFailure),
    Other(Error),
}

impl BuildErr {
    pub fn to_value(&self) -> Value {
        match self {
            Self::Refused(error) => match error.as_tool() {
                Some(tool) => json!({ "refused": serde_json::to_value(tool).unwrap_or(Value::Null) }),
                None => json!({ "other": error.to_string() }),
            },
            Self::Failure(failure) => json!({ "failure": serde_json::to_value(failure).unwrap_or(Value::Null) }),
            Self::Other(error) => json!({ "other": error.to_string() }),
        }
    }

    pub fn from_value(value: &Value) -> Option<Self> {
        if let Some(refused) = value.get("refused") {
            return serde_json::from_value::<ToolError>(refused.clone()).ok().map(|e| Self::Refused(e.into()));
        }
        if let Some(failure) = value.get("failure") {
            return serde_json::from_value::<BuildFailure>(failure.clone()).ok().map(Self::Failure);
        }
        value.get("other").map(|m| Self::Other(Error::other(m.as_str().unwrap_or(""))))
    }

    pub fn into_error(self) -> Error {
        match self {
            Self::Refused(error) | Self::Other(error) => error,
            Self::Failure(failure) => refuse(&[Problem::new("id", failure.message)]),
        }
    }
}

async fn assets_of(deps: &Deps, files: &Files) -> Result<Map<String, Value>, BuildErr> {
    let mut out = Map::new();
    let mut archives: Vec<(String, Vec<u8>)> = Vec::new();
    for path in keys(files) {
        if !path.starts_with("assets/") {
            continue;
        }
        let bytes = node_base64(files.get(&path).and_then(Value::as_str).unwrap_or(""));
        if path.to_lowercase().ends_with(".zip") {
            archives.push((path, bytes));
        } else {
            out.insert(path.clone(), json!({ "contentType": type_of_path(&path), "body": STANDARD.encode(&bytes), "base64": true }));
        }
    }
    let unpacked = deps.renderer.unpack_archives(archives).await.map_err(BuildErr::Other)?;
    if !unpacked.problems.is_empty() {
        return Err(BuildErr::Failure(BuildFailure { message: format!("The build was refused before anything ran: {}", unpacked.problems.join(" ")), component: None, before: true }));
    }
    for (path, bytes) in unpacked.files {
        out.insert(path.clone(), json!({ "contentType": type_of_path(&path), "body": STANDARD.encode(&bytes), "base64": true }));
    }
    Ok(out)
}

#[derive(Clone, Copy, Default)]
pub struct BuildOptions {
    pub preview: bool,
    pub editing: bool,
    pub canvas: Option<i64>,
}

pub async fn build_project(deps: &Deps, sub_account_id: &str, row: &ProjectRow, files: &Files, saved_at: &str, options: BuildOptions) -> Result<Map<String, Value>, BuildErr> {
    if let Some(raw) = files.get("static.upload").and_then(Value::as_str) {
        let mut source: Value = serde_json::from_str(raw).map_err(|_| BuildErr::Other(Error::other("Invalid stored Site upload.")))?;
        let saved = source.as_object_mut().and_then(|s| s.remove("pages"));
        let files = if let Some(validated) = source.get("validated").and_then(Value::as_object) {
            if !deps.isolated_hosting().await.map_err(BuildErr::Other)? {
                return Err(BuildErr::Refused(refuse_one("files", "Set up separate HTTPS hosting and preview domains outside the app domain before accepting uploads.")));
            }
            validated.clone()
        } else {
            let built = static_files(deps, source, &row.site_key).await.map_err(BuildErr::Refused)?;
            built["files"].as_object().cloned().ok_or_else(|| BuildErr::Other(Error::other("Missing static files.")))?
        };
        let saved = saved.unwrap_or_else(|| Value::Array(static_pages(&files, &row.site_key)));
        let pages = nodes(Some(&saved)).iter().map(|p| json!({"id": p["id"], "path": p["path"], "noindex": p["noindex"], "canonical": p["canonical"], "base": p["base"]})).collect();
        return Ok(with_site_meta(&files, &Map::from_iter([("pages".into(), Value::Array(pages))])));
    }
    let (result, problems) = check_files(&deps.renderer, files).await.map_err(BuildErr::Other)?;
    if !problems.is_empty() {
        let mapped: Vec<Problem> = problems
            .iter()
            .map(|problem| {
                let (file, at) = place_of_problem(problem);
                Problem::new("id", format!("{file}{}: {}", if at.is_empty() { String::new() } else { format!(" ({at})") }, problem.message))
            })
            .collect();
        return Err(BuildErr::Refused(refuse(&mapped)));
    }
    let assets = assets_of(deps, files).await?;
    let mut used: Vec<String> = Vec::new();
    for (_, page) in &result.pages {
        for type_ in component_types(page) {
            if let Some(name) = type_.strip_prefix("custom/")
                && !used.iter().any(|u| u == name)
            {
                used.push(name.to_owned());
            }
        }
    }
    let site = &result.site;
    let mut seo = Map::new();
    for key in ["title", "description", "image", "verification", "aiCrawlers", "llmsTxt"] {
        if let Some(value) = site["seo"].get(key) {
            seo.insert(key.to_owned(), value.clone());
        }
    }
    seo.entry("title").or_insert_with(|| json!(BUSINESS));
    let style_css = result.styles.get("css").and_then(Value::as_str).unwrap_or("");
    let site_css = site["code"].get("css").and_then(Value::as_str).unwrap_or("");
    let css: Vec<&str> = [style_css, site_css].into_iter().filter(|c| !c.is_empty()).collect();
    let scripts = site["code"].get("scripts");
    let mut inputs = Map::new();
    inputs.insert("projectName".into(), json!(row.name));
    inputs.insert("type".into(), json!(row.type_));
    inputs.insert("variants".into(), Value::Array(variants_of(&result, files, saved_at)));
    inputs.insert("notFound".into(), site["notFound"].clone());
    inputs.insert("redirects".into(), site["redirects"].clone());
    inputs.insert("seo".into(), Value::Object(seo));
    inputs.insert(
        "code".into(),
        json!({
            "css": css.join("\n"),
            "head": format!("{}{}", consent_head(&row.site_key, &format!("{}://{}/_ps/consent.js", deps.sites_scheme, deps.sites_domain)), scripts_html(scripts, "head")),
            "body": scripts_html(scripts, "body"),
        }),
    );
    inputs.insert("tokens".into(), result.styles["tokens"].clone());
    inputs.insert("formBase".into(), json!(deps.form_base));
    inputs.insert("site".into(), json!(row.site_key));
    inputs.insert("fonts".into(), result.styles["fonts"].clone());
    if options.preview {
        inputs.insert("annotate".into(), json!(true));
        inputs.insert("preview".into(), json!(true));
        inputs.insert("editing".into(), json!(options.editing));
        inputs.insert("canvas".into(), json!(options.canvas.is_some()));
        inputs.insert("now".into(), json!(options.canvas));
    }
    let runtime = code_runtime(&deps.platform.seams).ok_or_else(|| BuildErr::Other(Error::other("No code runtime is registered: the code-runtime crate provides it")))?;
    let job = BuildJob { tenant: sub_account_id.to_owned(), files: files.clone(), components: result.components.iter().map(|(n, i)| (n.clone(), i.built())).collect(), used, inputs };
    let built = match deps.renderer.build_site(runtime, job).await {
        Ok(built) => built,
        Err(DrawError::Build(failure)) => return Err(BuildErr::Failure(failure)),
        Err(DrawError::Other(error)) => return Err(BuildErr::Other(error)),
    };
    let mut out = assets;
    for (path, file) in built.files {
        out.insert(path, serde_json::to_value(file).unwrap_or(Value::Null));
    }
    let text = |body: &Value| json!({ "contentType": "text/plain; charset=utf-8", "body": body });
    if let Some(robots) = site["seo"].get("robots") {
        out.insert("robots.txt".into(), text(robots));
    }
    if let Some(llms) = site["seo"].get("llms") {
        out.insert("llms.txt".into(), text(llms));
    }
    Ok(out)
}

pub fn publishing_grant(ctx: &Ctx) -> Value {
    match &ctx.grant_id {
        Some(grant) => json!(grant),
        None if SEND_LIMITED_AGENTS.contains(&ctx.tenant.principal.kind) => json!(ctx.tenant.principal.id),
        None => Value::Null,
    }
}

fn live_of(ctx: &Ctx, version: i64, build_id: &str, now: &str) -> Value {
    json!({ "version": version, "buildId": build_id, "publishedAt": now, "publishedBy": publisher(ctx).to_json(), "grantId": publishing_grant(ctx) })
}

async fn build_files(db: &Db, place: &Place, id: &str) -> Result<Option<Map<String, Value>>, Error> {
    let found = one(db, "SELECT files FROM sites_builds WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, id]).await?;
    Ok(found.map(|row| match row.value("files") {
        Value::Object(files) => files,
        _ => Map::new(),
    }))
}

struct Built {
    id: String,
    version: i64,
    files: Map<String, Value>,
    source: Files,
    type_: String,
}

pub async fn code_of(all: &Deps, db: &Db, place: &Place, row: &ProjectRow, install: &Value) -> Result<String, Error> {
    let chat = chat_scripts(all, db, place, &row.id).await?;
    Ok(chat + &crate::tools::connect::snippet(all, &row.site_key, "", install["tracking"] == true, false, install["enhanceForms"] == true, false))
}

pub fn add_code(files: &mut Map<String, Value>, code: &str) {
    if code.is_empty() {
        return;
    }
    for file in files.values_mut().filter(|f| f["contentType"].as_str().is_some_and(|t| t.starts_with("text/html"))) {
        let Some(body) = file["body"].as_str() else { continue };
        let encoded = file["base64"] == true;
        let mut bytes = if encoded { node_base64(body) } else { body.as_bytes().to_vec() };
        let at = bytes.windows(7).rposition(|s| s.eq_ignore_ascii_case(b"</body>")).unwrap_or(bytes.len());
        bytes.splice(at..at, code.bytes());
        file["body"] = json!(if encoded { STANDARD.encode(bytes) } else { String::from_utf8_lossy(&bytes).into_owned() });
    }
}

async fn hold_new_code_of(ctx: &Ctx, all: &Deps, builds: &[Built], seconds: &[(SecondPage, Map<String, Value>)]) -> Result<(), Error> {
    if !may_hold_code(ctx) {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut changes = Vec::new();
    for built in builds {
        let row = require_project(db, &place, &built.id, &now_iso(ctx), LoadOptions::default()).await?;
        let live = if row.live.is_null() || row.deleted_at.is_some() { None } else { build_files(db, &place, row.live["buildId"].as_str().unwrap_or("")).await? };
        for (test, next) in seconds.iter().filter(|(test, _)| test.project_id == built.id) {
            let mut was = live.clone().unwrap_or_default();
            was.insert("second/index.html".into(), json!({ "contentType": "text/html; charset=utf-8", "body": test.html }));
            changes.push(CodeChange { next: next.clone(), live: Some(was) });
        }
        changes.push(CodeChange { next: built.files.clone(), live });
    }
    hold_new_code(ctx, &all.renderer, &all.form_base, &changes).await
}

fn placed_forms(files: &Files) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    fn walk(nodes: &[Value], ids: &mut Vec<String>) {
        for n in nodes {
            if n.get("type").and_then(Value::as_str) == Some("form")
                && let Some(Value::String(id)) = n.get("props").and_then(|p| p.get("formId"))
                && !ids.contains(id)
            {
                ids.push(id.clone());
            }
            walk(nodes_of(n), ids);
        }
    }
    for entry in site_of(files)["pages"].as_array().cloned().unwrap_or_default() {
        if let Some(page) = page_of(files, entry["id"].as_str().unwrap_or("")) {
            walk(nodes(page.get("body")), &mut ids);
        }
    }
    ids
}

fn keep_build(ctx: &Ctx, place: &Place, row: &ProjectRow, version: i64, status: &str, files: Option<&Map<String, Value>>, error: Option<&str>, log: &[String]) -> String {
    let id = new_id();
    let args = vec![
        Param::from(place.sub_account_id.as_str()),
        Param::from(place.account_id.as_str()),
        Param::from(id.as_str()),
        Param::from(row.id.as_str()),
        Param::from(version),
        Param::from(status),
        Param::from(stringify(&Value::Object(files.cloned().unwrap_or_default())).as_str()),
        error.map_or(Param::Null, Param::from),
        Param::array(log),
        Param::from(iso_ms(ctx.now()).as_str()),
    ];
    ctx.keep(Box::new(move |tx: Db| {
        Box::pin(async move {
            tx.query(
                "INSERT INTO sites_builds (sub_account_id, account_id, id, project_id, version, status, files, error, log, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
                &args,
            )
            .await?;
            Ok(())
        })
    }));
    id
}

async fn components(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let lib = library(&all.renderer).await?;
    let prop = |name: &str, type_: &str, required: bool, choices: Option<&Vec<String>>| {
        let mut out = json!({ "name": name, "type": type_, "required": required });
        if let Some(choices) = choices {
            out["choices"] = json!(choices);
        }
        out
    };
    let mut list: Vec<Value> = lib
        .specs
        .iter()
        .map(|spec| {
            json!({
                "type": spec.type_,
                "title": spec.title,
                "props": spec.props.iter().map(|p| prop(&p.name, serde_json::to_value(p.type_).ok().and_then(|t| t.as_str().map(str::to_owned)).as_deref().unwrap_or(""), p.required, p.choices.as_ref())).collect::<Vec<_>>(),
                "children": spec.children,
                "custom": false,
            })
        })
        .collect();
    if let Some(project_id) = input.get("projectId").and_then(Value::as_str) {
        let row = require_project(db_of(&ctx)?, &place_of(&ctx.tenant)?, project_id, &now_iso(&ctx), LoadOptions::default()).await?;
        let checked = crate::save::checked(&all.renderer, &row.files, None).await?;
        for (_, info) in &checked.components {
            list.push(json!({
                "type": format!("custom/{}", info.name),
                "title": info.name,
                "props": info.editable.iter().map(|e| prop(&e.name, serde_json::to_value(&e.type_).ok().and_then(|t| t.as_str().map(str::to_owned)).as_deref().unwrap_or(""), false, e.choices.as_ref())).collect::<Vec<_>>(),
                "children": true,
                "custom": true,
            }));
        }
    }
    Ok(json!({ "components": list }))
}

async fn build_start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let files = drawn_files(&ctx, &place, &row.files).await?;
    match build_project(&all, &place.sub_account_id, &row, &files, &row.saved_at, BuildOptions::default()).await {
        Ok(built) => {
            if files.contains_key("static.upload") {
                crate::store::check_storage(db, &place, &row.id, &built, false).await?;
            }
            let count = built.keys().filter(|p| p.as_str() != "_site.json").count();
            let log = vec![format!("Built {count} files from version {}.", row.draft_version)];
            let id = keep_build(&ctx, &place, &row, row.draft_version, "succeeded", Some(&built), None, &log);
            Ok(json!({ "id": id, "status": "succeeded", "error": null, "log": log, "version": row.draft_version }))
        }
        Err(BuildErr::Other(error)) => Err(error),
        Err(failed) => {
            let (message, status) = match &failed {
                BuildErr::Refused(error) => (error.as_tool().map(|t| t.message.clone()).unwrap_or_else(|| error.to_string()), "refused"),
                BuildErr::Failure(failure) => (failure.message.clone(), if failure.before { "refused" } else { "failed" }),
                BuildErr::Other(_) => unreachable!(),
            };
            let log = vec![message.clone()];
            let id = keep_build(&ctx, &place, &row, row.draft_version, status, None, Some(&message), &log);
            Ok(json!({ "id": id, "status": status, "error": message, "log": log, "version": row.draft_version }))
        }
    }
}

async fn build_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let found = rows(
        db,
        "SELECT id, version, status, error, log, created_at FROM sites_builds WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 ORDER BY created_at DESC LIMIT $4",
        params![&place.sub_account_id, &place.account_id, &row.id, int(&input, "limit").unwrap_or(20)],
    )
    .await?;
    let live_build = row.live.get("buildId").and_then(Value::as_str).map(str::to_owned);
    let builds: Vec<Value> = found
        .iter()
        .map(|b| {
            let id = b.string("id");
            json!({ "id": id, "version": b.value("version"), "status": b.string("status"), "error": b.value("error"), "log": b.value("log"), "live": live_build.as_deref() == Some(id.as_str()), "createdAt": b.string("created_at") })
        })
        .collect();
    Ok(json!({ "builds": builds }))
}

fn site_meta(files: &Map<String, Value>) -> Value {
    let body = files.get("_site.json").and_then(|f| f.get("body")).and_then(Value::as_str).unwrap_or("{\"pages\":[]}");
    crate::jsjson::js_parse(body).unwrap_or_else(|_| json!({ "pages": [] }))
}

async fn one_page(all: &Deps, files: &Map<String, Value>, page_id: &str, path: &str) -> Result<Map<String, Value>, Error> {
    let own = all.renderer.file_for(path).await?;
    let meta = site_meta(files);
    let mut out = Map::new();
    for (name, file) in files {
        let content_type = file.get("contentType").and_then(Value::as_str).unwrap_or("");
        let page = name.ends_with(".html") || content_type.starts_with("text/html");
        if *name == own || (!page && name != "_site.json") {
            out.insert(name.clone(), file.clone());
        }
    }
    let mut next = meta.as_object().cloned().unwrap_or_default();
    let pages: Vec<Value> = meta["pages"].as_array().cloned().unwrap_or_default().into_iter().filter(|p| p.get("id").and_then(Value::as_str) == Some(page_id)).collect();
    next.insert("pages".into(), Value::Array(pages));
    next.insert("redirects".into(), json!([]));
    next.insert("only".into(), json!(page_id));
    out.insert("_site.json".into(), json!({ "contentType": "application/json", "body": stringify(&Value::Object(next)) }));
    Ok(out)
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let target = files_of(&ctx, &row, int(&input, "version")).await?;
    let page_id = input.get("pageId").and_then(Value::as_str).map(str::to_owned);
    let language = input.get("language").and_then(Value::as_str).map(str::to_owned);
    let path_of = |files: &Map<String, Value>| -> Result<String, Error> {
        let meta = site_meta(files);
        if page_id.is_none() && language.is_none() {
            return Ok("/".to_owned());
        }
        let found = meta["pages"].as_array().into_iter().flatten().find(|p| {
            page_id.as_deref().is_none_or(|id| p.get("id").and_then(Value::as_str) == Some(id)) && language.as_deref().is_none_or(|l| p.get("language").and_then(Value::as_str) == Some(l))
        });
        match found {
            Some(p) => Ok(p.get("path").and_then(Value::as_str).unwrap_or("").to_owned()),
            None => Err(refuse(&[match &page_id {
                None => Problem::new("language", format!("This project has no language {}.", language.as_deref().unwrap_or(""))),
                Some(_) => Problem::new("pageId", "This project has no such page."),
            }])),
        }
    };
    let page_only = input.get("pageOnly") == Some(&Value::Bool(true));
    let only = if page_only { page_id.clone() } else { None };
    if page_only && only.is_none() {
        return Err(refuse(&[Problem::new("pageOnly", "Name the page (pageId) the link shows alone.")]));
    }
    let principal = format!("{}:{}", ctx.tenant.principal.kind.as_str(), ctx.tenant.principal.id);
    let reuse = one(
        db,
        "SELECT id, expires_at, files FROM sites_previews WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND version = $4 AND principal = $5
           AND expires_at > $6 AND ((files->'_site.json'->>'body')::jsonb->>'only') IS NOT DISTINCT FROM $7 ORDER BY expires_at DESC LIMIT 1",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(row.id.as_str()),
            Param::from(target.version),
            Param::from(principal.as_str()),
            Param::from(iso_ms(ctx.now() + REUSE_SECONDS * 1000).as_str()),
            only.as_deref().map_or(Param::Null, Param::from),
        ],
    )
    .await?;
    let key = all.preview_key()?;
    let link_to = |token: &str, path: &str| -> String {
        match &only {
            None => format!("{}://{token}.{}{path}", all.sites_scheme, all.preview_domain),
            Some(_) => format!("{}://{}.{}/_ps/member/{token}{path}", all.sites_scheme, row.site_key, all.sites_domain),
        }
    };
    if let Some(reuse) = reuse
        && !names_blocks(&target.files)?
    {
        let reuse_id = reuse.string("id");
        let reuse_files = match reuse.value("files") {
            Value::Object(files) => files,
            _ => Map::new(),
        };
        if !target.files.contains_key("static.upload") || site_meta(&reuse_files)["pages"].as_array().is_some_and(|pages| pages.iter().all(|p| p["id"].is_string())) {
            return Ok(json!({ "id": reuse_id, "url": link_to(&preview_token(&key, &reuse_id), &path_of(&reuse_files)?), "expiresAt": reuse.string("expires_at") }));
        }
    }
    let files = drawn_files(&ctx, &place, &target.files).await?;
    let options = if only.is_none() { BuildOptions { preview: true, editing: true, canvas: None } } else { BuildOptions::default() };
    let built = build_project(&all, &place.sub_account_id, &row, &files, &target.saved_at, options).await.map_err(BuildErr::into_error)?;
    let path = path_of(&built)?;
    let files = match &only {
        None => {
            let until = (ctx.now() + PREVIEW_SECONDS * 1000) / 1000;
            let mut built = built;
            for file in built.values_mut().filter(|file| file["contentType"].as_str().is_some_and(|kind| kind.starts_with("text/html"))) {
                if let Some(html) = file["body"].as_str() {
                    file["body"] = json!(with_draft_forms(&key, html, until));
                }
            }
            built
        }
        Some(only) => one_page(&all, &built, only, &path).await?,
    };
    let id = new_id();
    if target.files.contains_key("static.upload") {
        crate::store::check_storage(db, &place, &row.id, &files, false).await?;
    }
    let token = preview_token(&key, &id);
    let expires_at = iso_ms(ctx.now() + PREVIEW_SECONDS * 1000);
    let args = vec![
        Param::from(place.sub_account_id.as_str()),
        Param::from(place.account_id.as_str()),
        Param::from(id.as_str()),
        Param::from(hash_token(&token).as_str()),
        Param::from(row.id.as_str()),
        Param::from(target.version),
        Param::from(principal.as_str()),
        Param::from(stringify(&Value::Object(files)).as_str()),
        Param::from(expires_at.as_str()),
        Param::from(iso_ms(ctx.now()).as_str()),
    ];
    ctx.keep(Box::new(move |tx: Db| {
        Box::pin(async move {
            tx.query(
                "INSERT INTO sites_previews (sub_account_id, account_id, id, token_hash, project_id, version, principal, files, expires_at, created_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
                &args,
            )
            .await?;
            Ok(())
        })
    }));
    Ok(json!({ "id": id, "url": link_to(&token, &path), "expiresAt": expires_at }))
}

async fn with_live_seo(ctx: &Ctx, all: &Deps, built: &Built) -> Result<Map<String, Value>, Error> {
    let site = site_of(&built.source);
    let mut extra = Map::new();
    if site["seo"].get("indexNow") != Some(&Value::Bool(false)) {
        extra.insert("indexNowKey".into(), json!(index_now_key(&all.preview_key()?, &built.id)));
    }
    let own = site["pages"].as_array().into_iter().flatten().any(|entry| describes_business(page_of(&built.source, entry["id"].as_str().unwrap_or("")).as_ref().and_then(|p| p.get("schema"))));
    if !own
        && ["website", "funnel", "store", "blog", "webinar"].contains(&built.type_.as_str())
        && let Some(business) = business_now(ctx).await?
    {
        extra.insert("business".into(), business);
    }
    Ok(with_site_meta(&built.files, &extra))
}

fn ids_input() -> Schema {
    z::preprocess(
        |value, _| match value {
            None => None,
            Some(Value::Array(items)) => Some(Value::Array(items)),
            Some(other) => Some(Value::Array(vec![other])),
        },
        z::array(ID.clone()).max(100),
    )
}

fn left_blank(files: &Map<String, Value>) -> Vec<String> {
    let meta = site_meta(files);
    let name = |file: &str| {
        let at = file.strip_suffix("index.html").map_or(file, |at| at.trim_end_matches('/'));
        let page = meta["pages"].as_array().into_iter().flatten().find(|page| page["path"].as_str().is_some_and(|path| path.trim_matches('/') == at));
        page.and_then(|page| page["name"].as_str()).map_or_else(|| file.to_owned(), str::to_owned)
    };
    let pages: Vec<(String, String)> = files
        .iter()
        .filter(|(_, file)| file["contentType"].as_str().is_some_and(|kind| kind.starts_with("text/html")))
        .map(|(path, file)| {
            let body = file["body"].as_str().unwrap_or("");
            (name(path), if file["base64"] == true { String::from_utf8_lossy(&node_base64(body)).into_owned() } else { body.to_owned() })
        })
        .collect();
    places_in(pages.iter().map(|(name, html)| (name.as_str(), html.as_str())))
}

async fn publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let mut ids: Vec<String> = Vec::new();
    for id in input.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()).into_iter().chain(input.get("ids").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)) {
        if !ids.iter().any(|i| i == id) {
            ids.push(id.to_owned());
        }
    }
    if ids.is_empty() {
        return Err(refuse(&[Problem::new("id", "Name the project to publish (id), or several (ids).")]));
    }
    let version = int(&input, "version");
    if ids.len() > 1 && version.is_some() {
        return Err(refuse(&[Problem::new("version", "A version names one project: publish several without it.")]));
    }
    let place = place_of(&ctx.tenant)?;
    let mut targets: Vec<(ProjectRow, Target)> = Vec::new();
    for id in &ids {
        let first = require_project(db_of(&ctx)?, &place, id, &now_iso(&ctx), LoadOptions::default()).await?;
        let mut target = files_of(&ctx, &first, version).await?;
        target.files = drawn_files(&ctx, &place, &target.files).await?;
        targets.push((first, target));
    }
    let mut jobs: Vec<(ProjectRow, Files, String, Option<String>)> = targets.iter().map(|(row, t)| (row.clone(), t.files.clone(), t.saved_at.clone(), None)).collect();
    let mut tests: Vec<SecondPage> = Vec::new();
    for (row, target) in &targets {
        for test in running_tests(db_of(&ctx)?, &place, &row.id).await? {
            let site = site_of(&target.files);
            let path = site["pages"].as_array().into_iter().flatten().find(|p| p["id"] == *test.page_id).and_then(|p| p["path"].as_str()).map(str::to_owned);
            if let (Some(path), Some(files)) = (path, with_second(&target.files, &test.page_id, &test.body)) {
                jobs.push((row.clone(), drawn_files(&ctx, &place, &files).await?, target.saved_at.clone(), Some(path)));
                tests.push(test);
            }
        }
    }
    let work_deps: Arc<Deps> = all.clone();
    let sub = place.sub_account_id.clone();
    let local = jobs.iter().all(|(_, files, ..)| files.contains_key("static.upload"));
    let work = move || -> futures::future::BoxFuture<'static, Result<Value, Error>> {
        Box::pin(async move {
            let mut out = Vec::new();
            for (row, files, saved_at, second) in jobs {
                match build_project(&work_deps, &sub, &row, &files, &saved_at, BuildOptions::default()).await {
                    Ok(mut built) => {
                        if let Some(path) = second {
                            let name = work_deps.renderer.file_for(&path).await?;
                            built.retain(|file, _| *file == name);
                        }
                        out.push(Value::Object(built));
                    }
                    Err(failed) => return Ok(json!({ "error": failed.to_value(), "second": second })),
                }
            }
            Ok(json!({ "built": out }))
        })
    };
    let done = if local { work().await? } else { build_outside(&ctx, work).await? };
    if let Some(failed) = done.get("error") {
        let error = BuildErr::from_value(failed).map_or_else(|| Error::other("the build answered in another shape"), BuildErr::into_error);
        return Err(match (done["second"].as_str(), error.as_tool()) {
            (Some(path), Some(why)) => refuse_one("id", format!("The second version of {path} in its split test no longer builds: {} End that test, or change what it needs back, then publish.", why.message)),
            _ => error,
        });
    }
    let mut built_files = done["built"].as_array().cloned().unwrap_or_default();
    let mut seconds: Vec<(SecondPage, Map<String, Value>)> =
        tests.into_iter().zip(built_files.split_off(targets.len().min(built_files.len()))).map(|(test, files)| (test, files.as_object().cloned().unwrap_or_default())).collect();
    let mut builds: Vec<Built> = Vec::new();
    for ((first, target), files) in targets.iter().zip(built_files) {
        builds.push(Built { id: first.id.clone(), version: target.version, files: files.as_object().cloned().unwrap_or_default(), source: target.files.clone(), type_: first.type_.clone() });
    }
    let mut blanks = Vec::new();
    for (built, (row, _)) in builds.iter().zip(&targets) {
        blanks.extend(left_blank(&built.files).into_iter().map(|place| if builds.len() > 1 { format!("{}, {place}", row.name) } else { place }));
    }
    hold(&input, &blanks)?;
    for (built, (row, _)) in builds.iter_mut().zip(&targets) {
        let code = code_of(&all, db_of(&ctx)?, &place, row, input.get("install").unwrap_or(&row.settings["install"])).await?;
        add_code(&mut built.files, &code);
        for (_, files) in seconds.iter_mut().filter(|(test, _)| test.project_id == built.id) {
            add_code(files, &code);
        }
    }
    for i in 0..builds.len() {
        if builds[i].source.contains_key("static.upload") {
            continue;
        }
        let files = with_live_seo(&ctx, &all, &builds[i]).await?;
        builds[i].files = files;
    }
    hold_new_code_of(&ctx, &all, &builds, &seconds).await?;
    let db = db_of(&ctx)?;
    let now = now_iso(&ctx);
    let mut answered: Vec<ProjectRow> = Vec::new();
    let mut last_build: Option<String> = None;
    let mut changed_any = false;
    for built in &builds {
        let row = require_project(db, &place, &built.id, &now, LoadOptions { lock: true, trash: false }).await?;
        crate::store::require_serving(db, &row.site_key).await?;
        if let Some(install) = input.get("install").filter(|install| **install != row.settings["install"]) {
            let mut settings = row.settings.clone();
            settings["install"] = install.clone();
            set_settings(&ctx, db, &place, &row, &settings, &now).await?;
        }
        for (test, files) in seconds.iter().filter(|(test, _)| test.project_id == built.id) {
            let Some(html) = files.values().next().and_then(|f| f["body"].as_str()) else { continue };
            db.query("UPDATE sites_split_tests SET variant_html = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &test.test_id, html]).await?;
        }
        let live = live_of(&ctx, built.version, "", &now);
        if !row.live.is_null()
            && row.live.get("version").and_then(Value::as_f64) == Some(built.version as f64)
            && row.live["publishedBy"].get("kind") == live["publishedBy"].get("kind")
            && row.live["publishedBy"].get("id") == live["publishedBy"].get("id")
            && row.live.get("grantId") == Some(&live["grantId"])
        {
            let current_id = row.live["buildId"].as_str().unwrap_or("").to_owned();
            if let Some(current) = build_files(db, &place, &current_id).await?
                && same_value(&Value::Object(current), &Value::Object(built.files.clone()))
            {
                answered.push(row);
                last_build = Some(current_id);
                continue;
            }
        }
        if built.source.contains_key("static.upload") {
            crate::store::check_storage(db, &place, &row.id, &built.files, true).await?;
        }
        let build_id = new_id();
        db.query(
            "INSERT INTO sites_builds (sub_account_id, account_id, id, project_id, version, status, files, created_at) VALUES ($1, $2, $3, $4, $5, 'succeeded', $6, $7)",
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from(build_id.as_str()),
                Param::from(row.id.as_str()),
                Param::from(built.version),
                Param::from(stringify(&Value::Object(built.files.clone())).as_str()),
                Param::from(now.as_str()),
            ],
        )
        .await?;
        let host = format!("{}.{}", row.site_key, all.sites_domain);
        let signals = all.renderer.value("reviewSignals", vec![Value::Object(built.files.clone()), json!(host)]).await?;
        add_public_token(db, &NewPublicToken { kind: SITE_TOKEN.to_owned(), value: Some(row.site_key.clone()), expires_at: None, plain: true }).await?;
        let mut next = state_of(&row);
        let mut next_live = live.clone();
        next_live["buildId"] = json!(build_id);
        next_live["signals"] = signals;
        crate::store::publication(&ctx, &row, &next_live).await?;
        next["live"] = next_live;
        answered.push(change_project(&ctx, db, &place, &row, &next, &now).await?);
        if row.live.is_null() {
            tell_moved(&ctx, &place, &row.id).await?;
        }
        last_build = Some(build_id);
        changed_any = true;
    }
    let mut notes: Vec<String> = Vec::new();
    let mut form_ids: Vec<String> = Vec::new();
    for built in &builds {
        for id in placed_forms(&built.source) {
            if !form_ids.contains(&id) {
                form_ids.push(id);
            }
        }
    }
    for form_id in form_ids {
        let form = one(db, "SELECT name, open, live IS NOT NULL AS published FROM sites_forms WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &form_id]).await?;
        let Some(form) = form else { continue };
        if form.value("published") == Value::Bool(true) || form.value("open") != Value::Bool(true) {
            continue;
        }
        let name = form.string("name");
        let made = ctx.tools().call(FORM_UPDATE, json!({ "id": form_id, "publish": true })).await?;
        notes.push(match made {
            CallResult::Ok { .. } => format!("The form \"{name}\" was published with the page."),
            CallResult::Err(error) => format!("The form \"{name}\" is not published, so visitors see it closed: {} Fix it, then publish it with sites.forms.update (publish: true).", error.message),
        });
    }
    let mut projects = Vec::new();
    for row in &answered {
        projects.push(project_out(&all, row).await?);
    }
    let answer = json!({
        "projects": projects,
        "build": last_build.map(|id| json!({ "id": id, "status": "succeeded", "error": null })),
        "notes": notes,
    });
    Ok(if changed_any || ctx.activity.recorded() { answer } else { kept(&ctx, answer) })
}

async fn static_files(all: &Deps, source: Value, key: &str) -> Result<Value, Error> {
    let built = all.renderer.value("staticFiles", vec![source, json!(key), json!(format!("{}://{}", all.sites_scheme, all.sites_domain)), json!(all.preview_domain)]).await?;
    let problems: Vec<_> = nodes(built.get("problems")).iter().filter_map(|msg| msg.as_str().map(|text| Problem::new("files", text))).collect();
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    Ok(built)
}

pub struct Upload<'a> {
    pub id: &'a str,
    pub source: Value,
    pub name: Option<String>,
    pub summary: String,
    pub expected_version: Option<i64>,
    pub go_live: bool,
    pub settings: Option<Value>,
}

pub async fn keep_upload(ctx: &Ctx, all: &Deps, row: Option<&ProjectRow>, upload: Upload<'_>) -> Result<(Value, Option<ProjectRow>), Error> {
    let Upload { id, mut source, name, summary, expected_version, go_live, settings } = upload;
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(ctx);
    let key = row.map(|row| row.site_key.clone()).unwrap_or_else(|| id.replace('-', ""));
    let result = static_files(all, source.clone(), &key).await?;
    let pages = Value::Array(static_pages(result["files"].as_object().ok_or_else(|| Error::other("Missing static files."))?, &key));
    let raw = stringify(&source);
    let large = raw.len() > 1_000_000;
    let file_bytes = stringify(&result["files"]).len();
    let size = raw.len() + stringify(&pages).len() + if large { file_bytes } else { 0 } + if go_live { file_bytes } else { 0 };
    if let Some(problem) = one(
        db,
        "SELECT sites_storage_problem($1,$2,$3,$4) AS problem",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id), Param::from(size as i64)],
    )
    .await?
    .and_then(|r| r.str("problem"))
    {
        return Err(refuse_one("files", problem));
    }
    let stored = if large {
        let store = ctx.services.seams().find::<dyn FilePut>().ok_or_else(|| refuse_one("files", "File storage is unavailable."))?;
        let original = add_owned_file(
            db,
            &place,
            store.as_ref(),
            OwnedFile {
                owner_kind: "site-upload",
                owner_id: id,
                name: "upload.json",
                content_type: "application/json",
                content: raw.as_bytes(),
                created_by: CreatedBy { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() },
            },
        )
        .await?;
        stringify(&json!({"original":original.id, "rawBytes":raw.len(), "validated":result["files"], "pages":pages}))
    } else {
        source["pages"] = pages;
        stringify(&source)
    };
    let files = Map::from_iter([("static.upload".into(), Value::String(stored))]);
    let saved = match row {
        Some(row) => Some(save_files(ctx, &all.renderer, db, &place, row, &files, &now, SaveOptions { summary, upload: true, name, expected_version, settings, ..SaveOptions::default() }).await?),
        None => {
            let state = NewProject { name: name.as_deref().unwrap_or("Uploaded Site"), type_: "website", origin: json!({"kind":"blank"}) };
            insert_new_project(ctx, db, &place, id, state, &files, &now).await?;
            None
        }
    };
    Ok((result, saved))
}

pub async fn uploaded_files(ctx: &Ctx, all: &Deps, raw: &str) -> Result<(Map<String, Value>, Option<Value>), Error> {
    let broken = || Error::other("Invalid stored Site upload.");
    let mut source: Value = serde_json::from_str(raw).map_err(|_| broken())?;
    if let Some(original) = source.get("original").and_then(Value::as_str) {
        let place = place_of(&ctx.tenant)?;
        let found = one(
            db_of(ctx)?,
            "SELECT storage_key FROM owned_files WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(original)],
        )
        .await?;
        let key = found.and_then(|r| r.str("storage_key")).ok_or_else(broken)?;
        let at = FilePlace { account_id: place.account_id, sub_account_id: place.sub_account_id };
        let bytes = require_file_reads(&ctx.services.seams())?.get(&at, &key).await?.ok_or_else(broken)?;
        source = serde_json::from_slice(&bytes).map_err(|_| broken())?;
    }
    let analytics = source.as_object_mut().and_then(|s| {
        s.remove("pages");
        s.remove("analytics")
    });
    let mut files = static_files(all, source, "").await?["files"].as_object().cloned().ok_or_else(broken)?;
    files.remove("_site.json");
    Ok((files, analytics))
}

pub async fn upload_of(ctx: &Ctx, all: &Deps, raw: &str) -> Result<Value, Error> {
    let (files, analytics) = uploaded_files(ctx, all, raw).await?;
    let mut source = json!({ "files": files.iter().map(|(path, file)| json!({ "path": path, "contentBase64": file["body"] })).collect::<Vec<_>>() });
    if let Some(analytics) = analytics {
        source["analytics"] = analytics;
    }
    Ok(source)
}

pub async fn copy_upload(ctx: &Ctx, all: &Deps, raw: &str, target: Option<&ProjectRow>, name: &str, banner: Option<&Value>) -> Result<ProjectRow, Error> {
    if target.is_some_and(|target| !target.files.contains_key(UPLOADED)) {
        return Err(refuse_one("into", "This Site was uploaded, so it goes only into a Site that was uploaded too. Leave into out to copy it as a Site of its own."));
    }
    let mut source: Value = serde_json::from_str(raw).unwrap_or_default();
    if source["original"].is_string() {
        return Err(refuse_one("shareToken", "This Site is too large to copy by its link. Ask for its files and upload them as a new Site."));
    }
    if let Some(source) = source.as_object_mut() {
        source.remove("pages");
    }
    let id = target.map_or_else(new_id, |target| target.id.clone());
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let settings = with_banner(target.map_or(&Value::Null, |target| &target.settings), banner, &now_iso(ctx));
    let started = settings.clone().filter(|_| target.is_none());
    keep_upload(ctx, all, target, Upload { id: &id, source, name: target.is_none().then(|| name.to_owned()), summary: "Copied in".into(), expected_version: None, go_live: false, settings }).await?;
    if let Some(settings) = started {
        start_settings(db, &place, &id, &settings).await?;
    }
    require_project(db, &place, &id, &now_iso(ctx), LoadOptions::default()).await
}

pub fn read_first(input: &Value) -> Result<(), Error> {
    if int(input, "expectedVersion").is_some() {
        return Ok(());
    }
    Err(refuse_one("expectedVersion", "This replaces what the Site holds now. Read its files first (sites.files.read), change those, and send back the version they came with."))
}

async fn sent_before(ctx: &Ctx, all: &Deps, host: &str, source: &Value) -> Result<Option<ProjectRow>, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(host) = normal_host(host) else { return Ok(None) };
    let found = one(
        db,
        "SELECT p.id FROM sites_domains d JOIN sites_projects p ON p.sub_account_id = d.sub_account_id AND p.account_id = d.account_id AND p.id = d.project_id WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.host = $3 AND d.status IN ('pending', 'verified') AND p.deleted_at IS NULL",
        params![&place.sub_account_id, &place.account_id, &host],
    )
    .await?;
    let Some(id) = found.and_then(|r| r.str("id")) else { return Ok(None) };
    let row = require_project(db, &place, &id, &now_iso(ctx), LoadOptions { lock: true, trash: false }).await?;
    let Some(raw) = row.files.get(UPLOADED).and_then(Value::as_str) else { return Ok(None) };
    if uploaded_files(ctx, all, raw).await? == uploaded_files(ctx, all, &stringify(source)).await? {
        return Ok(Some(row));
    }
    let message = format!("{host} already shows {}, uploaded before. To replace it, upload again with its id.", row.name);
    Err(ToolError::invalid(message.clone())
        .with_fields(vec![FieldProblem::new("domain", message)])
        .with_next(format!("Read its files and their version with sites.files.read (projectId {id}), then send this upload with that id and expectedVersion. For a new Site beside it, upload without the domain."))
        .into())
}

async fn upload(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if input.get("domain").is_some() && input.get("publish") == Some(&Value::Bool(false)) {
        return Err(refuse_one("publish", "Connecting a domain publishes the Site. Remove the domain to save a draft."));
    }
    let go_live = input.get("publish") == Some(&Value::Bool(true)) || input.get("domain").is_some();
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    ctx.services.count_attempt("sites.upload", &(ctx.now() / 60_000).to_string()).await?;
    let mut id = input.get("id").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(new_id);
    let row = if input.get("id").is_some() {
        let found = require_project(db, &place, &id, &now, LoadOptions { lock: true, trash: false }).await?;
        if !found.files.contains_key("static.upload") {
            return Err(refuse_one("id", "Choose a static Site to replace."));
        }
        read_first(&input)?;
        Some(found)
    } else {
        None
    };
    let mut source = json!({});
    for field in ["html", "zipBase64", "files", "analytics"] {
        if let Some(value) = input.get(field) {
            source[field] = value.clone();
        }
    }
    if let Some(file_id) = input.get("fileId") {
        if ["html", "zipBase64", "files"].iter().any(|f| input.get(f).is_some()) {
            return Err(refuse_one("fileId", "Choose only one upload."));
        }
        let file = match ctx.tools().call("media.files.content", json!({ "id": file_id })).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) => return Err(error.into()),
        };
        let name = text(&file, "name").to_ascii_lowercase();
        if name.ends_with(".zip") {
            source["zipBase64"] = file["contentBase64"].clone();
        } else if name.ends_with(".html") || name.ends_with(".htm") {
            source["files"] = json!([{ "path":"index.html", "contentBase64":file["contentBase64"] }]);
        } else {
            return Err(refuse_one("fileId", "Choose a ZIP or HTML file."));
        }
    }
    let name = input.get("name").and_then(Value::as_str).map(str::to_owned);
    let there = match input.get("domain").and_then(Value::as_str) {
        Some(host) if row.is_none() => sent_before(&ctx, &all, host, &source).await?,
        _ => None,
    };
    let result = if let Some(there) = there {
        id = there.id;
        static_files(&all, source, &there.site_key).await?
    } else {
        let kept_upload = Upload { id: &id, source, name, summary: "Uploaded a Site".into(), expected_version: int(&input, "expectedVersion"), go_live, settings: None };
        keep_upload(&ctx, &all, row.as_ref(), kept_upload).await?.0
    };
    let domain = if let Some(host) = input.get("domain") {
        let data = match ctx.tools().call("sites.domains.add", json!({"projectId":id, "host":host})).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) => return Err(error.into()),
        };
        if data["status"] == "pending" || data["certificate"] == "pending" {
            plan_domain_check(db, text(&data, "id"), ctx.now(), 60_000).await?;
        }
        Some(data)
    } else {
        None
    };
    if go_live {
        publish(json!({ "id": id, AS_IT_IS: input.get(AS_IT_IS) == Some(&Value::Bool(true)) }), ctx.clone()).await?;
    }
    let fresh = require_project(db, &place, &id, &now, LoadOptions::default()).await?;
    let project = project_out(&all, &fresh).await?;
    let mut answer = json!({"project":project, "accepted":result["accepted"], "bytes":result["size"], "url":project["live"]["url"]});
    if let Some(domain) = domain {
        answer["domain"] = domain;
    }
    Ok(if go_live || ctx.activity.recorded() { answer } else { kept(&ctx, answer) })
}

fn upload_tool() -> Tool {
    record_tool(Tool {
        name: "sites.projects.upload",
        title: "Upload a site",
        description: r#"Use this for “host HTML”, “upload my site” or “publish this folder”. Send {"html":"<h1>Hello</h1>","publish":true}, then open the returned URL. For local files, pass `sites projects upload --path ./dist --publish` to the CLI. Code Mode cannot read local files. With domain, the Site goes live immediately. Add the returned DNS records. Verification and certificate checks are automatic. Supply files (path and content or contentBase64), zipBase64 or a media fileId with index.html. Up to 500 files and 20 MB expanded; analytics adds the consent loader. To change a Site that was uploaded, change its files (sites.files.read, then sites.files.write). id replaces the whole Site and needs the version sites.files.read answered as expectedVersion."#,
        asked_as: vec!["host HTML", "upload my site", "publish this folder"],
        mcp_core: true,
        input: z::object([
            ("id", ID.clone().optional()),
            ("name", z::string().trim().min(1).max(255).optional()),
            ("expectedVersion", z::number().int().positive().optional()),
            ("html", z::string().optional()),
            ("zipBase64", z::string().optional()),
            ("fileId", ID.clone().optional()),
            ("files", z::array(z::object([("path", z::string().min(1).max(300)), ("content", z::string().optional()), ("contentBase64", z::string().optional())])).max(500).optional()),
            ("analytics", z::boolean().optional()),
            ("publish", z::boolean().optional().describe("true puts it in front of visitors at once; without it, it is saved as a draft.")),
            ("domain", domain_host().optional()),
            as_it_is(),
        ]),
        output: z::object([("project", project()), ("accepted", z::array(z::string())), ("bytes", z::number().int()), ("url", z::string().nullable()), ("domain", domain_schema().optional())]),
        tables: vec!["sites_projects", "sites_versions", "sites_builds", "owned_files", "engine.scheduled_event"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        limited_object: publish_limited(),
        performs: Some(Arc::new(|input: &Value| {
            let mut actions = Vec::new();
            if input.get("id").is_none() {
                actions.push(PerformedAction { tool: "sites.projects.create".into(), input: json!({"type":"website", "name": input.get("name").and_then(Value::as_str).unwrap_or("Uploaded Site")}) });
            }
            if let Some(host) = input.get("domain") {
                actions.push(PerformedAction { tool: "sites.domains.add".into(), input: json!({"projectId":input.get("id").and_then(Value::as_str).unwrap_or(EXAMPLE_ID), "host":host}) });
                actions.push(PerformedAction { tool: "sites.domains.verify".into(), input: json!({"id":EXAMPLE_ID}) });
            }
            if input.get("publish") == Some(&Value::Bool(true)) || input.get("domain").is_some() {
                actions.push(PerformedAction { tool: "sites.projects.publish".into(), input: json!({"id":input.get("id").and_then(Value::as_str).unwrap_or(EXAMPLE_ID)}) });
            }
            actions
        })),
        includes: vec![ACCOUNT_PLAN_LIMIT, "send-limits.check", "calendars.get"],
        calls: Some(Calls::Only(vec!["media.files.content", "sites.domains.add"])),
        attempt_limits: vec![crate::visitors::limits::upload_limit()],
        examples: vec![json!({"name":"Welcome", "html":"<h1>Welcome</h1>"})],
        handler: handler(upload),
        ..Tool::default()
    })
}

async fn unpublish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, text(&input, "id"), &now, LoadOptions { lock: true, trash: false }).await?;
    if row.live.is_null() {
        let made = project_out(&all, &row).await?;
        return Ok(kept(&ctx, made));
    }
    asked_in_use(&ctx, &[&row], input["anyway"] == true).await?;
    let data = json!({ "projectId": row.id });
    ctx.activity.event(BusinessEventInput::new("sites.project.unpublished", data.as_object().cloned().unwrap_or_default()));
    let mut next = state_of(&row);
    next["live"] = Value::Null;
    let changed = change_project(&ctx, db, &place, &row, &next, &now).await?;
    project_out(&all, &changed).await
}

async fn end_previews(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, text(&input, "projectId"), &now, LoadOptions::default()).await?;
    let count = db
        .execute(
            "UPDATE sites_previews SET expires_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND expires_at > $4",
            params![&place.sub_account_id, &place.account_id, &row.id, &now],
        )
        .await?;
    if count == 0 {
        return Ok(kept(&ctx, json!({ "projectId": row.id, "ended": 0 })));
    }
    let data = json!({ "projectId": row.id, "ended": count });
    ctx.activity.event(BusinessEventInput::new("sites.previews.ended", data.as_object().cloned().unwrap_or_default()));
    Ok(json!({ "projectId": row.id, "ended": count }))
}

fn view() -> Permission {
    Permission { module: MODULE, action: RoleAction::View }
}

fn publish_right() -> Permission {
    Permission { module: MODULE, action: RoleAction::Publish }
}

static COMPONENTS_DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "The components a site page may hold (the library: layout, text, media, buttons, forms, popups, menus) with the props each takes. A prop may take a design token as {{ token: \"colour.primary\" }}; any component's props may carry breakpoints: {{ tablet, phone }} (props that change at that width) and visibleWhen: {{ query: {{ name: value }}, devices: [...] }}. Give projectId to add the project's own components (placed as \"custom/<Name>\") and the props each marks as editable. For a high-end design, write your own components (sites.files.write) with the site packages: {}, and Tailwind.",
        SITE_PACKAGES.join(", ")
    )
});

fn publish_limited() -> Option<crate::tools::editor::LimitedObject> {
    Some(Arc::new(|input: Value, _ctx: Ctx| {
        Box::pin(async move {
            let many = input.get("ids").and_then(Value::as_array).is_some_and(|ids| !ids.is_empty());
            Ok(if many { None } else { input.get("id").and_then(Value::as_str).map(str::to_owned) })
        })
    }))
}

pub fn tools() -> Vec<Tool> {
    let id = || ID.clone();
    let status = || z::enumeration(&["succeeded", "failed", "refused"]);
    vec![
        upload_tool(),
        record_tool(Tool {
            name: "sites.components.list",
            title: "List site components",
            description: COMPONENTS_DESCRIPTION.as_str(),
            input: z::object([("projectId", id().optional())]),
            output: z::object([(
                "components",
                z::array(z::object([
                    ("type", z::string()),
                    ("title", z::string()),
                    ("props", z::array(z::object([("name", z::string()), ("type", z::string()), ("required", z::boolean()), ("choices", z::array(z::string()).optional())]))),
                    ("children", z::boolean()),
                    ("custom", z::boolean()),
                ])),
            )]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({})],
            handler: handler(components),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.builds.start",
            title: "Build a project",
            mcp_core: true,
            asked_as: vec!["does my site build", "why does my site not build", "check my site builds"],
            description: "Use this to check that a Site's draft builds, without publishing, and why not: it answers whether the build succeeded, or why it failed (a component that throws is named) or was refused before anything ran. The build sandbox has no secrets, no network and limits on time, memory and output. Publishing builds again.",
            input: z::object([("projectId", id())]),
            output: z::object([("id", id()), ("status", status()), ("error", z::string().nullable()), ("log", z::array(z::string())), ("version", z::number().int())]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({"projectId": EXAMPLE_ID})],
            includes: vec!["calendars.get"],
            handler: handler(build_start),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.builds.list",
            title: "List a project's builds",
            asked_as: vec!["build status", "build log", "past builds", "last build", "build history"],
            description: "A Site's builds, newest first: each check (sites.builds.start, kept failed or not) and each publish that went live, the version it built, whether it succeeded, failed or was refused before anything ran, its error and log, and which one is live.",
            input: z::object([("projectId", id()), ("limit", z::coerce_number().int().min(1.0).max(50.0).optional())]),
            output: z::object([(
                "builds",
                z::array(z::object([
                    ("id", id()),
                    ("version", z::number().int()),
                    ("status", status()),
                    ("error", z::string().nullable()),
                    ("log", z::array(z::string())),
                    ("live", z::boolean()),
                    ("createdAt", z::string()),
                ])),
            )]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({"projectId": EXAMPLE_ID})],
            handler: handler(build_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.previews.create",
            title: "Preview a project",
            mcp_core: true,
            description: "Use this to get a link that shows a Site's draft (or a saved version) for 15 minutes, to check it before publishing. Builds the draft (or a saved version of it: version) in the build sandbox and gives a link that shows it (a page of it, in a language) for 15 minutes on a host of its own under the preview domain, which holds no app session and shares no cookies with the app. With pageOnly, the link shows that page alone: every other page of the project answers not found on its host (a member page opened by a Member). Its scripts run sandboxed, without an origin of their own; it is never indexed and its robots rules block every crawler.",
            input: z::object([
                ("projectId", id()),
                ("pageId", id().optional()),
                ("language", z::string().optional()),
                ("version", z::number().int().positive().optional()),
                ("pageOnly", z::boolean().optional()),
            ]),
            output: z::object([("id", id()), ("url", z::url()), ("expiresAt", instant())]),
            action_class: ActionClass::Read,
            permission: view(),
            limited_object: project_of_input(),
            examples: vec![json!({"projectId": EXAMPLE_ID})],
            includes: vec!["calendars.get"],
            handler: handler(preview),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.publish",
            title: "Publish projects",
            mcp_core: true,
            asked_as: vec!["publish my site", "publish my website", "make my site live"],
            description: "Use this to put a Site's draft (or the version named) live on its addresses. Pass install with tracking or enhanceForms to include the optional website script; every later publish keeps it until install says otherwise. The second version in a split test is built with it. It builds it in the build sandbox (no secrets, no network, limits on time, memory and output) and serves it on the project's addresses, which share no cookies with the app; ids republishes several projects in one step. The live site keeps its version while the draft changes. A failed build names the component or file and its error and leaves the live site as it was, and so does text still in [square brackets]: it names each place, to fill in or take out first. A site an agent publishes keeps that agent's Grant, with its Send limit and spending cap, until a person publishes it again.",
            input: z::object([("id", id().optional()), ("ids", ids_input().optional()), ("version", z::number().int().positive().optional()), ("install", z::object([("tracking", z::boolean().optional()), ("enhanceForms", z::boolean().optional())]).optional()), as_it_is()]),
            output: z::object([
                ("projects", z::array(project())),
                ("build", z::object([("id", id()), ("status", z::enumeration(&["succeeded", "failed"])), ("error", z::string().nullable())]).nullable()),
                ("notes", z::array(z::string())),
            ]),
            tables: vec!["sites_projects", "sites_builds", "sites_split_tests"],
            action_class: ActionClass::Reversible,
            undo: UndoRule::none("Publish an earlier version, or unpublish the project, instead."),
            limited_object: publish_limited(),
            permission: publish_right(),
            includes: vec!["send-limits.check", "clients.get", "settings.business-hours.get", FORM_UPDATE, "calendars.get"],
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: handler(publish),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.unpublish",
            title: "Unpublish a project",
            description: "Takes a project offline: its addresses answer not found at once. The draft and its versions stay; publishing again serves the same addresses. A project that is not live stays as it is.",
            input: z::object([("id", id()), ("anyway", anyway())]),
            output: project(),
            tables: vec!["sites_projects"],
            action_class: ActionClass::Reversible,
            permission: publish_right(),
            includes: vec![ADS_USING, WORKFLOW_USAGE],
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: handler(unpublish),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.end-previews",
            title: "End a project's preview links",
            description: "Ends every preview link of a project at once, whoever made it: their hosts answer not found from now on (a page taken off a portal, a draft that must stop showing). Anyone who still needs one makes a new one. Ending links cannot be undone; a project with none live stays as it is.",
            input: z::object([("projectId", id())]),
            output: z::object([("projectId", id()), ("ended", z::number().int())]),
            tables: vec!["sites_previews"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::None { none: "An ended preview link stays ended; make a new preview instead.", leaves: vec!["sites-preview"] },
            permission: view(),
            examples: vec![json!({"projectId": EXAMPLE_ID})],
            handler: handler(end_previews),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
