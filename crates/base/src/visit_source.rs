// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};
use url::Url;

use crate::shared::{escape_html, html_text::decoded, js};

static SEARCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|\.)(google|bing|duckduckgo|yahoo|baidu|yandex|ecosia|qwant|startpage|brave)\.").expect("search"));
static SOCIAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|\.)(facebook|fb|instagram|t\.co|twitter|x\.com|linkedin|lnkd|tiktok|youtube|pinterest|reddit|threads)(?-u:\b)").expect("social"));
static PAID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(cpc|ppc|paid|paidsearch|paid-search|paid_social|paid-social|display|cpm|ads?|banner|retargeting)$").expect("paid"));
static MAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new("mail|newsletter").expect("mail"));

static LINK_IN_HTML: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(<a\b(?:=\s*"[^"]*"|=\s*'[^']*'|[^>])*?(?:[\s/]|=\s*"[^"]*"|=\s*'[^']*')href\s*=\s*)("https?://[^"]+|'https?://[^']+|https?://[^\s>]+)"#).expect("html link"));
static LINK_IN_TEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"()(https?://[^\s<>"'()]*[^\s<>"'().,;:!?])"#).expect("text link"));
static CAMPAIGN_TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[?&]utm_source=email&utm_medium=email&utm_campaign=[^&#]*&utm_id=[0-9a-f-]{36}").expect("campaign tags"));

pub const CLICK_KINDS: [&str; 4] = ["gclid", "fbclid", "msclkid", "ttclid"];
pub const WAYS: [&str; 10] = ["visit", "form", "calendar", "call", "chat", "message", "payment", "manual", "api", "import"];

pub struct Source {
    pub source: String,
    pub campaign: Option<String>,
    pub referrer_host: Option<String>,
}

pub fn source_of(page: &str, referrer: Option<&str>) -> Source {
    let page = Url::parse(page).ok();
    let host = |url: &Url| url.host_str().unwrap_or_default().to_lowercase();
    let param = |name: &str| page.as_ref()?.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    let clip = |name: &str| param(name).map(|v| js::slice(js::trim(&v), 0, Some(200))).filter(|v| !v.is_empty());
    let given = clip("utm_source");
    let medium = clip("utm_medium").map(|m| m.to_lowercase());
    let referrer_host = referrer.and_then(|r| Url::parse(r).ok()).map(|r| host(&r)).filter(|h| page.as_ref().map(host).as_ref() != Some(h));
    let utm_source = given.as_ref().map(|g| g.to_lowercase());
    let social = utm_source.as_deref().is_some_and(|s| SOCIAL.is_match(&format!("{s}.")));
    let paid = medium.as_deref().is_some_and(|m| PAID.is_match(m));
    let source = if medium.as_deref() == Some("email") || utm_source.as_deref().is_some_and(|s| MAIL.is_match(s)) {
        "email".to_owned()
    } else if paid && (social || given.is_none()) {
        "paid ads".to_owned()
    } else if social || medium.as_deref() == Some("social") {
        "social".to_owned()
    } else if let Some(given) = given {
        given
    } else if CLICK_KINDS.iter().any(|kind| *kind != "fbclid" && param(kind).is_some()) {
        "paid ads".to_owned()
    } else if referrer_host.as_deref().is_some_and(|h| SEARCH.is_match(h)) {
        "search".to_owned()
    } else if param("fbclid").is_some() || referrer_host.as_deref().is_some_and(|h| SOCIAL.is_match(h)) {
        "social".to_owned()
    } else if referrer_host.is_some() {
        "referral".to_owned()
    } else {
        "direct".to_owned()
    };
    Source { source: js::slice(&source, 0, Some(100)), campaign: clip("utm_campaign"), referrer_host }
}

pub fn came_from(page: &str, referrer: Option<&str>) -> Value {
    let url = Url::parse(page).ok();
    let given = |name: &str| url.as_ref()?.query_pairs().find(|(key, _)| key == name).map(|(_, value)| js::slice(js::trim(&value), 0, Some(200))).filter(|v| !v.is_empty());
    let found = source_of(page, referrer);
    let affiliate = given("ref").is_some() && given("utm_source").is_none();
    json!({
        "page": url.as_ref().map(|u| format!("{}{}", u.origin().ascii_serialization(), u.path())),
        "source": if affiliate { "affiliate" } else { &found.source },
        "utm": { "source": given("utm_source"), "medium": given("utm_medium"), "campaign": given("utm_campaign"), "term": given("utm_term"), "content": given("utm_content") },
        "campaignId": given("utm_id").filter(|id| uuid::Uuid::try_parse(id).is_ok()),
        "click": CLICK_KINDS.iter().find(|kind| given(kind).is_some()),
        "ref": given("ref"),
    })
}

pub fn campaign_links(body: &str, html: bool, name: &str, id: &str) -> String {
    let and = if html { "&amp;" } else { "&" };
    let name: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
    let tags = ["utm_source=email", "utm_medium=email", &format!("utm_campaign={name}"), &format!("utm_id={id}")].join(and);
    let links = if html { &LINK_IN_HTML } else { &LINK_IN_TEXT };
    links
        .replace_all(body, |found: &regex::Captures<'_>| {
            let at = found.get(1).map_or(0, |before| before.len());
            let bare = html && !found[0][at..].starts_with(['"', '\'']);
            let (before, link) = found[0].split_at(at + usize::from(html && !bare));
            let quote = if bare { "\"" } else { "" };
            let link = if html { decoded(link) } else { link.to_owned() };
            if link.contains("utm_") {
                return found[0].to_owned();
            }
            let link = js::trim(&link);
            let (address, part) = link.find('#').map_or((link, ""), |at| link.split_at(at));
            let written = |part: &str| if html { escape_html(part) } else { part.to_owned() };
            format!("{before}{quote}{}{}{tags}{}{quote}", written(address), if address.contains('?') { and } else { "?" }, written(part))
        })
        .into_owned()
}

pub fn without_campaign(link: &str) -> String {
    CAMPAIGN_TAGS.replace(link, "").into_owned()
}

pub fn arrived(came: Option<&Value>) -> Map<String, Value> {
    let given = |key: &str| came.and_then(|c| c[key].as_str());
    let url = |text: Option<&str>| text.and_then(|t| Url::parse(t).ok()).filter(|u| matches!(u.scheme(), "http" | "https"));
    let Some(at) = url(given("page")) else { return Map::new() };
    let param = |name: &str, max: i64| at.query_pairs().find(|(key, _)| key == name).map(|(_, v)| js::slice(js::trim(&v), 0, Some(max))).filter(|v| !v.is_empty());
    let bare = |u: &Url| js::slice(&format!("{}{}", u.origin().ascii_serialization(), u.path()), 0, Some(2000));
    let click = CLICK_KINDS.iter().find_map(|kind| param(kind, 501).filter(|id| js::len16(id) <= 500).map(|id| (id, *kind)));
    let mut out = Map::new();
    for (name, value) in [("source", "utm_source"), ("medium", "utm_medium"), ("campaign", "utm_campaign"), ("term", "utm_term"), ("content", "utm_content"), ("adId", "utm_id")] {
        out.insert(name.into(), json!(param(value, 200)));
    }
    out.insert("page".into(), json!(bare(&at)));
    out.insert("referrer".into(), json!(url(given("referrer")).as_ref().map(bare)));
    out.insert("clickId".into(), json!(click.as_ref().map(|(id, _)| id)));
    out.insert("clickKind".into(), json!(click.map(|(_, kind)| kind)));
    out
}

pub fn tagged(link: &str, tags: &[(&str, &str)]) -> String {
    match Url::parse(link) {
        Ok(mut url) if matches!(url.scheme(), "http" | "https") && !url.query_pairs().any(|(key, _)| key.starts_with("utm_")) => {
            url.query_pairs_mut().extend_pairs(tags);
            url.into()
        }
        _ => link.to_owned(),
    }
}
