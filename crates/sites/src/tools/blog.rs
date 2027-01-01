// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::{date_parse, node_base64};
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::record::csv::parse_csv;
use madops_base::record::cursor::{list_key, read_cursor, write_cursor};
use madops_base::record::schemas::ID;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{EXAMPLE_ID, Place, changed, db_of, not_found, one, place_of, place_zone, record_tool, rows};
use madops_base::seams::code_runtime::code_runtime;
use madops_base::seams::declared::sites::{BuildJob, DrawError, SiteDrawing};
use madops_base::shared::js;
use madops_base::shared::wall_clock::date_of;
use madops_base::tool::{ActionClass, CostEstimate, GuidePrice, Permission, RoleAction, Spends, TakesAway, Tool, handler};
use madops_base::z::{self, Schema};
use madops_base::{Module, params};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::ai_draft::{DRAFT, body_of, draft_cost, draft_estimate, draft_json, drafted_page, hold_run, page_schema, release_run};
use crate::deps::{Deps, deps, now_iso, site_url};
use crate::executables::{CodeChange, build_outside, hold_new_code};
use crate::format::{Files, Problem, https_problem, site_of};
use crate::import::import_page;
use crate::placeholders::{as_it_is, hold, places_in};
use crate::save::{checked, refuse};
use crate::schemas::{document, instant};
use crate::store::{LoadOptions, MODULE, ProjectRow, require_project, set_settings};
use madops_base::json::str_of as text;

pub const POST_KIND: &str = "sites-post";

const SELECT: &str = "SELECT id, project_id, title, slug, status, draft, live, scheduled_for, published_at, old_slugs, version::text AS row_version, updated_at, deleted_at FROM sites_posts";

#[derive(Clone)]
struct PostRow {
    id: String,
    project_id: String,
    title: String,
    slug: String,
    status: String,
    draft: Value,
    live: Value,
    scheduled_for: Option<String>,
    published_at: Option<String>,
    old_slugs: Vec<String>,
    row_version: i64,
    updated_at: String,
    deleted_at: Option<String>,
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn post_row(row: &Row) -> PostRow {
    PostRow {
        id: row.string("id"),
        project_id: row.string("project_id"),
        title: row.string("title"),
        slug: row.string("slug"),
        status: row.string("status"),
        draft: row.value("draft"),
        live: row.value("live"),
        scheduled_for: row.str("scheduled_for"),
        published_at: row.str("published_at"),
        old_slugs: strings(&row.value("old_slugs")),
        row_version: row.i64("row_version").unwrap_or(0),
        updated_at: row.string("updated_at"),
        deleted_at: row.str("deleted_at"),
    }
}

fn state_of(row: &PostRow) -> Value {
    json!({
        "projectId": row.project_id,
        "title": row.title,
        "slug": row.slug,
        "status": row.status,
        "draft": row.draft,
        "live": row.live,
        "scheduledFor": row.scheduled_for,
        "publishedAt": row.published_at,
        "oldSlugs": row.old_slugs,
        "deletedAt": row.deleted_at,
    })
}

fn text_param(value: &Value) -> Param {
    value.as_str().map_or(Param::Null, Param::from)
}

async fn write_post(db: &Db, place: &Place, id: &str, state: &Value, now: &str) -> Result<i64, Error> {
    let live = if state["live"].is_null() { Param::Null } else { Param::from(stringify(&state["live"])) };
    let row = one(
        db,
        "UPDATE sites_posts SET title = $4, slug = $5, status = $6, draft = $7, live = $8, scheduled_for = $9, published_at = $10, old_slugs = $11, deleted_at = $12,
       updated_at = greatest($13::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id),
            text_param(&state["title"]),
            text_param(&state["slug"]),
            text_param(&state["status"]),
            Param::from(stringify(&state["draft"])),
            live,
            text_param(&state["scheduledFor"]),
            text_param(&state["publishedAt"]),
            Param::from(strings(&state["oldSlugs"])),
            text_param(&state["deletedAt"]),
            Param::from(now),
        ],
    )
    .await?;
    let Some(row) = row else { return Err(Error::other(format!("post {id} vanished during the call"))) };
    Ok(row.i64("version").unwrap_or(0))
}

pub struct PostTarget;

#[async_trait]
impl RecordUndoTarget for PostTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM sites_posts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, record_id]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let at = one(db, "SELECT now() AS now", &[]).await?.map(|r| r.string("now")).unwrap_or_default();
        let current = one(db, &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), params![&place.sub_account_id, &place.account_id, record_id]).await?;
        let Some(current) = current.as_ref().map(post_row) else { return Err(Error::other(format!("post {record_id} is gone"))) };
        let next = if state.is_null() {
            let mut next = state_of(&current);
            next["deletedAt"] = json!(at);
            next
        } else {
            state.clone()
        };
        Ok(Restored { version: write_post(db, place, record_id, &next, &at).await?, ..Restored::default() })
    }
}

pub fn post_undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(POST_KIND, Arc::new(PostTarget))]
}

fn post_out_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("id", ID.clone()),
        ("projectId", ID.clone()),
        ("title", z::string()),
        ("slug", z::string()),
        ("status", z::enumeration(&["draft", "scheduled", "published"])),
        ("changed", z::boolean()),
        ("categories", z::array(z::string())),
        ("author", z::string().nullable()),
        ("description", z::string().nullable()),
        ("image", z::string().nullable()),
        ("canonical", z::string().nullable()),
        ("noindex", z::boolean()),
        ("document", document()),
        ("scheduledFor", instant().nullable()),
        ("publishedAt", instant().nullable()),
        ("updatedAt", instant()),
        ("url", z::string().nullable()),
        ("checks", z::array(z::object([("kind", z::string()), ("message", z::string())]))),
    ]
}

fn post_out() -> Schema {
    z::object(post_out_fields())
}

fn post_item() -> Schema {
    let left_out = ["document", "description", "image", "canonical", "noindex", "checks"];
    let mut fields: Vec<(&'static str, Schema)> = post_out_fields().into_iter().filter(|(name, _)| !left_out.contains(name)).collect();
    fields.push(("deletedAt", instant().nullable()));
    z::object(fields)
}

static NOT_SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^a-z0-9]+").expect("not slug"));
static EDGE_DASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new("^-+|-+$").expect("edge dashes"));
static SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z0-9][a-z0-9-]{0,119}$").expect("slug"));
static PARAGRAPHS: LazyLock<Regex> = LazyLock::new(|| Regex::new("\n{2,}").expect("paragraphs"));
static CATEGORY_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new("[;|]").expect("category split"));

pub fn slug_of(text: &str) -> String {
    Some(dashed(text)).filter(|s| !s.is_empty()).unwrap_or_else(|| "post".to_owned())
}

pub fn dashed(text: &str) -> String {
    let decomposed: String = js::nfkd(&js::to_lower(text)).chars().filter(|c| !('\u{300}'..='\u{36f}').contains(c)).collect();
    let dashed = NOT_SLUG.replace_all(&decomposed, "-");
    let trimmed = EDGE_DASHES.replace_all(&dashed, "");
    js::slice(&trimmed, 0, Some(100))
}

fn effective(row: &PostRow, now: i64) -> (String, Option<String>) {
    if row.status == "scheduled"
        && let Some(at) = &row.scheduled_for
        && date_parse(at).is_some_and(|ms| ms <= now)
    {
        return ("published".to_owned(), Some(at.clone()));
    }
    (row.status.clone(), row.published_at.clone())
}

fn post_checks(row: &PostRow) -> Vec<Value> {
    let mut out = Vec::new();
    let blank = |key: &str| row.draft.get(key).and_then(Value::as_str).is_none_or(|t| js::trim(t).is_empty());
    if blank("description") {
        out.push(json!({ "kind": "no-description", "message": "This post has no description: search results and link previews show one." }));
    }
    if blank("image") {
        out.push(json!({ "kind": "no-image", "message": "This post has no social image for link previews." }));
    }
    if js::len16(&row.title) > 70 {
        out.push(json!({ "kind": "long-title", "message": "The title is longer than search results show (about 70 characters)." }));
    }
    out
}

fn blog_url(all: &Deps, project: &ProjectRow) -> String {
    match &project.domain {
        Some(domain) => format!("https://{domain}/"),
        None => site_url(all, &project.site_key),
    }
}

fn feed_url(all: &Deps, project: &ProjectRow, on: bool) -> Option<String> {
    (on && !project.live.is_null()).then(|| format!("{}feed", blog_url(all, project)))
}

fn draft_field(row: &PostRow, key: &str) -> Value {
    row.draft.get(key).cloned().unwrap_or(Value::Null)
}

fn live_differs(row: &PostRow) -> bool {
    row.live.is_null()
        || !same_value(row.live.get("draft").unwrap_or(&Value::Null), &row.draft)
        || row.live.get("title").and_then(Value::as_str) != Some(row.title.as_str())
        || row.live.get("slug").and_then(Value::as_str) != Some(row.slug.as_str())
}

fn out(ctx: &Ctx, all: &Deps, row: &PostRow, project: &ProjectRow) -> Value {
    let (status, published_at) = effective(row, ctx.now());
    let url = if row.live.is_null() || project.live.is_null() || status != "published" { Value::Null } else { json!(format!("{}blog/{}", blog_url(all, project), row.live.get("slug").and_then(Value::as_str).unwrap_or(""))) };
    let mut o = Map::new();
    o.insert("id".into(), json!(row.id));
    o.insert("projectId".into(), json!(row.project_id));
    o.insert("title".into(), json!(row.title));
    o.insert("slug".into(), json!(row.slug));
    o.insert("status".into(), json!(status));
    o.insert("changed".into(), json!(live_differs(row)));
    for key in ["categories", "author", "description", "image", "canonical", "noindex", "document"] {
        o.insert(key.into(), draft_field(row, key));
    }
    o.insert("scheduledFor".into(), json!(row.scheduled_for));
    o.insert("publishedAt".into(), json!(published_at));
    o.insert("updatedAt".into(), json!(row.updated_at));
    o.insert("url".into(), url);
    o.insert("checks".into(), Value::Array(post_checks(row)));
    Value::Object(o)
}

#[derive(Default, Clone, Copy)]
struct Loading {
    lock: bool,
    trash: bool,
}

async fn load(db: &Db, place: &Place, id: &str, options: Loading) -> Result<PostRow, Error> {
    let sql = format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {} {}", if options.trash { "" } else { "AND deleted_at IS NULL" }, if options.lock { "FOR UPDATE" } else { "" });
    match one(db, &sql, params![&place.sub_account_id, &place.account_id, id]).await? {
        Some(row) => Ok(post_row(&row)),
        None => Err(not_found().into()),
    }
}

async fn blog_of(ctx: &Ctx, db: &Db, place: &Place, project_id: &str) -> Result<ProjectRow, Error> {
    let project = require_project(db, place, project_id, &now_iso(ctx), LoadOptions::default()).await?;
    if project.type_ != "blog" {
        return Err(refuse(&[Problem::new("projectId", format!("{} is a {}, not a blog.", project.name, project.type_))]));
    }
    Ok(project)
}

async fn slug_taken(db: &Db, place: &Place, project_id: &str, slug: &str, except: Option<&str>) -> Result<bool, Error> {
    let found = one(
        db,
        "SELECT id FROM sites_posts WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND slug = $4 AND deleted_at IS NULL AND ($5::uuid IS NULL OR id <> $5)",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(project_id), Param::from(slug), except.map_or(Param::Null, Param::from)],
    )
    .await?;
    Ok(found.is_some())
}

async fn free_slug(db: &Db, place: &Place, project_id: &str, base: &str) -> Result<String, Error> {
    let mut slug = base.to_owned();
    let mut n = 2;
    while slug_taken(db, place, project_id, &slug, None).await? {
        slug = format!("{base}-{n}");
        n += 1;
    }
    Ok(slug)
}

async fn insert(ctx: &Ctx, db: &Db, place: &Place, project: &ProjectRow, title: &str, draft: &Value, slug: &str) -> Result<PostRow, Error> {
    let id = new_id();
    let now = now_iso(ctx);
    let state = json!({ "projectId": project.id, "title": title, "slug": slug, "status": "draft", "draft": draft, "live": null, "scheduledFor": null, "publishedAt": null, "oldSlugs": [], "deletedAt": null });
    db.execute(
        "INSERT INTO sites_posts (sub_account_id, account_id, id, project_id, title, slug, status, draft, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, 'draft', $7, $8, $8)",
        params![&place.sub_account_id, &place.account_id, &id, &project.id, title, slug, stringify(draft), &now],
    )
    .await?;
    changed(ctx, POST_KIND, &id, None, (&state, 1));
    load(db, place, &id, Loading::default()).await
}

async fn change(ctx: &Ctx, db: &Db, place: &Place, row: &PostRow, next: &Value) -> Result<PostRow, Error> {
    let version = write_post(db, place, &row.id, next, &now_iso(ctx)).await?;
    changed(ctx, POST_KIND, &row.id, Some((&state_of(row), row.row_version)), (next, version));
    load(db, place, &row.id, Loading { trash: true, ..Loading::default() }).await
}

fn draft_problems(canonical: Option<&str>) -> Vec<Problem> {
    let mut problems = Vec::new();
    if let Some(canonical) = canonical.filter(|c| !c.is_empty())
        && let Some(problem) = https_problem(canonical)
    {
        problems.push(Problem::new("canonical", format!("The canonical address must be a full https address: {problem}")));
    }
    problems
}

const PROBE_ID: &str = "00000000-0000-7000-8000-000000000000";

async fn check_body(all: &Deps, project: &ProjectRow, draft: &Value) -> Result<(), Error> {
    let mut files: Files = project.files.clone();
    files.insert(format!("pages/{PROBE_ID}.json"), json!(stringify(&json!({ "format": 1, "kind": "web", "body": draft["document"]["body"] }))));
    let mut site = site_of(&project.files);
    let mut pages = site.get("pages").and_then(Value::as_array).cloned().unwrap_or_default();
    pages.push(json!({ "id": PROBE_ID, "name": "Post", "path": "/blog/x-post-check" }));
    site["pages"] = Value::Array(pages);
    files.insert("site.json".into(), json!(stringify(&site)));
    let map = |problem: Problem| {
        let path = match problem.path.find('#') {
            Some(at) if problem.path.contains("#body") => format!("document.{}", &problem.path[at + 1..]),
            _ => "document".to_owned(),
        };
        Problem { path, message: problem.message }
    };
    checked(&all.renderer, &files, Some(&map)).await?;
    Ok(())
}

fn js_to_number(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => js::number(text),
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Null => 0.0,
        Value::Array(items) => match items.as_slice() {
            [] => 0.0,
            [one] => match one {
                Value::Null => 0.0,
                Value::Array(_) | Value::Object(_) => js_to_number(one),
                Value::String(text) => js::number(text),
                Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
                Value::Bool(_) => f64::NAN,
            },
            _ => f64::NAN,
        },
        Value::Object(_) => f64::NAN,
    }
}

fn headings_of(node: &Value, out: &mut Vec<String>) {
    if node.get("type").and_then(Value::as_str) == Some("heading")
        && let Some(text) = node.get("props").and_then(|p| p.get("text")).and_then(Value::as_str)
    {
        let level = node.get("props").and_then(|p| p.get("level")).filter(|l| !l.is_null()).map_or(1.0, js_to_number);
        if level > 1.0 {
            out.push(text.to_owned());
        }
    }
    for child in node.get("children").and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
        headings_of(child, out);
    }
}

fn used_in(nodes: &[Value], used: &mut Vec<String>) {
    for node in nodes {
        if let Some(name) = node.get("type").and_then(Value::as_str).and_then(|t| t.strip_prefix("custom/"))
            && !used.iter().any(|u| u == name)
        {
            used.push(name.to_owned());
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            used_in(children, used);
        }
    }
}

struct RenderJob {
    all: Arc<Deps>,
    tenant: String,
    project: ProjectRow,
    row: PostRow,
    published_at: String,
    day: String,
    menu: Vec<(String, String)>,
}

async fn render(job: RenderJob) -> Result<String, Error> {
    let RenderJob { all, tenant, project, row, published_at, day, menu } = job;
    let result = checked(&all.renderer, &project.files, None).await?;
    let draft = &row.draft;
    let given = |key: &str| draft.get(key).and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_owned);
    let now = iso_ms(all.now());
    let mut article = Map::new();
    article.insert("@context".into(), json!("https://schema.org"));
    article.insert("@type".into(), json!("Article"));
    article.insert("headline".into(), json!(row.title));
    if let Some(author) = given("author") {
        article.insert("author".into(), json!({ "@type": "Person", "name": author }));
    }
    article.insert("datePublished".into(), json!(published_at));
    article.insert("dateModified".into(), json!(now));
    if let Some(description) = given("description") {
        article.insert("description".into(), json!(description));
    }
    if let Some(image) = given("image") {
        article.insert("image".into(), json!(image));
    }
    let head = format!("<script type=\"application/ld+json\">{}</script>", stringify(&Value::Object(article)).replace('<', "\\u003c"));
    let byline: Vec<String> = [given("author").map(|a| format!("By {a}")).unwrap_or_default(), day].into_iter().filter(|p| !p.is_empty()).collect();
    let mut intro = vec![json!({ "type": "heading", "props": { "text": row.title, "level": 1 } }), json!({ "type": "text", "props": { "text": byline.join(" · ") } })];
    if menu.len() > 1 {
        intro.push(json!({ "type": "menu", "props": { "links": menu.iter().map(|(label, slug)| json!({ "label": label, "href": format!("#{slug}") })).collect::<Vec<_>>() } }));
    }
    let mut body = vec![json!({ "type": "section", "children": intro })];
    body.extend(draft["document"]["body"].as_array().cloned().unwrap_or_default());
    let site = site_of(&project.files);
    let mut used = Vec::new();
    used_in(&body, &mut used);
    let path = format!("/blog/{}", row.slug);
    let mut seo = Map::new();
    seo.insert("title".into(), json!(row.title));
    for key in ["description", "image", "canonical"] {
        if let Some(value) = draft.get(key).filter(|v| !v.is_null()) {
            seo.insert(key.into(), value.clone());
        }
    }
    seo.insert("noindex".into(), draft.get("noindex").cloned().unwrap_or(Value::Null));
    let page = json!({ "id": row.id, "name": row.title, "path": path, "alternates": [], "savedAt": now, "seo": seo, "code": { "head": head }, "body": body });
    let style_css = result.styles.get("css").and_then(Value::as_str).unwrap_or("");
    let site_css = site["code"].get("css").and_then(Value::as_str).unwrap_or("");
    let css: Vec<&str> = [style_css, site_css].into_iter().filter(|c| !c.is_empty()).collect();
    let mut inputs = Map::new();
    inputs.insert("projectName".into(), json!(project.name));
    inputs.insert("type".into(), json!("blog"));
    inputs.insert("variants".into(), json!([{ "language": site["languages"]["default"], "pages": [page] }]));
    inputs.insert("notFound".into(), Value::Null);
    inputs.insert("redirects".into(), json!([]));
    inputs.insert("seo".into(), site["seo"].clone());
    inputs.insert("code".into(), json!({ "css": css.join("\n") }));
    inputs.insert("tokens".into(), result.styles["tokens"].clone());
    inputs.insert("formBase".into(), json!(all.form_base));
    inputs.insert("site".into(), json!(project.site_key));
    let runtime = code_runtime(&all.platform.seams).ok_or_else(|| Error::other("No code runtime is registered: the code-runtime crate provides it"))?;
    let job = BuildJob { tenant, files: project.files.clone(), components: result.components.iter().map(|(n, i)| (n.clone(), i.built())).collect(), used, inputs };
    let built = match all.renderer.build_site(runtime, job).await {
        Ok(built) => built,
        Err(DrawError::Build(failure)) => return Err(Error::other(failure.message)),
        Err(DrawError::Other(error)) => return Err(error),
    };
    let wanted = format!("{}/index.html", &path[1..]);
    Ok(built.files.into_iter().find(|(p, _)| *p == wanted).map(|(_, f)| f.body).unwrap_or_default())
}

fn new_draft(body: Value, categories: Value, author: Value, description: Value, canonical: Value) -> Value {
    json!({ "document": { "format": 1, "kind": "web", "body": body }, "categories": categories, "author": author, "description": description, "image": null, "canonical": canonical, "noindex": false })
}

const SLUG_FORM: &str = "A slug is lower-case letters, digits and hyphens, such as spring-care.";

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = blog_of(&ctx, db, &place, text(&input, "projectId").unwrap_or("")).await?;
    let given_slug = text(&input, "slug");
    if let Some(slug) = given_slug
        && !SLUG.is_match(slug)
    {
        return Err(refuse(&[Problem::new("slug", SLUG_FORM)]));
    }
    if let Some(slug) = given_slug
        && slug_taken(db, &place, &project.id, slug, None).await?
    {
        return Err(refuse(&[Problem::new("slug", format!("The slug {slug} is already used on this blog."))]));
    }
    let body = input.get("document").and_then(|d| d.get("body")).cloned().unwrap_or_else(|| json!([]));
    let draft = new_draft(body, input.get("categories").cloned().unwrap_or_else(|| json!([])), input.get("author").cloned().unwrap_or(Value::Null), Value::Null, Value::Null);
    check_body(&all, &project, &draft).await?;
    let title = text(&input, "title").unwrap_or("");
    let slug = match given_slug {
        Some(slug) => slug.to_owned(),
        None => free_slug(db, &place, &project.id, &slug_of(title)).await?,
    };
    let row = insert(&ctx, db, &place, &project, title, &draft, &slug).await?;
    Ok(out(&ctx, &all, &row, &project))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = load(db, &place, text(&input, "id").unwrap_or(""), Loading::default()).await?;
    let project = require_project(db, &place, &row.project_id, &now_iso(&ctx), LoadOptions::default()).await?;
    Ok(out(&ctx, &all, &row, &project))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = blog_of(&ctx, db, &place, text(&input, "projectId").unwrap_or("")).await?;
    let query = text(&input, "query").map(js::trim).unwrap_or("").to_owned();
    let trash = input.get("trash").and_then(Value::as_bool).unwrap_or(false);
    let status = text(&input, "status");
    let category = text(&input, "category");
    let key = list_key(&json!({ "list": "sites.blog.posts.list", "projectId": project.id, "status": status, "category": category, "query": query, "trash": trash }));
    let offset = match text(&input, "cursor") {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let found = rows(
        db,
        &format!(
            "{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND (deleted_at IS NOT NULL) = $4
           AND ($5::text IS NULL
             OR ($5 = 'draft' AND status = 'draft')
             OR ($5 = 'scheduled' AND status = 'scheduled' AND scheduled_for > $6)
             OR ($5 = 'published' AND (status = 'published' OR (status = 'scheduled' AND scheduled_for <= $6))))
           AND ($7::text IS NULL OR draft->'categories' ? $7)
           AND ($8 = '' OR strpos(lower(title), lower($8)) > 0)
         ORDER BY updated_at DESC, id DESC LIMIT $9 OFFSET $10"
        ),
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(project.id.as_str()),
            Param::from(trash),
            status.map_or(Param::Null, Param::from),
            Param::from(now_iso(&ctx)),
            category.map_or(Param::Null, Param::from),
            Param::from(query.as_str()),
            Param::from(limit + 1),
            Param::from(offset),
        ],
    )
    .await?;
    let posts: Vec<Value> = found
        .iter()
        .take(limit as usize)
        .map(|r| {
            let row = post_row(r);
            let post = out(&ctx, &all, &row, &project);
            let mut item = Map::new();
            for key in ["id", "projectId", "title", "slug", "status", "changed", "categories", "author", "scheduledFor", "publishedAt", "updatedAt", "url"] {
                item.insert(key.into(), post.get(key).cloned().unwrap_or(Value::Null));
            }
            item.insert("deletedAt".into(), json!(row.deleted_at));
            Value::Object(item)
        })
        .collect();
    let cursor = if found.len() as i64 > limit { Value::String(write_cursor(offset + limit, &key)) } else { Value::Null };
    Ok(json!({ "posts": posts, "cursor": cursor }))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = load(db, &place, text(&input, "id").unwrap_or(""), Loading { lock: true, ..Loading::default() }).await?;
    let project = require_project(db, &place, &row.project_id, &now_iso(&ctx), LoadOptions::default()).await?;
    let mut problems = draft_problems(text(&input, "canonical"));
    if let Some(slug) = text(&input, "slug") {
        if !SLUG.is_match(slug) {
            problems.push(Problem::new("slug", SLUG_FORM));
        } else if slug != row.slug && slug_taken(db, &place, &row.project_id, slug, Some(&row.id)).await? {
            problems.push(Problem::new("slug", format!("The slug {slug} is already used on this blog.")));
        }
    }
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let mut draft = row.draft.as_object().cloned().unwrap_or_default();
    if let Some(document) = input.get("document") {
        draft.insert("document".into(), json!({ "format": 1, "kind": "web", "body": document.get("body").cloned().unwrap_or(Value::Null) }));
    }
    for key in ["categories", "description", "image", "canonical", "author", "noindex"] {
        if let Some(value) = input.get(key) {
            draft.insert(key.into(), value.clone());
        }
    }
    let draft = Value::Object(draft);
    if input.get("document").is_some() {
        check_body(&all, &project, &draft).await?;
    }
    let was = state_of(&row);
    let mut next = was.clone();
    next["title"] = json!(text(&input, "title").unwrap_or(&row.title));
    next["slug"] = json!(text(&input, "slug").unwrap_or(&row.slug));
    next["draft"] = draft;
    if same_value(&next, &was) {
        return Ok(kept(&ctx, out(&ctx, &all, &row, &project)));
    }
    let saved = change(&ctx, db, &place, &row, &next).await?;
    Ok(out(&ctx, &all, &saved, &project))
}

async fn publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at = text(&input, "at").map(str::to_owned);
    if let Some(at) = &at
        && date_parse(at).is_some_and(|ms| ms <= ctx.now())
    {
        return Err(refuse(&[Problem::new("at", "A scheduled time must be in the future.")]));
    }
    let id = text(&input, "id").unwrap_or("").to_owned();
    let db = db_of(&ctx)?;
    let first = load(db, &place, &id, Loading::default()).await?;
    let project = require_project(db, &place, &first.project_id, &now_iso(&ctx), LoadOptions::default()).await?;
    let (status, _) = effective(&first, ctx.now());
    if at.is_none() && status == "published" && !live_differs(&first) {
        return Ok(kept(&ctx, out(&ctx, &all, &first, &project)));
    }
    let published_at = at.clone().unwrap_or_else(|| now_iso(&ctx));
    let mut headings = Vec::new();
    for node in first.draft["document"]["body"].as_array().map_or(&[][..], Vec::as_slice) {
        headings_of(node, &mut headings);
    }
    let mut menu = Vec::new();
    for label in headings {
        let slug = slug_of(&label);
        menu.push((label, slug));
    }
    let day = date_of(date_parse(&published_at).unwrap_or(0), &place_zone(db, &place).await?).into_string();
    let job = RenderJob { all: all.clone(), tenant: place.sub_account_id.clone(), project: project.clone(), row: first.clone(), published_at: published_at.clone(), day, menu };
    let html = build_outside(&ctx, move || Box::pin(async move { render(job).await.map(Value::String) })).await?;
    let html = html.as_str().unwrap_or("").to_owned();
    let page = |body: &str| {
        let mut files = Map::new();
        files.insert("post/index.html".into(), json!({ "contentType": "text/html; charset=utf-8", "body": body }));
        files
    };
    hold(&input, &places_in([(first.title.as_str(), html.as_str())]))?;
    let live_page = if first.live.is_null() { None } else { Some(page(first.live.get("html").and_then(Value::as_str).unwrap_or(""))) };
    hold_new_code(&ctx, &all.renderer, &all.form_base, &[CodeChange { next: page(&html), live: live_page }]).await?;
    let tx = db_of(&ctx)?;
    let row = load(tx, &place, &id, Loading { lock: true, ..Loading::default() }).await?;
    let moved = row.live.get("slug").and_then(Value::as_str).filter(|slug| *slug != row.slug);
    let old_slugs: Vec<String> = match moved {
        Some(live_slug) => {
            let mut kept_slugs: Vec<String> = Vec::new();
            for slug in row.old_slugs.iter().map(String::as_str).chain([live_slug]) {
                if !kept_slugs.iter().any(|s| s == slug) {
                    kept_slugs.push(slug.to_owned());
                }
            }
            kept_slugs.into_iter().filter(|s| *s != row.slug).collect()
        }
        None => row.old_slugs.iter().filter(|s| **s != row.slug).cloned().collect(),
    };
    let mut live = Map::new();
    live.insert("html".into(), json!(html));
    live.insert("title".into(), json!(row.title));
    live.insert("slug".into(), json!(row.slug));
    for key in ["categories", "description", "image", "noindex"] {
        if let Some(value) = row.draft.get(key) {
            live.insert(key.into(), value.clone());
        }
    }
    live.insert("draft".into(), row.draft.clone());
    let mut next = state_of(&row);
    next["status"] = json!(if at.is_some() { "scheduled" } else { "published" });
    next["live"] = Value::Object(live);
    next["scheduledFor"] = json!(at);
    next["publishedAt"] = if at.is_some() { Value::Null } else { json!(effective(&row, ctx.now()).1.unwrap_or(published_at)) };
    next["oldSlugs"] = json!(old_slugs);
    let saved = change(&ctx, tx, &place, &row, &next).await?;
    let mut event = Map::new();
    event.insert("postId".into(), json!(row.id));
    event.insert("projectId".into(), json!(row.project_id));
    event.insert("scheduledFor".into(), json!(at));
    ctx.activity.event(BusinessEventInput::new("sites.blog.post.published", event));
    Ok(out(&ctx, &all, &saved, &project))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = load(db, &place, text(&input, "id").unwrap_or(""), Loading { lock: true, trash: true }).await?;
    let project = require_project(db, &place, &row.project_id, &now_iso(&ctx), LoadOptions::default()).await?;
    if row.deleted_at.is_some() {
        return Ok(kept(&ctx, out(&ctx, &all, &row, &project)));
    }
    let mut next = state_of(&row);
    next["deletedAt"] = json!(now_iso(&ctx));
    let saved = change(&ctx, db, &place, &row, &next).await?;
    Ok(out(&ctx, &all, &saved, &project))
}

async fn import_posts(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = blog_of(&ctx, db_of(&ctx)?, &place, text(&input, "projectId").unwrap_or("")).await?;
    let mut made: Vec<PostRow> = Vec::new();
    let mut rejected: Vec<Value> = Vec::new();
    if let Some(url) = text(&input, "url") {
        let (_, pages) = match import_page(&ctx, url).await? {
            Ok(found) => found,
            Err(problem) => return Err(refuse(&[Problem::new("url", problem)])),
        };
        let page = pages.first();
        let db = db_of(&ctx)?;
        let title = page.map_or_else(|| "Imported post".to_owned(), |p| p.name.clone());
        let body = page.and_then(|p| p.file.get("body")).cloned().unwrap_or_else(|| json!([]));
        let draft = new_draft(body, json!([]), Value::Null, Value::Null, json!(url));
        let slug = free_slug(db, &place, &project.id, &slug_of(&title)).await?;
        made.push(insert(&ctx, db, &place, &project, &title, &draft, &slug).await?);
    }
    if let Some(encoded) = text(&input, "csvBase64") {
        let table = parse_csv(&node_base64(encoded), false).filter(|t| !t.is_empty());
        let Some(table) = table else {
            return Err(refuse(&[Problem::new("csvBase64", "This is not a CSV file: give a header row naming title and body, then one post per row.")]));
        };
        let header: Vec<String> = table[0].iter().map(|h| js::to_lower(js::trim(h))).collect();
        let col = |name: &str| header.iter().position(|h| h == name);
        if col("title").is_none() {
            return Err(refuse(&[Problem::new("csvBase64", "The CSV needs a \"title\" column.")]));
        }
        let db = db_of(&ctx)?;
        for (i, cells) in table[1..].iter().enumerate() {
            let cell = |name: &str| col(name).and_then(|c| cells.get(c)).map(|v| js::trim(v).to_owned()).unwrap_or_default();
            let title = cell("title");
            if title.is_empty() {
                rejected.push(json!({ "row": i + 1, "reason": "It has no title." }));
                continue;
            }
            let body_text = cell("body");
            let body = if body_text.is_empty() {
                json!([])
            } else {
                json!([{ "type": "section", "children": PARAGRAPHS.split(&body_text).map(|p| json!({ "type": "text", "props": { "text": p } })).collect::<Vec<_>>() }])
            };
            let categories_text = cell("categories");
            let categories: Vec<String> = if categories_text.is_empty() { Vec::new() } else { CATEGORY_SPLIT.split(&categories_text).map(|c| js::trim(c).to_owned()).filter(|c| !c.is_empty()).collect() };
            let or_null = |text: String| if text.is_empty() { Value::Null } else { json!(text) };
            let draft = new_draft(body, json!(categories), or_null(cell("author")), or_null(cell("description")), Value::Null);
            let wanted = cell("slug");
            let slug = if SLUG.is_match(&wanted) && !slug_taken(db, &place, &project.id, &wanted, None).await? { wanted } else { free_slug(db, &place, &project.id, &slug_of(&title)).await? };
            made.push(insert(&ctx, db, &place, &project, &title, &draft, &slug).await?);
        }
    }
    if made.is_empty() && rejected.is_empty() {
        return Err(refuse(&[Problem::new("csvBase64", "Give a CSV or a post address to import.")]));
    }
    if made.is_empty() {
        return Ok(kept(&ctx, json!({ "posts": [], "rejected": rejected })));
    }
    Ok(json!({ "posts": made.iter().map(|row| out(&ctx, &all, row, &project)).collect::<Vec<_>>(), "rejected": rejected }))
}

fn feed_on(project: &ProjectRow) -> bool {
    project.settings.get("feed").filter(|v| !v.is_null()).is_none_or(|v| *v != Value::Bool(false))
}

async fn feed_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let project = blog_of(&ctx, db_of(&ctx)?, &place_of(&ctx.tenant)?, text(&input, "projectId").unwrap_or("")).await?;
    let on = feed_on(&project);
    Ok(json!({ "on": on, "url": feed_url(&all, &project, on) }))
}

async fn feed_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = blog_of(&ctx, db, &place, text(&input, "projectId").unwrap_or("")).await?;
    db.query("SELECT 1 FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, &project.id]).await?;
    let on = feed_on(&project);
    let wanted = input.get("on").and_then(Value::as_bool).unwrap_or(false);
    let answer = json!({ "on": wanted, "url": feed_url(&all, &project, wanted) });
    if on == wanted {
        return Ok(kept(&ctx, answer));
    }
    let mut settings = project.settings.as_object().cloned().unwrap_or_default();
    settings.insert("feed".into(), json!(wanted));
    set_settings(&ctx, db, &place, &project, &Value::Object(settings), &now_iso(&ctx)).await?;
    Ok(answer)
}

fn count_of(input: &Value) -> i64 {
    input.get("count").and_then(Value::as_i64).unwrap_or(1)
}

async fn generate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = blog_of(&ctx, db_of(&ctx)?, &place, text(&input, "projectId").unwrap_or("")).await?;
    let count = count_of(&input);
    let cost = draft_cost(&ctx, count, 0).await?;
    if input.get("confirm").and_then(Value::as_bool) != Some(true) {
        return Ok(kept(&ctx, json!({ "cost": cost, "posts": [] })));
    }
    let hold = hold_run(&ctx, count).await?;
    let mut made: Vec<Value> = Vec::new();
    let topic = text(&input, "topic").unwrap_or("");
    let keywords = strings(input.get("keywords").unwrap_or(&Value::Null));
    let tone = text(&input, "tone").filter(|t| !t.is_empty());
    let system = format!("You write posts for the blog of {}, who publishes them under its own name. Write each post for the people who would search for it, in the language of the topic, and take facts about the business only from what it tells you.", project.name);
    let mut asked = vec![format!("The topic: {topic}")];
    if !keywords.is_empty() {
        asked.push(format!("Words people search for, to use where they fit: {}", keywords.join(", ")));
    }
    if let Some(tone) = tone {
        asked.push(format!("The tone: {tone}"));
    }
    let mut written: Vec<String> = Vec::new();
    for i in 0..count {
        let mut lines = asked.clone();
        if count > 1 {
            lines.push(format!("This is post {} of {count} on the topic, published together.", i + 1));
        }
        if !written.is_empty() {
            lines.push(format!("The posts already written, so this one covers something they don't:\n{}", written.join("\n")));
        }
        let page = drafted_page(&draft_json(&ctx, system.clone(), lines.join("\n"), page_schema(3, 8)).await?)?;
        written.push(format!("- {}: {}", page.title, page.sections.iter().map(|(heading, _)| heading.as_str()).filter(|h| !h.is_empty()).collect::<Vec<_>>().join("; ")));
        let draft = new_draft(Value::Array(body_of(&page, 2)), json!([]), Value::Null, Value::Null, Value::Null);
        check_body(&all, &project, &draft).await?;
        let db = db_of(&ctx)?;
        let slug = free_slug(db, &place, &project.id, &slug_of(&page.title)).await?;
        let row = insert(&ctx, db, &place, &project, &page.title, &draft, &slug).await?;
        made.push(out(&ctx, &all, &row, &project));
    }
    let first = made.first().and_then(|p| p.get("id")).and_then(Value::as_str).map_or_else(new_id, str::to_owned);
    release_run(&ctx, &format!("posts-generate:{first}"), hold.as_deref()).await?;
    Ok(json!({ "cost": cost, "posts": made }))
}

fn generate_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    if input.get("confirm").and_then(Value::as_bool) == Some(true) {
        let count = count_of(input);
        draft_estimate(count, 0, format!("Drafting {count} blog post{} with AI", if count == 1 { "" } else { "s" }), price)
    } else {
        CostEstimate { amount_micros: 0, currency: "USD".to_owned(), description: "The cost of drafting, answered without spending".to_owned() }
    }
}

pub fn tools() -> Vec<Tool> {
    let edit = || Permission { module: MODULE, action: RoleAction::Edit };
    let view = || Permission { module: MODULE, action: RoleAction::View };
    vec![
        record_tool(Tool {
            name: "sites.blog.posts.create",
            title: "Write a blog post",
            description: "Writes a post on a blog as an unpublished draft: its title, its body in the builder's page format, categories, author and slug (made from the title unless given; unique on the blog). Publish it with sites.blog.posts.publish.",
            input: z::object([
                ("projectId", ID.clone()),
                ("title", z::string().trim().min(1).max(300.0)),
                ("document", document().optional()),
                ("categories", z::array(z::string().trim().min(1).max(60.0)).max(20).optional()),
                ("slug", z::string().optional()),
                ("author", z::string().max(120.0).optional()),
            ]),
            output: post_out(),
            tables: vec!["sites_posts"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            examples: vec![json!({ "projectId": EXAMPLE_ID, "title": "Spring care", "categories": ["tips"] })],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.blog.posts.get",
            title: "Read a blog post",
            description: "A post as its draft is now, whether it differs from what is live, its status (draft, scheduled or published, a scheduled post published once its time comes), its address, and its SEO checks.",
            input: z::object([("id", ID.clone())]),
            output: post_out(),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.blog.posts.list",
            title: "List a blog's posts",
            description: "A blog's posts, newest change first, without their bodies: each with its title, slug, status (draft, scheduled or published: a scheduled post is published once its time comes), whether its draft differs from what is live, categories, author, times and address; by status, category, words of its title, or the blog's trash (deleted posts, which undo brings back).",
            input: z::object([
                ("projectId", ID.clone()),
                ("status", z::enumeration(&["draft", "scheduled", "published"]).optional()),
                ("category", z::string().trim().min(1).max(60.0).optional()),
                ("query", z::string().max(200.0).optional()),
                ("trash", z::query_boolean().optional()),
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().min(1.0).max(200.0).optional()),
            ]),
            output: z::object([("posts", z::array(post_item())), ("cursor", z::string().nullable())]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({ "projectId": EXAMPLE_ID }), json!({ "projectId": EXAMPLE_ID, "status": "published" })],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.blog.posts.update",
            title: "Change a blog post",
            description: "Changes a post's draft: title, body, categories, slug (unique on the blog), description, social image, canonical address (a full https address where the post first appeared, or null for the post itself), author, and whether search engines index it. The live post changes only when it is published again.",
            input: z::object([
                ("id", ID.clone()),
                ("title", z::string().trim().min(1).max(300.0).optional()),
                ("document", document().optional()),
                ("categories", z::array(z::string().trim().min(1).max(60.0)).max(20).optional()),
                ("slug", z::string().optional()),
                ("description", z::string().max(1000.0).optional()),
                ("image", z::string().max(2000.0).optional()),
                ("canonical", z::string().max(2000.0).nullable().optional()),
                ("author", z::string().max(120.0).optional()),
                ("noindex", z::boolean().optional()),
            ]),
            output: post_out(),
            tables: vec!["sites_posts"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            examples: vec![json!({ "id": EXAMPLE_ID, "description": "How to care for boots in spring." })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.blog.posts.publish",
            title: "Publish a blog post",
            description: "Publishes a post's draft now, or schedules it for a time in the future (in the blog's time zone), when it goes live with nothing else to run. It shows on the blog's home page, its categories, the feed and the sitemap. While the blog itself is a draft the post has no address (url is null): publish the blog with sites.projects.publish. A changed slug redirects the post's old address permanently.",
            input: z::object([("id", ID.clone()), ("at", instant().optional()), as_it_is()]),
            output: post_out(),
            tables: vec!["sites_posts"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Publish },
            includes: vec!["send-limits.check"],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(publish),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.blog.posts.delete",
            title: "Delete a blog post",
            description: "Moves a post to the trash: it leaves the blog, its feeds and its sitemap. Undo brings it back at the same address, as it was.",
            input: z::object([("id", ID.clone())]),
            output: post_out(),
            tables: vec!["sites_posts"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: edit(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.blog.posts.import",
            title: "Import blog posts",
            description: "Adds posts as drafts from a CSV (a header row naming title and body, and optionally slug, categories, author, description) or from a public post's address, whose text and images become the post. Rows without a title are listed with the reason.",
            input: z::object([("projectId", ID.clone()), ("csvBase64", z::string().max(10_000_000.0).optional()), ("url", z::url().optional())]),
            output: z::object([("posts", z::array(post_out())), ("rejected", z::array(z::object([("row", z::number().int()), ("reason", z::string())])))]),
            tables: vec!["sites_posts"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            examples: vec![json!({ "projectId": EXAMPLE_ID, "csvBase64": "dGl0bGUsYm9keQpTcHJpbmcgY2FyZSxCcnVzaCB5b3VyIGJvb3RzLgo=" })],
            handler: handler(import_posts),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.blog.feed.get",
            title: "A blog's RSS feed",
            description: "Whether a blog publishes its RSS feed of the latest published posts (one per category too), and its address.",
            input: z::object([("projectId", ID.clone())]),
            output: z::object([("on", z::boolean()), ("url", z::string().nullable())]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(feed_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.blog.feed.update",
            title: "Switch a blog's RSS feed on or off",
            description: "Switches a blog's RSS feeds on or off, at once.",
            input: z::object([("projectId", ID.clone()), ("on", z::boolean())]),
            output: z::object([("on", z::boolean()), ("url", z::string().nullable())]),
            tables: vec!["sites_projects"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            examples: vec![json!({ "projectId": EXAMPLE_ID, "on": false })],
            handler: handler(feed_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.blog.posts.generate",
            title: "Draft blog posts with AI",
            description: "Drafts blog posts with AI from a topic, keywords and a tone (count drafts, one unless given), each an ordinary unpublished post with a title, headings and text that people edit. Without confirm it answers the cost and drafts nothing; with confirm each AI answer is charged to the Wallet. It never publishes. A run that fails keeps no draft and charges nothing.",
            input: z::object([
                ("projectId", ID.clone()),
                ("topic", z::string().trim().min(1).max(2000.0)),
                ("keywords", z::array(z::string().trim().min(1).max(100.0)).max(30).optional()),
                ("tone", z::string().trim().max(100.0).optional()),
                ("count", z::number().int().min(1.0).max(50.0).optional()),
                ("confirm", z::boolean().optional()),
            ]),
            output: z::object([("cost", z::object([("amountMicros", z::number().int()), ("currency", z::string())])), ("posts", z::array(post_out()))]),
            tables: vec!["sites_posts"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Create },
            includes: vec![DRAFT],
            spends: Some(Spends { estimate: Arc::new(generate_estimate), reserve: None, when_refused: None, named: None }),
            examples: vec![json!({ "projectId": EXAMPLE_ID, "topic": "Caring for leather boots", "tone": "friendly" })],
            handler: handler(generate),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
