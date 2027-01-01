// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::identity::APP_HOST_ORDER;
use madops_base::params;
use madops_base::record::Place;
use madops_base::shared::words::by_english;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::chat_design::{CHAT_TYPES, design_of};
use crate::visitors::site::{TRACKING_PREFIX, page_language};

static SITE_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]{8,40}$").unwrap_or_else(|_| unreachable!()));
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https://(wa\.me|m\.me|ig\.me)/").unwrap_or_else(|_| unreachable!()));

fn link_of(links: &Value, name: &str) -> Value {
    match links.get(name).and_then(Value::as_str) {
        Some(value) if LINK.is_match(value) => json!(value),
        _ => Value::Null,
    }
}

pub fn speak(out: &mut Map<String, Value>, language: &str, area: &str) {
    let words = by_english(language, area);
    if !words.is_empty() {
        out.insert("language".into(), json!(language));
        out.insert("words".into(), Value::Object(words));
    }
}

pub async fn api_for(db: &Db, scheme: &str, key: &str, host: Option<&str>, page: Option<&str>) -> Result<Option<Map<String, Value>>, Error> {
    if key.is_empty() || key.encode_utf16().count() > 200 {
        return Ok(None);
    }
    let tracking = key.starts_with(TRACKING_PREFIX);
    let widget = !tracking && !SITE_KEY.is_match(key);
    let owner = if tracking {
        "SELECT sub_account_id, account_id, NULL::jsonb AS design, NULL::jsonb AS facts FROM sites_tracking WHERE install_key = $1 AND deleted_at IS NULL"
    } else if !widget {
        "SELECT sub_account_id, account_id, NULL::jsonb AS design, NULL::jsonb AS facts FROM sites_projects WHERE site_key = $1 AND live IS NOT NULL AND deleted_at IS NULL AND purged_at IS NULL"
    } else {
        "SELECT sub_account_id, account_id, state->'design' AS design, jsonb_build_object('type', state->'type', 'links', state->'links') AS facts FROM sites_chat_widgets WHERE widget_key = $1"
    };
    let sql = format!(
        "SELECT h.host, o.sub_account_id::text AS sub_account_id, o.account_id::text AS account_id, o.design, o.facts, b.name AS brand, s.name AS business FROM ({owner}) o
       JOIN public.sub_accounts s ON s.id = o.sub_account_id AND s.account_id = o.account_id AND s.deleted_at IS NULL
       JOIN public.brands b ON b.account_id = s.account_id AND b.id = s.brand_id
       JOIN identity.hosts h ON h.account_id = s.account_id AND h.brand_id = s.brand_id AND h.kind = 'app' AND h.removed_at IS NULL
      WHERE tenancy.sub_account_live(o.account_id, o.sub_account_id)
      ORDER BY h.host = $2 DESC, {APP_HOST_ORDER} LIMIT 1"
    );
    let found = db.query(&sql, params![key, host.unwrap_or("")]).await?;
    let Some(found) = found.first() else { return Ok(None) };
    let api = format!("{scheme}://{}", found.string("host"));
    let mut out = Map::new();
    out.insert("api".into(), json!(api));
    let place = Place::new(found.string("sub_account_id"), found.string("account_id"));
    let language = page_language(db, &place, page.filter(|_| !tracking)).await?;
    speak(&mut out, language, if widget { "chat" } else { "cookies" });
    if !widget {
        return Ok(Some(out));
    }
    let facts = found.value("facts");
    let type_ = facts.get("type").and_then(Value::as_str).filter(|t| CHAT_TYPES.contains(t)).unwrap_or("live");
    let links = facts.get("links").cloned().unwrap_or(Value::Null);
    out.insert("design".into(), Value::Object(design_of(&found.value("design"))));
    out.insert(
        "chat".into(),
        json!({
            "type": type_,
            "links": { "whatsapp": link_of(&links, "whatsapp"), "facebook": link_of(&links, "facebook"), "instagram": link_of(&links, "instagram") },
            "brand": found.string("brand"),
            "business": found.string("business"),
        }),
    );
    Ok(Some(out))
}

pub const CHAT_PREVIEW_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>Chat preview</title>
<style>html,body{height:100%}body{margin:0;font-family:system-ui,sans-serif;background:#fff;color:#98a2b3}main{max-width:960px;margin:0 auto;padding:24px}nav,section,div.row>div{background:#f2f4f7;border-radius:8px}nav{height:40px;margin-bottom:28px}section{height:180px;margin-bottom:24px}div.row{display:flex;gap:16px;margin-bottom:24px}div.row>div{flex:1;height:120px}#inline{display:flex;justify-content:center}</style>
</head><body><main><nav aria-hidden=\"true\"></nav><section aria-hidden=\"true\"></section><div class=\"row\" aria-hidden=\"true\"><div></div><div></div><div></div></div><div id=\"inline\" data-chat-widget=\"preview\"></div></main><script src=\"/_ps/chat.js\" data-preview=\"1\"></script></body></html>";

pub fn chat_test_page(key: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><title>Chat widget test page</title>
<style>html,body{{height:100%}}body{{margin:0;font-family:system-ui,sans-serif;background:#fff;color:#475467}}main{{max-width:720px;margin:0 auto;padding:48px 24px}}h1{{font-size:20px;color:#101828;margin:0 0 8px}}p{{font-size:14px;line-height:20px;margin:0 0 24px}}</style>
</head><body><main><h1>Chat widget test page</h1><p>A message sent here is a real chat in Conversations.</p><div data-chat-widget=\"{key}\"></div></main><script async src=\"/_ps/chat.js\" data-widget-key=\"{key}\"></script></body></html>"
    )
}

pub const TRACK_PATHS: [&str; 2] = ["/_ps/track.js", "/_ps/api"];
