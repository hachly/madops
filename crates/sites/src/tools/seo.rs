// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use madops_base::Module;
use madops_base::context::{Ctx, OutsideAgain, OutsideOptions};
use madops_base::error::Error;
use madops_base::kit::event_job_input;
use madops_base::params;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, db_of, one, place_of, record_tool};
use madops_base::seams::code_runtime::{FetchRequest, Network, Reach, internet_network, reach_out};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler, WhenPaused};
use madops_base::z::{self, Schema};
use regex::Regex;
use serde_json::{Map, Value, json};

use super::publish::{BuildErr, BuildOptions, build_project};
use crate::deps::{Deps, deps, now_iso, site_url};
use crate::format::{Problem, SITE_FILE, VERIFICATION_CODE, page_of, site_of, write_json};
use crate::jsjson::js_parse;
use crate::save::{SaveOptions, place_of_problem, save_files};
use crate::seo_files::{LlmsPage, MAX_LLMS, MAX_ROBOTS, default_llms, default_robots};
use crate::store::{LoadOptions, MODULE, PROJECT_KIND, ProjectRow, require_project};
use crate::warnings::{WARNING_KINDS, warnings_for};

pub const PUBLISHED: &str = "sites.project.published";
const INDEXNOW_HOST: &str = "api.indexnow.org";

const JS_SPACE: &str = r"\t\n\x0B\x0C\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";
static META_CONTENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r#"(?i)content[{JS_SPACE}]*=[{JS_SPACE}]*["']([^"']*)["']"#)).expect("meta content"));
static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(VERIFICATION_CODE).expect("verification code"));
static HTTPS_PICTURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^https://[^{JS_SPACE}]+$")).expect("https picture"));
static ASSET_PICTURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^/assets/[^{JS_SPACE}]+$")).expect("asset picture"));

fn out_schema() -> Schema {
    z::object([
        ("robots", z::string()),
        ("llms", z::string()),
        ("sitemapUrl", z::string().nullable()),
        ("llmsTxt", z::boolean()),
        ("aiCrawlers", z::enumeration(&["allow", "block"])),
        ("verification", z::object([("google", z::string().nullable()), ("bing", z::string().nullable())])),
        ("indexNow", z::boolean()),
        ("title", z::string().nullable()),
        ("description", z::string().nullable()),
        ("image", z::string().nullable()),
    ])
}

fn code_schema() -> Schema {
    z::string()
        .trim()
        .max(500)
        .transform(|value| {
            let text = value.as_str().unwrap_or("").to_owned();
            match META_CONTENT.captures(&text).and_then(|c| c.get(1)) {
                Some(found) => json!(js::trim(found.as_str())),
                None => value,
            }
        })
        .refine(|value| value.as_str().is_some_and(|v| CODE.is_match(v)), "Paste the verification code, or the whole <meta> tag the search engine gives, such as <meta name=\"google-site-verification\" content=\"...\">.")
}

fn picture_schema() -> Schema {
    z::string()
        .trim()
        .max(2000)
        .refine(|value| value.as_str().is_some_and(|v| HTTPS_PICTURE.is_match(v) || ASSET_PICTURE.is_match(v)), "Give a full https address of the picture, or one of the site's files such as /assets/share.jpg.")
}

fn text_of(value: Option<&Value>) -> Option<String> {
    value.filter(|v| !v.is_null()).map(|v| v.as_str().unwrap_or("").to_owned())
}

fn files_out(all: &Deps, row: &ProjectRow) -> Value {
    let site = site_of(&row.files);
    let seo = site.get("seo").cloned().unwrap_or_else(|| json!({}));
    let live = !row.live.is_null() && row.deleted_at.is_none();
    let base = match &row.domain {
        None => site_url(all, &row.site_key),
        Some(domain) => format!("{}://{domain}/", all.sites_scheme),
    };
    let origin = base.strip_suffix('/').unwrap_or(&base).to_owned();
    let sitemap_url = live.then(|| format!("{origin}/sitemap.xml"));
    let pages: Vec<LlmsPage> = site["pages"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|entry| {
            let page = page_of(&row.files, entry["id"].as_str().unwrap_or(""));
            let page_seo = page.as_ref().and_then(|p| p.get("seo"));
            LlmsPage {
                title: text_of(page_seo.and_then(|s| s.get("title"))).unwrap_or_else(|| entry["name"].as_str().unwrap_or("").to_owned()),
                path: entry["path"].as_str().unwrap_or("").to_owned(),
                noindex: page_seo.and_then(|s| s.get("noindex")) == Some(&Value::Bool(true)),
            }
        })
        .collect();
    let title = text_of(seo.get("title"));
    let description = text_of(seo.get("description"));
    let robots = text_of(seo.get("robots")).unwrap_or_else(|| default_robots(sitemap_url.as_deref()));
    let llms = text_of(seo.get("llms")).unwrap_or_else(|| default_llms(title.as_deref().unwrap_or(&row.name), description.as_deref(), &pages, &origin));
    let verification = seo.get("verification");
    json!({
        "robots": robots,
        "llms": llms,
        "sitemapUrl": sitemap_url,
        "llmsTxt": seo.get("llmsTxt") != Some(&Value::Bool(false)),
        "aiCrawlers": seo.get("aiCrawlers").filter(|v| !v.is_null()).cloned().unwrap_or(json!("allow")),
        "verification": {
            "google": verification.and_then(|v| v.get("google")).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null),
            "bing": verification.and_then(|v| v.get("bing")).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null),
        },
        "indexNow": seo.get("indexNow") != Some(&Value::Bool(false)),
        "title": title,
        "description": description,
        "image": seo.get("image").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null),
    })
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let row = require_project(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["projectId"].as_str().unwrap_or(""), &now_iso(&ctx), LoadOptions::default()).await?;
    let mut out = files_out(&all, &row);
    if row.files.contains_key("static.upload") {
        let place = place_of(&ctx.tenant)?;
        let files = build_project(&all, &place.sub_account_id, &row, &row.files, &row.saved_at, BuildOptions::default()).await.map_err(BuildErr::into_error)?;
        let text = |name: &str| {
            let body = files.get(name)?.get("body")?.as_str()?;
            Some(String::from_utf8_lossy(&madops_base::js::node_base64(body)).into_owned())
        };
        if let Some(robots) = text("robots.txt") {
            out["robots"] = json!(robots);
        }
        out["llms"] = json!(text("llms.txt").unwrap_or_default());
        out["llmsTxt"] = json!(files.contains_key("llms.txt"));
        out["indexNow"] = json!(false);
    }
    Ok(out)
}

fn set_text(seo: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    match value {
        None => {}
        Some(Value::Null) => {
            seo.shift_remove(key);
        }
        Some(Value::String(text)) if text.is_empty() => {
            seo.shift_remove(key);
        }
        Some(given) => {
            seo.insert(key.to_owned(), given.clone());
        }
    }
}

fn map(problem: Problem) -> Problem {
    let (_, at) = place_of_problem(&problem);
    match at.as_str() {
        "seo.robots" => Problem::new("robots", problem.message),
        "seo.llms" => Problem::new("llms", problem.message),
        _ => problem,
    }
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, input["projectId"].as_str().unwrap_or(""), &now, LoadOptions { lock: true, trash: false }).await?;
    let site = site_of(&row.files);
    let mut seo = site.get("seo").and_then(Value::as_object).cloned().unwrap_or_default();
    for key in ["robots", "llms", "title", "description", "image"] {
        set_text(&mut seo, key, input.get(key));
    }
    for key in ["llmsTxt", "aiCrawlers", "indexNow"] {
        if let Some(value) = input.get(key) {
            seo.insert(key.to_owned(), value.clone());
        }
    }
    if let Some(given) = input.get("verification") {
        let mut codes = seo.get("verification").and_then(Value::as_object).cloned().unwrap_or_default();
        for engine in ["google", "bing"] {
            match given.get(engine) {
                None => {}
                Some(Value::Null) => {
                    codes.shift_remove(engine);
                }
                Some(code) => {
                    codes.insert(engine.to_owned(), code.clone());
                }
            }
        }
        if codes.is_empty() {
            seo.shift_remove("verification");
        } else {
            seo.insert("verification".into(), Value::Object(codes));
        }
    }
    let mut next = site.as_object().cloned().unwrap_or_default();
    next.insert("seo".into(), Value::Object(seo));
    let mut files = row.files.clone();
    files.insert(SITE_FILE.to_owned(), Value::String(write_json(&Value::Object(next))));
    let saved = save_files(&ctx, &all.renderer, db, &place, &row, &files, &now, SaveOptions { summary: "Changed the search settings".to_owned(), map: Some(&map), ..SaveOptions::default() }).await?;
    Ok(files_out(&all, &saved))
}

async fn audit(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = require_project(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["projectId"].as_str().unwrap_or(""), &now_iso(&ctx), LoadOptions::default()).await?;
    let page_id = input.get("pageId").and_then(Value::as_str);
    let uploaded = crate::static_seo::uploaded_pages(&row.files);
    let site = site_of(&row.files);
    let pages = uploaded.as_deref().unwrap_or_else(|| crate::format::nodes(site.get("pages")));
    if let Some(id) = page_id
        && !pages.iter().any(|p| p["id"].as_str() == Some(id))
    {
        return Err(madops_base::record::not_found().into());
    }
    let warnings = warnings_for(&row.files, uploaded.as_deref());
    let kept: Vec<Value> = match page_id {
        None => warnings,
        Some(id) => warnings.into_iter().filter(|w| w["pageId"].as_str() == Some(id)).collect(),
    };
    Ok(json!({ "warnings": kept }))
}

fn js_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => madops_base::json::js_number(n.as_f64().unwrap_or(0.0)),
        Value::Array(items) => items.iter().map(|v| if v.is_null() { String::new() } else { js_text(v) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

async fn send_index_now(network: Arc<dyn Network>, host: String, key: Value, urls: Vec<String>) -> i64 {
    let reach = Reach { network, allow_hosts: BTreeSet::from([INDEXNOW_HOST.to_owned()]), blocked: Vec::new(), max_response_bytes: 64_000, timeout_ms: Some(15_000), stopped: None };
    let body = madops_base::json::stringify(&json!({ "host": host, "key": key, "keyLocation": format!("https://{host}/{}.txt", js_text(&key)), "urlList": urls }));
    let request = FetchRequest { url: format!("https://{INDEXNOW_HOST}/indexnow"), method: "POST".to_owned(), headers: vec![("content-type".to_owned(), "application/json; charset=utf-8".to_owned())], body: Some(body.into_bytes()) };
    match reach_out(&reach, request).await {
        Ok(answer) if answer.status < 300 => urls.len() as i64,
        _ => 0,
    }
}

async fn index_now(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let none = || Ok(json!({ "sent": 0 }));
    let Some(record_id) = input.get("recordId").and_then(Value::as_str) else { return none() };
    if all.sites_scheme != "https" {
        return none();
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Ok(row) = require_project(db, &place, record_id, &now_iso(&ctx), LoadOptions::default()).await else { return none() };
    if row.live.is_null() {
        return none();
    }
    let build_id = row.live.get("buildId").and_then(Value::as_str).unwrap_or("").to_owned();
    let built = one(db, "SELECT files->'_site.json'->>'body' AS meta FROM sites_builds WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &build_id]).await?;
    let text = built.and_then(|r| r.str("meta")).unwrap_or_else(|| "{}".to_owned());
    let Ok(meta) = js_parse(&text) else { return none() };
    let key = meta.get("indexNowKey").cloned();
    let host = row.domain.clone().unwrap_or_else(|| format!("{}.{}", row.site_key, all.sites_domain));
    let pages = match meta.get("pages") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(pages)) => pages.clone(),
        Some(_) => return Err(Error::other("(meta.pages ?? []).filter is not a function")),
    };
    let urls: Vec<String> = pages
        .iter()
        .filter(|p| !madops_base::js::truthy(p.get("noindex").unwrap_or(&Value::Null)))
        .map(|p| format!("https://{host}{}", p.get("path").map_or_else(|| "undefined".to_owned(), js_text)))
        .take(10_000)
        .collect();
    let Some(key) = key else { return none() };
    if urls.is_empty() {
        return none();
    }
    let network = internet_network(&ctx.services.seams())?;
    let sent = ctx
        .services
        .outside(Box::new(move |_caller| Box::pin(async move { Ok(json!(send_index_now(network, host, key, urls).await)) })), Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) }))
        .await?;
    Ok(json!({ "sent": sent }))
}

pub fn tools() -> Vec<Tool> {
    let view = || Permission { module: MODULE, action: RoleAction::View };
    vec![
        record_tool(Tool {
            name: "sites.seo.files.get",
            title: "Read a site's search settings",
            description: "A site's search settings: its robots rules and llms.txt (the summary for AI crawlers) as written or, where none was, the defaults its host serves (every crawler allowed with the sitemap named; its indexable pages listed), whether it serves an llms.txt, whether AI crawlers are turned away, its default title, description and sharing picture, its search engines' verification codes and whether IndexNow hears of each publish. sitemapUrl is the published sitemap, which lists the indexable pages, blog posts and products with when each last changed (null before the first publish).",
            input: z::object([("projectId", ID.clone())]),
            output: out_schema(),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.seo.files.update",
            title: "Change a site's search settings",
            description: "Changes a site's search settings in the draft as a new version (undo brings the old ones back); they go live with the next publish. robots and llms take the files' text (null goes back to the default); each robots line is a field (User-agent, Allow, Disallow, Sitemap or Crawl-delay), a colon and its value, a comment starting with #, or blank, and a refusal names every line that is not. llmsTxt false serves no llms.txt; aiCrawlers block turns away the AI crawlers (GPTBot, ClaudeBot, Google-Extended, PerplexityBot and the like) but not search engines. title is added after each page's name in its title, description stands in for a page with none, and image is the sharing picture of a page with none. verification takes Google Search Console's or Bing Webmaster Tools' code (or the whole <meta> tag), put on every page; indexNow false keeps the site's addresses from IndexNow. Preview hosts block every crawler whatever these say.",
            input: z::object([
                ("projectId", ID.clone()),
                ("robots", z::string().max(MAX_ROBOTS as i64).nullable().optional()),
                ("llms", z::string().max(MAX_LLMS as i64).nullable().optional()),
                ("llmsTxt", z::boolean().optional()),
                ("aiCrawlers", z::enumeration(&["allow", "block"]).optional()),
                ("verification", z::object([("google", code_schema().nullable().optional()), ("bing", code_schema().nullable().optional())]).optional()),
                ("indexNow", z::boolean().optional()),
                ("title", z::string().trim().max(120).nullable().optional()),
                ("description", z::string().trim().max(1000).nullable().optional()),
                ("image", picture_schema().nullable().optional()),
            ]),
            output: out_schema(),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![
                json!({ "projectId": EXAMPLE_ID, "robots": "User-agent: *\nDisallow: /private\n" }),
                json!({ "projectId": EXAMPLE_ID, "aiCrawlers": "block", "verification": { "google": "p4Kq9Xv2Lm7Rt8Ws1Yz0Ab3Cd6Ef5Gh" } }),
            ],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.seo.audit",
            title: "Check a site's pages for search engines",
            description: "Check a Site draft, including uploaded HTML, page by page. Warnings include a missing title or description, one longer than search results show, a title two pages share, no main heading or more than one, a picture with no description, a link to an address the site does not have or a place the page does not hold, a page not yet translated into one of the site's languages. Use a pageId from sites.projects.get to check one page.",
            input: z::object([("projectId", ID.clone()), ("pageId", ID.clone().optional())]),
            output: z::object([("warnings", z::array(z::object([("pageId", ID.clone()), ("kind", z::enumeration(&WARNING_KINDS)), ("message", z::string())])))]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(audit),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.seo.indexnow.send",
            title: "Tell search engines a site's pages changed",
            description: "The platform's own job: once a project is published, sends its indexable pages' addresses on its main domain to IndexNow (Bing and the other search engines that take it), which checks the site's key at /<key>.txt. A site with IndexNow off, or an install not serving sites over https, sends nothing.",
            input: event_job_input(),
            output: z::object([("sent", z::number().int())]),
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::System],
            permission: view(),
            on_events: vec![PUBLISHED],
            when_paused: Some(WhenPaused::Hold),
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": PUBLISHED, "recordKind": PROJECT_KIND, "recordId": EXAMPLE_ID })],
            handler: handler(index_now),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
