// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::http::Method;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use fancy_regex::Regex as FancyRegex;
use madops_base::Platform;
use madops_base::context::CallResult;
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::front::hosts::LiveHosts;
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::identity::hosts::{app_hosts_of, portal_hosts_of};
use madops_base::identity::request::js_host;
use madops_base::js::node_base64;
use madops_base::json::{iso_ms, stringify};
use madops_base::record::Place;
use madops_base::record::country::{place_language, place_zone};
use madops_base::runtime::CallOptions;
use madops_base::seams::declared::sites::SiteDrawing;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use madops_base::url::Url;
use madops_base::urls;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::blog_serve::{BlogPlace, LivePost, blog_answer, fill_posts, live_posts, post_urls};
use crate::booking_block::{has_booking_frame, own_booking_frames};
use crate::browser_scripts::{browser_response, embedded};
use crate::business_name::{in_build, in_html};
use crate::deps::Deps;
use crate::gone::{Gone, gone_page};
use crate::embed::{CHAT_PREVIEW_PAGE, api_for, chat_test_page};
use crate::page_fields::{PageFields, VALUES, fields_of, language_of};
use crate::seo_files::{LlmsPage, default_llms, served_robots};
use crate::split_tests::{ServedSplit, served_splits};
use crate::store_serve::{Asked, REVIEW_PHOTO_PATH, fill_products, product_at, product_page, product_path, review_query, shows_products, store_language, with_cart};
use crate::tools::publish::hash_token;
use crate::visitors::consent::PERSON_LOADER;
use crate::visitors::site::TRACKING_PREFIX;
use crate::webinar_serve::{ServedWebinar, fill_webinar, served_webinar};
use crate::html::escaped as xml;

pub type Headers = Vec<(String, String)>;

pub fn headers_of(list: &[(&str, &str)]) -> Headers {
    with(&Vec::new(), list)
}

pub fn with(base: &Headers, extra: &[(&str, &str)]) -> Headers {
    let mut out = base.clone();
    for (name, value) in extra {
        match out.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            Some(slot) => slot.1 = (*value).to_owned(),
            None => out.push(((*name).to_owned(), (*value).to_owned())),
        }
    }
    out
}

fn set(headers: &mut Headers, name: &str, value: &str) {
    *headers = with(headers, &[(name, value)]);
}

pub fn respond(status: u16, headers: &Headers, body: Option<Vec<u8>>) -> Answer {
    let mut reply = Reply::default();
    for (name, value) in headers {
        reply.header(name, value.clone());
    }
    match body {
        Some(bytes) => reply.body(status, None, bytes),
        None => reply.empty(status),
    }
}

pub fn plain(status: u16, text: &str, extra: &Headers) -> Answer {
    let mut headers = headers_of(&[("content-type", "text/plain; charset=utf-8"), ("cache-control", "no-store"), ("x-content-type-options", "nosniff")]);
    for (name, value) in extra {
        set(&mut headers, name, value);
    }
    respond(status, &headers, Some(text.as_bytes().to_vec()))
}

pub fn thrown() -> Answer {
    respond(500, &headers_of(&[("content-type", "text/plain; charset=UTF-8")]), Some(b"Internal Server Error".to_vec()))
}

pub fn failed(message: &str) -> Error {
    Error::other(message.to_owned())
}

pub fn decode_component(text: &str) -> Option<String> {
    if !text.contains('%') {
        return Some(text.to_owned());
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok())?;
            out.push(hex);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn origin_of(request: &Incoming) -> String {
    format!("{}://{}", request.url.scheme(), js_host(&request.url))
}

fn param(request: &Incoming, name: &str) -> Option<String> {
    request.url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
}

fn search_of(request: &Incoming) -> String {
    request.url.query().filter(|q| !q.is_empty()).map(|q| format!("?{q}")).unwrap_or_default()
}

fn is_head(request: &Incoming) -> bool {
    request.method == Method::HEAD
}

fn non_null<'a>(value: Option<&'a Value>) -> Option<&'a Value> {
    value.filter(|v| !v.is_null())
}

fn ld_json(data: &Value) -> String {
    format!("<script type=\"application/ld+json\">{}</script>", stringify(data).replace('<', "\\u003c"))
}

fn meta_pages(meta: &Value) -> Vec<Value> {
    meta.get("pages").and_then(Value::as_array).cloned().unwrap_or_default()
}

pub fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => madops_base::json::js_number(n.as_f64().unwrap_or(0.0)),
        Value::Null => "null".into(),
        other => stringify(other),
    }
}

static CANONICAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<link[^>]+rel="canonical""#).unwrap_or_else(|_| unreachable!()));

fn head_extras(html: &str, origin: &str, path: &str, meta: &Value) -> String {
    let mut out: Vec<String> = Vec::new();
    let url = format!("{origin}{path}");
    if !CANONICAL.is_match(html) {
        out.push(format!("<link rel=\"canonical\" href=\"{}\"><meta property=\"og:url\" content=\"{}\">", xml(&url), xml(&url)));
    }
    let pages = meta_pages(meta);
    if path == "/" {
        let name = non_null(meta.get("name")).or_else(|| non_null(pages.first().and_then(|p| p.get("title")))).cloned().unwrap_or_else(|| json!(""));
        out.push(ld_json(&json!({ "@context": "https://schema.org", "@type": "WebSite", "name": name, "url": format!("{origin}/") })));
        if let Some(Value::Object(business)) = meta.get("business") {
            let mut data = Map::new();
            data.insert("@context".into(), json!("https://schema.org"));
            for (k, v) in business {
                data.insert(k.clone(), v.clone());
            }
            data.insert("url".into(), json!(format!("{origin}/")));
            out.push(ld_json(&Value::Object(data)));
        }
    } else {
        let mut names: HashMap<String, Option<Value>> = HashMap::new();
        for p in &pages {
            let name = non_null(p.get("name")).or_else(|| p.get("title")).cloned();
            names.insert(p.get("path").map(text_of).unwrap_or_default(), name);
        }
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let home = names.get("/").cloned().flatten().filter(|n| !n.is_null()).unwrap_or_else(|| json!("Home"));
        let mut trail: Vec<(String, Value)> = vec![("/".into(), home)];
        for i in 1..=parts.len() {
            let at = format!("/{}", parts[..i].join("/"));
            if let Some(Some(name)) = names.get(&at) {
                trail.push((at, name.clone()));
            }
        }
        if trail.len() > 1 && trail.last().is_some_and(|(p, _)| p == path) {
            let items: Vec<Value> = trail
                .iter()
                .enumerate()
                .map(|(i, (step, name))| json!({ "@type": "ListItem", "position": i + 1, "name": name, "item": format!("{origin}{}", if step == "/" { "/" } else { step.as_str() }) }))
                .collect();
            out.push(ld_json(&json!({ "@context": "https://schema.org", "@type": "BreadcrumbList", "itemListElement": items })));
        }
    }
    if out.is_empty() { html.to_owned() } else { html.replacen("</head>", &format!("{}</head>", out.join("")), 1) }
}

static CONDITION: LazyLock<FancyRegex> = LazyLock::new(|| FancyRegex::new(r"<!--ps-if:([^>]*?)-->((?:(?!<!--ps-if:)[\s\S])*?)<!--\/ps-if-->").unwrap_or_else(|_| unreachable!()));

pub fn apply_conditions(html: &str, request: &Incoming) -> Result<String, Error> {
    let pairs: Vec<(String, String)> = request.url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    let mut out = html.to_owned();
    for _ in 0..10_000 {
        let Ok(Some(found)) = CONDITION.captures(&out) else { break };
        let whole = found.get(0).map_or(0..0, |m| m.range());
        let rule = found.get(1).map_or("", |m| m.as_str()).to_owned();
        let inner = found.get(2).map_or("", |m| m.as_str()).to_owned();
        let mut keep = true;
        for part in rule.split('&') {
            let mut pieces = part.split('=');
            let name = decode_component(pieces.next().unwrap_or("")).ok_or_else(|| failed("URI malformed"))?;
            let rest: Vec<&str> = pieces.collect();
            let present = pairs.iter().any(|(k, _)| *k == name);
            let holds = present && (rest.is_empty() || {
                let wanted = decode_component(&rest.join("=")).ok_or_else(|| failed("URI malformed"))?;
                pairs.iter().any(|(k, v)| *k == name && *v == wanted)
            });
            if !holds {
                keep = false;
                break;
            }
        }
        out = format!("{}{}{}", &out[..whole.start], if keep { inner.as_str() } else { "" }, &out[whole.end..]);
    }
    Ok(out)
}

static EXTENSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.[a-z0-9]{1,8}$").unwrap_or_else(|_| unreachable!()));

pub fn file_for(pathname: &str) -> String {
    let Some(path) = decode_component(pathname) else { return String::new() };
    if path == "/" || path.is_empty() {
        return "index.html".into();
    }
    let trimmed = path.trim_start_matches('/').trim_end_matches('/');
    if EXTENSION.is_match(trimmed) && !trimmed.ends_with(".html") {
        return trimmed.to_owned();
    }
    format!("{trimmed}/index.html")
}

fn sitemap(origin: &str, meta: &Value, more: &[(String, String)]) -> String {
    let mut urls: Vec<(String, String)> = meta_pages(meta)
        .iter()
        .filter(|p| p.get("noindex") != Some(&Value::Bool(true)))
        .filter_map(|p| {
            let path = p["path"].as_str()?;
            let mut loc = format!("{origin}{path}");
            if meta["static"] == true && let Some(href) = p["canonical"].as_str() {
                let address = Url::parse(&loc).ok()?;
                let base = p["base"].as_str().and_then(|base| urls::join(&address, base).ok());
                if let Ok(mut canonical) = urls::join(base.as_ref().unwrap_or(&address), href) {
                    if canonical.origin() != address.origin() || !canonical.username().is_empty() || canonical.password().is_some() {
                        return None;
                    }
                    fn clean(path: &str) -> &str {
                        path.strip_suffix("/index.html").or_else(|| path.strip_suffix('/')).unwrap_or(path)
                    }
                    if clean(canonical.path()) != clean(path) {
                        return None;
                    }
                    canonical.set_fragment(None);
                    loc = canonical.to_string();
                }
            }
            Some((loc, p.get("savedAt").and_then(Value::as_str).unwrap_or("").chars().take(10).collect()))
        })
        .collect();
    urls.extend(more.iter().cloned());
    let body: String = urls
        .iter()
        .map(|(loc, lastmod)| format!("<url><loc>{}</loc>{}</url>", xml(loc), if lastmod.is_empty() { String::new() } else { format!("<lastmod>{}</lastmod>", xml(lastmod)) }))
        .collect();
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">{body}</urlset>")
}

#[derive(Default)]
pub struct StoreFound {
    pub products: Option<Vec<Value>>,
    pub reviews: Option<Value>,
    pub photo: Option<String>,
    pub language: &'static str,
    pub zone: String,
}

impl StoreFound {
    fn products(&self) -> Result<&[Value], Error> {
        self.products.as_deref().ok_or_else(|| failed("the shop's products could not be read"))
    }
}

#[derive(Default)]
pub struct Found {
    pub site_key: Option<String>,
    pub meter: Option<(String, String)>,
    pub files: Map<String, Value>,
    pub meta: Value,
    pub blog: Option<(BlogPlace, Vec<LivePost>)>,
    pub store: Option<StoreFound>,
    pub webinar: Option<ServedWebinar>,
    pub splits: Option<Vec<ServedSplit>>,
    pub business: Option<(Place, String)>,
}

pub struct MemberServe {
    pub prefix: String,
    pub ancestors: Vec<String>,
}

#[derive(Default)]
pub struct Serve {
    pub preview: bool,
    pub primary: Option<String>,
    pub member: Option<MemberServe>,
}

const PREVIEW_STYLE: &str = "<style>.ps-preview-note{display:block;padding:48px 24px;text-align:center;color:#475569;background:#f8fafc;border:1px dashed #cbd5e1;border-radius:12px;font:500 15px/1.5 system-ui,sans-serif}</style>";

static WATCH_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/watch/[A-Za-z0-9_-]{20,200}/?$").unwrap_or_else(|_| unreachable!()));
static MEMBER_ASSETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(["'(=\s,])/assets/"#).unwrap_or_else(|_| unreachable!()));
static REWRITTEN_TYPES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(text/(html|css|javascript)|application/(javascript|json))").unwrap_or_else(|_| unreachable!()));

fn file_text<'a>(files: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    files.get(name).and_then(|f| f.get("body")).and_then(Value::as_str)
}

fn unchanged(asked: Option<String>, tag: &str) -> bool {
    let Some(asked) = asked else { return false };
    asked.split(',').any(|one| {
        let t = madops_base::shared::js::trim(one);
        t == "*" || t.strip_prefix("W/").unwrap_or(t) == tag
    })
}

async fn details(deps: &Deps, found: &Found, html: &str, home: bool) -> Option<(PageFields, Value)> {
    let mut used = fields_of(file_text(&found.files, "_site.json").unwrap_or(""));
    used.extend(fields_of(html));
    let (place, name) = found.business.as_ref().filter(|_| !used.is_empty())?;
    let profile = home && found.meta["business"].is_object();
    let tenant = TenantContext::new(place.account_id.clone(), Some(place.sub_account_id.clone()), Principal::new(PrincipalKind::System, "sites.fields"), 1);
    let answer = match deps.platform.runtime().run(VALUES, json!({ "fields": used, "language": language_of(html), "profile": profile }), CallOptions::new(tenant, Surface::Workflow)).await {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => {
            eprintln!("sites: a page is shown without the business's details: {}", error.message);
            Value::Null
        }
    };
    let fields = PageFields::read(name, &answer);
    let mut meta = found.meta.clone();
    fields.in_meta(&mut meta);
    if answer["business"].is_object() {
        meta["business"] = answer["business"].clone();
    }
    Some((fields, meta))
}

pub async fn answer(deps: &Deps, request: &Incoming, found: &Found, options: &Serve) -> Answer {
    match answer_of(deps, request, found, options).await {
        Ok(answer) => answer,
        Err(error) => {
            eprintln!("sites: serving failed: {error}");
            thrown()
        }
    }
}

async fn answer_of(deps: &Deps, request: &Incoming, found: &Found, options: &Serve) -> Result<Answer, Error> {
    let origin = origin_of(request);
    let main = match options.primary.as_deref().filter(|p| !p.is_empty()) {
        Some(primary) if found.meta["static"] == true => format!("https://{primary}"),
        Some(primary) => format!("{}://{primary}", request.url.scheme()),
        None => origin.clone(),
    };
    let mut base = headers_of(&[
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "strict-origin-when-cross-origin"),
        ("cache-control", if options.preview { "private, no-store" } else { "no-cache" }),
    ]);
    if options.preview {
        set(&mut base, "content-security-policy", "sandbox allow-scripts allow-forms allow-popups allow-modals");
        set(&mut base, "x-robots-tag", "noindex, nofollow");
        set(&mut base, "access-control-allow-origin", "*");
    }
    if let Some(member) = &options.member {
        set(&mut base, "cache-control", "private, no-store");
        set(&mut base, "x-robots-tag", "noindex, nofollow");
        set(&mut base, "referrer-policy", "strict-origin");
        set(&mut base, "content-security-policy", &format!("frame-ancestors {}", if member.ancestors.is_empty() { "'none'".to_owned() } else { member.ancestors.join(" ") }));
    }
    let live = !options.preview && options.member.is_none();
    let head = is_head(request);
    let meta = &found.meta;
    let files = &found.files;
    let pathname = request.url.path().to_owned();
    let uploaded = meta.get("static") == Some(&Value::Bool(true));
    if uploaded {
        if !deps.isolated_hosting().await? {
            return Ok(plain(404, "Not found.", &base));
        }
        set(&mut base, "cache-control", "private, no-store");
        if request.header("service-worker").is_some() {
            return Ok(plain(403, "Service workers are disabled.", &base));
        }
    }
    let body_of = |text: String| if head { None } else { Some(text.into_bytes()) };
    if pathname == "/robots.txt" && (!uploaded || !live || !files.contains_key("robots.txt")) {
        let text = if live {
            served_robots(file_text(files, "robots.txt"), Some(&format!("{main}/sitemap.xml")), meta.get("aiCrawlers").and_then(Value::as_str))
        } else {
            "User-agent: *\nDisallow: /\n".to_owned()
        };
        return Ok(respond(200, &with(&base, &[("content-type", "text/plain; charset=utf-8")]), body_of(text)));
    }
    if pathname == "/llms.txt" && live && !uploaded {
        if meta.get("llmsTxt") == Some(&Value::Bool(false)) {
            return Ok(plain(404, "Not found.", &base));
        }
        let text = match file_text(files, "llms.txt") {
            Some(text) => text.to_owned(),
            None => {
                let now = details(deps, found, "", false).await;
                let meta = now.as_ref().map_or(meta, |(_, meta)| meta);
                let pages = meta_pages(meta);
                let name = non_null(meta.get("name")).or_else(|| non_null(pages.first().and_then(|p| p.get("title")))).map_or_else(|| "Website".to_owned(), text_of);
                let listed: Vec<LlmsPage> = pages
                    .iter()
                    .map(|p| LlmsPage { title: p.get("title").map(text_of).unwrap_or_default(), path: p.get("path").map(text_of).unwrap_or_default(), noindex: p.get("noindex") == Some(&Value::Bool(true)) })
                    .collect();
                default_llms(&name, meta.get("description").and_then(Value::as_str), &listed, &main)
            }
        };
        return Ok(respond(200, &with(&base, &[("content-type", "text/plain; charset=utf-8")]), body_of(text)));
    }
    if pathname == "/sitemap.xml" && live && (!uploaded || !files.contains_key("sitemap.xml")) {
        let mut more: Vec<(String, String)> = Vec::new();
        if let Some((_, posts)) = &found.blog {
            more.extend(post_urls(&main, posts));
        }
        if let Some(store) = &found.store {
            more.extend(store.products()?.iter().map(|p| (format!("{main}{}", product_path(p)), String::new())));
        }
        return Ok(respond(200, &with(&base, &[("content-type", "application/xml; charset=utf-8")]), body_of(sitemap(&main, meta, &more))));
    }
    if live
        && let Some(key) = meta.get("indexNowKey").and_then(Value::as_str).filter(|k| !k.is_empty())
        && pathname == format!("/{key}.txt")
    {
        return Ok(respond(200, &with(&base, &[("content-type", "text/plain; charset=utf-8")]), body_of(key.to_owned())));
    }
    let pages = meta_pages(meta);
    let canonical_path = if pathname.chars().count() > 1 && pathname.ends_with('/') && !pages.iter().any(|p| p.get("path").and_then(Value::as_str) == Some(pathname.as_str())) {
        pathname.trim_end_matches('/').to_owned()
    } else {
        pathname.clone()
    };
    if let Some((place, posts)) = &found.blog {
        let now = details(deps, found, "", false).await;
        let meta = now.as_ref().map_or(meta, |(_, meta)| meta);
        let finish = |html: &str, path: &str| head_extras(html, &main, path, meta);
        let answered = blog_answer(request, place, posts, &base, if live { Some(&finish) } else { None });
        if let Some(answered) = answered
            && (answered.status() != 404 || !files.contains_key(&file_for(&pathname)))
        {
            return Ok(answered);
        }
    }
    if let Some(store) = found.store.as_ref().filter(|_| pathname.starts_with("/products/")) {
        let products = store.products()?;
        if let Some(pictured) = REVIEW_PHOTO_PATH.captures(&pathname) {
            let product_id = pictured.get(1).map_or("", |m| m.as_str());
            let photo = if products.iter().any(|p| p.get("id").and_then(Value::as_str) == Some(product_id)) { store.photo.as_deref() } else { None };
            let Some(photo) = photo else { return Ok(plain(404, "Not found.", &with(&base, &[("x-robots-tag", "noindex")]))) };
            return Ok(respond(200, &with(&base, &[("content-type", "image/jpeg"), ("content-security-policy", "default-src 'none'")]), if head { None } else { Some(node_base64(photo)) }));
        }
        if let Some(product) = product_at(products, &pathname) {
            let asked: Asked = review_query(|name| param(request, name));
            let path = product_path(product);
            let home = file_text(files, "index.html");
            let language = store_language(home, store.language);
            let page = with_cart(&product_page(language, product, home, &format!("{main}{path}"), store.reviews.as_ref(), &asked, &store.zone), language);
            let now = details(deps, found, &page, false).await;
            let (page, meta) = now.as_ref().map_or((page.clone(), meta), |(fields, meta)| (fields.in_page(&page), meta));
            let shown = if live { head_extras(&page, &main, &path, meta) } else { page };
            return Ok(respond(200, &with(&base, &[("content-type", "text/html; charset=utf-8")]), body_of(shown)));
        }
    }
    let redirects = meta.get("redirects").and_then(Value::as_array).cloned().unwrap_or_default();
    if let Some(redirect) = redirects.iter().find(|r| {
        let from = r.get("from").map(text_of).unwrap_or_default();
        from == pathname || format!("{from}/") == pathname
    }) {
        let to = redirect.get("to").map(text_of).unwrap_or_default();
        let location = if to.starts_with('/') { format!("{origin}{to}") } else { to };
        return Ok(respond(301, &with(&base, &[("location", &location)]), None));
    }
    let personal = found.webinar.is_some() && WATCH_PATH.is_match(&pathname);
    if personal {
        set(&mut base, "referrer-policy", "no-referrer");
        set(&mut base, "x-robots-tag", "noindex, nofollow");
    }
    let decoded = decode_component(&pathname).unwrap_or_default();
    let name = decoded.trim_matches('/');
    let path = if personal {
        "watch/index.html".to_owned()
    } else if matches!(name, "_site.json" | "_ps") || name.starts_with("_ps/") {
        String::new()
    } else if !decoded.ends_with('/') && files.contains_key(name) {
        name.to_owned()
    } else if files.contains_key(&format!("{name}/index.html")) {
        format!("{name}/index.html")
    } else {
        file_for(&pathname)
    };
    let split = found.splits.as_ref().and_then(|splits| {
        splits.iter().find(|s| pages.iter().find(|m| m.get("id").and_then(Value::as_str) == Some(s.page_id.as_str())).is_some_and(|page| file_for(&page.get("path").map(text_of).unwrap_or_default()) == path))
    });
    let second = split.filter(|s| s.kept || param(request, "ps-split").as_deref() == Some("b")).map(|s| json!({ "contentType": "text/html; charset=utf-8", "body": s.html }));
    if second.is_some() && split.is_some_and(|s| !s.kept) {
        set(&mut base, "x-robots-tag", "noindex");
    }
    let file = second.or_else(|| (!path.is_empty()).then(|| files.get(&path).cloned()).flatten());
    let not_found = file.is_none();
    let Some(served) = file.or_else(|| files.get("404.html").cloned()) else {
        return match &found.site_key {
            Some(key) if live => gone_page(deps, Gone::Site, key, &base, head).await,
            _ => Ok(plain(404, "Not found.", &base)),
        };
    };
    let content_type = served.get("contentType").and_then(Value::as_str).unwrap_or("").to_owned();
    let encoded = served.get("base64").is_some_and(madops_base::js::truthy);
    let mut body = served.get("body").and_then(Value::as_str).unwrap_or("").to_owned();
    if !encoded && content_type.starts_with("text/html") {
        body = apply_conditions(&body, request)?;
        let now = if uploaded { None } else { details(deps, found, &body, live && pathname == "/").await };
        let meta = now.as_ref().map_or(meta, |(_, meta)| meta);
        if let Some((fields, _)) = &now {
            body = fields.in_page(&body);
        }
        if let Some((blog, posts)) = &found.blog {
            body = fill_posts(&body, blog, posts)?;
        }
        if let Some(store) = &found.store {
            let home = path == "index.html";
            if shows_products(&body, home) {
                body = fill_products(&body, store.products()?, home, store.language, |name| param(request, name));
            }
            body = with_cart(&body, store.language);
        }
        if let Some(webinar) = &found.webinar {
            let part = deps.renderer.facts().await?.webinar_part;
            body = fill_webinar(&body, webinar, &part);
        }
        if has_booking_frame(&body) {
            let account = found.business.as_ref().map(|(place, _)| place.account_id.clone()).unwrap_or_default();
            let hosts = deps.platform.database.system(move |db| async move { app_hosts_of(&db, &account).await }).await.unwrap_or_default();
            body = own_booking_frames(&body, &hosts);
        }
        if options.preview {
            body = body.replacen("<head>", &format!("<head><meta name=\"robots\" content=\"noindex, nofollow\">{PREVIEW_STYLE}"), 1).replacen("</body>", &format!("<script>{PERSON_LOADER}</script></body>"), 1);
        } else if !not_found && !personal && live {
            body = head_extras(&body, &main, &canonical_path, meta);
        }
    }
    if let Some(member) = &options.member
        && !encoded
        && REWRITTEN_TYPES.is_match(&content_type)
    {
        body = MEMBER_ASSETS.replace_all(&body, format!("${{1}}{}/assets/", member.prefix).as_str()).into_owned();
    }
    let mut headers = with(&base, &[("content-type", &content_type)]);
    if not_found {
        set(&mut headers, "x-robots-tag", "noindex");
    }
    let bytes = if encoded { node_base64(&body) } else { body.into_bytes() };
    if live && !not_found {
        let tag: String = URL_SAFE_NO_PAD.encode(Sha256::digest(&bytes)).chars().take(27).collect();
        let tag = format!("\"{tag}\"");
        set(&mut headers, "etag", &tag);
        if unchanged(request.header("if-none-match"), &tag) {
            return Ok(respond(304, &headers, None));
        }
    }
    if uploaded
        && !head
        && let Some((sub, account)) = &found.meter
    {
        let charged = system_rows(
            &deps.platform,
            "INSERT INTO sites_transfer (sub_account_id, account_id, day, bytes) VALUES ($1, $2, current_date, $3)
          ON CONFLICT (sub_account_id) DO UPDATE SET day = current_date, bytes = CASE WHEN sites_transfer.day = current_date THEN sites_transfer.bytes ELSE 0 END + excluded.bytes
          WHERE sites_transfer.day <> current_date OR sites_transfer.bytes + excluded.bytes <= $4 RETURNING bytes"
                .into(),
            vec![Param::from(sub.as_str()), Param::from(account.as_str()), Param::from(bytes.len() as i64), Param::from(crate::visitors::limits::BANDWIDTH_PER_DAY)],
        )
        .await?;
        if charged.is_empty() {
            return Ok(plain(429, "This Site has reached its daily bandwidth limit.", &Vec::new()));
        }
    }
    Ok(respond(if not_found { 404 } else { 200 }, &headers, if head { None } else { Some(bytes) }))
}

fn files_in(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(files) => files,
        _ => Map::new(),
    }
}

fn meta_of(files: &Map<String, Value>) -> Value {
    match crate::jsjson::js_parse(file_text(files, "_site.json").unwrap_or("")) {
        Ok(meta) => meta,
        Err(_) => json!({ "pages": [], "redirects": [] }),
    }
}

const BUSINESS_NAME: &str = "(SELECT s.name FROM public.sub_accounts s WHERE s.id = p.sub_account_id AND s.account_id = p.account_id) AS business";

const PRIMARY_HOST: &str = "(SELECT CASE WHEN m.root_mode = 'redirect-to-www' THEN 'www.' || m.host ELSE m.host END FROM sites_domains m
      WHERE m.sub_account_id = p.sub_account_id AND m.account_id = p.account_id AND m.project_id = p.id AND m.status = 'verified' AND m.purpose = 'site' ORDER BY m.created_at LIMIT 1) AS primary_host";

static SITE_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]{8,40}$").unwrap_or_else(|_| unreachable!()));
static PREVIEW_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-f0-9]{48}$").unwrap_or_else(|_| unreachable!()));
static MEMBER_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/_ps/member/([a-f0-9]{48})(/.*)?$").unwrap_or_else(|_| unreachable!()));
static CHAT_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,100}$").unwrap_or_else(|_| unreachable!()));
const ONE_PAGE: &str = "(v.files->'_site.json'->>'body')::jsonb->>'only' IS NOT NULL";

fn host_name(host: &str) -> String {
    host.split(':').next().unwrap_or("").to_lowercase()
}

fn label(host: &str, suffix: &str, pattern: &Regex) -> Option<String> {
    let name = host.to_lowercase();
    let name = name.split(':').next().unwrap_or("");
    let key = name.strip_suffix(suffix)?;
    pattern.is_match(key).then(|| key.to_owned())
}

fn form_host_of(deps: &Deps) -> String {
    crate::url::parse(&deps.form_base).map(|u| u.hostname.to_lowercase()).unwrap_or_default()
}

pub fn scheme_of(deps: &Deps) -> &'static str {
    if crate::url::parse(&deps.form_base).is_some_and(|u| u.protocol == "http:") { "http" } else { "https" }
}

async fn system_rows(platform: &Platform, sql: String, args: Vec<Param>) -> Result<Vec<madops_base::db::Row>, Error> {
    platform.database.system(move |db| async move { Ok(db.query(&sql, &args).await?) }).await
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Site,
    Redirect,
}

#[derive(Default)]
struct RoutingState {
    hosts: HashMap<String, Mode>,
    loaded_at: Option<Instant>,
    loading: bool,
    since: Option<Vec<(String, Option<Mode>)>>,
}

pub struct Routing {
    platform: Platform,
    state: Mutex<RoutingState>,
}

const RELOAD: Duration = Duration::from_secs(10);

impl Routing {
    pub fn new(platform: Platform) -> Self {
        Self { platform, state: Mutex::new(RoutingState::default()) }
    }

    pub fn set(&self, host: &str, mode: Option<Mode>) {
        let name = host.to_lowercase();
        let Ok(mut state) = self.state.lock() else { return };
        match mode {
            None => {
                state.hosts.remove(&name);
            }
            Some(mode) => {
                state.hosts.insert(name.clone(), mode);
            }
        }
        if let Some(since) = state.since.as_mut() {
            since.push((name, mode));
        }
    }

    pub fn has(self: &Arc<Self>, host: &str) -> bool {
        let stale = self.state.lock().is_ok_and(|s| !s.loading && s.loaded_at.is_none_or(|at| at.elapsed() >= RELOAD));
        if stale && let Ok(handle) = tokio::runtime::Handle::try_current() {
            let routing = self.clone();
            handle.spawn(async move {
                let _ = routing.load().await;
            });
        }
        let name = host_name(host);
        self.state.lock().is_ok_and(|s| s.hosts.contains_key(&name))
    }

    pub async fn load(&self) -> Result<(), Error> {
        {
            let Ok(mut state) = self.state.lock() else { return Ok(()) };
            if state.loading {
                return Ok(());
            }
            state.loading = true;
            state.since = Some(Vec::new());
        }
        let read = system_rows(
            &self.platform,
            "SELECT host, root_mode FROM sites_domains WHERE status = 'verified' AND purpose = 'site' AND tenancy.sub_account_live(account_id, sub_account_id)".into(),
            Vec::new(),
        )
        .await;
        let Ok(mut state) = self.state.lock() else { return Ok(()) };
        let since = state.since.take().unwrap_or_default();
        state.loading = false;
        let found = read?;
        let mut next: HashMap<String, Mode> = HashMap::new();
        for row in found {
            let host = row.string("host");
            if row.str("root_mode").as_deref() == Some("redirect-to-www") {
                next.insert(host.clone(), Mode::Redirect);
                next.insert(format!("www.{host}"), Mode::Site);
            } else {
                next.insert(host, Mode::Site);
            }
        }
        for (host, mode) in since {
            match mode {
                None => {
                    next.remove(&host);
                }
                Some(mode) => {
                    next.insert(host, mode);
                }
            }
        }
        state.hosts = next;
        state.loaded_at = Some(Instant::now());
        Ok(())
    }
}

pub fn routing(platform: &Platform) -> Arc<Routing> {
    if let Some(found) = platform.seams.find::<Routing>() {
        return found;
    }
    let made = Arc::new(Routing::new(platform.clone()));
    platform.seams.put::<Routing>(made.clone());
    made
}

pub struct SitesLive {
    pub platform: Platform,
}

#[async_trait]
impl LiveHosts for SitesLive {
    async fn live(&self, host: &str) -> Result<bool, Error> {
        let Some(deps) = self.platform.seams.find::<Deps>() else { return Ok(false) };
        let name = host_name(host);
        if name.is_empty() {
            return Ok(false);
        }
        if name == form_host_of(&deps) || name == deps.sites_domain.to_lowercase() {
            return Ok(true);
        }
        let now = iso_ms(deps.now());
        let any = |sql: String, args: Vec<Param>| async move { Ok::<bool, Error>(!system_rows(&self.platform, sql, args).await?.is_empty()) };
        if let Some(site) = label(&name, &format!(".{}", deps.sites_domain), &SITE_KEY) {
            return any(
                format!(
                    "SELECT 1 FROM sites_projects p WHERE p.site_key = $1 AND p.deleted_at IS NULL AND p.purged_at IS NULL AND NOT EXISTS (SELECT 1 FROM sites_suspensions m WHERE m.site_key = p.site_key AND m.suspended) AND tenancy.sub_account_live(p.account_id, p.sub_account_id)
           AND (p.live IS NOT NULL OR EXISTS (SELECT 1 FROM sites_previews v WHERE v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id AND v.expires_at > $2 AND {ONE_PAGE}))"
                ),
                vec![Param::from(site.as_str()), Param::from(now.as_str())],
            )
            .await;
        }
        if let Some(preview) = label(&name, &format!(".{}", deps.preview_domain), &PREVIEW_TOKEN) {
            return any(
                "SELECT 1 FROM sites_previews v JOIN sites_projects p ON p.account_id=v.account_id AND p.sub_account_id=v.sub_account_id AND p.id=v.project_id WHERE v.token_hash = $1 AND v.expires_at > $2 AND p.deleted_at IS NULL AND p.purged_at IS NULL AND NOT EXISTS (SELECT 1 FROM sites_suspensions m WHERE m.site_key = p.site_key AND m.suspended) AND tenancy.sub_account_live(v.account_id, v.sub_account_id)".into(),
                vec![Param::from(hash_token(&preview).as_str()), Param::from(now.as_str())],
            )
            .await;
        }
        if let Some(editor) = label(&name, &format!(".{}", deps.editor_domain), &SITE_KEY) {
            return any(
                "SELECT 1 FROM sites_projects WHERE site_key = $1 AND deleted_at IS NULL AND purged_at IS NULL AND tenancy.sub_account_live(account_id, sub_account_id)".into(),
                vec![Param::from(editor.as_str())],
            )
            .await;
        }
        let root = name.strip_prefix("www.").map(str::to_owned);
        any(
            "SELECT 1 FROM sites_domains d JOIN sites_projects p ON p.id=d.project_id AND p.account_id=d.account_id AND p.sub_account_id=d.sub_account_id
           WHERE d.status = 'verified' AND d.purpose = 'site' AND (d.host = $1 OR (d.root_mode = 'redirect-to-www' AND d.host = $2))
             AND NOT EXISTS (SELECT 1 FROM sites_suspensions m WHERE m.site_key = p.site_key AND m.suspended)
             AND tenancy.sub_account_live(d.account_id, d.sub_account_id)"
                .into(),
            vec![Param::from(name.as_str()), root.as_deref().map_or(Param::Null, Param::from)],
        )
        .await
    }
}

pub struct LiveRow {
    pub files: Map<String, Value>,
    pub primary_host: Option<String>,
    pub build_id: Option<String>,
    pub sub_account_id: String,
    pub account_id: String,
    pub id: String,
    pub type_: String,
    pub name: String,
    pub site_key: String,
    pub settings: Value,
    pub business: String,
}

impl LiveRow {
    fn of(row: &madops_base::db::Row) -> Self {
        let business = row.string("business");
        Self {
            files: in_build(files_in(row.value("files")), &business),
            business,
            primary_host: row.str("primary_host"),
            build_id: row.str("build_id"),
            sub_account_id: row.string("sub_account_id"),
            account_id: row.string("account_id"),
            id: row.string("id"),
            type_: row.string("type"),
            name: row.string("name"),
            site_key: row.string("site_key"),
            settings: row.value("settings"),
        }
    }
}

pub struct Hosts {
    pub platform: Platform,
    pub deps: Arc<Deps>,
    pub reviews: Arc<crate::review_embed::ReviewEmbed>,
}

fn shared_headers() -> Headers {
    headers_of(&[("access-control-allow-origin", "*"), ("cache-control", "public, max-age=300"), ("x-content-type-options", "nosniff")])
}

fn shared_list() -> [(&'static str, &'static str); 3] {
    [("access-control-allow-origin", "*"), ("cache-control", "public, max-age=300"), ("x-content-type-options", "nosniff")]
}

impl Hosts {
    fn site_key(&self, host: &str) -> Option<String> {
        label(host, &format!(".{}", self.deps.sites_domain), &SITE_KEY)
    }

    fn preview_key(&self, host: &str) -> Option<String> {
        label(host, &format!(".{}", self.deps.preview_domain), &PREVIEW_TOKEN)
    }

    fn scripts_host(&self, host: &str) -> bool {
        host_name(host) == self.deps.sites_domain.to_lowercase()
    }

    fn local(&self) -> bool {
        let domain = &self.deps.sites_domain;
        domain == "localhost" || domain.ends_with(".localhost")
    }

    pub fn sites_matches(&self, host: &str) -> bool {
        self.site_key(host).is_some() || self.scripts_host(host)
    }

    pub fn previews_matches(&self, host: &str) -> bool {
        self.preview_key(host).is_some()
    }

    async fn run_as_store(&self, tool: &str, input: Value, sub_account_id: &str, account_id: &str, id: &str) -> CallResult {
        let tenant = TenantContext::new(account_id.to_owned(), Some(sub_account_id.to_owned()), Principal::new(PrincipalKind::System, id), 1);
        self.platform.runtime().run(tool, input, CallOptions::new(tenant, Surface::Workflow)).await
    }

    async fn embedded(&self, request: &Incoming) -> Result<Answer, Error> {
        let path = request.url.path().to_owned();
        if crate::review_embed::ReviewEmbed::matches(&path) {
            return Ok(self.reviews.fetch(request.clone()).await);
        }
        if let Some(name) = embedded(&path) {
            return Ok(browser_response(&self.deps.renderer, name, &shared_list()).await);
        }
        let scheme = scheme_of(&self.deps);
        if path == "/_ps/api" {
            let key = param(request, "key").unwrap_or_default();
            let page = param(request, "lang");
            let found = self.platform.database.system(move |db| async move { api_for(&db, scheme, &key, None, page.as_deref()).await }).await?;
            let Some(found) = found else { return Ok(plain(404, "This key names nothing here.", &headers_of(&[("access-control-allow-origin", "*")]))) };
            let mut headers = shared_headers();
            if found.get("design").is_some() {
                set(&mut headers, "cache-control", "no-cache");
            }
            set(&mut headers, "content-type", "application/json; charset=utf-8");
            return Ok(respond(200, &headers, Some(stringify(&Value::Object(found)).into_bytes())));
        }
        if path == "/_ps/chat-preview" {
            let headers = with(
                &shared_headers(),
                &[
                    ("content-type", "text/html; charset=utf-8"),
                    (
                        "content-security-policy",
                        "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; img-src https: http: data:; font-src https: data:; frame-ancestors *; base-uri 'none'; form-action 'none'",
                    ),
                ],
            );
            return Ok(respond(200, &headers, Some(CHAT_PREVIEW_PAGE.as_bytes().to_vec())));
        }
        if path == "/_ps/chat-test" {
            let key = param(request, "key").unwrap_or_default();
            let found = if CHAT_KEY.is_match(&key) {
                let asked = key.clone();
                self.platform.database.system(move |db| async move { api_for(&db, scheme, &asked, None, None).await }).await?
            } else {
                None
            };
            if found.as_ref().is_none_or(|f| f.get("design").is_none()) {
                return Ok(plain(404, "This key names no chat widget.", &Vec::new()));
            }
            let headers = headers_of(&[
                ("content-type", "text/html; charset=utf-8"),
                ("cache-control", "no-store"),
                ("x-content-type-options", "nosniff"),
                ("x-robots-tag", "noindex"),
                ("referrer-policy", "strict-origin"),
            ]);
            return Ok(respond(200, &headers, Some(chat_test_page(&key).into_bytes())));
        }
        Ok(plain(404, "Not found.", &Vec::new()))
    }

    async fn with_blog(&self, row: LiveRow, request: &Incoming) -> Result<Found, Error> {
        let now = iso_ms(self.deps.now());
        let (sub, account, id, build) = (row.sub_account_id.clone(), row.account_id.clone(), row.id.clone(), row.build_id.clone());
        let splits = match build {
            Some(build) => self.platform.database.system(move |db| async move { served_splits(&db, &sub, &account, &id, Some(&build)).await }).await?,
            None => Vec::new(),
        };
        let splits = splits.into_iter().map(|split| ServedSplit { html: in_html(&split.html, &row.business), ..split }).collect();
        let mut found = Found { meter: Some((row.sub_account_id.clone(), row.account_id.clone())), meta: meta_of(&row.files), files: row.files.clone(), splits: Some(splits), business: Some((Place::new(row.sub_account_id.clone(), row.account_id.clone()), row.business.clone())), ..Found::default() };
        if row.type_ == "store" {
            let place = Place::new(row.sub_account_id.clone(), row.account_id.clone());
            let (language, zone) = self.platform.database.system(move |db| async move { Ok((place_language(&db, &place).await?, place_zone(&db, &place).await?)) }).await?;
            let products = match self.run_as_store("sites.store.catalogue", json!({ "projectId": row.id }), &row.sub_account_id, &row.account_id, "sites.store").await {
                CallResult::Ok { data, .. } => data.get("products").and_then(Value::as_array).cloned(),
                CallResult::Err(error) if error.code == ErrorCode::Forbidden => Some(Vec::new()),
                CallResult::Err(_) => None,
            };
            let shown = products.as_deref().unwrap_or_default();
            let pathname = request.url.path().to_owned();
            let pictured = REVIEW_PHOTO_PATH.captures(&pathname).map(|c| (c.get(1).map_or("", |m| m.as_str()).to_owned(), c.get(2).map_or("", |m| m.as_str()).to_owned()));
            let product_id = product_at(shown, &pathname).and_then(|p| p.get("id")).and_then(Value::as_str).map(str::to_owned);
            let sold = |id: Option<&str>| id.is_some_and(|id| shown.iter().any(|p| p.get("id").and_then(Value::as_str) == Some(id) && p.get("reviews").is_some_and(|r| !r.is_null())));
            if let Some((product, review)) = pictured.as_ref().filter(|(p, _)| sold(Some(p))) {
                let out = self.run_as_store("sites.store.review-photo", json!({ "projectId": row.id, "productId": product, "reviewId": review }), &row.sub_account_id, &row.account_id, "sites.store").await;
                let photo = match out {
                    CallResult::Ok { data, .. } => data.get("contentBase64").and_then(Value::as_str).map(str::to_owned),
                    CallResult::Err(_) => None,
                };
                found.store = Some(StoreFound { products, reviews: None, photo, language, zone });
                return Ok(found);
            }
            if let Some(product) = product_id.as_deref().filter(|p| sold(Some(p))) {
                let asked = review_query(|name| param(request, name));
                let mut input = json!({ "projectId": row.id, "productId": product, "order": asked.order });
                if let Some(after) = &asked.after {
                    input["cursor"] = json!(after);
                }
                let reviews = match self.run_as_store("sites.store.reviews", input, &row.sub_account_id, &row.account_id, "sites.store").await {
                    CallResult::Ok { data, .. } => Some(data),
                    CallResult::Err(_) => None,
                };
                found.store = Some(StoreFound { products, reviews, photo: None, language, zone });
                return Ok(found);
            }
            found.store = Some(StoreFound { products, reviews: None, photo: None, language, zone });
            return Ok(found);
        }
        if row.type_ == "webinar" {
            let scheme = scheme_of(&self.deps);
            let (id, name, settings, account, sub, at) = (row.id.clone(), row.name.clone(), row.settings.clone(), row.account_id.clone(), row.sub_account_id.clone(), self.deps.now());
            found.webinar = Some(self.platform.database.system(move |db| async move { served_webinar(&db, &id, &name, &settings, &account, &sub, scheme, at).await }).await?);
            return Ok(found);
        }
        if row.type_ != "blog" {
            return Ok(found);
        }
        let at = Place::new(row.sub_account_id.clone(), row.account_id.clone());
        let (language, zone) = self.platform.database.system(move |db| async move { Ok((place_language(&db, &at).await?, place_zone(&db, &at).await?)) }).await?;
        let place = BlogPlace {
            language,
            sub_account_id: row.sub_account_id.clone(),
            account_id: row.account_id.clone(),
            project_id: row.id.clone(),
            name: row.name.clone(),
            feed: row.settings.get("feed") != Some(&Value::Bool(false)),
            zone,
        };
        let asked = place.clone();
        let posts = self.platform.database.system(move |db| async move { live_posts(&db, &asked, &now).await }).await?;
        found.blog = Some((place, posts));
        Ok(found)
    }

    async fn member_page(&self, request: &Incoming, key: &str, token: &str, rest: &str) -> Result<Answer, Error> {
        let gone = || plain(404, "This page link has expired or does not exist.", &headers_of(&[("x-robots-tag", "noindex, nofollow"), ("cache-control", "private, no-store")]));
        let found = system_rows(
            &self.platform,
            format!(
                "SELECT v.files, v.account_id::text, v.sub_account_id::text, {BUSINESS_NAME} FROM sites_previews v
         JOIN sites_projects p ON p.sub_account_id = v.sub_account_id AND p.account_id = v.account_id AND p.id = v.project_id
        WHERE v.token_hash = $1 AND v.expires_at > $2 AND p.site_key = $3 AND p.deleted_at IS NULL AND p.purged_at IS NULL AND NOT EXISTS (SELECT 1 FROM sites_suspensions m WHERE m.site_key = p.site_key AND m.suspended) AND {ONE_PAGE} AND tenancy.sub_account_live(v.account_id, v.sub_account_id)"
            ),
            vec![Param::from(hash_token(token).as_str()), Param::from(iso_ms(self.deps.now()).as_str()), Param::from(key)],
        )
        .await?;
        let Some(found) = found.first() else { return Ok(gone()) };
        let (account, sub) = (found.string("account_id"), found.string("sub_account_id"));
        let business = (Place::new(sub.clone(), account.clone()), found.string("business"));
        let hosts = self.platform.database.system(move |db| async move { portal_hosts_of(&db, &account, &sub).await }).await?;
        let scheme = scheme_of(&self.deps);
        let ancestors: Vec<String> = if self.local() {
            let mut all: Vec<String> = hosts.iter().flat_map(|h| [format!("https://{h}"), format!("http://{h}")]).collect();
            all.push("http://127.0.0.1:*".into());
            all.push("http://localhost:*".into());
            all
        } else {
            hosts.iter().map(|h| format!("{scheme}://{h}")).collect()
        };
        let mut inner = request.clone();
        let Ok(url) = urls::join(&request.url, &format!("{rest}{}", search_of(request))) else { return Ok(thrown()) };
        inner.url = url;
        let files = in_build(files_in(found.value("files")), &business.1);
        let found = Found { meta: meta_of(&files), files, business: Some(business), ..Found::default() };
        Ok(answer(&self.deps, &inner, &found, &Serve { preview: false, primary: None, member: Some(MemberServe { prefix: format!("/_ps/member/{token}"), ancestors }) }).await)
    }

    pub async fn sites_fetch(&self, request: Incoming) -> Answer {
        if request.method != Method::GET && request.method != Method::HEAD {
            return plain(405, "Method not allowed.", &Vec::new());
        }
        match self.sites_answer(&request).await {
            Ok(answer) => answer,
            Err(error) => {
                eprintln!("sites: site host failed: {error}");
                thrown()
            }
        }
    }

    async fn sites_answer(&self, request: &Incoming) -> Result<Answer, Error> {
        let host = js_host(&request.url);
        if self.scripts_host(&host) {
            return self.embedded(request).await;
        }
        let Some(key) = self.site_key(&host) else { return Ok(plain(404, "Not found.", &Vec::new())) };
        let pathname = request.url.path().to_owned();
        if let Some(member) = MEMBER_PATH.captures(&pathname) {
            let token = member.get(1).map_or("", |m| m.as_str()).to_owned();
            let rest = member.get(2).map_or("/", |m| m.as_str()).to_owned();
            return self.member_page(request, &key, &token, &rest).await;
        }
        let found = system_rows(
            &self.platform,
            format!(
                "SELECT b.files, p.live->>'buildId' AS build_id, p.sub_account_id::text, p.account_id::text, p.id::text, p.type, p.name, p.site_key, p.settings, {BUSINESS_NAME}, {PRIMARY_HOST} FROM sites_projects p
           JOIN sites_builds b ON b.sub_account_id = p.sub_account_id AND b.account_id = p.account_id AND b.id = (p.live->>'buildId')::uuid
           WHERE p.site_key = $1 AND p.deleted_at IS NULL AND p.purged_at IS NULL AND NOT EXISTS (SELECT 1 FROM sites_suspensions m WHERE m.site_key = p.site_key AND m.suspended) AND p.live IS NOT NULL AND tenancy.sub_account_live(p.account_id, p.sub_account_id)"
            ),
            vec![Param::from(key.as_str())],
        )
        .await?;
        let Some(row) = found.first() else { return gone_page(&self.deps, Gone::Site, &key, &Vec::new(), is_head(request)).await };
        let row = LiveRow::of(row);
        let primary = row.primary_host.clone();
        if let Some(domain) = primary.as_deref().filter(|_| request.header("sec-fetch-dest").as_deref() == Some("document")) {
            let location = format!("https://{domain}{}{}", request.url.path(), search_of(request));
            return Ok(respond(302, &headers_of(&[("location", &location), ("cache-control", "no-store"), ("vary", "sec-fetch-dest")]), None));
        }
        let found = Found { site_key: Some(row.site_key.clone()), ..self.with_blog(row, request).await? };
        Ok(answer(&self.deps, request, &found, &Serve { preview: false, primary, member: None }).await)
    }

    pub async fn previews_fetch(&self, request: Incoming) -> Answer {
        if request.method != Method::GET && request.method != Method::HEAD {
            return plain(405, "Method not allowed.", &Vec::new());
        }
        let Some(token) = self.preview_key(&js_host(&request.url)) else { return plain(404, "Not found.", &headers_of(&[("x-robots-tag", "noindex, nofollow")])) };
        let found = system_rows(
            &self.platform,
            format!("SELECT v.files, p.sub_account_id::text, p.account_id::text, p.id::text, p.type, p.name, p.settings, {BUSINESS_NAME} FROM sites_previews v JOIN sites_projects p ON p.account_id=v.account_id AND p.sub_account_id=v.sub_account_id AND p.id=v.project_id WHERE v.token_hash = $1 AND v.expires_at > $2 AND p.deleted_at IS NULL AND p.purged_at IS NULL AND NOT EXISTS (SELECT 1 FROM sites_suspensions m WHERE m.site_key = p.site_key AND m.suspended) AND tenancy.sub_account_live(v.account_id, v.sub_account_id)"),
            vec![Param::from(hash_token(&token).as_str()), Param::from(iso_ms(self.deps.now()).as_str())],
        )
        .await;
        let Ok(found) = found else { return thrown() };
        let Some(row) = found.first() else {
            return plain(404, "This preview link has expired or does not exist.", &headers_of(&[("x-robots-tag", "noindex, nofollow")]));
        };
        let found = match self.with_blog(LiveRow::of(row), &request).await {
            Ok(found) => found,
            Err(error) => {
                eprintln!("sites: preview failed: {error}");
                return thrown();
            }
        };
        answer(&self.deps, &request, &found, &Serve { preview: true, primary: None, member: None }).await
    }

    pub async fn domains_fetch(&self, request: Incoming) -> Answer {
        if request.method != Method::GET && request.method != Method::HEAD {
            return plain(405, "Method not allowed.", &Vec::new());
        }
        match self.domains_answer(&request).await {
            Ok(answer) => answer,
            Err(error) => {
                eprintln!("sites: domain host failed: {error}");
                thrown()
            }
        }
    }

    async fn domains_answer(&self, request: &Incoming) -> Result<Answer, Error> {
        let host = host_name(&js_host(&request.url));
        let found = system_rows(
            &self.platform,
            format!(
                "SELECT d.host, d.root_mode, b.files, p.live->>'buildId' AS build_id, p.sub_account_id::text, p.account_id::text, p.id::text, p.type, p.name, p.site_key, p.settings, {BUSINESS_NAME}, {PRIMARY_HOST} FROM sites_domains d
           JOIN sites_projects p ON p.sub_account_id = d.sub_account_id AND p.account_id = d.account_id AND p.id = d.project_id
           LEFT JOIN sites_builds b ON b.sub_account_id = p.sub_account_id AND b.account_id = p.account_id AND b.id = (p.live->>'buildId')::uuid AND p.deleted_at IS NULL AND p.purged_at IS NULL
           WHERE NOT EXISTS (SELECT 1 FROM sites_suspensions m WHERE m.site_key = p.site_key AND m.suspended) AND d.purpose = 'site' AND d.status = 'verified' AND (d.host = $1 OR (d.root_mode = 'redirect-to-www' AND 'www.' || d.host = $1)) AND tenancy.sub_account_live(d.account_id, d.sub_account_id)"
            ),
            vec![Param::from(host.as_str())],
        )
        .await?;
        let Some(found) = found.first() else { return Ok(plain(404, "Not found.", &Vec::new())) };
        let root = found.string("host");
        if found.str("root_mode").as_deref() == Some("redirect-to-www") && host == root {
            let location = format!("https://www.{root}{}{}", request.url.path(), search_of(request));
            return Ok(respond(301, &headers_of(&[("location", &location), ("cache-control", "no-cache")]), None));
        }
        if found.value("files").is_null() {
            return gone_page(&self.deps, Gone::Site, &found.string("site_key"), &Vec::new(), is_head(request)).await;
        }
        let row = LiveRow::of(found);
        let primary = row.primary_host.clone();
        let found = Found { site_key: Some(row.site_key.clone()), ..self.with_blog(row, request).await? };
        Ok(answer(&self.deps, request, &found, &Serve { preview: false, primary, member: None }).await)
    }

    pub async fn tracking_fetch(&self, request: Incoming) -> Answer {
        let shared = shared_list();
        let path = request.url.path().to_owned();
        if path == "/_ps/track.js" {
            return browser_response(&self.deps.renderer, "track", &shared).await;
        }
        if path == "/_ps/api" {
            let key = param(&request, "key").unwrap_or_default();
            let scheme = scheme_of(&self.deps);
            let host = js_host(&request.url).to_lowercase();
            let found = if key.starts_with(TRACKING_PREFIX) {
                match self.platform.database.system(move |db| async move { api_for(&db, scheme, &key, Some(&host), None).await }).await {
                    Ok(found) => found,
                    Err(_) => return thrown(),
                }
            } else {
                None
            };
            let Some(found) = found else {
                return respond(
                    404,
                    &headers_of(&[("access-control-allow-origin", "*"), ("content-type", "text/plain; charset=utf-8"), ("x-content-type-options", "nosniff")]),
                    Some(b"This key names nothing here.".to_vec()),
                );
            };
            return respond(200, &with(&shared_headers(), &[("content-type", "application/json; charset=utf-8")]), Some(stringify(&Value::Object(found)).into_bytes()));
        }
        respond(404, &headers_of(&[("content-type", "text/plain; charset=utf-8")]), Some(b"Not found.".to_vec()))
    }
}

pub fn hosts(platform: &Platform) -> Option<Arc<Hosts>> {
    if let Some(found) = platform.seams.find::<Hosts>() {
        return Some(found);
    }
    let deps = platform.seams.find::<Deps>()?;
    let made = Arc::new(Hosts { platform: platform.clone(), reviews: Arc::new(crate::review_embed::ReviewEmbed::new(platform.clone(), deps.clone())), deps });
    platform.seams.put::<Hosts>(made.clone());
    Some(made)
}
