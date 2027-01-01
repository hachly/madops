// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base::Module;
use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::js::node_base64;
use madops_base::json::js_cmp;
use madops_base::record::cursor::{list_key, read_cursor, write_cursor};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, db_of, not_found, one, place_of, record_tool, rows};
use madops_base::shared::css::scoped_css_problem;
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, handler};
use madops_base::ids::new_id;
use madops_base::z::{self, Schema};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::blocks::without_ids;
use crate::components::{MAX_COMPONENT_BYTES, SITE_PACKAGES};
use crate::deps::{deps, now_iso, pages_out, project_out};
use crate::form_host::tokens_of;
use crate::format::{
    FileKind, Files, MANIFEST_FILE, MAX_ASSET_BYTES, MAX_CODE_BYTES, MAX_FILES, MAX_PROJECT_BYTES, Problem, SITE_FILE, STYLE_FILE, file_kind, keys, manifest_schema, page_id_of, page_of,
    page_path, read_json, seo_schema, site_of, styles_of, visible_file, write_json, UPLOADED,
};
use crate::languages::translate;
use crate::library::library;
use crate::save::{ProblemMap, SaveOptions, place_of_problem, refuse, save_files};
use crate::schemas::{document, file_in, file_listed, file_out, page_input, project, project_type, site_page, version};
use crate::starters::{PAGE_KINDS, page_of_kind, sign_up_form};
use crate::store::{LoadOptions, MODULE, ProjectRow, require_project, version_of, versions_of};
use crate::tools::editor::{check_locks, pages_touched, project_of_input};
use crate::tools::projects::new_form;
use crate::tools::publish::{Upload, keep_upload, read_first, uploaded_files};
use madops_base::json::text_of as text;

const SAVE_WARNINGS: [&str; 6] = ["no-title", "shared-title", "several-main-headings", "untranslated", "never-shown", "parts-removed"];

pub fn int(input: &Value, key: &str) -> Option<i64> {
    input.get(key).and_then(Value::as_f64).map(|n| n as i64)
}

fn body_of(page: Option<&Value>) -> Vec<Value> {
    page.and_then(|p| p.get("body")).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn type_of(node: &Value) -> String {
    node.get("type").and_then(Value::as_str).unwrap_or("").to_owned()
}

async fn parts_removed(ctx: &Ctx, before: &Files, after: &Files) -> Result<Vec<Value>, Error> {
    let lib = library(&deps(ctx)?.renderer).await?;
    let mut out = Vec::new();
    for entry in site_of(after)["pages"].as_array().cloned().unwrap_or_default() {
        let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
        let mut left: Vec<String> = body_of(page_of(after, id).as_ref()).iter().map(type_of).collect();
        let gone: Vec<String> = body_of(page_of(before, id).as_ref())
            .iter()
            .map(type_of)
            .filter(|type_| match left.iter().position(|t| t == type_) {
                Some(at) => {
                    left.remove(at);
                    false
                }
                None => true,
            })
            .collect();
        if gone.is_empty() {
            continue;
        }
        let names: Vec<String> = gone.iter().map(|type_| lib.spec(type_).map(|s| s.title.clone()).unwrap_or_else(|| type_.strip_prefix("custom/").unwrap_or(type_).to_owned())).collect();
        let what = if gone.len() == 1 { "A part".to_owned() } else { format!("{} parts", gone.len()) };
        let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
        out.push(json!({
            "pageId": id,
            "kind": "parts-removed",
            "message": format!("{what} left the page {name}: {}. If only part of the page was sent, undo this change (activity-log.undo) and send the whole page.", names.join(", ")),
        }));
    }
    Ok(out)
}

fn save_warning() -> Schema {
    z::object([("pageId", ID.clone()), ("kind", z::enumeration(&SAVE_WARNINGS)), ("message", z::string())])
}

fn moved_redirects(redirects: &[Value], pages: &[Value], from: &str, to: &str) -> Vec<Value> {
    let mut next: Vec<Value> = redirects
        .iter()
        .filter(|r| r.get("from").and_then(Value::as_str) != Some(to))
        .map(|r| {
            if r.get("to").and_then(Value::as_str) == Some(from) {
                let mut moved = r.clone();
                moved["to"] = json!(to);
                moved
            } else {
                r.clone()
            }
        })
        .collect();
    if pages.iter().any(|p| p.get("path").and_then(Value::as_str) == Some(from)) || next.iter().any(|r| r.get("from").and_then(Value::as_str) == Some(from)) {
        return next;
    }
    next.push(json!({ "from": from, "to": to, "permanent": true }));
    next
}

fn list(item: Schema) -> Schema {
    z::preprocess(
        |value, _| match value {
            None => None,
            Some(Value::Array(items)) => Some(Value::Array(items)),
            Some(other) => Some(Value::Array(vec![other])),
        },
        z::array(item),
    )
}

pub fn visible_files(files: &Files) -> Vec<Value> {
    let mut paths: Vec<String> = keys(files).into_iter().filter(|p| visible_file(p)).collect();
    paths.sort_by(|a, b| js_cmp(a, b));
    paths
        .into_iter()
        .map(|path| {
            let kind = file_kind(&path).map(FileKind::as_str);
            let content = files.get(&path).and_then(Value::as_str).unwrap_or("").to_owned();
            json!({ "path": path, "kind": kind, "content": content })
        })
        .collect()
}

fn as_text(path: &str) -> bool {
    let end = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(end.as_str(), "html" | "htm" | "css" | "js" | "mjs" | "json" | "webmanifest" | "txt" | "xml" | "csv" | "vtt" | "svg")
}

fn uploaded_file(path: &str, file: &Value) -> Value {
    let end = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let kind = match end.as_str() {
        "html" | "htm" => "page",
        "css" => "style",
        _ if as_text(path) => "text",
        _ => "asset",
    };
    let body = text(file, "body");
    let content = if as_text(path) { String::from_utf8_lossy(&node_base64(body)).into_owned() } else { body.to_owned() };
    json!({ "path": path, "kind": kind, "content": content })
}

async fn files_of(ctx: &Ctx, files: &Files) -> Result<Vec<Value>, Error> {
    let Some(raw) = files.get(UPLOADED).and_then(Value::as_str) else { return Ok(visible_files(files)) };
    let mut out: Vec<Value> = uploaded_files(ctx, &*deps(ctx)?, raw).await?.0.iter().map(|(path, file)| uploaded_file(path, file)).collect();
    out.sort_by(|a, b| js_cmp(text(a, "path"), text(b, "path")));
    Ok(out)
}

static PAGE_NAME_AT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^pages\.\d+\.name$").expect("name at"));
static PAGE_PATH_AT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^pages\.\d+\.path$").expect("path at"));
static MANIFEST_AT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(pages|notFound|redirects)").expect("manifest at"));
static REDIRECT_AT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^redirects\.\d+\.(from|to)$").expect("redirect at"));

fn page_problems(page_id: &str) -> Box<dyn Fn(Problem) -> Problem + Send + Sync> {
    let page_file = page_path(page_id);
    Box::new(move |problem: Problem| {
        let (file, at) = place_of_problem(&problem);
        if file == page_file {
            let path = if at.starts_with("seo") {
                at
            } else if at == "(file)" || at.is_empty() {
                "document".to_owned()
            } else {
                format!("document.{at}")
            };
            return Problem::new(path, problem.message);
        }
        if file == SITE_FILE && PAGE_PATH_AT.is_match(&at) {
            return Problem::new("path", problem.message);
        }
        if file == SITE_FILE && PAGE_NAME_AT.is_match(&at) {
            return Problem::new("name", problem.message);
        }
        problem
    })
}

fn page_file_from(document: Option<&Value>) -> Value {
    json!({ "format": 1, "kind": "web", "body": document.and_then(|d| d.get("body")).cloned().unwrap_or_else(|| json!([])) })
}

fn write_site(files: &Files, site: &Value) -> Files {
    let mut next = files.clone();
    next.insert(SITE_FILE.to_owned(), Value::String(write_json(site)));
    next
}

async fn out(ctx: &Ctx, row: &ProjectRow) -> Result<Value, Error> {
    let all = deps(ctx)?;
    project_out(&all, row).await
}

fn ids_of(pages: &[Value]) -> Vec<String> {
    pages.iter().filter_map(|p| p.get("id").and_then(Value::as_str)).map(str::to_owned).collect()
}

async fn read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let mut files = row.files.clone();
    let mut version = row.draft_version;
    if let Some(wanted) = int(&input, "version")
        && wanted != row.draft_version
    {
        let Some(found) = version_of(db, &place, &row.id, wanted).await? else { return Err(not_found().into()) };
        files = found.files;
        version = found.version;
    }
    let all = files_of(&ctx, &files).await?;
    let paths: Vec<String> = input.get("paths").and_then(Value::as_array).map(|p| p.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    if paths.is_empty() {
        let (others, all): (Vec<Value>, Vec<Value>) = all.into_iter().partition(|f| files.contains_key(UPLOADED) && f["kind"] == "asset");
        let mut out = json!({ "version": version, "files": all });
        if !others.is_empty() {
            out["others"] = others.into_iter().map(|f| f["path"].clone()).collect();
        }
        return Ok(out);
    }
    let known: Vec<&str> = all.iter().filter_map(|f| f.get("path").and_then(Value::as_str)).collect();
    let problems: Vec<Problem> = paths
        .iter()
        .enumerate()
        .filter(|(_, path)| !known.contains(&path.as_str()))
        .map(|(i, path)| Problem::new(format!("paths.{i}"), format!("This project has no file \"{path}\". Its files are: {}.", known.join(", "))))
        .collect();
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let chosen: Vec<Value> = all.iter().filter(|f| paths.iter().any(|p| Some(p.as_str()) == f.get("path").and_then(Value::as_str))).cloned().collect();
    Ok(json!({ "version": version, "files": chosen }))
}

fn page_from_answer(path: &str, content: &str, site: &Value, i: usize, problems: &mut Vec<Problem>, named: &mut HashMap<String, (String, String)>) -> String {
    let Ok(value) = crate::jsjson::js_parse(content) else { return content.to_owned() };
    let Some(shown) = value.as_object() else { return content.to_owned() };
    if !shown.contains_key("document") || shown.contains_key("body") {
        return content.to_owned();
    }
    let id = page_id_of(path).unwrap_or_default();
    let entries = site["pages"].as_array().cloned().unwrap_or_default();
    let entry = entries.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id.as_str()));
    let mut differs: Vec<&str> = Vec::new();
    if let Some(shown_id) = shown.get("id")
        && shown_id.as_str() != Some(id.as_str())
    {
        differs.push("id");
    }
    if let Some(entry) = entry {
        if let Some(name) = shown.get("name")
            && Some(name) != entry.get("name")
        {
            differs.push("name");
        }
        if let Some(at) = shown.get("path")
            && Some(at) != entry.get("path")
        {
            differs.push("path");
        }
        if let Some(not_found) = shown.get("notFound")
            && *not_found != Value::Bool(site.get("notFound").and_then(Value::as_str) == Some(id.as_str()))
        {
            differs.push("notFound");
        }
    }
    if !differs.is_empty() {
        problems.push(Problem::new(
            format!("files.{i}"),
            format!("{path}: a page file holds the page's content (its document and seo), so its {} cannot change here: change those with sites.pages.update or pages.json.", differs.join(", ")),
        ));
        return content.to_owned();
    }
    if entry.is_none()
        && let (Some(Value::String(name)), Some(Value::String(at))) = (shown.get("name"), shown.get("path"))
    {
        named.insert(id.clone(), (name.clone(), at.clone()));
    }
    let mut out = match shown.get("document") {
        Some(Value::Object(document)) => document.clone(),
        _ => Map::new(),
    };
    if let Some(seo) = shown.get("seo") {
        out.insert("seo".into(), seo.clone());
    }
    write_json(&Value::Object(out))
}

async fn write_uploaded(input: &Value, ctx: &Ctx, row: &ProjectRow, raw: &str) -> Result<Value, Error> {
    let all = deps(ctx)?;
    let (mut files, analytics) = uploaded_files(ctx, &all, raw).await?;
    let given = input["files"].as_array().map_or(&[][..], Vec::as_slice);
    let remove: Vec<&str> = input["remove"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let problems: Vec<Problem> =
        remove.iter().enumerate().filter(|(_, path)| !files.contains_key(**path)).map(|(i, path)| Problem::new(format!("remove.{i}"), format!("This project has no file \"{path}\"."))).collect();
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    if !remove.is_empty() || given.iter().any(|f| files.contains_key(text(f, "path"))) {
        read_first(input)?;
    }
    for path in &remove {
        files.shift_remove(*path);
    }
    let mut next: Map<String, Value> = files.iter().map(|(path, file)| (path.clone(), uploaded_file(path, file)["content"].clone())).collect();
    for file in given {
        next.insert(text(file, "path").to_owned(), file["content"].clone());
    }
    let list: Vec<Value> = next.iter().map(|(path, content)| if as_text(path) { json!({ "path": path, "content": content }) } else { json!({ "path": path, "contentBase64": content }) }).collect();
    let mut source = json!({ "files": list });
    if let Some(analytics) = analytics {
        source["analytics"] = analytics;
    }
    let upload = Upload { id: &row.id, source, name: None, summary: changed_files(given.len() + remove.len()), expected_version: int(input, "expectedVersion"), go_live: false, settings: None };
    let version = keep_upload(ctx, &all, Some(row), upload).await?.1.map_or(row.draft_version, |saved| saved.draft_version);
    let listed: Vec<Value> = next.keys().map(|path| uploaded_file(path, &Value::Null)).map(|f| json!({ "path": f["path"], "kind": f["kind"] })).collect();
    Ok(json!({ "version": version, "files": listed, "warnings": [] }))
}

fn changed_files(count: usize) -> String {
    format!("Changed {count} file{}", if count == 1 { "" } else { "s" })
}

async fn write(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, text(&input, "projectId"), &now, LoadOptions { lock: true, trash: false }).await?;
    if let Some(raw) = row.files.get(UPLOADED).and_then(Value::as_str) {
        return write_uploaded(&input, &ctx, &row, raw).await;
    }
    let mut files: Files = row.files.clone();
    let mut problems: Vec<Problem> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut manifest: Option<Value> = None;
    let before = site_of(&row.files);
    let mut named: HashMap<String, (String, String)> = HashMap::new();
    let given = input.get("files").and_then(Value::as_array).cloned().unwrap_or_default();
    for (i, file) in given.iter().enumerate() {
        let path = text(file, "path");
        let content = text(file, "content");
        index.insert(path.to_owned(), i);
        if path == MANIFEST_FILE {
            let mut found: Vec<Problem> = Vec::new();
            manifest = read_json(MANIFEST_FILE, Some(content), &manifest_schema(), &mut found);
            for problem in found {
                let has_hash = problem.path.contains('#');
                problems.push(Problem::new(format!("files.{i}"), format!("{}{}: {}", problem.path.replacen('#', " (", 1), if has_hash { ")" } else { "" }, problem.message)));
            }
            continue;
        }
        let kind = file_kind(path);
        if kind.is_none() || kind == Some(FileKind::Site) {
            problems.push(Problem::new(
                format!("files.{i}"),
                format!("{path}: a project holds only styles.json, pages/<page id>.json, components/<Name>.jsx, content/<language>/<page id>.json and assets/<path>."),
            ));
        }
        let value = if page_id_of(path).is_none() { content.to_owned() } else { page_from_answer(path, content, &before, i, &mut problems, &mut named) };
        files.insert(path.to_owned(), Value::String(value));
    }
    let remove: Vec<String> = input.get("remove").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    for (i, path) in remove.iter().enumerate() {
        if !files.contains_key(path) || !visible_file(path) {
            problems.push(Problem::new(format!("remove.{i}"), format!("This project has no file \"{path}\".")));
        } else {
            files.shift_remove(path);
        }
    }
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let mut site = site_of(&files);
    if let Some(manifest) = &manifest {
        site["pages"] = manifest["pages"].clone();
        site["notFound"] = manifest["notFound"].clone();
        site["redirects"] = manifest["redirects"].clone();
    }
    let listed = ids_of(site["pages"].as_array().map_or(&[][..], Vec::as_slice));
    let count_before = listed.len();
    let mut added: Vec<Value> = Vec::new();
    for path in keys(&files) {
        if let Some(id) = page_id_of(&path)
            && !listed.contains(&id)
        {
            let (name, at) = match named.get(&id) {
                Some((name, at)) => (name.clone(), at.clone()),
                None => (format!("Page {}", count_before + added.len() + 1), format!("/page-{}", js::slice(&id, -8, None))),
            };
            added.push(json!({ "id": id, "name": name, "path": at }));
        }
    }
    let removed: Vec<String> = remove.iter().filter_map(|p| page_id_of(p)).collect();
    if !added.is_empty() || !removed.is_empty() {
        let mut pages: Vec<Value> = site["pages"].as_array().cloned().unwrap_or_default().into_iter().filter(|p| !removed.iter().any(|r| Some(r.as_str()) == p.get("id").and_then(Value::as_str))).collect();
        pages.extend(added);
        let not_found = match site.get("notFound").and_then(Value::as_str) {
            Some(id) if removed.iter().any(|r| r == id) => Value::Null,
            _ => site.get("notFound").cloned().unwrap_or(Value::Null),
        };
        site["pages"] = Value::Array(pages);
        site["notFound"] = not_found;
    }
    let next = write_site(&files, &site);
    if row.files.iter().any(|(path, was)| visible_file(path) && next.get(path) != Some(was)) {
        read_first(&input)?;
    }
    check_locks(&ctx, db, &place, &row.id, &pages_touched(&row.files, &next), &now, None).await?;
    let manifest_given = manifest.is_some();
    let listed_at = index.get(MANIFEST_FILE).copied();
    let index_for_map = index.clone();
    let map = move |problem: Problem| {
        let (file, at) = place_of_problem(&problem);
        if manifest_given
            && let Some(listed) = listed_at
            && file == SITE_FILE
            && MANIFEST_AT.is_match(&at)
        {
            return Problem::new(format!("files.{listed}"), format!("{MANIFEST_FILE} ({at}): {}", problem.message));
        }
        let where_ = if at.is_empty() || at == "(file)" { String::new() } else { format!(" ({at})") };
        match index_for_map.get(&file) {
            None => Problem::new("files", format!("{file}{where_}: {}", problem.message)),
            Some(n) => Problem::new(format!("files.{n}"), format!("{file}{where_}: {}", problem.message)),
        }
    };
    let count = given.len() + remove.len();
    let map_ref: ProblemMap<'_> = &map;
    let saved = save_files(
        &ctx,
        &all.renderer,
        db,
        &place,
        &row,
        &next,
        &now,
        SaveOptions {
            summary: changed_files(count),
            map: Some(map_ref),
            expected_version: int(&input, "expectedVersion"),
            ..SaveOptions::default()
        },
    )
    .await?;
    let listed_files: Vec<Value> = visible_files(&saved.files).into_iter().map(|f| json!({ "path": f["path"], "kind": f["kind"] })).collect();
    let warnings = parts_removed(&ctx, &row.files, &saved.files).await?;
    Ok(json!({ "version": saved.draft_version, "files": listed_files, "warnings": warnings }))
}

async fn page_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, text(&input, "projectId"), &now, LoadOptions { lock: true, trash: false }).await?;
    let mut site = site_of(&row.files);
    let mut pages = site["pages"].as_array().cloned().unwrap_or_default();
    let ids = ids_of(&pages);
    let given_document = input.get("document");
    let mut file = page_file_from(given_document);
    if let Some(duplicate) = input.get("duplicateOf").and_then(Value::as_str) {
        let source = page_of(&row.files, duplicate);
        let Some(source) = source.filter(|_| ids.iter().any(|id| id == duplicate)) else {
            return Err(refuse(&[Problem::new("duplicateOf", "This project has no such page to copy.")]));
        };
        file = match given_document {
            Some(document) => {
                let mut copy = source.clone();
                copy["body"] = page_file_from(Some(document))["body"].clone();
                copy
            }
            None => source,
        };
    }
    if given_document.is_none() && input.get("duplicateOf").is_none() {
        let kind = text(&input, "kind");
        let form_id = match sign_up_form(kind).filter(|_| kind != "webinar" || row.type_ != "webinar") {
            Some((name, submit)) => new_form(&ctx, name, submit, vec![]).await?,
            None => None,
        };
        file = page_of_kind(kind, &row.type_, form_id.as_deref(), ctx.now());
        let first = ids.first().and_then(|id| page_of(&row.files, id));
        let frame = |at: &str| first.as_ref().and_then(|page| page["body"].as_array()?.iter().find(|node| node["type"] == at).map(without_ids));
        if let Some(body) = file["body"].as_array_mut().filter(|body| !body.is_empty()) {
            body.splice(0..0, frame("header"));
            body.extend(frame("footer"));
        }
    }
    let id = new_id();
    let name = text(&input, "name").to_owned();
    let entry = json!({ "id": id, "name": name, "path": text(&input, "path") });
    match input.get("after").and_then(Value::as_str) {
        Some(after) => {
            let Some(at) = ids.iter().position(|i| i == after) else {
                return Err(refuse(&[Problem::new("after", "This project has no such page to add after.")]));
            };
            pages.insert(at + 1, entry);
        }
        None => pages.push(entry),
    }
    site["pages"] = Value::Array(pages);
    let mut files = write_site(&row.files, &site);
    files.insert(page_path(&id), Value::String(write_json(&file)));
    let map = page_problems(&id);
    let saved = save_files(
        &ctx,
        &all.renderer,
        db,
        &place,
        &row,
        &files,
        &now,
        SaveOptions { summary: format!("Added the page {name}"), map: Some(&*map), expected_version: int(&input, "expectedVersion"), ..SaveOptions::default() },
    )
    .await?;
    let page = pages_out(&saved.type_, &saved.files).into_iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id.as_str()));
    let Some(page) = page else { return Err(Error::other("the new page is missing")) };
    Ok(json!({ "project": out(&ctx, &saved).await?, "page": page }))
}

async fn page_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, text(&input, "projectId"), &now, LoadOptions { lock: true, trash: false }).await?;
    let site = site_of(&row.files);
    let page_id = text(&input, "pageId");
    let entries = site["pages"].as_array().cloned().unwrap_or_default();
    let entry = entries.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(page_id)).cloned();
    let file = page_of(&row.files, page_id);
    let (Some(entry), Some(file)) = (entry, file) else { return Err(not_found().into()) };
    let entry_id = entry["id"].as_str().unwrap_or("").to_owned();
    let entry_path = entry["path"].as_str().unwrap_or("").to_owned();
    let entry_name = entry["name"].as_str().unwrap_or("").to_owned();
    check_locks(&ctx, db, &place, &row.id, std::slice::from_ref(&entry_id), &now, None).await?;
    let default_language = site["languages"]["default"].as_str().unwrap_or("").to_owned();
    let others: Vec<String> = site["languages"]["others"].as_array().map(|o| o.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    let language = input.get("language").and_then(Value::as_str);
    let translating = language.is_some_and(|l| l != default_language);
    if translating && !others.iter().any(|o| Some(o.as_str()) == language) {
        let mut all_languages = vec![default_language.clone()];
        all_languages.extend(others.iter().cloned());
        return Err(refuse(&[Problem::new(
            "language",
            format!("{} is not one of this project's languages ({}); add it with sites.languages.add.", language.unwrap_or(""), all_languages.join(", ")),
        )]));
    }
    let new_name = input.get("name").and_then(Value::as_str);
    let new_path = input.get("path").and_then(Value::as_str);
    let mut pages: Vec<Value> = entries
        .iter()
        .map(|p| {
            if p.get("id").and_then(Value::as_str) != Some(entry_id.as_str()) {
                return p.clone();
            }
            let mut next = p.clone();
            if let Some(name) = new_name {
                next["name"] = json!(name);
            }
            if let Some(at) = new_path {
                next["path"] = json!(at);
            }
            next
        })
        .collect();
    if let Some(after) = input.get("after") {
        let moved = pages.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(entry_id.as_str())).cloned().unwrap_or_else(|| entry.clone());
        pages.retain(|p| p.get("id").and_then(Value::as_str) != Some(entry_id.as_str()));
        match after.as_str() {
            None => pages.insert(0, moved),
            Some(after) => {
                let Some(at) = pages.iter().position(|p| p.get("id").and_then(Value::as_str) == Some(after)) else {
                    return Err(refuse(&[Problem::new("after", "This project has no such page to move after.")]));
                };
                pages.insert(at + 1, moved);
            }
        }
    }
    let current_not_found = site.get("notFound").cloned().unwrap_or(Value::Null);
    let not_found_page = match input.get("notFound").and_then(Value::as_bool) {
        None => current_not_found,
        Some(true) => json!(entry_id),
        Some(false) => {
            if current_not_found.as_str() == Some(entry_id.as_str()) {
                Value::Null
            } else {
                current_not_found
            }
        }
    };
    let current_redirects = site["redirects"].as_array().cloned().unwrap_or_default();
    let redirects = match new_path {
        Some(to) if to != entry_path && !row.live.is_null() => moved_redirects(&current_redirects, &pages, &entry_path, to),
        _ => current_redirects,
    };
    let mut next_site = site.clone();
    next_site["pages"] = Value::Array(pages);
    next_site["notFound"] = not_found_page;
    next_site["redirects"] = Value::Array(redirects);
    let mut files = write_site(&row.files, &next_site);
    let seo_input = input.get("seo").and_then(Value::as_object);
    if translating {
        let body = input.get("document").map(|d| d.get("body").and_then(Value::as_array).cloned().unwrap_or_default());
        files = translate(&files, &entry_id, language.unwrap_or(""), body.as_deref(), seo_input);
    } else {
        let mut next_file = file.clone();
        let seo = match seo_input {
            None => file.get("seo").cloned(),
            Some(given) => {
                let mut merged = file.get("seo").and_then(Value::as_object).cloned().unwrap_or_default();
                for (key, value) in given {
                    merged.insert(key.clone(), value.clone());
                }
                Some(Value::Object(merged))
            }
        };
        if let Some(seo) = seo {
            next_file["seo"] = seo;
        }
        if let Some(document) = input.get("document") {
            next_file["body"] = page_file_from(Some(document))["body"].clone();
        }
        files.insert(page_path(&entry_id), Value::String(write_json(&next_file)));
    }
    let map = page_problems(&entry_id);
    let saved = save_files(
        &ctx,
        &all.renderer,
        db,
        &place,
        &row,
        &files,
        &now,
        SaveOptions {
            summary: format!("Saved the page {}", new_name.unwrap_or(&entry_name)),
            map: Some(&*map),
            expected_version: int(&input, "expectedVersion"),
            ..SaveOptions::default()
        },
    )
    .await?;
    let mut warnings: Vec<Value> = crate::warnings::page_warnings(&saved.files).into_iter().filter(|w| SAVE_WARNINGS.contains(&w["kind"].as_str().unwrap_or(""))).collect();
    warnings.extend(parts_removed(&ctx, &row.files, &saved.files).await?);
    Ok(json!({ "project": out(&ctx, &saved).await?, "warnings": warnings }))
}

async fn page_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, text(&input, "projectId"), &now, LoadOptions { lock: true, trash: false }).await?;
    let mut site = site_of(&row.files);
    let page_id = text(&input, "pageId").to_owned();
    let pages = site["pages"].as_array().cloned().unwrap_or_default();
    let Some(entry) = pages.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(page_id.as_str())).cloned() else {
        return Err(not_found().into());
    };
    check_locks(&ctx, db, &place, &row.id, std::slice::from_ref(&page_id), &now, None).await?;
    if pages.len() == 1 {
        return Err(refuse(&[Problem::new("pageId", "A project keeps at least one page.")]));
    }
    site["pages"] = Value::Array(pages.into_iter().filter(|p| p.get("id").and_then(Value::as_str) != Some(page_id.as_str())).collect());
    if site.get("notFound").and_then(Value::as_str) == Some(page_id.as_str()) {
        site["notFound"] = Value::Null;
    }
    let mut files = write_site(&row.files, &site);
    files.shift_remove(&page_path(&page_id));
    let suffix = format!("/{page_id}.json");
    for path in keys(&files) {
        if path.starts_with("content/") && path.ends_with(&suffix) {
            files.shift_remove(&path);
        }
    }
    let saved = save_files(
        &ctx,
        &all.renderer,
        db,
        &place,
        &row,
        &files,
        &now,
        SaveOptions {
            summary: format!("Deleted the page {}", entry["name"].as_str().unwrap_or("")),
            expected_version: int(&input, "expectedVersion"),
            ..SaveOptions::default()
        },
    )
    .await?;
    out(&ctx, &saved).await
}

async fn redirects_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, text(&input, "projectId"), &now, LoadOptions { lock: true, trash: false }).await?;
    let site = site_of(&row.files);
    let from = text(&input, "from").to_owned();
    let current = site["redirects"].as_array().cloned().unwrap_or_default();
    let others: Vec<Value> = current.iter().filter(|r| r.get("from").and_then(Value::as_str) != Some(from.as_str())).cloned().collect();
    if input.get("remove") == Some(&Value::Bool(true)) {
        if others.len() == current.len() {
            return Ok(kept(&ctx, json!({ "redirects": current })));
        }
        let mut next = site.clone();
        next["redirects"] = Value::Array(others);
        let saved = save_files(&ctx, &all.renderer, db, &place, &row, &write_site(&row.files, &next), &now, SaveOptions { summary: format!("Removed the redirect from {from}"), ..SaveOptions::default() }).await?;
        return Ok(json!({ "redirects": site_of(&saved.files)["redirects"] }));
    }
    let Some(to) = input.get("to").and_then(Value::as_str) else {
        return Err(refuse(&[Problem::new("to", "Give the address the redirect goes to, or remove: true to take it away.")]));
    };
    let mut redirects = others;
    redirects.push(json!({ "from": from, "to": to, "permanent": input.get("permanent").and_then(Value::as_bool).unwrap_or(true) }));
    let map = |problem: Problem| {
        let (file, at) = place_of_problem(&problem);
        if file != SITE_FILE {
            return problem;
        }
        if at == "redirects" {
            return Problem::new("to", problem.message);
        }
        match REDIRECT_AT.captures(&at) {
            Some(found) => Problem::new(found[1].to_owned(), problem.message),
            None => problem,
        }
    };
    let mut next = site.clone();
    next["redirects"] = Value::Array(redirects);
    let saved = save_files(&ctx, &all.renderer, db, &place, &row, &write_site(&row.files, &next), &now, SaveOptions { summary: format!("Redirected {from} to {to}"), map: Some(&map), ..SaveOptions::default() }).await?;
    Ok(json!({ "redirects": site_of(&saved.files)["redirects"] }))
}

async fn redirects_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = require_project(db_of(&ctx)?, &place_of(&ctx.tenant)?, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    Ok(json!({ "redirects": site_of(&row.files)["redirects"] }))
}

async fn page_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = text(&input, "id");
    let held = one(
        db,
        "SELECT v.project_id::text AS project_id, v.files FROM sites_projects p
           JOIN sites_versions v ON v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id
            AND (v.version = p.draft_version OR v.version = (p.live ->> 'version')::int)
          WHERE p.sub_account_id = $1 AND p.account_id = $2 AND v.files ? $3
          ORDER BY (v.version = p.draft_version) DESC LIMIT 1",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(page_path(id).as_str())],
    )
    .await?;
    let Some(held) = held else { return Err(not_found().into()) };
    let project = require_project(db, &place, &held.string("project_id"), &now_iso(&ctx), LoadOptions { lock: false, trash: true }).await?;
    let files = match held.value("files") {
        Value::Object(files) => files,
        _ => Files::new(),
    };
    let pages = site_of(&files)["pages"].as_array().cloned().unwrap_or_default();
    let Some(step) = pages.iter().position(|p| p.get("id").and_then(Value::as_str) == Some(id)) else { return Err(not_found().into()) };
    let page = &pages[step];
    Ok(json!({ "id": page["id"], "projectId": project.id, "projectType": project.type_, "name": page["name"], "path": page["path"], "step": step + 1 }))
}

async fn styles(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, text(&input, "projectId"), &now, LoadOptions { lock: true, trash: false }).await?;
    if let Some(css) = input.get("css").and_then(Value::as_str)
        && let Some(problem) = scoped_css_problem(css)
    {
        return Err(refuse(&[Problem::new("css", format!("The CSS has a syntax error: {problem}."))]));
    }
    let mut current = styles_of(&row.files);
    let mut tokens = current.get("tokens").and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(given) = input.get("tokens").and_then(Value::as_object) {
        for name in keys(given) {
            let value = given.get(&name).and_then(Value::as_str).unwrap_or("");
            if value.is_empty() {
                tokens.shift_remove(&name);
            } else {
                tokens.insert(name, json!(value));
            }
        }
    }
    current["tokens"] = Value::Object(tokens);
    if let Some(css) = input.get("css") {
        current["css"] = css.clone();
    }
    let mut files = row.files.clone();
    files.insert(STYLE_FILE.to_owned(), Value::String(write_json(&current)));
    let map = |problem: Problem| {
        let (file, at) = place_of_problem(&problem);
        if file == STYLE_FILE { Problem::new(at, problem.message) } else { problem }
    };
    let saved = save_files(
        &ctx,
        &all.renderer,
        db,
        &place,
        &row,
        &files,
        &now,
        SaveOptions { summary: "Changed the global styles".to_owned(), map: Some(&map), expected_version: int(&input, "expectedVersion"), ..SaveOptions::default() },
    )
    .await?;
    out(&ctx, &saved).await
}

static HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new("^#[0-9A-Fa-f]{6}$").unwrap_or_else(|_| unreachable!()));

async fn look(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let latest = one(
        db_of(&ctx)?,
        "SELECT v.files->>'styles.json' AS styles FROM sites_projects p
           JOIN sites_versions v ON v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id AND v.version = (p.live ->> 'version')::int
          WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.type IN ('website', 'funnel', 'store', 'webinar') AND p.deleted_at IS NULL
          ORDER BY p.live ->> 'publishedAt' DESC LIMIT 1",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())],
    )
    .await?;
    let tokens = tokens_of(latest.as_ref().and_then(|row| row.str("styles")).as_deref());
    Ok(json!({ "colour": tokens.get("colour.primary").filter(|c| c.as_str().is_some_and(|c| HEX.is_match(c))) }))
}

async fn versions(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let key = list_key(&json!({ "list": "sites.versions.list", "projectId": row.id }));
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let limit = int(&input, "limit").unwrap_or(50);
    let found = versions_of(db, &place, &row.id, limit, offset).await?;
    let numbers: Vec<String> = found.iter().map(|v| v.version.to_string()).collect();
    let commits = rows(
        db,
        "SELECT version, commit FROM sites_git_commits WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND version = ANY($4::integer[]) ORDER BY recorded_at",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(row.id.as_str()), Param::array(&numbers)],
    )
    .await?;
    let mut commit_of: HashMap<i64, String> = HashMap::new();
    for c in &commits {
        commit_of.insert(c.i64("version").unwrap_or(0), c.string("commit"));
    }
    let listed: Vec<Value> = found
        .iter()
        .take(limit as usize)
        .map(|v| {
            json!({
                "version": v.version,
                "at": v.saved_at,
                "by": { "kind": v.saved_by_kind, "id": v.saved_by_id },
                "onBehalfOf": v.on_behalf_of,
                "summary": v.note,
                "restoredFrom": v.restored_from,
                "commit": commit_of.get(&v.version),
            })
        })
        .collect();
    let cursor = if found.len() as i64 > limit { json!(write_cursor(offset + limit, &key)) } else { Value::Null };
    Ok(json!({ "versions": listed, "cursor": cursor }))
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, text(&input, "projectId"), &now, LoadOptions { lock: true, trash: false }).await?;
    let wanted_version = int(&input, "version").unwrap_or(0);
    let wanted = version_of(db, &place, &row.id, wanted_version).await?;
    let Some(wanted) = wanted.filter(|w| !w.files.is_empty()) else { return Err(not_found().into()) };
    check_locks(&ctx, db, &place, &row.id, &pages_touched(&row.files, &wanted.files), &now, None).await?;
    let saved = save_files(
        &ctx,
        &all.renderer,
        db,
        &place,
        &row,
        &wanted.files,
        &now,
        SaveOptions { summary: format!("Restored version {wanted_version}"), name: Some(wanted.name.clone()), restored_from: Some(wanted_version), expected_version: int(&input, "expectedVersion"), ..SaveOptions::default() },
    )
    .await?;
    out(&ctx, &saved).await
}

fn edit() -> Permission {
    Permission { module: MODULE, action: RoleAction::Edit }
}

fn view() -> Permission {
    Permission { module: MODULE, action: RoleAction::View }
}

fn expected() -> Schema {
    z::number().int().positive().optional()
}

fn redirect_item() -> Schema {
    z::object([("from", z::string()), ("to", z::string()), ("permanent", z::boolean())])
}

static WRITE_DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "Use this to build or change a Site by writing whole files (id from sites.projects.list), as one new version. pages.json, the pages manifest a linked repository holds ({{ pages: [{{ id, name, path }}], notFound, redirects: [{{ from, to, permanent }}] }}), sets the pages' order, names and addresses, the not-found page and the redirects. Write components of any complexity, as in any React app: components/<Name>.jsx default-exports one, and pages are pages/<page id>.json. Its checks refuse, naming each file and line: over {} files or {} MB, an asset over {} MB, a component over {} KB, CSS over {} KB, a file outside styles.json, pages/, components/, content/ and assets/, or an import beyond react, the project's components and the site packages. A page is pages/<page id>.json in our page format: {{ format: 1, kind: \"web\", seo?, body }}, or a page as sites.projects.create and .get show it, whose document and seo are kept (sites.components.list says which components and props exist; a project's own component is placed as {{ type: \"custom/<Name>\", props }}; any props may carry breakpoints: {{ tablet, phone }} and visibleWhen: {{ query: {{ name: value }} }}). A component is components/<Name>.jsx: a React component as the default export that may import react, the project's other components and the site packages ({}), marking the props a person may edit with `export const editable = {{ title: {{ type: \"text\", label: \"Title\" }} }}` (a plain label for the editor's settings); write a site as you would any React app (shadcn, Magic UI and Aceternity components included), each component running on the page in the browser too. For Tailwind, put @import \"tailwindcss\"; (and @import \"tw-animate-css\"; for its animations) in styles.json's CSS: the build compiles the classes your files use. Everything is checked before it is kept, and a refusal names every problem with its file (files.<n>) and line. Give expectedVersion, the version you read, so newer work is never overwritten. It answers the new version and each file's path and kind; read a file's text with sites.files.read.",
        MAX_FILES,
        MAX_PROJECT_BYTES / 1_000_000,
        MAX_ASSET_BYTES / 1_000_000,
        MAX_COMPONENT_BYTES / 1000,
        MAX_CODE_BYTES / 1024,
        SITE_PACKAGES.join(", "),
    )
});

pub fn tools() -> Vec<Tool> {
    let id = || ID.clone();
    vec![
        record_tool(Tool {
            name: "sites.files.read",
            title: "Read a project's files",
            mcp_core: true,
            description: "Use this to read a Site's or other project's files (id from sites.projects.list) before changing them, and the version to send back as expectedVersion. A project's files as text, each with its kind: styles.json (the style file: tokens, CSS, fonts), pages/<page id>.json (each page in our page format, with its SEO details), components/<Name>.jsx (its own React components), content/<language>/<page id>.json (a language's text for a page) and assets/<path> (base64). A Site that was uploaded answers its own files as they were uploaded (index.html, its styles and scripts), and others names its pictures and other files that are not text. Give paths for some files, or version for an earlier version's files.",
            input: z::object([("projectId", id()), ("paths", list(z::string()).optional()), ("version", z::coerce_number().int().positive().optional())]),
            output: z::object([("version", z::number().int()), ("files", z::array(file_out())), ("others", z::array(z::string()).optional())]),
            action_class: ActionClass::Read,
            permission: view(),
            limited_object: project_of_input(),
            examples: vec![json!({"projectId": EXAMPLE_ID}), json!({"projectId": EXAMPLE_ID, "paths": ["styles.json"]})],
            handler: handler(read),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.files.write",
            title: "Change a project's files",
            mcp_core: true,
            asked_as: vec!["change the headline", "edit my website", "edit a page", "change a picture on my site", "change the text on my site"],
            description: WRITE_DESCRIPTION.as_str(),
            input: z::object([("projectId", id()), ("files", z::array(file_in()).max(500)), ("remove", z::array(z::string()).max(500).optional()), ("expectedVersion", expected())]),
            output: z::object([("version", z::number().int()), ("files", z::array(file_listed())), ("warnings", z::array(save_warning()))]),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            limited_object: project_of_input(),
            examples: vec![json!({"projectId": EXAMPLE_ID, "files": [{"path": "styles.json", "content": write_json(&json!({"tokens": {"colour.primary": "#0a7f3f"}, "css": "", "fonts": []}))}]})],
            handler: handler(write),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.pages.create",
            title: "Add a page or funnel step",
            description: "Adds a page (a funnel's step) to a project at its address, after the page named or at the end; a funnel's steps run in that order, each one's #next button leading to the following step. Give kind for a finished page in the Site's own style to retype (opt-in and webinar come with their sign-up form), document to fill it yourself, or duplicateOf to copy a page with its components, SEO details and code. An address is unique on the project's domain.",
            input: z::object([
                ("projectId", id()),
                ("name", z::string().trim().min(1).max(120)),
                ("path", z::string().min(1)),
                ("after", id().optional()),
                ("kind", z::enumeration(&PAGE_KINDS).optional()),
                ("duplicateOf", id().optional()),
                ("document", document().optional()),
                ("expectedVersion", expected()),
            ]),
            output: z::object([("project", project()), ("page", site_page())]),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            includes: vec!["sites.forms.create"],
            examples: vec![json!({"projectId": EXAMPLE_ID, "name": "Offer", "path": "/offer", "kind": "sales"})],
            handler: handler(page_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.pages.get",
            title: "Find a page by its id",
            description: "The project a page belongs to and the page's name, address and place among its pages (a funnel's step), from its id alone: a page in the project's draft, else in what it serves (a page view or opt-in names it so). A page of another Sub-account, or of a project purged from the trash, is not found.",
            input: z::object([("id", id())]),
            output: z::object([("id", id()), ("projectId", id()), ("projectType", project_type()), ("name", z::string()), ("path", z::string()), ("step", z::number().int().positive())]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: handler(page_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.pages.update",
            title: "Change a page",
            description: "Changes one page of a project as one version: its name, address (nested addresses included; unique on the domain), place in the order (after a page, or first with null), SEO details (title, description, social image, canonical address, hidden from search engines, links not followed), its components (document, in our page format; with language, that language's text instead of the default's), or whether it is the site's not-found page. A published page's old address then redirects to its new one (and redirects to the old address go to the new one). Warnings say what never blocks a publish: a missing title, a title two pages share, more than one main heading, and parts a new document left out (send the whole page); sites.seo.audit lists every SEO warning.",
            input: z::object([
                ("projectId", id()),
                ("pageId", id()),
                ("name", z::string().trim().min(1).max(120).optional()),
                ("path", z::string().min(1).optional()),
                ("document", document().optional()),
                ("seo", seo_schema().optional()),
                ("after", id().nullable().optional()),
                ("notFound", z::boolean().optional()),
                ("language", z::string().optional()),
                ("expectedVersion", expected()),
            ]),
            output: z::object([("project", project()), ("warnings", z::array(save_warning()))]),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            limited_object: project_of_input(),
            examples: vec![json!({"projectId": EXAMPLE_ID, "pageId": EXAMPLE_ID, "seo": {"title": "Plumbers in Lyon", "description": "Fast, friendly plumbers."}})],
            handler: handler(page_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.pages.delete",
            title: "Delete a page",
            description: "Takes a page out of a project as a new version; undo brings it back with its address and place in the order. A project keeps at least one page.",
            input: z::object([("projectId", id()), ("pageId", id()), ("expectedVersion", expected())]),
            output: project(),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: edit(),
            examples: vec![json!({"projectId": EXAMPLE_ID, "pageId": EXAMPLE_ID})],
            handler: handler(page_delete),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.redirects.set",
            title: "Set a redirect",
            description: "Adds or replaces the redirect from an old address on the site to another address (permanent unless said), or removes it. A redirect that would make a loop is refused, naming the addresses. It takes effect when the project is next published.",
            input: z::object([("projectId", id()), ("from", z::string().min(1)), ("to", z::string().min(1).optional()), ("permanent", z::boolean().optional()), ("remove", z::boolean().optional())]),
            output: z::object([("redirects", z::array(redirect_item()))]),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            examples: vec![json!({"projectId": EXAMPLE_ID, "from": "/old-pricing", "to": "/pricing"})],
            handler: handler(redirects_set),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.redirects.list",
            title: "List a project's redirects",
            description: "The redirects in a project's draft, each from an old address to another, permanent or not, as sites.redirects.set sets them; they serve from the next publish.",
            input: z::object([("projectId", id())]),
            output: z::object([("redirects", z::array(redirect_item()))]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({"projectId": EXAMPLE_ID})],
            handler: handler(redirects_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.look.get",
            title: "Read the business's colour from its Site",
            description: "The main colour of the Sub-account's Site published last, for the pages its payers open to look the same while their own colour is not set; null when none is published or its colour is not a plain one. It runs only inside those pages' reads and the reading of their theme.",
            input: z::object([]),
            output: z::object([("colour", z::string().nullable())]),
            action_class: ActionClass::Read,
            permission: view(),
            principals: PRINCIPALS.into_iter().chain([PrincipalKind::Visitor]).collect(),
            nested_in: Some(vec!["payments.checkout-theme.get", "payments.checkout-pages.get", "payments.invoice-pages.get", "payments.estimate-pages.get", "payments.card-links.page", "payments.card-links.confirm", "payments.trial-pages.get", "payments.trial-pages.cancel", "payments.documents.open"]),
            examples: vec![json!({})],
            handler: handler(look),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.styles.update",
            title: "Change a project's global styles",
            description: "Changes design tokens in the style file (colours, fonts, sizes, spacing and button styles; a project may add its own) and its custom CSS, which every page and component uses, as one version: every page of the draft changes at once. A token set to \"\" goes back to the Brand's; a component that sets its own value keeps it.",
            input: z::object([("projectId", id()), ("tokens", z::record(z::string(), z::string()).optional()), ("css", z::string().optional()), ("expectedVersion", expected())]),
            output: project(),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            examples: vec![json!({"projectId": EXAMPLE_ID, "tokens": {"colour.primary": "#0a7f3f"}})],
            handler: handler(styles),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.versions.list",
            title: "List a project's versions",
            description: "Every version of a project, newest first: what the save was, who made it (a person, or an agent and the person it acts for), when, the version a restore brought back, and for a project linked to a repository the commit it came from or went out as.",
            input: z::object([("projectId", id())]).extend(page_input()),
            output: z::object([("versions", z::array(version())), ("cursor", z::string().nullable())]),
            action_class: ActionClass::Read,
            limited_object: project_of_input(),
            permission: view(),
            examples: vec![json!({"projectId": EXAMPLE_ID})],
            handler: handler(versions),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.versions.restore",
            title: "Restore a version",
            description: "Restores an earlier version of a project's files as a new version of the draft, so the restore can itself be undone. The live site stays as it is until the project is published again.",
            input: z::object([("projectId", id()), ("version", z::number().int().positive()), ("expectedVersion", z::number().int().positive().optional())]),
            output: project(),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            limited_object: project_of_input(),
            permission: edit(),
            examples: vec![json!({"projectId": EXAMPLE_ID, "version": 1})],
            handler: handler(restore),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
