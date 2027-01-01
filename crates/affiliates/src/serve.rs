// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::error::ErrorCode;
use madops_base::Platform;
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::identity::request::js_host;
use madops_base::identity::{ProxyTrust, request_origin};
use madops_base::record::{Place, rows, text};
use madops_base::runtime::CallOptions;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use madops_base::url::Url;
use madops_base::user_agent::is_mail_scanner;
use regex::Regex;
use serde_json::{Value, json};

use crate::deps::Deps;
use crate::store::{JOIN_PATH, REF_PATH};
use crate::tools::clicks::CLICK_TOOL;

static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9_-]{22,64}$").expect("token pattern"));
const HEADERS: [(&str, &str); 4] = [("cache-control", "no-store"), ("referrer-policy", "no-referrer"), ("x-robots-tag", "noindex, nofollow"), ("x-content-type-options", "nosniff")];
const NOWHERE: &str = "This link does not lead anywhere.";

fn reply() -> Reply {
    let mut out = Reply::default();
    for (name, value) in HEADERS {
        out.header(name, value);
    }
    out
}

fn page(status: u16, text: &str) -> Answer {
    let title = if status == 404 { "Not found" } else { "No longer available" };
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{title}</title><style>body{{font-family:system-ui,sans-serif;max-width:28rem;margin:3rem auto;padding:0 1rem;line-height:1.5}}</style></head><body><p>{text}</p></body></html>"
    );
    let mut out = reply();
    out.header("content-type", "text/html; charset=utf-8");
    out.header("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'");
    out.body(status, None, body.into_bytes())
}

fn set_param(url: &mut Url, name: &str, value: &str) {
    let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    match pairs.iter().position(|(k, _)| k == name) {
        Some(first) => {
            pairs[first].1 = value.to_owned();
            let mut i = 0;
            pairs.retain(|(k, _)| {
                let keep = k != name || i == first;
                i += 1;
                keep
            });
        }
        None => pairs.push((name.to_owned(), value.to_owned())),
    }
    url.query_pairs_mut().clear().extend_pairs(pairs);
}

pub async fn fetch(platform: Platform, deps: Arc<Deps>, request: Incoming) -> Answer {
    let path = request.url.path().to_owned();
    let via = if path.starts_with(REF_PATH) {
        "ref"
    } else if path.starts_with(JOIN_PATH) {
        "join"
    } else {
        return page(404, NOWHERE);
    };
    let rest = &path[if via == "ref" { REF_PATH.len() } else { JOIN_PATH.len() }..];
    let token = rest.strip_suffix('/').unwrap_or(rest).to_owned();
    if !TOKEN.is_match(&token) {
        return page(404, NOWHERE);
    }
    let lookup = token.clone();
    let found = platform
        .database
        .system(|db| async move { rows(&db, "SELECT sub_account_id, account_id, id FROM affiliates WHERE ref_token = $1 AND deleted_at IS NULL", &[text(lookup)]).await })
        .await;
    let found = match found {
        Ok(found) => found,
        Err(error) => return failed(&error.to_string()),
    };
    let Some(affiliate) = found.first() else { return page(404, NOWHERE) };
    let place = Place { sub_account_id: affiliate.string("sub_account_id"), account_id: affiliate.string("account_id") };
    let trust = platform.seams.find::<ProxyTrust>();
    let origin = trust.as_deref().and_then(|t| request_origin(&request, t));
    let host = origin.as_ref().map_or_else(|| js_host(&request.url), |o| o.host.clone());
    let link_host = Url::parse(&deps.origin(&place).await).map(|u| js_host(&u)).unwrap_or_default();
    if host != link_host {
        return page(404, NOWHERE);
    }
    let agent = request.header("user-agent").unwrap_or_default();
    let tenant = TenantContext::new(place.account_id.clone(), Some(place.sub_account_id.clone()), Principal::new(PrincipalKind::System, "affiliates.service"), 1);
    let mut call = CallOptions::new(tenant, Surface::Rest);
    call.client_address = origin.and_then(|o| o.client_address);
    let result = platform.runtime().run(CLICK_TOOL, json!({ "affiliateId": affiliate.string("id"), "via": via, "scanner": is_mail_scanner(&agent) }), call).await;
    let data = match result.answered_or(&[ErrorCode::NotFound, ErrorCode::Forbidden]) {
        Ok(Some(data)) => data,
        Ok(None) => return page(404, NOWHERE),
        Err(error) => return failed(&error.to_string()),
    };
    let live = data.get("live").and_then(Value::as_bool).unwrap_or(false);
    let Some(landing) = data.get("landingUrl").and_then(Value::as_str) else {
        return if live { page(404, "This link does not lead anywhere yet.") } else { page(410, "This link is no longer available.") };
    };
    let Ok(mut to) = Url::parse(landing) else { return failed("the landing page is not a URL") };
    set_param(&mut to, if via == "ref" { "ref" } else { "recruiter" }, &token);
    let mut out = reply();
    out.header("location", to.to_string());
    out.empty(302)
}

fn failed(message: &str) -> Answer {
    eprintln!("{message}");
    Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec())
}
