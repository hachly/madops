// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::js::date_read;
use madops_base::json::{iso_ms, js_number, stringify};
use madops_base::seams::code_runtime::{AddressFetch, FetchAnswer, ReachError, tenant_address_fetch_within};
use madops_base::shared::postal_address::country_code;
use madops_base::shared::wall_clock::offset_at;
use serde_json::{Map, Value};

use super::port::SourceError;
use crate::util::js_trim;

#[derive(Default)]
pub struct Ask {
    pub method: Option<&'static str>,
    pub query: Vec<(String, Option<String>)>,
    pub json: Option<Value>,
    pub headers: Vec<(String, String)>,
}

fn retry_after(headers: &[(String, String)]) -> i64 {
    let given = headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("retry-after")).map_or("", |(_, value)| value.as_str());
    let trimmed = js_trim(given);
    let seconds = if trimmed.is_empty() { 0.0 } else { trimmed.parse::<f64>().unwrap_or(f64::NAN) };
    if seconds.is_finite() && seconds > 0.0 { (seconds * 1000.0).clamp(1000.0, 3_600_000.0) as i64 } else { 60_000 }
}

fn form_encode(pairs: &[(String, String)]) -> String {
    let byte = |b: u8| -> String {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        }
    };
    pairs.iter().map(|(k, v)| format!("{}={}", k.bytes().map(byte).collect::<String>(), v.bytes().map(byte).collect::<String>())).collect::<Vec<_>>().join("&")
}

fn path_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = rest.find('/').map_or("/", |at| &rest[at..]);
    path.split(['?', '#']).next().unwrap_or("/")
}

pub async fn ask_json(platform: &Platform, base: &str, path: &str, token: &str, ask: Ask) -> Result<Value, SourceError> {
    let answer = ask_file(platform, base, path, token, ask, 16 * 1024 * 1024, 30_000).await?;
    serde_json::from_slice::<Value>(&answer.body).map_err(|_| SourceError::unavailable("The source answered something that is not JSON; it is asked again later."))
}

pub async fn ask_file(platform: &Platform, base: &str, path: &str, token: &str, ask: Ask, bytes: usize, timeout_ms: u64) -> Result<FetchAnswer, SourceError> {
    let mut url = if path.starts_with("http://") || path.starts_with("https://") { path.to_owned() } else { format!("{}{path}", base.trim_end_matches('/')) };
    let mut query: Vec<(String, String)> = Vec::new();
    for (name, value) in ask.query {
        if let Some(value) = value {
            match query.iter_mut().find(|(n, _)| *n == name) {
                Some(found) => found.1 = value,
                None => query.push((name, value)),
            }
        }
    }
    if !query.is_empty() {
        url = format!("{url}?{}", form_encode(&query));
    }
    let mut headers: Vec<(String, String)> = vec![("Accept".into(), "application/json".into()), ("Authorization".into(), format!("Bearer {token}"))];
    for (name, value) in ask.headers {
        match headers.iter_mut().find(|(n, _)| *n == name) {
            Some(found) => found.1 = value,
            None => headers.push((name, value)),
        }
    }
    let mut body: Option<Vec<u8>> = None;
    if let Some(json) = &ask.json {
        headers.push(("Content-Type".into(), "application/json".into()));
        body = Some(stringify(json).into_bytes());
    }
    let init = AddressFetch { method: Some(ask.method.unwrap_or("GET").to_owned()), headers, body, stopped: None };
    let response = match tenant_address_fetch_within(&platform.seams, &url, init, timeout_ms, bytes).await {
        Ok(response) => response,
        Err(ReachError::Refused(refused)) => return Err(SourceError::Other(Error::other(refused.message))),
        Err(error) => return Err(SourceError::unavailable(format!("The source could not be reached: {}.", error.message()))),
    };
    if response.status == 401 || response.status == 403 {
        if response.status == 401 {
            return Err(SourceError::Refusal("The source no longer accepts this key.".into()));
        }
        let said = serde_json::from_slice::<Value>(&response.body).unwrap_or(Value::Null);
        let scopes: Vec<String> = arr(said.get("errors")).iter().flat_map(|e| arr(obj(Some(e)).get("context").and_then(|c| c.get("requiredGranularScopes")))).filter_map(|scope| str_of(Some(&scope))).collect();
        return Err(SourceError::Lacks(if scopes.is_empty() { path_of(&url).to_owned() } else { scopes.join(", ") }));
    }
    if response.status == 429 || response.status >= 500 {
        return Err(SourceError::Unavailable { message: format!("The source answered {}; it is asked again later.", response.status), retry_after_ms: retry_after(&response.headers) });
    }
    if !(200..300).contains(&response.status) {
        let text = String::from_utf8_lossy(&response.body);
        let cut = String::from_utf16_lossy(&text.encode_utf16().take(300).collect::<Vec<u16>>());
        return Err(SourceError::Other(Error::other(format!("The source answered {} for {}: {cut}", response.status, path_of(&url)))));
    }
    Ok(response)
}

pub fn obj(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

pub fn arr(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

pub fn str_of(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()).map(js_number),
        Some(Value::String(s)) => {
            let t = js_trim(s);
            if t.is_empty() { None } else { Some(t.to_owned()) }
        }
        _ => None,
    }
}

pub fn num(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        Some(Value::String(s)) if !js_trim(s).is_empty() => js_trim(s).parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

pub fn instant(value: Option<&Value>, zone: &str) -> Option<String> {
    if let Some(Value::Number(n)) = value {
        return n.as_f64().filter(|f| f.is_finite()).map(|ms| iso_ms(ms as i64));
    }
    let t = str_of(value)?;
    if t.len() >= 12 && t.bytes().all(|b| b.is_ascii_digit()) {
        return t.parse::<f64>().ok().map(|ms| iso_ms(ms as i64));
    }
    let (at, zoned) = date_read(&t)?;
    Some(iso_ms(if zoned && t.len() > 10 { at } else { at - offset_at(at - offset_at(at, zone), zone) }))
}

pub fn day(value: Option<&Value>) -> Option<String> {
    let t = str_of(value);
    if let Some(t) = &t {
        let b = t.as_bytes();
        if b.len() == 10 && b[4] == b'-' && b[7] == b'-' && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit()) {
            return Some(t.clone());
        }
    }
    instant(value, "UTC").map(|i| i.chars().take(10).collect()).or(t)
}

pub fn country(value: Option<&Value>) -> Option<String> {
    str_of(value).map(|given| country_code(&given).unwrap_or(given))
}

pub fn written(text: &str) -> Result<String, SourceError> {
    if text.contains("</") || text.contains("<br") { plain_text(text) } else { Ok(text.to_owned()) }
}

const SHARED_SITES: [&str; 11] = ["facebook.com", "fb.com", "instagram.com", "linkedin.com", "x.com", "twitter.com", "youtube.com", "tiktok.com", "yelp.com", "google.com", "linktr.ee"];

pub fn domain(value: Option<&Value>) -> Result<Option<String>, String> {
    let Some(given) = str_of(value) else { return Ok(None) };
    let lower = given.to_lowercase();
    let rest = lower.split_once("://").map_or(&*lower, |(_, rest)| rest);
    let (host, page) = rest.split_at(rest.find(['/', '?', '#', ':']).unwrap_or(rest.len()));
    let host = host.strip_prefix("www.").unwrap_or(host);
    let shared = page.len() > 1 && SHARED_SITES.iter().any(|site| host.strip_suffix(site).is_some_and(|before| before.is_empty() || before.ends_with('.')));
    if shared { Err(given) } else { Ok(Some(host.to_owned()).filter(|h| !h.is_empty())) }
}

pub fn plain_text(html: &str) -> Result<String, SourceError> {
    madops_base::shared::html_text::plain_text(html).map_err(|error| SourceError::Other(Error::other(error.to_string())))
}
