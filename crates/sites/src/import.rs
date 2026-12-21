// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::{Ctx, OutsideAgain, OutsideOptions};
use madops_base::error::Error;
use madops_base::indexmap::IndexMap;
use madops_base::seams::code_runtime::{FetchRequest, Reach, ReachError, internet_network, reach_out};
use madops_base::shared::js;
use madops_base::url::Url;
use madops_base::urls;
use serde_json::{Value, json};

use crate::html::{Event, events};
use crate::starters::StartPage;
use crate::url::WebUrl;

const PAGE_BYTES: usize = 2_000_000;

pub type Imported = Result<(Vec<String>, Vec<StartPage>), String>;

pub async fn import_page(ctx: &Ctx, address: &str) -> Result<Imported, Error> {
    let network = internet_network(&ctx.services.seams())?;
    let address = address.to_owned();
    let answer = ctx
        .services
        .outside(
            Box::new(move |_caller| {
                Box::pin(async move {
                    let Some(url) = crate::url::parse(&address) else { return Ok(json!({ "problem": format!("\"{address}\" is not a web address.") })) };
                    if url.protocol != "https:" && url.protocol != "http:" {
                        return Ok(json!({ "problem": "Only http and https pages can be imported." }));
                    }
                    let reach = Reach {
                        network,
                        allow_hosts: BTreeSet::from([url.hostname.clone()]),
                        blocked: Vec::new(),
                        max_response_bytes: PAGE_BYTES,
                        timeout_ms: Some(20_000),
                        stopped: None,
                    };
                    let target = match url.href.strip_prefix("http:") {
                        Some(rest) => format!("https:{rest}"),
                        None => url.href.clone(),
                    };
                    let request =
                        FetchRequest { url: target, method: "GET".to_owned(), headers: vec![("accept".to_owned(), "text/html".to_owned())], body: None };
                    let html = match reach_out(&reach, request).await {
                        Ok(answer) if answer.status != 200 => {
                            return Ok(json!({ "problem": format!("The page could not be read: {} answered {}.", url.host, answer.status) }));
                        }
                        Ok(answer) => String::from_utf8_lossy(&answer.body).into_owned(),
                        Err(ReachError::Refused(refused)) => return Ok(json!({ "problem": format!("The page could not be read: {}", refused.message) })),
                        Err(ReachError::Failed(error)) => return Ok(json!({ "problem": format!("The page could not be read: {error}.") })),
                    };
                    Ok(read_page(&html, &url))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) }),
        )
        .await?;
    if let Some(problem) = answer.get("problem").and_then(Value::as_str) {
        return Ok(Err(problem.to_owned()));
    }
    let notes = answer.get("notes").and_then(Value::as_array).map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str).map(str::to_owned).collect();
    let pages = answer
        .get("pages")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|p| StartPage {
            name: p.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
            path: p.get("path").and_then(Value::as_str).unwrap_or("").to_owned(),
            file: p.get("file").cloned().unwrap_or(Value::Null),
        })
        .collect();
    Ok(Ok((notes, pages)))
}

const MAX_COMPONENTS: usize = 400;

fn dropped_tag(name: &str) -> Option<&'static str> {
    match name {
        "script" | "noscript" => Some("script"),
        "form" => Some("form"),
        "iframe" => Some("frame"),
        "object" | "embed" => Some("embedded object"),
        "style" => Some("style sheet"),
        "template" => Some("template"),
        "constructor" => Some("function Object() { [native code] }"),
        _ => None,
    }
}

fn words(text: &str) -> String {
    text.split(js::is_space).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

fn read_page(html: &str, base: &WebUrl) -> Value {
    let url = Url::parse(&base.href).ok();
    let absolute = |href: &str| {
        let target = urls::join(url.as_ref()?, href).ok()?;
        matches!(target.scheme(), "http" | "https").then(|| target.to_string())
    };
    let mut dropped = IndexMap::<_, usize>::new();
    let mut skipping = 0usize;
    let mut title = String::new();
    let mut in_title = false;
    let mut text: Option<(&str, String)> = None;
    let mut link: Option<(String, String)> = None;
    let mut body = Vec::new();
    let mut children = Vec::new();
    let mut count = 0;
    let mut push = |children: &mut Vec<Value>, node| {
        if count < MAX_COMPONENTS {
            count += 1;
            children.push(node);
        }
    };
    let nodes = crate::html::document(html, false);
    for event in events(&nodes) {
        match event {
            Event::Open(element) => {
                let name = element.name.as_str();
                if let Some(what) = dropped_tag(name) {
                    *dropped.entry(what).or_default() += 1;
                    skipping += 1;
                    continue;
                }
                if skipping > 0 {
                    continue;
                }
                match name {
                    "title" => in_title = true,
                    "section" | "header" | "footer" | "main" | "article" | "aside" if !children.is_empty() => {
                        body.push(json!({ "type": "section", "children": std::mem::take(&mut children) }));
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "li" | "blockquote" => text = Some((name, String::new())),
                    "a" if text.is_none() => {
                        if let Some(href) = element.attr("href").and_then(absolute) {
                            link = Some((href, String::new()));
                        }
                    }
                    "img" => {
                        if let Some(src) = element.attr("src").and_then(absolute) {
                            push(&mut children, json!({ "type": "image", "props": { "src": src, "alt": element.attr("alt").unwrap_or("") } }));
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(chunk) => {
                if skipping > 0 {
                    continue;
                }
                if in_title {
                    title.push_str(chunk);
                }
                if let Some((_, content)) = &mut text {
                    content.push_str(chunk);
                } else if let Some((_, content)) = &mut link {
                    content.push_str(chunk);
                }
            }
            Event::Close(name) => {
                if dropped_tag(name).is_some() {
                    skipping = skipping.saturating_sub(1);
                    continue;
                }
                if skipping > 0 {
                    continue;
                }
                if name == "title" {
                    in_title = false;
                }
                if text.as_ref().is_some_and(|(tag, _)| *tag == name)
                    && let Some((_, content)) = text.take()
                {
                    let words = words(&content);
                    if !words.is_empty() {
                        let node = match name {
                            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                                let level = (name.as_bytes()[1] - b'0').min(3);
                                json!({ "type": "heading", "props": { "text": words, "level": level } })
                            }
                            _ => json!({ "type": "text", "props": { "text": words } }),
                        };
                        push(&mut children, node);
                    }
                }
                if name == "a"
                    && let Some((href, content)) = link.take()
                {
                    let words = words(&content);
                    if !words.is_empty() {
                        push(&mut children, json!({ "type": "button", "props": { "text": words, "href": href } }));
                    }
                }
            }
        }
    }
    if body.is_empty() || !children.is_empty() {
        body.push(json!({ "type": "section", "children": children }));
    }
    let notes: Vec<_> = dropped
        .into_iter()
        .map(|(what, n)| {
            let s = if n == 1 { "" } else { "s" };
            format!("Left out {n} {what}{s} from {}: nothing from the source runs here.", base.host)
        })
        .collect();
    let title = js::slice(js::trim(&title), 0, Some(120));
    let name = if title.is_empty() { "Home" } else { &title };
    json!({ "pages": [{ "name": name, "path": "/", "file": { "format": 1, "kind": "web", "body": body } }], "notes": notes })
}
