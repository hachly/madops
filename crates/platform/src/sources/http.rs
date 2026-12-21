// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, js_number, stringify};
use madops_base::seams::code_runtime::{AddressFetch, tenant_address_fetch_within};
use serde_json::{Map, Value};

use super::port::SourceError;
use crate::util::js_trim;

#[derive(Default)]
pub struct Ask {
    pub method: Option<&'static str>,
    pub query: Vec<(String, Option<String>)>,
    pub json: Option<Value>,
    pub form: Option<Vec<(String, String)>>,
    pub headers: Vec<(String, String)>,
}

fn retry_after(headers: &[(String, String)]) -> i64 {
    let given = headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("retry-after")).map_or("", |(_, value)| value.as_str());
    let trimmed = js_trim(given);
    let seconds = if trimmed.is_empty() { 0.0 } else { trimmed.parse::<f64>().unwrap_or(f64::NAN) };
    if seconds.is_finite() && seconds > 0.0 { (seconds * 1000.0).clamp(1000.0, 3_600_000.0) as i64 } else { 60_000 }
}

pub fn form_encode(pairs: &[(String, String)]) -> String {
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
    } else if let Some(form) = &ask.form {
        headers.push(("Content-Type".into(), "application/x-www-form-urlencoded".into()));
        body = Some(form_encode(form).into_bytes());
    }
    let init = AddressFetch { method: Some(ask.method.unwrap_or("GET").to_owned()), headers, body, stopped: None };
    let response = match tenant_address_fetch_within(&platform.seams, &url, init, 30_000).await {
        Ok(response) => response,
        Err(error) => return Err(SourceError::unavailable(format!("The source could not be reached: {}.", error.message()))),
    };
    if response.status == 401 || response.status == 403 {
        return Err(SourceError::Refusal(if response.status == 401 { "The source no longer accepts this key.".into() } else { "This key is not allowed to read that; give it read access to it at the source.".into() }));
    }
    if response.status == 429 || response.status >= 500 {
        return Err(SourceError::Unavailable { message: format!("The source answered {}; it is asked again later.", response.status), retry_after_ms: retry_after(&response.headers) });
    }
    if !(200..300).contains(&response.status) {
        let text = String::from_utf8_lossy(&response.body);
        let cut = String::from_utf16_lossy(&text.encode_utf16().take(300).collect::<Vec<u16>>());
        return Err(SourceError::Other(Error::other(format!("The source answered {} for {}: {cut}", response.status, path_of(&url)))));
    }
    serde_json::from_slice::<Value>(&response.body).map_err(|_| SourceError::unavailable("The source answered something that is not JSON; it is asked again later."))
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

pub fn instant(value: Option<&Value>) -> Option<String> {
    if let Some(Value::Number(n)) = value {
        return n.as_f64().filter(|f| f.is_finite()).map(|ms| iso_ms(ms as i64));
    }
    let t = str_of(value)?;
    let at = if t.len() >= 12 && t.bytes().all(|b| b.is_ascii_digit()) { t.parse::<f64>().ok().map(|f| f as i64) } else { date_parse(&t) };
    at.map(iso_ms)
}

pub fn day(value: Option<&Value>) -> Option<String> {
    let t = str_of(value);
    if let Some(t) = &t {
        let b = t.as_bytes();
        if b.len() == 10 && b[4] == b'-' && b[7] == b'-' && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit()) {
            return Some(t.clone());
        }
    }
    instant(value).map(|i| i.chars().take(10).collect())
}

pub fn country(value: Option<&Value>) -> Option<String> {
    str_of(value).filter(|t| t.len() == 2 && t.bytes().all(|b| b.is_ascii_alphabetic())).map(|t| t.to_uppercase())
}

pub fn plain_text(html: &str) -> Result<String, SourceError> {
    madops_base::shared::html_text::plain_text(html).map_err(|error| SourceError::Other(Error::other(error.to_string())))
}
