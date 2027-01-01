// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::js::{encode_uri_component, node_base64};
use madops_base::shared::js;
use madops_base::url::Url;
use madops_base::urls;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::format::Files;
use crate::html::{Event, document, events};
use crate::serve::decode_component;

pub fn uploaded_pages(files: &Files) -> Option<Vec<Value>> {
    let raw = files.get("static.upload")?.as_str()?;
    let mut source: Value = serde_json::from_str(raw).ok()?;
    match source.get_mut("pages")?.take() {
        Value::Array(pages) => Some(pages),
        _ => None,
    }
}

pub fn unheard_forms(files: &Files, domain: Option<&str>) -> Vec<Value> {
    let pages = uploaded_pages(files).unwrap_or_default();
    let bare = |host: &str| host.trim_start_matches("www.").to_owned();
    let of = |page: &Value| -> Vec<Value> {
        let forms = page["forms"].as_array().into_iter().flatten();
        forms.filter(|f| f["host"].as_str().is_none_or(|host| Some(bare(host)) == domain.map(bare))).map(|f| json!({ "page": page["name"], "form": f["form"] })).collect()
    };
    pages.iter().flat_map(of).collect()
}

fn page_id(key: &str, name: &str) -> String {
    let hash: String = Sha256::digest(format!("{key}/{name}")).iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-8{}-a{}-{}", &hash[..8], &hash[8..12], &hash[13..16], &hash[17..20], &hash[20..32])
}

pub fn static_pages(files: &Map<String, Value>, key: &str) -> Vec<Value> {
    let mut pages = Vec::new();
    let mut names: Vec<_> = files.keys().collect();
    names.sort_by(|a, b| js::cmp16(a, b));
    for name in names {
        let file = &files[name];
        if !file["contentType"].as_str().is_some_and(|t| t.starts_with("text/html")) {
            continue;
        }
        let mut path = format!("/{}", name.split('/').map(encode_uri_component).collect::<Vec<_>>().join("/"));
        if path.ends_with("/index.html") {
            path.truncate(path.len() - "index.html".len());
        }
        let mut title = String::new();
        let mut description = "";
        let mut canonical = None;
        let mut base = None;
        let mut noindex = name == "404.html";
        let mut nofollow = false;
        let mut headings = 0;
        let mut missing_alt = 0;
        let mut ids = HashSet::new();
        let mut seen = HashSet::new();
        let mut links = Vec::new();
        let mut forms = Vec::new();
        let mut scripted = false;
        let mut in_title = false;
        let mut skipped = 0;
        let bytes = node_base64(file["body"].as_str().unwrap_or(""));
        let nodes = document(&String::from_utf8_lossy(&bytes), false);
        for event in events(&nodes) {
            match event {
                Event::Open(el) => {
                    if matches!(el.name.as_str(), "template" | "svg") {
                        skipped += 1;
                    }
                    if skipped != 0 {
                        continue;
                    }
                    if let Some(id) = el.attr("id") {
                        ids.insert(id);
                    }
                    let href = el.attr("href").map(js::trim).filter(|s| !s.is_empty());
                    match el.name.as_str() {
                        "title" if title.is_empty() => in_title = true,
                        "base" if base.is_none() => base = href,
                        "link" if canonical.is_none() && el.attr("rel").unwrap_or("").split(js::is_space).any(|v| v.eq_ignore_ascii_case("canonical")) => canonical = href,
                        "meta" => {
                            let value = js::trim(el.attr("content").unwrap_or(""));
                            match js::trim(el.attr("name").unwrap_or("")).to_ascii_lowercase().as_str() {
                                "description" if description.is_empty() => description = value,
                                "robots" | "googlebot" => {
                                    for token in value.to_ascii_lowercase().split(|c| c == ',' || js::is_space(c)) {
                                        noindex |= matches!(token, "noindex" | "none");
                                        nofollow |= matches!(token, "nofollow" | "none");
                                    }
                                }
                                _ => {}
                            }
                        }
                        "form" if el.attr("role") != Some("search") => forms.push(el),
                        "input" if el.attr("type") == Some("search") => drop(forms.pop_if(|form| form.attr("method").is_none_or(|m| !m.eq_ignore_ascii_case("post")))),
                        "script" => scripted |= el.attr("type").is_none_or(|t| !t.contains("json")),
                        "h1" => headings += 1,
                        "img" if el.attr("src").is_some_and(|src| !src.is_empty()) && el.attr("alt").is_none() => missing_alt += 1,
                        "a" => {
                            if let Some(link) = href.filter(|s| *s != "#" && seen.insert(*s)) {
                                links.push(link);
                            }
                        }
                        _ => {}
                    }
                }
                Event::Text(value) if in_title => title.push_str(value),
                Event::Close("template" | "svg") => skipped -= 1,
                Event::Close("title") => in_title = false,
                _ => {}
            }
        }
        let mut broken = Vec::new();
        let mut unheard = Vec::new();
        if let Ok(address) = Url::parse(&format!("https://site.invalid{path}")) {
            let root = base.and_then(|base| urls::join(&address, base).ok());
            let current = decode_component(&path);
            for link in links {
                let Ok(url) = urls::join(root.as_ref().unwrap_or(&address), link) else { continue };
                if url.origin() != address.origin() {
                    continue;
                }
                let Some(target) = decode_component(url.path()) else { continue };
                let local = target.trim_matches('/');
                if Some(&target) == current.as_ref() && url.fragment().and_then(decode_component).is_some_and(|id| !id.is_empty() && !ids.contains(id.as_str())) {
                    broken.push(link);
                } else if !matches!(local, "" | "robots.txt" | "sitemap.xml") && !files.contains_key(local) && !files.contains_key(&format!("{local}/index.html")) {
                    broken.push(link);
                }
            }
            for form in forms {
                let action = js::trim(form.attr("action").unwrap_or(""));
                let method = form.attr("method").unwrap_or("").to_ascii_lowercase();
                let Ok(url) = urls::join(root.as_ref().unwrap_or(&address), action) else { continue };
                let own = url.origin() == address.origin();
                let to_itself = matches!(action, "" | "#");
                let dead = match js::trim(&method) {
                    "post" => !(to_itself && (scripted || form.attr("onsubmit").is_some())) || form.attr("data-netlify").or(form.attr("netlify")).is_some(),
                    "" | "get" => {
                        let local = decode_component(url.path()).unwrap_or_default();
                        let local = local.trim_matches('/');
                        !to_itself && own && !local.is_empty() && !files.contains_key(local) && !files.contains_key(&format!("{local}/index.html"))
                    }
                    _ => false,
                };
                if dead && matches!(url.scheme(), "http" | "https") {
                    let label = ["aria-label", "name", "id"].iter().filter_map(|key| form.attr(key)).map(js::trim).find(|name| !name.is_empty());
                    unheard.push(json!({ "form": label, "host": if own { None } else { url.host_str() } }));
                }
            }
        }
        pages.push(json!({
            "id": page_id(key, name), "name": name, "path": path, "title": js::trim(&title), "description": description,
            "canonical": canonical, "base": base, "noindex": noindex, "nofollow": nofollow, "headings": headings,
            "missingAlt": missing_alt, "broken": broken, "forms": unheard,
        }));
    }
    pages
}
