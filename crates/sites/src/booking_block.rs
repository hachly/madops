// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base::context::Ctx;
use madops_base::error::{Error, ErrorCode};
use madops_base::json::JsonObject;
use madops_base::record::{hidden_calendars_in, place_of};
use regex::{Captures, Regex};
use serde_json::{Value, json};

use crate::format::{Files, write_json};

pub const CHOOSE_CALENDAR: &str = "Choose a Calendar for the booking block: the one it showed is not in this Sub-account.";

fn each_booking(node: &mut Value, visit: &mut dyn FnMut(&mut JsonObject)) {
    match node {
        Value::Array(items) => items.iter_mut().for_each(|item| each_booking(item, visit)),
        Value::Object(map) => {
            let booking = map.get("type").and_then(Value::as_str) == Some("calendar");
            for (key, value) in map.iter_mut() {
                if !booking || key != "props" {
                    each_booking(value, visit);
                } else if let Value::Object(props) = value {
                    visit(props);
                }
            }
        }
        _ => {}
    }
}

fn pages(files: &Files) -> Vec<(String, Value)> {
    files
        .iter()
        .filter(|(path, _)| path.ends_with(".json"))
        .filter_map(|(path, file)| Some((path.clone(), serde_json::from_str(file.as_str().filter(|text| text.contains("\"calendar\""))?).ok()?)))
        .collect()
}

fn text<'a>(props: &'a JsonObject, key: &str) -> &'a str {
    props.get(key).and_then(Value::as_str).unwrap_or("")
}

pub async fn with_booking_addresses(ctx: &Ctx, mut files: Files) -> Result<Files, Error> {
    let mut addresses: HashMap<String, Value> = HashMap::new();
    for (path, mut page) in pages(&files) {
        let mut ids = Vec::new();
        each_booking(&mut page, &mut |props| ids.extend(props.get("calendarId").and_then(Value::as_str).map(str::to_owned)));
        if ids.is_empty() {
            continue;
        }
        let hidden = hidden_calendars_in(ctx, &place_of(&ctx.tenant)?, &ids.join(" ")).await?;
        for id in ids {
            if !addresses.contains_key(&id) {
                let address = ctx.tools().call("calendars.get", json!({ "id": id })).await?.answered_or(&[ErrorCode::NotFound])?.map_or_else(|| json!(hidden.get(&id)), |data| data["url"].clone());
                addresses.insert(id, address);
            }
        }
        each_booking(&mut page, &mut |props| {
            if let Some(address) = addresses.get(text(props, "calendarId")) {
                props.insert("link".into(), json!(address.as_str().unwrap_or("")));
            }
        });
        files.insert(path, Value::String(write_json(&page)));
    }
    Ok(files)
}

pub async fn own_booking_blocks(ctx: &Ctx, files: &mut Files) -> Result<Option<String>, Error> {
    let found = pages(files);
    if found.is_empty() {
        return Ok(None);
    }
    let own = ctx.tools().call("calendars.list", json!({})).await?.answered()?.and_then(|data| data["calendars"].as_array().cloned()).unwrap_or_default();
    let mut lost = false;
    for (path, mut page) in found {
        each_booking(&mut page, &mut |props| {
            let id = text(props, "calendarId");
            let slug = text(props, "link").split_once("/book/").map_or("", |(_, rest)| rest.split(['?', '#', '/']).next().unwrap_or(""));
            let here = own.iter().find(|c| {
                c["id"] == id || (id.is_empty() && !slug.is_empty() && (c["customSlug"] == slug || c["link"].as_str().and_then(|link| link.split_once("/book/")).is_some_and(|(_, own)| own == slug)))
            });
            lost |= here.is_none() && !(id.is_empty() && slug.is_empty());
            let id = here.map_or(json!(""), |c| c["id"].clone());
            props.shift_remove("link");
            props.insert("calendarId".into(), id);
        });
        files.insert(path, Value::String(write_json(&page)));
    }
    Ok(lost.then(|| CHOOSE_CALENDAR.to_owned()))
}

static FRAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<iframe\b[^>]*\bps-calendar\b[^>]*>").expect("booking frame"));
static SRC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)\ssrc="([^"]*)""#).expect("frame address"));

pub fn has_booking_frame(html: &str) -> bool {
    FRAME.is_match(html)
}

pub fn own_booking_frames(html: &str, app_hosts: &[String]) -> String {
    FRAME
        .replace_all(html, |found: &Captures| {
            let tag = &found[0];
            let host = SRC.captures(tag).and_then(|c| crate::url::parse(&c[1])).map(|u| u.host.to_lowercase());
            if host.is_some_and(|h| app_hosts.contains(&h)) {
                return tag.to_owned();
            }
            format!(r#"{} style="width:100%;min-height:720px;border:0">"#, tag.trim_end_matches(['>', '/']).replacen("ps-calendar", "ps-outside", 1))
        })
        .into_owned()
}
