// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::js::date_parse;
use madops_base_core::json::num;
use madops_base_shared::html_text::{HtmlElement, HtmlNode, parse_xml, text_content};
use madops_base_shared::js;
use serde_json::{Value, json};

fn elements(nodes: &[HtmlNode], recurse: bool) -> impl Iterator<Item = &HtmlElement> {
    let mut pending = vec![nodes.iter()];
    std::iter::from_fn(move || loop {
        match pending.last_mut()?.next() {
            Some(HtmlNode::Element(element)) => {
                if recurse && !element.children.is_empty() {
                    pending.push(element.children.iter());
                }
                return Some(element);
            }
            Some(_) => {}
            None => { pending.pop(); }
        }
    })
}

fn text(nodes: &[HtmlNode], name: &str, recurse: bool) -> Option<String> {
    let element = elements(nodes, recurse).find(|e| e.name == name)?;
    let value = text_content(&element.children);
    let value = js::trim(&value);
    (!value.is_empty()).then(|| value.to_owned())
}

fn href(nodes: &[HtmlNode]) -> Option<String> {
    let link = elements(nodes, true).find(|e| e.name == "link")?;
    link.attr("href").filter(|s| !s.is_empty()).map(str::to_owned)
}

fn add(object: &mut Value, key: &str, value: Option<String>) {
    if let Some(value) = value {
        object[key] = Value::String(value);
    }
}

fn date(object: &mut Value, key: &str, value: Option<String>) {
    if let Some(value) = value {
        object[key] = json!(date_parse(&value).and_then(js::iso_string));
    }
}

fn integer(value: &str) -> Value {
    let start = js::trim_start(value);
    let sign = usize::from(start.starts_with(['+', '-']));
    let digits = start[sign..].bytes().take_while(u8::is_ascii_digit).count();
    start[..sign + digits].parse::<f64>().map_or(Value::Null, num)
}

fn media(element: &HtmlElement) -> Value {
    let mut item = json!({});
    add(&mut item, "medium", element.attr("medium").map(str::to_owned));
    let attr = |key: &str| element.attr(key).filter(|s| !s.is_empty());
    item["isDefault"] = Value::Bool(attr("isDefault").is_some());
    for key in ["url", "type", "lang"] {
        add(&mut item, key, attr(key).map(str::to_owned));
    }
    for key in ["fileSize", "bitrate", "framerate", "samplingrate", "channels", "duration", "height", "width"] {
        if let Some(value) = attr(key) {
            item[key] = integer(value);
        }
    }
    add(&mut item, "expression", attr("expression").map(str::to_owned));
    item
}

fn entry(nodes: &[HtmlNode], atom: bool) -> Value {
    let files: Vec<_> = elements(nodes, true).filter(|e| e.name == "media:content").map(media).collect();
    let mut item = json!({ "media": files });
    let field = |name| text(nodes, name, false);
    add(&mut item, "id", field(if atom { "id" } else { "guid" }));
    add(&mut item, "title", field("title"));
    if atom {
        add(&mut item, "link", href(nodes));
        add(&mut item, "description", field("summary").or_else(|| field("content")));
        date(&mut item, "pubDate", field("updated"));
    } else {
        add(&mut item, "link", field("link"));
        add(&mut item, "description", field("description"));
        date(&mut item, "pubDate", field("pubDate").or_else(|| field("dc:date")));
    }
    item
}

pub fn parse_feed(xml: &str) -> Option<Value> {
    let document = parse_xml(xml);
    let root = elements(&document, true).find(|e| matches!(e.name.as_str(), "rss" | "feed" | "rdf:RDF"))?;
    let atom = root.name == "feed";
    let item = if atom { "entry" } else { "item" };
    let items: Vec<_> = elements(&root.children, true).filter(|e| e.name == item).map(|e| entry(&e.children, atom)).collect();
    let nodes = if atom {
        root.children.as_slice()
    } else {
        elements(&root.children, true).find(|e| e.name == "channel").map_or(&[][..], |e| &e.children)
    };
    let field = |name| text(nodes, name, false);
    let mut feed = if atom {
        let mut feed = json!({ "type": "atom", "items": items });
        add(&mut feed, "id", field("id"));
        feed
    } else {
        json!({ "type": &root.name[..3], "id": "", "items": items })
    };
    add(&mut feed, "title", field("title"));
    add(&mut feed, "link", if atom { href(nodes) } else { field("link") });
    add(&mut feed, "description", field(if atom { "subtitle" } else { "description" }));
    date(&mut feed, "updated", field(if atom { "updated" } else { "lastBuildDate" }));
    add(&mut feed, "author", text(nodes, if atom { "email" } else { "managingEditor" }, true));
    Some(feed)
}
