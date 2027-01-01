// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::LazyLock;

use madops_base::indexmap::IndexSet;
use madops_base::record::merge::{MergeSpot, MergeValue, address_words, empty_merge_fields, fill_merge_fields, meant_for, merge_fields_in as shared_merge_fields_in, whole_sentences};
use madops_base::seams::pages::{FORMAT_VERSION, Kind, ListFieldType, PropType, component_set, component_spec};
use madops_base::shared::{MergeGrammar, js, merge_field_uses};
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

static HEX_COLOUR: LazyLock<Regex> = LazyLock::new(|| Regex::new("^#(?:[0-9A-Fa-f]{3}|[0-9A-Fa-f]{6})$").expect("a fixed pattern"));

fn lost_words(component: &Value, path: &str) -> Option<Problem> {
    let spec = component_spec(Kind::Email, type_of(component))?;
    let lost = |props: &Map<String, Value>, words: &[&str], known: &[&str], path: &str| {
        if words.is_empty() || words.iter().any(|name| !js::trim(&str_of(props.get(*name))).is_empty()) {
            return None;
        }
        let (name, _) = props.iter().find(|(name, value)| !known.contains(&name.as_str()) && value.as_str().is_some_and(|text| !js::trim(text).is_empty() && !HEX_COLOUR.is_match(text)))?;
        Some(Problem {
            path: format!("{path}.{name}"),
            message: format!("A \"{}\" component has no \"{name}\", so what it says there would not be shown. It takes: {}.", spec.type_, known.join(", ")),
        })
    };
    let listed = spec.props.iter().any(|p| p.fields.is_some());
    let words: Vec<&str> = spec.props.iter().filter(|p| matches!(p.type_, PropType::Text | PropType::RichText | PropType::Html) && p.name != "alt" && !listed).map(|p| p.name.as_str()).collect();
    let known: Vec<&str> = spec.props.iter().map(|p| p.name.as_str()).collect();
    lost(props_of(component), &words, &known, path).or_else(|| {
        spec.props.iter().filter_map(|p| Some((p, p.fields.as_ref()?))).find_map(|(p, fields)| {
            let known: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
            let words: Vec<&str> = fields.iter().filter(|f| f.type_ == ListFieldType::Text).map(|f| f.name.as_str()).collect();
            prop(component, &p.name)?.as_array()?.iter().enumerate().find_map(|(i, item)| lost(item.as_object()?, &words, &known, &format!("{path}.{}.{i}", p.name)))
        })
    })
}

pub fn unsafe_component(document: &[Value], path: &str) -> Option<Problem> {
    let safe = safe_components();
    for (i, component) in document.iter().enumerate() {
        let kind = type_of(component);
        if !safe.iter().any(|s| s == kind) {
            return Some(Problem { path: format!("{path}.{i}.type"), message: format!("\"{kind}\" is not an email-safe component. Use one of: {}.", safe.join(", ")) });
        }
        if let Some(problem) = lost_words(component, &format!("{path}.{i}.props")) {
            return Some(problem);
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

pub fn document_texts(document: &[Value]) -> Vec<String> {
    let shaped: Vec<Value> = document
        .iter()
        .map(|c| json!({ "props": c.get("props").cloned().unwrap_or(Value::Null), "children": children_of(c).cloned().unwrap_or_default() }))
        .collect();
    let mut texts = Vec::new();
    strings(&Value::Array(shaped), &mut texts);
    texts
}

pub fn document_fields(document: &[Value]) -> Vec<String> {
    unique(document_texts(document).into_iter().flat_map(|text| merge_fields_in(&text)))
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

#[derive(Default)]
pub struct LeftOut {
    pub without: Vec<String>,
    pub held: bool,
}

struct Leaving<'a> {
    value: MergeValue<'a>,
    out: LeftOut,
    said: Vec<String>,
    kept_button: bool,
    lost_button: bool,
}

impl Leaving<'_> {
    fn words(&mut self, words: &mut Value, html: bool) -> bool {
        let Some(text) = words.as_str() else { return false };
        let whole = whole_sentences(text, self.value, MergeGrammar::default(), html);
        self.said.push(if html { TAGS.replace_all(text, "\n").into_owned() } else { text.to_owned() });
        if whole.without.is_empty() {
            return true;
        }
        self.out.held |= whole.without.iter().any(|field| meant_for(field));
        self.out.without.extend(whole.without);
        let left = !js::trim(&whole.text).is_empty();
        *words = json!(whole.text);
        left
    }

    fn no_address(&mut self, href: Option<&Value>) -> bool {
        let Some(href) = href.and_then(Value::as_str) else { return false };
        let empty = empty_merge_fields(href, self.value, MergeGrammar::default());
        let start = href.split_once("://").map_or(href, |(_, rest)| rest);
        let gone = merge_field_uses(start, MergeGrammar::default()).first().is_some_and(|first| first.index == 0 && empty.contains(&first.field));
        if gone {
            self.out.without.extend(empty);
        }
        gone
    }

    fn keep(&mut self, component: &mut Value) -> bool {
        if let Some(children) = component.get_mut("children").and_then(Value::as_array_mut) {
            children.retain_mut(|child| self.keep(child));
        }
        let kind = type_of(component).to_owned();
        let Some(props) = component.get_mut("props").and_then(Value::as_object_mut) else { return true };
        match kind.as_str() {
            "heading" | "text" => props.get_mut("text").is_none_or(|text| self.words(text, false)),
            "html" => props.get_mut("html").is_none_or(|html| self.words(html, true)),
            "footer" => {
                let said = self.said.len();
                let kept = props.get_mut("text").is_none_or(|text| self.words(text, false));
                self.said.truncate(said);
                kept
            }
            "button" | "video-link" | "review" => {
                if self.no_address(props.get("href")) {
                    self.lost_button = true;
                    return false;
                }
                self.kept_button = true;
                let address = address_words(props.get("href").and_then(Value::as_str).unwrap_or(""));
                for key in ["text", "label", "button", "alt"] {
                    let Some(words) = props.get(key).and_then(Value::as_str) else { continue };
                    let empty = empty_merge_fields(words, self.value, MergeGrammar::default());
                    if empty.is_empty() {
                        continue;
                    }
                    self.out.without.extend(empty);
                    if kind == "button" { props.insert(key.into(), json!(address)) } else { props.shift_remove(key) };
                }
                true
            }
            "image" | "logo" => {
                if self.no_address(props.get("href")) {
                    props.shift_remove("href");
                }
                true
            }
            "products" | "faq" => {
                if let Some(items) = props.get_mut("items").and_then(Value::as_array_mut) {
                    items.retain_mut(|item| {
                        let Some(item) = item.as_object_mut() else { return true };
                        if self.no_address(item.get("href")) {
                            item.shift_remove("href");
                        }
                        let first = if kind == "faq" { ["question", "answer"] } else { ["name", "description"] };
                        first.map(|key| item.get_mut(key).is_none_or(|words| self.words(words, false))) == [true, true] || kind == "products"
                    });
                    return !items.is_empty();
                }
                true
            }
            _ => true,
        }
    }
}

pub fn leave_out(page: &mut Value, value: MergeValue<'_>) -> LeftOut {
    let mut leaving = Leaving { value, out: LeftOut::default(), said: Vec::new(), kept_button: false, lost_button: false };
    if let Some(body) = page.get_mut("body").and_then(Value::as_array_mut) {
        body.retain_mut(|component| leaving.keep(component));
    }
    let says = leaving.kept_button || !whole_sentences(&leaving.said.join("\n"), value, MergeGrammar::default(), false).held;
    let mut out = leaving.out;
    out.held |= !says || (leaving.lost_button && !leaving.kept_button);
    out.without.sort();
    out.without.dedup();
    out
}

pub fn mark_code(document: &mut [Value], code: bool) {
    if let [only] = document && type_of(only) == "html" && let Some(props) = only.get_mut("props").and_then(Value::as_object_mut) {
        props.entry("code").or_insert(Value::Bool(code));
    }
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

static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").expect("a fixed pattern"));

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
                let wordless = all.iter().any(|c| type_of(c) == "button" && js::trim(&str_of(prop(c, "text"))).is_empty());
                let problem = if image {
                    Some("An image has no alt text, so readers who block images see nothing there.")
                } else if button {
                    Some("A button has no link.")
                } else if wordless {
                    Some("A button has no words.")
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

pub const DEAD_BUTTON: &str = "button-link";

fn dead_button(c: &Value) -> Option<String> {
    if !["button", "video-link", "review"].contains(&type_of(c)) {
        return None;
    }
    let href = str_of(prop(c, "href"));
    if type_of(c) == "button" && js::trim(&str_of(prop(c, "text"))).is_empty() {
        return Some(if js::trim(&href).is_empty() { "A button has no words and no link.".to_owned() } else { format!("The button to {href} has no words.") });
    }
    if link_works(&href) && !placeholder_link(&href) {
        return None;
    }
    let words = ["button", "text", "label"].iter().map(|key| str_of(prop(c, key))).find(|words| !js::trim(words).is_empty()).unwrap_or_else(|| "Untitled".into());
    let state = if js::trim(&href).is_empty() {
        "has no link".to_owned()
    } else if link_works(&href) {
        format!("still goes to the example address {href}")
    } else {
        format!("goes to {href}, which is not a web address")
    };
    Some(format!("The button \"{}\" {state}.", js::trim(&words)))
}

pub struct Content {
    pub dead_buttons: Vec<String>,
    pub links: Vec<String>,
    pub images: Vec<(f64, f64)>,
    pub text_length: usize,
}

fn unique(items: impl Iterator<Item = String>) -> Vec<String> {
    items.collect::<IndexSet<_>>().into_iter().collect()
}

pub fn content_warnings(content: &Content, subject: &str) -> Vec<Value> {
    let mut warnings = Vec::new();
    if !content.dead_buttons.is_empty() {
        warnings.push(json!({ "code": DEAD_BUTTON, "message": content.dead_buttons.join(" "), "fix": "Open the email and give each button its words and where it goes.", "blocking": true }));
    }
    let broken = unique(content.links.iter().filter(|href| !js::trim(href).is_empty() && !link_works(href)).cloned());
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
    Content { dead_buttons: unique(all.iter().filter_map(dead_button)), links, images, text_length: js::len16(&text) }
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
    Content { dead_buttons: Vec::new(), links, images, text_length: js::len16(js::trim(&collapsed)) }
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
