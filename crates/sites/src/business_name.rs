// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::params;
use madops_base::record::{Place, one};
use serde_json::{Map, Value, json};

use crate::format::{Files, SITE_FILE, write_json};
use crate::jsjson::js_parse;
use crate::webinars::square_corners;
pub use crate::html::escaped;

pub const BUSINESS: &str = "{{business.name}}";

const TEMPLATE_NAMES: [&str; 4] = ["Lead magnet funnel", "Local service", "Consultant or advisor", "Café or restaurant"];

const WRITTEN: [(&str, &str); 5] = [
    ("Leave your name and email and ", " will send it straight away. You can unsubscribe at any time."),
    ("Clear, practical advice from ", ""),
    ("About ", ""),
    ("Good food and a warm welcome at ", ""),
    ("Friendly, reliable help from ", ""),
];

pub async fn business_name(db: &Db, place: &Place) -> Result<String, Error> {
    Ok(one(db, "SELECT name FROM sub_accounts WHERE account_id = $1 AND id = $2", params![&place.account_id, &place.sub_account_id]).await?.and_then(|r| r.str("name")).unwrap_or_default())
}

fn of_template(name: &str) -> bool {
    TEMPLATE_NAMES.contains(&name)
}

fn template_words(text: &str) -> Option<String> {
    WRITTEN.iter().find_map(|(before, after)| text.strip_prefix(before)?.strip_suffix(after).filter(|name| of_template(name)).map(|_| format!("{before}{BUSINESS}{after}")))
}

pub fn form_name(name: &str) -> String {
    let Some((_, rest)) = name.split_once(": ").filter(|(template, _)| of_template(template)) else { return name.to_owned() };
    let mut chars = rest.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

fn named_nodes(nodes: &mut Value) {
    for node in nodes.as_array_mut().into_iter().flatten() {
        let bears_name = matches!(node["type"].as_str(), Some("header" | "footer"));
        for (key, value) in node.get_mut("props").and_then(Value::as_object_mut).into_iter().flatten() {
            let Some(text) = value.as_str() else { continue };
            if bears_name && key == "name" && of_template(text) {
                *value = json!(BUSINESS);
            } else if let Some(words) = template_words(text) {
                *value = json!(words);
            }
        }
        if let Some(children) = node.get_mut("children") {
            named_nodes(children);
        }
    }
}

pub fn named_page(page: &mut Value) {
    named_nodes(&mut page["body"]);
}

pub fn named_files(mut files: Files) -> Files {
    for (path, value) in files.iter_mut() {
        let Some(text) = value.as_str().filter(|text| (path == SITE_FILE || path.starts_with("pages/")) && TEMPLATE_NAMES.iter().any(|name| text.contains(name))) else { continue };
        let Ok(mut doc) = js_parse(text) else { continue };
        if path != SITE_FILE {
            named_page(&mut doc);
        } else if doc["seo"]["title"].as_str().is_some_and(of_template)
            && let Some(seo) = doc["seo"].as_object_mut()
        {
            seo.remove("title");
        }
        *value = Value::String(write_json(&doc));
    }
    files
}

fn first_heading(html: &str) -> Option<&str> {
    let rest = &html[html.find("<h1")?..];
    let rest = &rest[rest.find('>')? + 1..];
    Some(&rest[..rest.find("</h1>")?]).filter(|text| !text.is_empty() && !text.contains('<'))
}

pub fn in_html(html: &str, business: &str) -> String {
    let name = escaped(business);
    let mut out = html.to_owned();
    for own in TEMPLATE_NAMES.into_iter().filter(|own| html.contains(own)) {
        if let Some(heading) = first_heading(html) {
            out = out.replace(&format!("Opt-in | {own}"), &format!("{heading} | {own}"));
        }
        for (before, after) in WRITTEN {
            out = out.replace(&format!(">{before}{own}{after}<"), &format!(">{before}{name}{after}<"));
        }
        for (before, after) in [(" | ", "</title>"), (" | ", "\"/>"), ("property=\"og:site_name\" content=\"", "\""), ("<a class=\"ps-brand\" href=\"/\"><span>", "</span>"), ("<div class=\"ps-in\"><div><strong>", "</strong>")] {
            out = out.replace(&format!("{before}{own}{after}"), &format!("{before}{name}{after}"));
        }
    }
    out.replace(BUSINESS, &name)
}

fn in_words(text: &str, business: &str) -> String {
    let own = TEMPLATE_NAMES.iter().find_map(|own| if text == *own { Some("") } else { text.strip_suffix(own).filter(|page| page.ends_with(" | ")) });
    own.map_or_else(|| text.replace(BUSINESS, business), |page| format!("{page}{business}"))
}

pub fn in_build(mut files: Map<String, Value>, business: &str) -> Map<String, Value> {
    let Some(Ok(mut meta)) = files.get("_site.json").and_then(|file| file["body"].as_str()).map(js_parse) else { return files };
    if meta["static"] == true {
        return files;
    }
    for (path, file) in files.iter_mut() {
        let Some(body) = file["body"].as_str() else { continue };
        let named = if path == "_site.json" {
            let named = |value: &mut Value| {
                if let Some(text) = value.as_str() {
                    *value = json!(in_words(text, business));
                }
            };
            named(&mut meta["name"]);
            for page in meta["pages"].as_array_mut().into_iter().flatten() {
                named(&mut page["title"]);
            }
            meta.to_string()
        } else if file["contentType"].as_str().is_some_and(|kind| kind.starts_with("text/html")) {
            square_corners(&in_html(body, business))
        } else {
            continue;
        };
        file["body"] = Value::String(named);
    }
    files
}
