// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::error::{Error, ErrorCode};
use madops_base::front::{Answer, Incoming, Reply, routes::routes};
use madops_base::identity::{
    ProxyTrust, crypto::same_bytes, edge_place, request::js_host, request_origin,
};
use madops_base::js::node_base64;
use madops_base::params;
use madops_base::record::{Place, one};
use madops_base::runtime::CallOptions;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    ContactKey,
    links::mac,
    store::{CARD_PATH, CLICK_PATH, SCAN_PATH, host_now, valid_code},
};

const GONE_PATH: &str = "/gone/";

fn opener(agent: &str) -> (bool, &'static str) {
    if madops_base::user_agent::is_mail_scanner(agent) {
        return (true, "other");
    }
    let ua = agent.to_ascii_lowercase();
    let any = |names: &[&str]| names.iter().any(|name| ua.contains(name));
    let device = if any(&["ipad", "tablet", "kindle", "silk", "playbook"])
        || ua
            .rsplit_once("android")
            .is_some_and(|(_, s)| !s.contains("mobile"))
    {
        "tablet"
    } else if any(&[
        "mobi",
        "iphone",
        "ipod",
        "android",
        "windows phone",
        "blackberry",
        "opera mini",
    ]) {
        "mobile"
    } else if any(&["windows", "macintosh", "mac os x", "x11", "linux", "cros"]) {
        "desktop"
    } else {
        "other"
    };
    (false, device)
}

fn contact_of(key: &ContactKey, link: &str, given: &str) -> Option<String> {
    if !(30..=40).contains(&given.len())
        || !given
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return None;
    }
    let bytes = node_base64(given);
    if bytes.len() != 25 {
        return None;
    }
    let id = Uuid::from_slice(&bytes[..16]).ok()?.to_string();
    same_bytes(&mac(key, link, &id), &bytes[16..]).then_some(id)
}

fn headers() -> Reply {
    let mut reply = Reply::default();
    reply.header("cache-control", "no-store");
    reply.header("referrer-policy", "no-referrer");
    reply.header("x-robots-tag", "noindex, nofollow");
    reply.header("x-content-type-options", "nosniff");
    reply
}

fn escape(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        if matches!(c, '&' | '<' | '>' | '"' | '\'') {
            out.push_str(&format!("&#{};", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

fn page(status: u16, title: &str, body: &str) -> Answer {
    let mut reply = headers();
    reply.header(
        "content-security-policy",
        "default-src 'none'; style-src 'unsafe-inline'",
    );
    let html = format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{}</title><style>body{{font-family:system-ui,sans-serif;max-width:28rem;margin:3rem auto;padding:0 1rem;line-height:1.5}}a{{color:inherit}}</style></head><body><!--email_off-->{body}<!--/email_off--></body></html>"#,
        escape(title)
    );
    reply.body(status, Some("text/html; charset=utf-8"), html.into_bytes())
}

fn missing() -> Answer {
    page(404, "Not found", "<p>This link does not lead anywhere.</p>")
}

fn card_page(shown: &Value, vcf_url: &str) -> Answer {
    let mut html = String::new();
    for field in ["name", "title", "phone", "email", "website", "address"] {
        let Some(text) = shown[field].as_str() else {
            continue;
        };
        let value = escape(text);
        html.push_str(&match field {
            "name" => format!("<h1>{value}</h1>"),
            "phone" => format!(r#"<p><a href="tel:{value}">{value}</a></p>"#),
            "email" => format!(r#"<p><a href="mailto:{value}">{value}</a></p>"#),
            "website" => format!(r#"<p><a href="{value}" rel="noopener nofollow">{value}</a></p>"#),
            _ => format!("<p>{value}</p>"),
        });
    }
    html.push_str(&format!(
        r#"<p><a href="{}">Save contact</a></p>"#,
        escape(vcf_url)
    ));
    page(
        200,
        shown["name"].as_str().unwrap_or("Business card"),
        &html,
    )
}

fn card_response(out: &Value, host: &str, code: &str, vcf: bool) -> Answer {
    if out["live"] != true {
        return page(
            410,
            "No longer available",
            "<p>This card is no longer available.</p>",
        );
    }
    let shown = &out["shown"];
    if !vcf {
        return card_page(shown, &format!("https://{host}{CARD_PATH}{code}.vcf"));
    }
    let file: String = shown["name"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-'))
        .collect();
    let file = if file.trim().is_empty() {
        "contact"
    } else {
        file.trim()
    };
    let mut reply = headers();
    reply.header(
        "content-disposition",
        format!("attachment; filename=\"{file}.vcf\""),
    );
    reply.body(
        200,
        Some("text/vcard; charset=utf-8"),
        out["vcard"]
            .as_str()
            .unwrap_or_default()
            .as_bytes()
            .to_vec(),
    )
}

async fn serve(platform: Platform, request: Incoming) -> Result<Answer, Error> {
    let path = request.url.path();
    if path.starts_with(GONE_PATH) {
        return Ok(page(
            410,
            "No longer available",
            "<p>This link is no longer available.</p>",
        ));
    }
    let card = path.strip_prefix(CARD_PATH);
    let vcf = card.is_some_and(|s| s.ends_with(".vcf"));
    let via = if path.starts_with(SCAN_PATH) {
        "scan"
    } else {
        "click"
    };
    let (code, given) = if let Some(rest) = card {
        (
            rest.strip_suffix(".vcf")
                .or_else(|| rest.strip_suffix('/'))
                .unwrap_or(rest),
            "",
        )
    } else if let Some(rest) = path
        .strip_prefix(SCAN_PATH)
        .or_else(|| path.strip_prefix(CLICK_PATH))
    {
        let mut parts = rest.split('/');
        (
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
        )
    } else {
        return Ok(missing());
    };
    if !valid_code(code) {
        return Ok(missing());
    }
    let trust = platform.seams.find::<ProxyTrust>().unwrap_or_default();
    let origin = request_origin(&request, &trust);
    let host = origin
        .as_ref()
        .map(|o| o.host.clone())
        .unwrap_or_else(|| js_host(&request.url));
    let link = platform
        .database
        .system(|db| async move {
            one(
                &db,
                "SELECT sub_account_id, account_id, id, host, kind FROM links WHERE code = $1",
                params![code],
            )
            .await
        })
        .await?;
    let Some(link) = link else {
        return Ok(missing());
    };
    let place = Place::new(link.string("sub_account_id"), link.string("account_id"));
    if host != link.string("host") && host != host_now(&platform.seams, &place).await? {
        return Ok(missing());
    }
    let tenant = TenantContext::new(
        place.account_id,
        Some(place.sub_account_id),
        Principal::new(PrincipalKind::System, "links.service"),
        1,
    );
    let mut options = CallOptions::new(tenant, Surface::Rest);
    options.client_address = origin.and_then(|o| o.client_address);
    let (scanner, device) = opener(&request.header("user-agent").unwrap_or_default());
    let id = link.string("id");
    if card.is_some() {
        if link.value("kind") != "card" {
            return Ok(missing());
        }
        let input = json!({"linkId":id,"as":if vcf {"vcf"} else {"page"},"scanner":scanner,"device":device});
        let result = platform
            .runtime()
            .run("links.cards.open", input, options)
            .await;
        return Ok(result
            .answered_or(&[ErrorCode::NotFound, ErrorCode::Forbidden])?
            .map_or_else(missing, |out| card_response(&out, &host, code, vcf)));
    }
    let from = edge_place(&request, &trust);
    let contact = if via == "click" && !given.is_empty() {
        platform
            .seams
            .find::<ContactKey>()
            .and_then(|key| contact_of(&key, &id, given))
    } else {
        None
    };
    let input = json!({"linkId":id,"via":via,"scanner":scanner,"device":device,"country":from.country,"region":from.region,"city":from.city,"contactId":contact});
    let result = platform
        .runtime()
        .run("links.hits.record", input, options)
        .await;
    let Some(data) = result.answered_or(&[ErrorCode::NotFound, ErrorCode::Forbidden])? else {
        return Ok(missing());
    };
    let mut reply = headers();
    reply.header(
        "location",
        data["target"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("https://{host}{GONE_PATH}{code}")),
    );
    Ok(reply.empty(302))
}

pub fn public_routes(platform: &Platform) -> axum::Router {
    let mut table = routes(platform);
    for prefix in [CLICK_PATH, SCAN_PATH, CARD_PATH, GONE_PATH] {
        let p = platform.clone();
        table = table.get(&format!("{prefix}*"), move |request| {
            let p = p.clone();
            async move {
                serve(p, request)
                    .await
                    .unwrap_or_else(|_| Reply::default().empty(500))
            }
        });
    }
    table.done()
}
