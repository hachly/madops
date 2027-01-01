// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::shared::js;
use madops_base::shared::network::{IpAddress, is_ip_address, parse_cidr};
use madops_base::user_agent::{is_bot, parse_agent};
pub use madops_base::visit_source::{CLICK_KINDS, source_of};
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
    Some(json!({ "source": source_of(&url.href, referrer).source, "utm": utm, "adId": value("utm_id") }))
}

pub fn page_only(page_url: Option<&str>) -> Option<String> {
    let text = page_url.filter(|t| !t.is_empty())?;
    let url = parse(text)?;
    (url.protocol == "https:" || url.protocol == "http:").then(|| format!("{}{}", url.origin, url.pathname))
}

const CAMPAIGN_PARAMS: [&str; 11] = ["utm_id", "utm_source", "utm_medium", "utm_campaign", "utm_term", "utm_content", "gclid", "fbclid", "msclkid", "ttclid", "ps-split"];

pub fn campaign_page(page_url: Option<&str>) -> Option<String> {
    let page = page_only(page_url)?;
    let url = parse(page_url?)?;
    let kept: Vec<(String, String)> = url.params.iter().filter(|(name, _)| CAMPAIGN_PARAMS.contains(&name.as_str())).cloned().collect();
    let query = form_encode(&kept);
    Some(if query.is_empty() { page } else { format!("{page}?{query}") })
}
