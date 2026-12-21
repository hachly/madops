// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::js;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::format::{Files, content_path, keys, page_of, site_of};

pub const WARNING_KINDS: [&str; 11] = ["no-title", "shared-title", "long-title", "no-description", "long-description", "no-main-heading", "several-main-headings", "missing-alt", "broken-link", "untranslated", "never-shown"];

const TITLE_SHOWN: usize = 60;
const DESCRIPTION_SHOWN: usize = 160;

fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => js::trim(s).to_owned(),
        _ => String::new(),
    }
}

fn items(value: Option<&Value>) -> Vec<&Map<String, Value>> {
    match value {
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    }
}

fn each<'a>(nodes: &'a [Value], visit: &mut dyn FnMut(&'a Value)) {
    for node in nodes {
        visit(node);
        if let Some(Value::Array(children)) = node.get("children") {
            each(children, visit);
        }
    }
}

fn prop<'a>(node: &'a Value, key: &str) -> Option<&'a Value> {
    node.get("props").and_then(|p| p.get(key))
}

fn type_of(node: &Value) -> &str {
    node.get("type").and_then(Value::as_str).unwrap_or("")
}

fn main_headings(nodes: &[Value]) -> usize {
    let mut n = 0;
    each(nodes, &mut |node| {
        let level = prop(node, "level");
        if type_of(node) == "heading" && (level.is_none() || level.and_then(Value::as_f64) == Some(1.0)) {
            n += 1;
        }
        if type_of(node) == "hero" && !text(prop(node, "headline")).is_empty() {
            n += 1;
        }
    });
    n
}

fn pictures_without_words(nodes: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    each(nodes, &mut |node| {
        let kind = type_of(node);
        if kind == "image" && !text(prop(node, "src")).is_empty() && text(prop(node, "alt")).is_empty() {
            out.push("a picture".to_owned());
        }
        if (kind == "hero" || kind == "feature-row") && !text(prop(node, "image")).is_empty() && text(prop(node, "imageAlt")).is_empty() {
            out.push(format!("the {} picture", if kind == "hero" { "hero" } else { "feature" }));
        }
        if kind == "logos" {
            for item in items(prop(node, "items")) {
                if !text(item.get("src")).is_empty() && text(item.get("name")).is_empty() {
                    out.push("a logo".to_owned());
                }
            }
        }
    });
    out
}

static LINK_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new("^(href|buttonHref|secondaryHref|mapHref)$").expect("link key"));
static SITE_PART: LazyLock<Regex> = LazyLock::new(|| Regex::new("^/(blog|feed|products|watch)(/|$)").expect("site part"));
static LANGUAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/([a-z]{2,3}(?:-[A-Za-z]{2,4})?)(/[^\n\r\x{2028}\x{2029}]*)?$").expect("language"));

fn links_of(node: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(Value::Object(props)) = node.get("props") {
        for key in keys(props) {
            let value = props.get(&key);
            if LINK_KEY.is_match(&key) {
                out.push(text(value));
            }
            for item in items(value) {
                for field in ["href", "buttonHref"] {
                    out.push(text(item.get(field)));
                }
            }
        }
    }
    out.into_iter().filter(|link| !link.is_empty()).collect()
}

fn line_end(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn without_trailing_slashes(path: &str) -> String {
    let chars: Vec<char> = path.chars().collect();
    let run = chars.iter().rev().take_while(|c| **c == '/').count();
    if run == 0 {
        return path.to_owned();
    }
    let before = chars.len() - run;
    if before > 0 && !line_end(chars[before - 1]) {
        return chars[..before].iter().collect();
    }
    if run >= 2 {
        return chars[..=before].iter().collect();
    }
    path.to_owned()
}

fn broken_links(files: &Files, site: &Value, nodes: &[Value]) -> Vec<String> {
    let entries = site["pages"].as_array().cloned().unwrap_or_default();
    let paths: Vec<&str> = entries.iter().filter_map(|p| p.get("path").and_then(Value::as_str)).collect();
    let languages: Vec<&str> = site["languages"]["others"].as_array().map(|l| l.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let redirects = site["redirects"].as_array().cloned().unwrap_or_default();
    let mut ids: Vec<String> = Vec::new();
    each(nodes, &mut |node| {
        if let Some(Value::String(id)) = prop(node, "id") {
            ids.push(id.clone());
        }
    });
    let found = |path: &str| -> bool {
        if paths.contains(&path) || redirects.iter().any(|r| r.get("from").and_then(Value::as_str) == Some(path)) {
            return true;
        }
        if SITE_PART.is_match(path) {
            return true;
        }
        if let Some(asset) = path.strip_prefix("/assets/") {
            return files.contains_key(&format!("assets/{asset}"));
        }
        match LANGUAGE.captures(path) {
            Some(m) => {
                let rest = m.get(2).map(|r| r.as_str()).filter(|r| !r.is_empty()).unwrap_or("/");
                languages.contains(&&m[1]) && paths.contains(&rest)
            }
            None => false,
        }
    };
    let mut broken: Vec<String> = Vec::new();
    each(nodes, &mut |node| {
        for link in links_of(node) {
            if link == "#" || link == "#next" || link.starts_with("#popup:") {
                continue;
            }
            if let Some(id) = link.strip_prefix('#') {
                if !ids.iter().any(|known| known == id) && !broken.contains(&link) {
                    broken.push(link.clone());
                }
                continue;
            }
            if !link.starts_with('/') || link.starts_with("//") {
                continue;
            }
            let head = link.split(['?', '#']).next().unwrap_or("");
            if !found(&without_trailing_slashes(head)) && !broken.contains(&link) {
                broken.push(link.clone());
            }
        }
    });
    broken
}

fn seo_text(seo: Option<&Value>, key: &str) -> String {
    match seo.and_then(|s| s.get(key)) {
        Some(Value::String(s)) => js::trim(s).to_owned(),
        _ => String::new(),
    }
}

pub fn page_warnings(files: &Files) -> Vec<Value> {
    warnings_for(files, None)
}

pub fn warnings_for(files: &Files, uploaded: Option<&[Value]>) -> Vec<Value> {
    let site = site_of(files);
    let mut out: Vec<Value> = Vec::new();
    let mut titles: Vec<(String, Vec<String>)> = Vec::new();
    let entries = uploaded.unwrap_or_else(|| crate::format::nodes(site.get("pages")));
    let not_found = site.get("notFound").and_then(Value::as_str);
    let others: Vec<String> = site["languages"]["others"].as_array().map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    for entry in entries {
        let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
        let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
        let page = if uploaded.is_some() { Value::Null } else if let Some(page) = page_of(files, id) { page } else { continue };
        let is_missing = if uploaded.is_some() { name == "404.html" } else { not_found == Some(id) };
        let mut add = |kind: &str, message: String| out.push(json!({ "pageId": id, "kind": kind, "message": message }));
        let seo = if uploaded.is_some() { Some(entry) } else { page.get("seo") };
        let searched = !is_missing && seo.and_then(|s| s.get("noindex")) != Some(&Value::Bool(true));
        let title = seo_text(seo, "title");
        if title.is_empty() && !is_missing {
            add("no-title", format!("The page {name} has no title for search engines and link previews."));
        }
        let title_length = js::len16(&title);
        if title_length > TITLE_SHOWN {
            add("long-title", format!("The page {name}'s title has {title_length} characters; search results show about {TITLE_SHOWN}."));
        }
        if !title.is_empty() {
            let key = js::to_lower(&title);
            match titles.iter_mut().find(|(t, _)| *t == key) {
                Some((_, ids)) => ids.push(id.to_owned()),
                None => titles.push((key, vec![id.to_owned()])),
            }
        }
        let mut description = seo_text(seo, "description");
        if description.is_empty() {
            description = seo_text(site.get("seo"), "description");
        }
        if description.is_empty() && searched {
            add("no-description", format!("The page {name} has no description, so search engines pick words from it themselves."));
        }
        let description_length = js::len16(&description);
        if description_length > DESCRIPTION_SHOWN {
            add("long-description", format!("The page {name}'s description has {description_length} characters; search results show about {DESCRIPTION_SHOWN}."));
        }
        let body = page.get("body").and_then(Value::as_array).cloned().unwrap_or_default();
        let headings = entry["headings"].as_u64().map(|n| n as usize).unwrap_or_else(|| main_headings(&body));
        if headings > 1 {
            add("several-main-headings", format!("The page {name} has {headings} main headings; search engines expect one."));
        }
        if headings == 0 && searched {
            add("no-main-heading", format!("The page {name} has no main heading; give it a hero or a level 1 heading saying what it is about."));
        }
        let unworded = pictures_without_words(&body);
        let missing = entry["missingAlt"].as_u64().map_or(unworded.len(), |n| n as usize);
        if missing > 0 {
            let what = if missing == 1 { unworded.first().cloned().unwrap_or_else(|| "a picture".into()) } else { format!("{missing} pictures") };
            add("missing-alt", format!("The page {name} has {what} with no description for people who cannot see {}.", if missing == 1 { "it" } else { "them" }));
        }
        let broken = entry["broken"].as_array().map(|links| links.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_else(|| broken_links(files, &site, &body));
        for link in broken {
            let message = if link.starts_with('#') {
                format!("The page {name} links to {link}, but no part of it has that id.")
            } else {
                format!("The page {name} links to {link}, which is no page or redirect of this site.")
            };
            add("broken-link", message);
        }
        for language in &others {
            if !files.contains_key(&content_path(language, id)) {
                add("untranslated", format!("The page {name} has no {language} text yet, so it shows the default language's."));
            }
        }
    }
    for (title, ids) in &titles {
        if ids.len() < 2 {
            continue;
        }
        for id in ids {
            let name = entries.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id)).and_then(|p| p.get("name")).and_then(Value::as_str).unwrap_or("");
            out.push(json!({
                "pageId": id,
                "kind": "shared-title",
                "message": format!("The page {name} shares its title \"{title}\" with {} other page{}.", ids.len() - 1, if ids.len() == 2 { "" } else { "s" }),
            }));
        }
    }
    out
}
