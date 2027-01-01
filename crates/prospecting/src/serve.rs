// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::fmt::Write;

use madops_base::error::ErrorCode;
use madops_base::Platform;
use madops_base::front::{Answer, Incoming, Reply, routes::routes};
use madops_base::identity::{ProxyTrust, request::js_host, request_origin};
use madops_base::params;
use madops_base::record::one;
use madops_base::runtime::CallOptions;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use serde_json::{Value, json};

use crate::audits::{PAGE, PATH};

pub fn audit_routes(platform: &Platform) -> axum::Router {
    let server = platform.clone();
    routes(platform).get(&format!("{PATH}*"), move |request| fetch(server.clone(), request)).done()
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' | '<' | '>' | '"' | '\'' => {
                let _ = write!(escaped, "&#{};", c as u32);
            }
            _ => escaped.push(c),
        }
    }
    escaped
}

fn page(status: u16, title: &str, body: &str) -> Answer {
    let html = format!(
        concat!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{}</title>",
            "<style>body{{font-family:system-ui,sans-serif;max-width:44rem;margin:2rem auto;padding:0 1rem;line-height:1.5}}h2{{margin-top:2rem}}.score{{font-weight:600}}</style></head><body>{}</body></html>"
        ),
        escape(title),
        body
    );
    let mut reply = Reply::default();
    reply.header("cache-control", "no-store");
    reply.header("referrer-policy", "no-referrer");
    reply.header("x-robots-tag", "noindex, nofollow");
    reply.header("x-content-type-options", "nosniff");
    reply.header("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'");
    reply.body(status, Some("text/html; charset=utf-8"), html.into_bytes())
}

fn report(audit: &Value) -> Answer {
    let title = format!("Marketing audit: {}", audit["businessName"].as_str().unwrap_or_default());
    let mut body = format!("<h1>{}</h1>", escape(&title));
    if let Some(brand) = audit["brandName"].as_str().filter(|s| !s.is_empty()) {
        let _ = write!(body, "<p>Prepared by {}</p>", escape(brand));
    }
    let _ = write!(body, "<p class=\"score\">Overall score: {}/100</p>", audit["score"]);
    for section in audit["sections"].as_array().into_iter().flatten() {
        let area = match section["area"].as_str().unwrap_or_default() {
            "website" => "Website",
            "reviews" => "Reviews",
            "listings" => "Listings",
            "social" => "Social media",
            "ads" => "Ads",
            "ai-answers" => "AI assistants",
            other => other,
        };
        let _ = write!(body, "<h2>{} <span class=\"score\">{}/100</span></h2>", escape(area), section["score"]);
        for (field, prefix) in [("findings", ""), ("fixes", "<p>What to fix:</p>")] {
            if let Some(items) = section[field].as_array().filter(|items| !items.is_empty()) {
                body.push_str(prefix);
                body.push_str("<ul>");
                for item in items {
                    let _ = write!(body, "<li>{}</li>", escape(item.as_str().unwrap_or_default()));
                }
                body.push_str("</ul>");
            }
        }
    }
    page(200, &title, &body)
}

fn none() -> Answer {
    page(404, "Not found", "<p>This audit is not available.</p>")
}

fn broke() -> Answer {
    Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec())
}

async fn fetch(platform: Platform, request: Incoming) -> Answer {
    let path = request.url.path().strip_prefix(PATH).unwrap_or_default();
    let token = path.strip_suffix('/').unwrap_or(path);
    if !(22..=64).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) {
        return none();
    }
    let found = platform
        .database
        .system(|db| async move {
            one(
                &db,
                "SELECT sub_account_id, account_id, share_host FROM prospect_audits WHERE share_token = $1",
                params![token],
            )
            .await
        })
        .await;
    let audit = match found {
        Ok(Some(row)) => row,
        Ok(None) => return none(),
        Err(_) => return broke(),
    };
    let host = platform
        .seams
        .find::<ProxyTrust>()
        .and_then(|trust| request_origin(&request, &trust))
        .map(|o| o.host)
        .unwrap_or_else(|| js_host(&request.url));
    if audit.str("share_host") != Some(host) {
        return none();
    }
    let principal = Principal::new(PrincipalKind::System, "prospects.audit-page");
    let tenant = TenantContext::new(audit.string("account_id"), audit.str("sub_account_id"), principal, 1);
    let result = platform
        .runtime()
        .run(PAGE, json!({"audit":token}), CallOptions::new(tenant, Surface::Rest))
        .await;
    match result.answered_or(&[ErrorCode::NotFound, ErrorCode::Forbidden]) {
        Ok(Some(audit)) => report(&audit),
        Ok(None) => none(),
        Err(_) => broke(),
    }
}
