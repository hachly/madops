// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::LazyLock;

use madops_base::indexmap::IndexSet;
use madops_base::record::merge::{MergeSpot, fill_merge_fields, merge_fields_in as shared_merge_fields_in};
use madops_base::seams::pages::{FORMAT_VERSION, Kind, component_set};
use madops_base::shared::js;
use madops_base::shared::text_marks::{MarkPart, mark_link, mark_parts};
use regex::Regex;
use serde_json::{Map, Value, json};

pub type Blocks = BTreeMap<String, Vec<Value>>;

pub fn safe_components() -> Vec<String> {
    let mut out: Vec<String> = component_set(Kind::Email).iter().map(|c| c.type_.to_string()).collect();
    out.push("block".into());
    out
}

pub struct Problem {
    pub path: String,
    pub message: String,
}

fn type_of(component: &Value) -> &str {
    component.get("type").and_then(Value::as_str).unwrap_or_default()
}

fn props_of(component: &Value) -> &Map<String, Value> {
    static EMPTY: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);
    component.get("props").and_then(Value::as_object).unwrap_or(&EMPTY)
}

fn prop<'a>(component: &'a Value, key: &str) -> Option<&'a Value> {
    props_of(component).get(key)
}

fn children_of(component: &Value) -> Option<&Vec<Value>> {
    component.get("children").and_then(Value::as_array)
}

pub fn unsafe_component(document: &[Value], path: &str) -> Option<Problem> {
    let safe = safe_components();
    for (i, component) in document.iter().enumerate() {
        let kind = type_of(component);
        if !safe.iter().any(|s| s == kind) {
            return Some(Problem { path: format!("{path}.{i}.type"), message: format!("\"{kind}\" is not an email-safe component. Use one of: {}.", safe.join(", ")) });
        }
        if let Some(children) = children_of(component) {
            if let Some(inner) = unsafe_component(children, &format!("{path}.{i}.children")) {
                return Some(inner);
            }
        }
    }
    None
}

pub fn merge_fields_in(text: &str) -> Vec<String> {
    shared_merge_fields_in(text)
}

fn strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| strings(item, out)),
        Value::Object(map) => map.values().for_each(|item| strings(item, out)),
        _ => {}
    }
}

pub fn document_fields(document: &[Value]) -> Vec<String> {
    let shaped: Vec<Value> = document
        .iter()
        .map(|c| json!({ "props": c.get("props").cloned().unwrap_or(Value::Null), "children": children_of(c).cloned().unwrap_or_default() }))
        .collect();
    let mut texts = Vec::new();
    strings(&Value::Array(shaped), &mut texts);
    unique(texts.into_iter().flat_map(|text| merge_fields_in(&text)))
}

pub fn fill(text: &str, value: &dyn Fn(&str, &MergeSpot) -> Option<String>) -> String {
    fill_merge_fields(text, value, MergeSpot::default())
}

fn str_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(n)) => madops_base::json::js_number(n.as_f64().unwrap_or(0.0)),
        _ => String::new(),
    }
}

static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]+$").expect("a fixed pattern"));

fn num(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        Some(Value::String(text)) if DIGITS.is_match(text) => Some(js::number(text)),
        _ => None,
    }
}

pub fn page_document(document: &[Value], blocks: &Blocks) -> Value {
    fn convert(components: &[Value], blocks: &Blocks, depth: usize) -> Vec<Value> {
        let mut out = Vec::new();
        for c in components {
            let kind = type_of(c);
            if kind == "block" {
                if let Some(block) = blocks.get(&str_of(prop(c, "blockId"))) {
                    if depth < 3 {
                        out.extend(convert(block, blocks, depth + 1));
                    }
                }
                continue;
            }
            let mut props = props_of(c).clone();
            if kind == "button" && props.get("color").is_some() && props.get("background").is_none() {
                let color = props.get("color").cloned().unwrap_or(Value::Null);
                props.insert("background".into(), color);
            }
            if kind == "image" {
                if let Some(Value::String(_)) = props.get("width") {
                    match num(props.get("width")) {
                        Some(n) => {
                            props.insert("width".into(), json!(n));
                        }
                        None => {
                            props.shift_remove("width");
                        }
                    }
                }
            }
            let children = children_of(c).map(|kids| convert(kids, blocks, depth + 1));
            if kind == "columns" {
                if let Some(children) = children {
                    let wrapped: Vec<Value> = children
                        .into_iter()
                        .map(|child| if type_of(&child) == "column" { child } else { json!({ "type": "column", "props": {}, "children": [child] }) })
                        .collect();
                    out.push(json!({ "type": "columns", "props": props, "children": wrapped }));
                    continue;
                }
            }
            out.push(match children {
                None => json!({ "type": kind, "props": props }),
                Some(children) => json!({ "type": kind, "props": props, "children": children }),
            });
        }
        out
    }
    json!({ "format": FORMAT_VERSION, "kind": "email", "body": convert(document, blocks, 0) })
}

pub fn is_plain(document: &[Value]) -> bool {
    document.len() == 1 && type_of(&document[0]) == "text" && prop(&document[0], "plain") == Some(&Value::Bool(true))
}

pub fn flatten(document: &[Value], blocks: &Blocks, depth: usize) -> Vec<Value> {
    let mut out = Vec::new();
    for c in document {
        if type_of(c) == "block" {
            if let Some(block) = blocks.get(&str_of(prop(c, "blockId"))) {
                if depth < 3 {
                    out.extend(flatten(block, blocks, depth + 1));
                }
            }
            continue;
        }
        out.push(c.clone());
        if let Some(children) = children_of(c) {
            out.extend(flatten(children, blocks, depth + 1));
        }
    }
    out
}

const CLIENTS: [&str; 3] = ["gmail", "outlook", "apple-mail"];

static IMG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<img\b[^>]*>").expect("a fixed pattern"));
static PX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9]+(px)?$").expect("a fixed pattern"));

fn attribute(tag: &str, name: &str) -> Option<String> {
    let spaced = Regex::new(&format!(r#"(?i){s}{name}{s}*={s}*(?:"([^"]*)"|'([^']*)'|({ns}+))"#, s = js::SPACE_CLASS, ns = NOT_SPACE_OR_CLOSE)).ok()?;
    let found = spaced.captures(tag)?;
    Some(found.get(1).or_else(|| found.get(2)).or_else(|| found.get(3)).map_or("", |m| m.as_str()).to_owned())
}

const NOT_SPACE_OR_CLOSE: &str = r"[^\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}>]";

struct Image {
    alt: bool,
    width: bool,
}

fn images_in(html: &str) -> Vec<Image> {
    IMG.find_iter(html)
        .map(|tag| {
            let tag = tag.as_str();
            Image {
                alt: !js::trim(&attribute(tag, "alt").unwrap_or_default()).is_empty(),
                width: PX.is_match(js::trim(&attribute(tag, "width").unwrap_or_default())),
            }
        })
        .collect()
}

pub fn render_checks(document: &[Value], blocks: &Blocks) -> Vec<Value> {
    let all = flatten(document, blocks, 0);
    let written: Vec<Image> = all.iter().filter(|c| type_of(c) == "html").flat_map(|c| images_in(&str_of(prop(c, "html")))).collect();
    let mut checks = Vec::new();
    for client in CLIENTS {
        for device in ["desktop", "mobile"] {
            for mode in ["light", "dark"] {
                let image = all.iter().any(|c| type_of(c) == "image" && str_of(prop(c, "alt")).is_empty()) || written.iter().any(|i| !i.alt);
                let button = all.iter().any(|c| ["button", "video-link", "review"].contains(&type_of(c)) && str_of(prop(c, "href")).is_empty());
                let problem = if image {
                    Some("An image has no alt text, so readers who block images see nothing there.")
                } else if button {
                    Some("A button has no link.")
                } else if client == "outlook" && (all.iter().any(|c| type_of(c) == "image" && num(prop(c, "width")).is_none()) || written.iter().any(|i| !i.width)) {
                    Some("Outlook ignores CSS widths: give each image a width.")
                } else {
                    None
                };
                checks.push(json!({ "client": client, "device": device, "mode": mode, "passed": problem.is_none(), "problem": problem }));
            }
        }
    }
    checks
}

static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)^(https?://{ns_sl}+\.{ns_sl}+([/?#]{ns}*)?|mailto:{ns}+@{ns}+|tel:\+?(?:[0-9]|{s}|[()-])+)$",
        ns_sl = r"[^\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}/?#]",
        ns = js::NOT_SPACE_CLASS,
        s = js::SPACE_CLASS
    ))
    .expect("a fixed pattern")
});

pub fn link_works(href: &str) -> bool {
    if href.contains("{{") {
        return true;
    }
    LINK.is_match(js::trim(href))
}

static PLACEHOLDER_HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(^|\.)example\.(com|net|org)$").expect("a fixed pattern"));

pub fn placeholder_link(href: &str) -> bool {
    if href.contains("{{") || !LINK.is_match(js::trim(href)) {
        return false;
    }
    match madops_base::front::start::whatwg_url(js::trim(href)) {
        Some(url) => PLACEHOLDER_HOST.is_match(url.hostname.strip_suffix('.').unwrap_or(&url.hostname)),
        None => false,
    }
}

const SPAM_WORDS: [&str; 9] = ["buy now", "act now", "free money", "risk-free", "100% free", "winner", "urgent", "cash bonus", "click here"];
static REPEATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[!?]{2,}|\${2,}").expect("a fixed pattern"));

pub fn subject_problem(subject: &str) -> Option<String> {
    let letters: String = subject.chars().filter(char::is_ascii_alphabetic).collect();
    if letters.len() >= 4 && letters == letters.to_uppercase() {
        return Some("The subject is all capital letters.".into());
    }
    if REPEATED.is_match(subject) {
        return Some("The subject repeats punctuation or symbols.".into());
    }
    let lower = js::to_lower(subject);
    SPAM_WORDS.iter().find(|w| lower.contains(*w)).map(|word| format!("The subject says \"{word}\", a phrase spam filters look for."))
}

pub struct Content {
    pub links: Vec<String>,
    pub images: Vec<(f64, f64)>,
    pub text_length: usize,
}

fn unique(items: impl Iterator<Item = String>) -> Vec<String> {
    items.collect::<IndexSet<_>>().into_iter().collect()
}

pub fn content_warnings(content: &Content, subject: &str) -> Vec<Value> {
    let mut warnings = Vec::new();
    let broken = unique(content.links.iter().filter(|href| !link_works(href)).cloned());
    if !broken.is_empty() {
        warnings.push(json!({
            "code": "broken-link",
            "message": format!("{} not work as written: {}.", if broken.len() == 1 { "A link does".to_owned() } else { format!("{} links do", broken.len()) }, broken.join(", ")),
            "fix": "Write each link in full, starting with https://, such as https://example.com/page.",
            "blocking": false,
        }));
    }
    let placeholders = unique(content.links.iter().filter(|href| placeholder_link(href)).cloned());
    if !placeholders.is_empty() {
        warnings.push(json!({
            "code": "placeholder-link",
            "message": format!("{} to a placeholder address, there to be replaced with your own page: {}.", if placeholders.len() == 1 { "A link still goes".to_owned() } else { format!("{} links still go", placeholders.len()) }, placeholders.join(", ")),
            "fix": "Change each to the address of your own page.",
            "blocking": false,
        }));
    }
    if !content.images.is_empty() {
        let area: f64 = content.images.iter().map(|(w, h)| w * h).sum();
        let text = content.text_length as f64;
        if text < 200.0 * content.images.len() as f64 || area / text.max(1.0) > 2000.0 {
            warnings.push(json!({
                "code": "image-text-balance",
                "message": "The email is mostly images and little text, which spam filters distrust.",
                "fix": "Add a few sentences of text, or use smaller or fewer images.",
                "blocking": false,
            }));
        }
    }
    if let Some(problem) = subject_problem(subject) {
        warnings.push(json!({ "code": "subject", "message": problem, "fix": "Write the subject in sentence case, without repeated punctuation or pushy phrases.", "blocking": false }));
    }
    warnings
}

pub fn document_content(document: &[Value], blocks: &Blocks) -> Content {
    let all = flatten(document, blocks, 0);
    let mut links: Vec<String> = all
        .iter()
        .filter(|c| type_of(c) == "button" || (type_of(c) == "text" && matches!(prop(c, "href"), Some(Value::String(_)))))
        .map(|c| str_of(prop(c, "href")))
        .collect();
    for c in &all {
        let kind = type_of(c);
        if (kind == "text" || kind == "footer") && prop(c, "marks") == Some(&Value::Bool(true)) {
            links.extend(marked_links(&str_of(prop(c, "text"))));
        }
        if ["logo", "video-link", "review"].contains(&kind) && !str_of(prop(c, "href")).is_empty() {
            links.push(str_of(prop(c, "href")));
        }
        if kind == "products" {
            if let Some(Value::Array(items)) = prop(c, "items") {
                for item in items {
                    if item.is_object() && !str_of(item.get("href")).is_empty() {
                        links.push(str_of(item.get("href")));
                    }
                }
            }
        }
    }
    let images: Vec<(f64, f64)> = all.iter().filter(|c| type_of(c) == "image").map(|c| (num(prop(c, "width")).unwrap_or(600.0), num(prop(c, "height")).unwrap_or(300.0))).collect();
    for c in &all {
        if type_of(c) == "image" && matches!(prop(c, "href"), Some(Value::String(_))) {
            links.push(str_of(prop(c, "href")));
        }
    }
    let text = all
        .iter()
        .filter(|c| ["heading", "text", "button", "footer"].contains(&type_of(c)))
        .map(|c| str_of(prop(c, "text")))
        .collect::<Vec<_>>()
        .join(" ");
    Content { links, images, text_length: js::len16(&text) }
}

pub fn marked_links(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in mark_parts(text) {
        let lines = match part {
            MarkPart::Lines { lines } => lines,
            MarkPart::Bullets { items } | MarkPart::Numbers { items } => items,
        };
        for run in lines.into_iter().flatten() {
            if let Some(href) = run.href {
                out.push(mark_link(&href));
            }
        }
    }
    out
}

static A_HREF: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r#"(?i)<a\b[^>]*\bhref{s}*={s}*["']([^"']*)["']"#, s = js::SPACE_CLASS)).expect("a fixed pattern"));
static WIDTH: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r#"(?i)\bwidth{s}*={s}*["']?([0-9]+)"#, s = js::SPACE_CLASS)).expect("a fixed pattern"));
static HEIGHT: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r#"(?i)\bheight{s}*={s}*["']?([0-9]+)"#, s = js::SPACE_CLASS)).expect("a fixed pattern"));
static STYLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<style[\s\S]*?</style>").expect("a fixed pattern"));
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").expect("a fixed pattern"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("{}+", js::SPACE_CLASS)).expect("a fixed pattern"));

pub fn html_content(html: &str) -> Content {
    let links = A_HREF.captures_iter(html).map(|m| m.get(1).map_or("", |g| g.as_str()).to_owned()).collect();
    let images = IMG
        .find_iter(html)
        .map(|m| {
            let tag = m.as_str();
            let w = WIDTH.captures(tag).and_then(|c| c.get(1)).map_or(600.0, |g| js::number(g.as_str()));
            let h = HEIGHT.captures(tag).and_then(|c| c.get(1)).map_or(300.0, |g| js::number(g.as_str()));
            (w, h)
        })
        .collect();
    let stripped = STYLE.replace_all(html, "");
    let tagless = TAG.replace_all(&stripped, " ");
    let collapsed = SPACES.replace_all(&tagless, " ");
    Content { links, images, text_length: js::len16(js::trim(&collapsed)) }
}

pub fn placements(document: &[Value], path: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (i, c) in document.iter().enumerate() {
        if type_of(c) == "block" {
            out.push((format!("{path}.{i}.props.blockId"), str_of(prop(c, "blockId"))));
        }
        if let Some(children) = children_of(c) {
            out.extend(placements(children, &format!("{path}.{i}.children")));
        }
    }
    out
}

pub fn block_ids_in(document: &[Value]) -> Vec<String> {
    fn walk(components: &[Value], out: &mut IndexSet<String>) {
        for c in components {
            if type_of(c) == "block" {
                if let Some(Value::String(id)) = prop(c, "blockId") {
                    out.insert(id.clone());
                }
            }
            if let Some(children) = children_of(c) {
                walk(children, out);
            }
        }
    }
    let mut out = IndexSet::new();
    walk(document, &mut out);
    out.into_iter().collect()
}

pub fn detach(document: &[Value], block_id: &str, copy: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for c in document {
        if type_of(c) == "block" && prop(c, "blockId").and_then(Value::as_str) == Some(block_id) {
            out.extend(copy.iter().cloned());
            continue;
        }
        match children_of(c) {
            Some(children) => {
                let mut next = c.clone();
                next["children"] = Value::Array(detach(children, block_id, copy));
                out.push(next);
            }
            None => out.push(c.clone()),
        }
    }
    out
}
