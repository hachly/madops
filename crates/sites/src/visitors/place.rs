// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::Ctx;
use madops_base::shared::js;
use madops_base::shared::network::{IpAddress, is_ip_address, parse_cidr};
use madops_base::user_agent::{is_bot, parse_agent};
use regex::Regex;
use serde_json::{Value, json};

use crate::url::{WebUrl, form_encode, parse};

#[derive(Clone, Debug)]
pub struct VisitorPlace {
    pub address: Option<String>,
    pub country: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
    pub device: &'static str,
    pub browser: String,
    pub crawler: bool,
}

pub fn clip(text: Option<&str>, max: i64) -> Option<String> {
    let t = js::trim(text.unwrap_or(""));
    if t.is_empty() { None } else { Some(js::slice(t, 0, Some(max))) }
}

pub fn visitor_place(ctx: &Ctx) -> VisitorPlace {
    let place = ctx.client_place.as_ref();
    let agent = ctx.client_agent.as_deref().unwrap_or("");
    let parsed = parse_agent(agent);
    let device = match parsed.platform {
        Some(kind @ ("mobile" | "tablet" | "desktop")) => kind,
        _ => "other",
    };
    VisitorPlace {
        address: ctx.client_address.clone(),
        country: clip(place.and_then(|p| p.country.as_deref()), 2).map(|c| c.to_uppercase()),
        region: clip(place.and_then(|p| p.region.as_deref()), 100),
        city: clip(place.and_then(|p| p.city.as_deref()), 100),
        device,
        browser: clip(parsed.browser.as_deref(), 60).unwrap_or_else(|| "Other".to_owned()),
        crawler: !agent.is_empty() && is_bot(agent),
    }
}

pub fn valid_network(entry: &str) -> bool {
    let text = js::trim(entry);
    if text.contains('/') {
        return parse_cidr(text).is_some();
    }
    is_ip_address(text)
}

pub fn in_networks(address: Option<&str>, networks: &[String]) -> bool {
    let Some(address) = address else { return false };
    if networks.is_empty() || !is_ip_address(address) {
        return false;
    }
    let Some(ip) = IpAddress::process(address) else { return false };
    for entry in networks {
        let found = if entry.contains('/') {
            parse_cidr(js::trim(entry))
        } else {
            IpAddress::parse(js::trim(entry)).map(|range| (range, if entry.contains(':') { 128 } else { 32 }))
        };
        if let Some((range, bits)) = found
            && range.kind() == ip.kind()
            && ip.matches(&range, bits)
        {
            return true;
        }
    }
    false
}

static SEARCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|\.)(google|bing|duckduckgo|yahoo|baidu|yandex|ecosia|qwant|startpage|brave)\.").expect("search"));
static SOCIAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|\.)(facebook|fb|instagram|t\.co|twitter|x\.com|linkedin|lnkd|tiktok|youtube|pinterest|reddit|threads)(?-u:\b)").expect("social"));
static PAID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(cpc|ppc|paid|paidsearch|paid-search|paid_social|paid-social|display|cpm|ads?|banner|retargeting)$").expect("paid"));
static MAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new("mail|newsletter").expect("mail"));

pub const CLICK_KINDS: [&str; 4] = ["gclid", "fbclid", "msclkid", "ttclid"];
pub const CLICK_KEPT_MS: i64 = 90 * 86_400_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Click {
    pub id: String,
    pub kind: &'static str,
}

impl Click {
    pub fn to_json(&self) -> Value {
        json!({ "id": self.id, "kind": self.kind })
    }
}

pub fn click_in(url: &WebUrl) -> Option<Click> {
    for kind in CLICK_KINDS {
        let id = url.param(kind).map(js::trim).unwrap_or("");
        if !id.is_empty() && js::len16(id) <= 500 {
            return Some(Click { id: id.to_owned(), kind });
        }
    }
    None
}

pub fn click_of(url: Option<&str>) -> Option<Click> {
    match url {
        None => None,
        Some(text) => click_in(&parse(text)?),
    }
}

pub struct Source {
    pub source: String,
    pub campaign: Option<String>,
    pub referrer_host: Option<String>,
}

pub fn source_of(page_url: &WebUrl, referrer: Option<&str>) -> Source {
    let tag = |name: &str| clip(page_url.param(name), 200).map(|t| t.to_lowercase());
    let given = clip(page_url.param("utm_source"), 200);
    let utm_source = given.as_ref().map(|g| g.to_lowercase());
    let medium = tag("utm_medium");
    let campaign = clip(page_url.param("utm_campaign"), 200);
    let mut referrer_host = match referrer.filter(|r| !r.is_empty()) {
        Some(text) => parse(text).map(|u| u.hostname.to_lowercase()),
        None => None,
    };
    if referrer_host.as_deref() == Some(page_url.hostname.to_lowercase().as_str()) {
        referrer_host = None;
    }
    let source = if medium.as_deref() == Some("email") || utm_source.as_deref().is_some_and(|s| MAIL.is_match(s)) {
        "email".to_owned()
    } else if medium.as_deref() == Some("social") || utm_source.as_deref().is_some_and(|s| SOCIAL.is_match(&format!("{s}."))) {
        "social".to_owned()
    } else if let Some(given) = &given {
        given.clone()
    } else if medium.as_deref().is_some_and(|m| PAID.is_match(m)) || CLICK_KINDS.iter().any(|kind| page_url.param(kind).is_some()) {
        "paid ads".to_owned()
    } else if referrer_host.as_deref().is_some_and(|h| SEARCH.is_match(h)) {
        "search".to_owned()
    } else if referrer_host.as_deref().is_some_and(|h| SOCIAL.is_match(h)) {
        "social".to_owned()
    } else if referrer_host.is_some() {
        "referral".to_owned()
    } else {
        "direct".to_owned()
    };
    Source { source: js::slice(&source, 0, Some(100)), campaign, referrer_host }
}

pub fn campaign_of(page_url: Option<&str>, referrer: Option<&str>) -> Option<Value> {
    let url = parse(page_url?)?;
    let value = |name: &str| clip(url.param(name), 200);
    let utm = json!({
        "source": value("utm_source"),
        "medium": value("utm_medium"),
        "campaign": value("utm_campaign"),
        "term": value("utm_term"),
        "content": value("utm_content"),
    });
    if utm.as_object().is_some_and(|o| o.values().all(Value::is_null)) && click_in(&url).is_none() {
        return None;
    }
    Some(json!({ "source": source_of(&url, referrer).source, "utm": utm }))
}

pub fn page_only(page_url: Option<&str>) -> Option<String> {
    let text = page_url.filter(|t| !t.is_empty())?;
    let url = parse(text)?;
    (url.protocol == "https:" || url.protocol == "http:").then(|| format!("{}{}", url.origin, url.pathname))
}

const CAMPAIGN_PARAMS: [&str; 10] = ["utm_source", "utm_medium", "utm_campaign", "utm_term", "utm_content", "gclid", "fbclid", "msclkid", "ttclid", "ps-split"];

pub fn campaign_page(page_url: Option<&str>) -> Option<String> {
    let page = page_only(page_url)?;
    let url = parse(page_url?)?;
    let kept: Vec<(String, String)> = url.params.iter().filter(|(name, _)| CAMPAIGN_PARAMS.contains(&name.as_str())).cloned().collect();
    let query = form_encode(&kept);
    Some(if query.is_empty() { page } else { format!("{page}?{query}") })
}
