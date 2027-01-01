// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use chrono::{TimeZone, Utc};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming};
use madops_base::js::encode_uri_component;
use madops_base::shared::wall_clock::date_of;
use madops_base::params;
use madops_base::shared::html::html_language;
use madops_base::shared::words::words;
use regex::Regex;
use serde_json::Value;

use crate::serve::{Headers, decode_component, failed, origin_of, respond, with};
pub use crate::html::escaped as esc;

#[derive(Clone, Debug)]
pub struct BlogPlace {
    pub sub_account_id: String,
    pub account_id: String,
    pub project_id: String,
    pub name: String,
    pub language: &'static str,
    pub feed: bool,
    pub zone: String,
}

#[derive(Clone, Debug)]
pub struct LivePost {
    pub slug: String,
    pub title: String,
    pub html: String,
    pub categories: Vec<String>,
    pub description: Option<String>,
    pub image: Option<String>,
    pub noindex: bool,
    pub published_at: String,
    pub updated_at: String,
    pub old_slugs: Vec<String>,
}

fn texts(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

pub async fn live_posts(db: &Db, blog: &BlogPlace, now: &str) -> Result<Vec<LivePost>, Error> {
    let found = db
        .query(
            "SELECT id, live, coalesce(CASE WHEN status = 'scheduled' THEN scheduled_for END, published_at) AS at, updated_at, old_slugs FROM sites_posts
     WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND deleted_at IS NULL AND live IS NOT NULL
       AND (status = 'published' OR (status = 'scheduled' AND scheduled_for <= $4))
     ORDER BY at DESC, id DESC",
            params![&blog.sub_account_id, &blog.account_id, &blog.project_id, now],
        )
        .await?;
    Ok(found
        .iter()
        .map(|r| {
            let live = r.value("live");
            let text = |key: &str| live.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
            let maybe = |key: &str| live.get(key).and_then(Value::as_str).map(str::to_owned);
            LivePost {
                slug: text("slug"),
                title: text("title"),
                html: text("html"),
                categories: texts(&live["categories"]),
                description: maybe("description"),
                image: maybe("image"),
                noindex: live.get("noindex") == Some(&Value::Bool(true)),
                published_at: r.string("at"),
                updated_at: r.string("updated_at"),
                old_slugs: texts(&r.value("old_slugs")),
            }
        })
        .collect())
}

fn same_category(a: &str, b: &str) -> bool {
    madops_base::shared::js::trim(a).to_lowercase() == madops_base::shared::js::trim(b).to_lowercase()
}

fn in_category(post: &LivePost, category: &str) -> bool {
    post.categories.iter().any(|c| same_category(c, category))
}

fn post_list(language: &str, posts: &[LivePost], category: &str, limit: usize, zone: &str) -> String {
    let shown: Vec<&LivePost> = posts.iter().filter(|p| category.is_empty() || in_category(p, category)).take(limit).collect();
    if shown.is_empty() {
        return format!("<p>{}</p>", esc(&words(language, "server.blog.none", &[])));
    }
    let items: String = shown
        .iter()
        .map(|p| {
            let image = p.image.as_deref().filter(|i| !i.is_empty()).map(|i| format!("<img src=\"{}\" alt=\"\" loading=\"lazy\" style=\"max-width:100%\">", esc(i))).unwrap_or_default();
            let description = p.description.as_deref().filter(|d| !d.is_empty()).map(|d| format!("<p>{}</p>", esc(d))).unwrap_or_default();
            let day = madops_base::js::date_parse(&p.published_at).map(|at| date_of(at, zone).into_string()).unwrap_or_default();
            format!(
                "<li><article>{image}<h2><a href=\"/blog/{}\">{}</a></h2><p><time datetime=\"{}\">{}</time></p>{description}</article></li>",
                esc(&p.slug),
                esc(&p.title),
                esc(&p.published_at),
                esc(&day)
            )
        })
        .collect();
    format!("<ul class=\"ps-post-list\">{items}</ul>")
}

static POSTS_MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<!--ps-posts:([^:>]*):(\d+)-->").unwrap_or_else(|_| unreachable!()));

pub fn fill_posts(html: &str, blog: &BlogPlace, posts: &[LivePost]) -> Result<String, Error> {
    let mut out = String::new();
    let mut last = 0;
    for caps in POSTS_MARK.captures_iter(html) {
        let whole = caps.get(0).map_or(0..0, |m| m.range());
        out.push_str(&html[last..whole.start]);
        let category = decode_component(caps.get(1).map_or("", |m| m.as_str())).ok_or_else(|| failed("URI malformed"))?;
        let limit = caps.get(2).map_or("0", |m| m.as_str()).parse::<f64>().unwrap_or(0.0);
        out.push_str(&post_list(blog.language, posts, &category, if limit.is_finite() && limit > 0.0 { limit as usize } else { 0 }, &blog.zone));
        last = whole.end;
    }
    out.push_str(&html[last..]);
    Ok(out)
}

fn listing(blog: &BlogPlace, title: &str, posts: &[LivePost], category: &str) -> String {
    let feed = if category.is_empty() { String::new() } else { format!("/category/{}", encode_uri_component(category)) };
    format!(
        "<!doctype html><html {}><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{}</title><link rel=\"alternate\" type=\"application/rss+xml\" href=\"/feed{feed}\" title=\"{}\"><style>body{{font-family:system-ui,sans-serif;max-width:860px;margin:0 auto;padding:24px 16px}}.ps-post-list{{list-style:none;padding:0}}</style></head><body><main><h1>{}</h1>{}</main></body></html>",
        html_language(blog.language),
        esc(title),
        esc(&blog.name),
        esc(title),
        post_list(blog.language, posts, category, 100, &blog.zone)
    )
}

fn rfc822(iso: &str) -> String {
    match madops_base::js::date_parse(iso).and_then(|ms| Utc.timestamp_millis_opt(ms).single()) {
        Some(at) => at.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
        None => "Invalid Date".into(),
    }
}

static PNG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.png(\?|$)").unwrap_or_else(|_| unreachable!()));

fn feed(origin: &str, blog: &BlogPlace, posts: &[LivePost], category: &str) -> String {
    let items: String = posts
        .iter()
        .filter(|p| !p.noindex && (category.is_empty() || in_category(p, category)))
        .take(20)
        .map(|p| {
            let link = esc(&format!("{origin}/blog/{}", p.slug));
            let categories: String = p.categories.iter().map(|c| format!("<category>{}</category>", esc(c))).collect();
            let enclosure = p
                .image
                .as_deref()
                .filter(|i| !i.is_empty())
                .map(|i| format!("<enclosure url=\"{}\" length=\"0\" type=\"image/{}\"/>", esc(i), if PNG.is_match(i) { "png" } else { "jpeg" }))
                .unwrap_or_default();
            format!(
                "<item><title>{}</title><link>{link}</link><guid isPermaLink=\"true\">{link}</guid><pubDate>{}</pubDate><description>{}</description>{categories}{enclosure}</item>",
                esc(&p.title),
                rfc822(&p.published_at),
                esc(p.description.as_deref().unwrap_or(""))
            )
        })
        .collect();
    let topic = if category.is_empty() { String::new() } else { format!(" · {}", esc(category)) };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><rss version=\"2.0\"><channel><title>{}{topic}</title><link>{}/</link><description>{}</description>{items}</channel></rss>",
        esc(&blog.name),
        esc(origin),
        esc(&blog.name)
    )
}

static FEED_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/feed(?:/category/([^/]+))?$").unwrap_or_else(|_| unreachable!()));
static CATEGORY_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/blog/category/([^/]+)$").unwrap_or_else(|_| unreachable!()));
static POST_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/blog/([a-z0-9][a-z0-9-]*)$").unwrap_or_else(|_| unreachable!()));

pub type Finish<'a> = &'a (dyn Fn(&str, &str) -> String + Sync);

pub fn blog_answer(request: &Incoming, blog: &BlogPlace, posts: &[LivePost], headers: &Headers, finish: Option<Finish<'_>>) -> Option<Answer> {
    let origin = origin_of(request);
    let trimmed = request.url.path().trim_end_matches('/');
    let path = if trimmed.is_empty() { "/" } else { trimmed };
    let head = request.method == axum::http::Method::HEAD;
    let html = |body: String, status: u16, extra: &[(&str, &str)]| -> Answer {
        let shown = match finish {
            Some(finish) => finish(&body, path),
            None => body,
        };
        let mut all = with(headers, &[("content-type", "text/html; charset=utf-8")]);
        all = with(&all, extra);
        respond(status, &all, if head { None } else { Some(shown.into_bytes()) })
    };
    let missing = || respond(404, &with(headers, &[("content-type", "text/plain; charset=utf-8")]), Some(b"Not found.".to_vec()));
    if let Some(caps) = FEED_PATH.captures(path) {
        if !blog.feed {
            return Some(missing());
        }
        let category = match caps.get(1) {
            None => String::new(),
            Some(m) => match decode_component(m.as_str()) {
                Some(c) => c,
                None => return Some(crate::serve::thrown()),
            },
        };
        if !category.is_empty() && !posts.iter().any(|p| in_category(p, &category)) {
            return Some(missing());
        }
        let body = feed(&origin, blog, posts, &category);
        return Some(respond(200, &with(headers, &[("content-type", "application/rss+xml; charset=utf-8")]), if head { None } else { Some(body.into_bytes()) }));
    }
    if path == "/blog" {
        return Some(html(listing(blog, &blog.name, posts, ""), 200, &[]));
    }
    if let Some(caps) = CATEGORY_PATH.captures(path) {
        let Some(category) = decode_component(caps.get(1).map_or("", |m| m.as_str())) else { return Some(crate::serve::thrown()) };
        if !posts.iter().any(|p| in_category(p, &category)) {
            return Some(missing());
        }
        return Some(html(listing(blog, &format!("{}: {category}", blog.name), posts, &category), 200, &[]));
    }
    if let Some(caps) = POST_PATH.captures(path) {
        let slug = caps.get(1).map_or("", |m| m.as_str());
        if let Some(post) = posts.iter().find(|p| p.slug == slug) {
            return Some(html(post.html.clone(), 200, if post.noindex { &[("x-robots-tag", "noindex")] } else { &[] }));
        }
        if let Some(moved) = posts.iter().find(|p| p.old_slugs.iter().any(|s| s == slug)) {
            return Some(respond(301, &with(headers, &[("location", &format!("{origin}/blog/{}", moved.slug))]), None));
        }
        return Some(missing());
    }
    None
}

pub fn post_urls(origin: &str, posts: &[LivePost]) -> Vec<(String, String)> {
    posts.iter().filter(|p| !p.noindex).map(|p| (format!("{origin}/blog/{}", p.slug), p.updated_at.chars().take(10).collect())).collect()
}
