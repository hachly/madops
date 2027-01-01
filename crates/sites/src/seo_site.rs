// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use hmac::{Hmac, KeyInit, Mac};
use madops_base::context::{CallResult, Ctx};
use madops_base::error::Error;
use madops_base::record::place_of;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::Sha256;
use crate::html::trimmed as text;

pub fn hmac_hex(key: &[u8], text: &str) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("any key length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn index_now_key(key: &[u8], project_id: &str) -> String {
    hmac_hex(key, &format!("indexnow:{project_id}"))[..32].to_owned()
}

fn day_name(day: &str) -> Option<&'static str> {
    Some(match day {
        "mon" => "Monday",
        "tue" => "Tuesday",
        "wed" => "Wednesday",
        "thu" => "Thursday",
        "fri" => "Friday",
        "sat" => "Saturday",
        "sun" => "Sunday",
        _ => return None,
    })
}

pub fn business_data(client: &Value, hours: Option<&Value>) -> Option<Value> {
    let name = text(client.get("name"));
    if name.is_empty() {
        return None;
    }
    let address = client.get("address").filter(|a| !a.is_null());
    let lines: Vec<String> = match address.and_then(|a| a.get("lines")) {
        Some(Value::Array(lines)) => lines.iter().map(|l| text(Some(l))).filter(|l| !l.is_empty()).collect(),
        _ => Vec::new(),
    };
    let postal = match address {
        Some(address) if !lines.is_empty() => {
            let mut p = Map::new();
            p.insert("@type".into(), json!("PostalAddress"));
            p.insert("streetAddress".into(), json!(lines.join(", ")));
            for (from, to) in [("city", "addressLocality"), ("region", "addressRegion"), ("postalCode", "postalCode"), ("country", "addressCountry")] {
                let value = text(address.get(from));
                if !value.is_empty() {
                    p.insert(to.into(), json!(value));
                }
            }
            Some(Value::Object(p))
        }
        _ => None,
    };
    let weekly = hours.and_then(|h| h.get("hours")).and_then(|h| h.get("weekly")).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut opening = Vec::new();
    for day in &weekly {
        let Some(day_name) = day_name(&text(day.get("day"))) else { continue };
        for w in day.get("windows").and_then(Value::as_array).into_iter().flatten() {
            let opens = text(w.get("opens"));
            let closes = text(w.get("closes"));
            if opens.is_empty() || closes.is_empty() {
                continue;
            }
            opening.push(json!({
                "@type": "OpeningHoursSpecification",
                "dayOfWeek": format!("https://schema.org/{day_name}"),
                "opens": opens,
                "closes": if closes == "24:00" || closes == "00:00" { "23:59".to_owned() } else { closes },
            }));
        }
    }
    let mut out = Map::new();
    out.insert("@type".into(), json!(if postal.is_some() { "LocalBusiness" } else { "Organization" }));
    out.insert("name".into(), json!(name));
    if let Some(postal) = postal {
        out.insert("address".into(), postal);
    }
    if !opening.is_empty() {
        out.insert("openingHoursSpecification".into(), Value::Array(opening));
    }
    Some(Value::Object(out))
}

pub async fn business_now(ctx: &Ctx) -> Result<Option<Value>, Error> {
    let CallResult::Ok { data: client, .. } = ctx.tools().call("clients.get", json!({ "id": place_of(&ctx.tenant)?.sub_account_id })).await? else { return Ok(None) };
    let hours = ctx.tools().call("settings.business-hours.get", json!({})).await?.into_result().ok();
    Ok(business_data(&client, hours.as_ref()))
}

static HAS_ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""address"\s*:"#).expect("address"));
static BUSINESS_TYPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""@type"\s*:\s*"(Organization|LocalBusiness|Corporation)""#).expect("business"));

pub fn describes_business(schema: Option<&Value>) -> bool {
    let json = madops_base::json::stringify(schema.unwrap_or(&json!([])));
    HAS_ADDRESS.is_match(&json) || BUSINESS_TYPE.is_match(&json)
}

pub fn with_site_meta(files: &Map<String, Value>, extra: &Map<String, Value>) -> Map<String, Value> {
    let Some(current) = files.get("_site.json") else { return files.clone() };
    let body = current.get("body").and_then(Value::as_str).unwrap_or("");
    let Ok(Value::Object(mut meta)) = crate::jsjson::js_parse(body) else { return files.clone() };
    for (key, value) in extra {
        meta.insert(key.clone(), value.clone());
    }
    let mut next = current.clone();
    next["body"] = json!(madops_base::json::stringify(&Value::Object(meta)));
    let mut out = files.clone();
    out.insert("_site.json".into(), next);
    out
}
