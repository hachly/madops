// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use madops_base::Platform;
use madops_base::context::CallResult;
use madops_base::front::{Answer, Incoming};
use madops_base::json::stringify;
use madops_base::params;
use madops_base::record::Place;
use madops_base::runtime::CallOptions;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::deps::Deps;
use crate::embed::speak;
use crate::serve::{Headers, headers_of, respond};
use crate::visitors::site::page_language;

pub const REVIEW_WIDGET_TOKEN: &str = "marketing.review-widget";
const KEEP_MS: u128 = 5_000;
const KEPT_MAX: usize = 2_000;

static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{22,128}$").unwrap_or_else(|_| unreachable!()));

const PAGE_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; media-src https: http:; frame-ancestors *; base-uri 'none'; form-action 'none'";
const PREVIEW_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; img-src 'self' data:; media-src https: http:; frame-ancestors *; base-uri 'none'; form-action 'none'";

fn frame_page(src: &str) -> String {
    format!("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><title>Reviews</title><style>html,body{{margin:0;background:transparent}}</style></head><body><script src=\"{src}\" data-review-frame=\"1\"></script></body></html>")
}

const PREVIEW_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><title>Review widget preview</title><style>html,body{margin:0;background:transparent}body{min-height:100vh}</style></head><body><script src=\"reviews.js\" data-preview=\"1\"></script></body></html>";

fn html(body: String, csp: &str) -> Answer {
    let headers = headers_of(&[
        ("content-type", "text/html; charset=utf-8"),
        ("cache-control", "public, max-age=300"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "strict-origin-when-cross-origin"),
        ("content-security-policy", csp),
    ]);
    respond(200, &headers, Some(body.into_bytes()))
}

fn plain(status: u16, text: &str) -> Answer {
    let headers: Headers = headers_of(&[("content-type", "text/plain; charset=utf-8"), ("cache-control", "no-store"), ("x-content-type-options", "nosniff"), ("access-control-allow-origin", "*")]);
    respond(status, &headers, Some(text.as_bytes().to_vec()))
}

pub const REVIEW_PATHS: [&str; 5] = ["/_ps/reviews.js", "/_ps/reviews", "/_ps/review-preview", "/_ps/review-widget/*", "/review-widget/*"];

pub struct ReviewEmbed {
    pub platform: Platform,
    pub deps: Arc<Deps>,
    kept: Mutex<HashMap<String, (Instant, String)>>,
}

impl ReviewEmbed {
    pub fn new(platform: Platform, deps: Arc<Deps>) -> Self {
        Self { platform, deps, kept: Mutex::new(HashMap::new()) }
    }

    pub fn matches(path: &str) -> bool {
        path == "/_ps/reviews.js" || path == "/_ps/reviews" || path == "/_ps/review-preview" || path.starts_with("/_ps/review-widget/") || path.starts_with("/review-widget/")
    }

    async fn place_of(&self, token: &str) -> Option<(String, String)> {
        let hash: String = Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        self.platform
            .database
            .system(move |db| async move {
                Ok(db
                    .query(
                        "SELECT sub_account_id::text, account_id::text FROM tenancy.public_tokens
        WHERE kind = $1 AND token_sha256 = $2 AND (expires_at IS NULL OR expires_at > now()) AND tenancy.sub_account_live(account_id, sub_account_id)",
                        params![REVIEW_WIDGET_TOKEN, &hash],
                    )
                    .await?
                    .first()
                    .map(|r| (r.string("sub_account_id"), r.string("account_id"))))
            })
            .await
            .ok()
            .flatten()
    }

    async fn language(&self, token: &str, page: Option<String>) -> &'static str {
        let Some((sub, account)) = self.place_of(token).await else { return "en" };
        self.platform.database.system(move |db| async move { page_language(&db, &Place::new(sub, account), page.as_deref()).await }).await.unwrap_or("en")
    }

    async fn shown_json(&self, token: &str) -> Option<String> {
        let at = Instant::now();
        if let Ok(kept) = self.kept.lock()
            && let Some((when, body)) = kept.get(token)
            && at.duration_since(*when).as_millis() < KEEP_MS
        {
            return Some(body.clone());
        }
        let data = match self.place_of(token).await {
            None => None,
            Some((sub, account)) => {
                let tenant = TenantContext::new(account, Some(sub), Principal::new(PrincipalKind::System, "sites.reviews"), 1);
                match self.platform.runtime().run("review-widgets.embed", json!({ "widget": token }), CallOptions::new(tenant, Surface::Workflow)).await {
                    CallResult::Ok { data, .. } if !data.is_null() => Some(data),
                    _ => None,
                }
            }
        };
        let Ok(mut kept) = self.kept.lock() else { return data.map(|d| stringify(&d)) };
        let Some(data) = data else {
            kept.remove(token);
            return None;
        };
        let body = stringify(&data);
        if kept.len() >= KEPT_MAX {
            kept.clear();
        }
        kept.insert(token.to_owned(), (at, body.clone()));
        Some(body)
    }

    pub async fn fetch(&self, request: Incoming) -> Answer {
        if request.method != axum::http::Method::GET && request.method != axum::http::Method::HEAD {
            return plain(405, "Method not allowed.");
        }
        let path = request.url.path().to_owned();
        if path == "/_ps/reviews.js" {
            return crate::browser_scripts::browser_response(&self.deps.renderer, "reviews", &[("cache-control", "public, max-age=300"), ("access-control-allow-origin", "*"), ("x-content-type-options", "nosniff")]).await;
        }
        if path == "/_ps/reviews" {
            let token = request.url.query_pairs().find(|(k, _)| k == "widget").map(|(_, v)| v.into_owned()).unwrap_or_default();
            if !TOKEN.is_match(&token) {
                return plain(404, "No such review widget.");
            }
            let Some(body) = self.shown_json(&token).await else { return plain(404, "No such review widget.") };
            let page = request.url.query_pairs().find(|(k, _)| k == "lang").map(|(_, v)| v.into_owned());
            let body = match self.language(&token, page).await {
                "en" => body,
                language => {
                    let mut shown = serde_json::from_str(&body).unwrap_or_default();
                    speak(&mut shown, language, "reviews");
                    stringify(&Value::Object(shown))
                }
            };
            let headers = headers_of(&[("content-type", "application/json; charset=utf-8"), ("cache-control", "public, max-age=5"), ("access-control-allow-origin", "*"), ("x-content-type-options", "nosniff")]);
            return respond(200, &headers, Some(body.into_bytes()));
        }
        if path == "/_ps/review-preview" {
            return html(PREVIEW_PAGE.to_owned(), PREVIEW_CSP);
        }
        if path.starts_with("/_ps/review-widget/") {
            return html(frame_page("../reviews.js"), PAGE_CSP);
        }
        if path.starts_with("/review-widget/") {
            return html(frame_page("../_ps/reviews.js"), PAGE_CSP);
        }
        plain(404, "Not found.")
    }
}
