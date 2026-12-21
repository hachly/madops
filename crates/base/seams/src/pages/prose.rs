// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::error::Error;
use madops_base_core::js::js_keys;
use madops_base_core::json::JsonObject;
use madops_base_schema::{self as z, JsRegex, Schema, js_trim, value_string};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const FILL_KINDS: [&str; 6] = ["signature", "initials", "date", "text", "checkbox", "dropdown"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fillable {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Value>,
    pub role: String,
    pub required: bool,
    pub label: String,
    pub options: Vec<String>,
}

const BLOCKS: [&str; 11] = ["paragraph", "heading", "bulletList", "orderedList", "blockquote", "table", "image", "horizontalRule", "pageBreak", "lineItems", "totals"];
const INLINE: [&str; 3] = ["text", "hardBreak", "fillable"];
const MARKS: [&str; 5] = ["bold", "italic", "underline", "strike", "link"];
const ALIGN: [&str; 4] = ["left", "center", "right", "justify"];
const LISTS_AND_TEXT: [&str; 4] = ["paragraph", "heading", "bulletList", "orderedList"];
const CELL: [&str; 5] = ["paragraph", "heading", "bulletList", "orderedList", "image"];
const NODE_KEYS: [&str; 5] = ["type", "attrs", "content", "text", "marks"];

fn holds(parent: &str) -> Option<&'static [&'static str]> {
    Some(match parent {
        "doc" => &BLOCKS,
        "paragraph" | "heading" => &INLINE,
        "bulletList" | "orderedList" => &["listItem"],
        "listItem" | "blockquote" => &LISTS_AND_TEXT,
        "table" => &["tableRow"],
        "tableRow" => &["tableCell", "tableHeader"],
        "tableCell" | "tableHeader" => &CELL,
        _ => return None,
    })
}

static FIELD_ID: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new("^[A-Za-z0-9_-]{1,64}$"));
static LINK: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::with_flags(r#"^(https?:\/\/|mailto:|tel:)[^\s<>"]+$"#, "i"));
static DATA_IMAGE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::with_flags(r"^data:image\/(png|jpeg|gif|webp);base64,", "i"));
static WEB_IMAGE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::with_flags(r#"^https:\/\/[^\s<>"]+$"#, "i"));

pub struct ProseLimits {
    pub nodes: usize,
    pub text: usize,
    pub fields: usize,
    pub depth: usize,
}

pub const PROSE_LIMITS: ProseLimits = ProseLimits { nodes: 20_000, text: 400_000, fields: 300, depth: 16 };

fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn text_of(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or("")
}

fn plain(value: &Value) -> bool {
    matches!(value, Value::Null | Value::String(_) | Value::Number(_) | Value::Bool(_))
}

fn whole_in(value: &Value, low: f64, high: f64) -> bool {
    value.as_f64().is_some_and(|n| n.fract() == 0.0 && n >= low && n <= high)
}

fn shown(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_owned(), value_string)
}

struct ProseWalk {
    nodes: usize,
    text: usize,
    ids: Vec<String>,
}

impl ProseWalk {
    fn walk(&mut self, node: &Value, parent: &str, depth: usize, at: &str) -> Result<Option<String>, Error> {
        let Some(n) = node.as_object() else {
            return Ok(Some(format!("{at} must be a node object.")));
        };
        self.nodes += 1;
        if self.nodes > PROSE_LIMITS.nodes {
            return Ok(Some(format!("A document holds at most {} nodes.", PROSE_LIMITS.nodes)));
        }
        if depth > PROSE_LIMITS.depth {
            return Ok(Some(format!("A document nests at most {} deep.", PROSE_LIMITS.depth)));
        }
        for key in js_keys(n) {
            if !NODE_KEYS.contains(&key.as_str()) {
                return Ok(Some(format!("{at}: a node holds only type, attrs, content, text and marks; \"{key}\" is not one.")));
            }
        }
        let allowed = holds(parent);
        let type_ = n.get("type").and_then(Value::as_str);
        let Some(type_) = type_.filter(|t| allowed.is_some_and(|a| a.contains(t))) else {
            return Ok(Some(format!("{at}: a {parent} cannot hold \"{}\". It holds: {}.", shown(n.get("type")), allowed.unwrap_or(&[]).join(", "))));
        };
        let empty = JsonObject::new();
        let attrs = match n.get("attrs") {
            None | Some(Value::Null) => &empty,
            Some(Value::Object(attrs)) => attrs,
            Some(_) => return Ok(Some(format!("{at}.attrs must be an object."))),
        };
        for key in js_keys(attrs) {
            let v = &attrs[key];
            if !(plain(v) || v.as_array().is_some_and(|items| items.iter().all(plain))) {
                return Ok(Some(format!("{at}.attrs.{key} must be text, a number, true or false, or a list of them.")));
            }
        }
        if let Some(align) = attrs.get("textAlign").filter(|a| !a.is_null())
            && !align.as_str().is_some_and(|a| ALIGN.contains(&a))
        {
            return Ok(Some(format!("{at}: textAlign is left, center, right or justify.")));
        }
        match type_ {
            "text" => {
                let Some(text) = n.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) else {
                    return Ok(Some(format!("{at}: a text node needs its text.")));
                };
                self.text += js_length(text);
                if self.text > PROSE_LIMITS.text {
                    return Ok(Some(format!("A document holds at most {} characters.", PROSE_LIMITS.text)));
                }
                let marks: Vec<Value> = match n.get("marks") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(items)) => items.clone(),
                    Some(Value::String(chars)) => chars.encode_utf16().map(|_| Value::String(String::new())).collect(),
                    Some(_) => return Err(Error::other("n.marks is not iterable")),
                };
                for mark in &marks {
                    let mark_type = mark.as_object().and_then(|m| m.get("type")).and_then(Value::as_str);
                    if !mark.is_object() || !mark_type.is_some_and(|t| MARKS.contains(&t)) {
                        return Ok(Some(format!("{at}: marks are {}.", MARKS.join(", "))));
                    }
                    if mark_type == Some("link") {
                        let href = mark.get("attrs").and_then(Value::as_object).and_then(|a| a.get("href"));
                        if !LINK.test(text_of(href)) {
                            return Ok(Some(format!("{at}: a link starts with https://, http://, mailto: or tel:.")));
                        }
                    }
                }
                return Ok(None);
            }
            "heading" => {
                if !attrs.get("level").and_then(Value::as_f64).is_some_and(|l| l == 1.0 || l == 2.0 || l == 3.0) {
                    return Ok(Some(format!("{at}: a heading's level is 1, 2 or 3.")));
                }
            }
            "image" => {
                if !attrs.get("src").and_then(Value::as_str).is_some_and(|src| DATA_IMAGE.test(src) || WEB_IMAGE.test(src)) {
                    return Ok(Some(format!("{at}: an image is a media library address (https://) or a PNG, JPEG, GIF or WebP in base64.")));
                }
                if let Some(width) = attrs.get("width").filter(|w| !w.is_null())
                    && !width.as_f64().is_some_and(|w| w > 0.0 && w <= 2000.0)
                {
                    return Ok(Some(format!("{at}: an image's width is a number of points up to 2000.")));
                }
                if let Some(alt) = attrs.get("alt").filter(|a| !a.is_null())
                    && !alt.as_str().is_some_and(|a| js_length(a) <= 500)
                {
                    return Ok(Some(format!("{at}: alt is text of at most 500 characters.")));
                }
                return Ok(None);
            }
            "tableCell" | "tableHeader" => {
                for span in ["colspan", "rowspan"] {
                    if let Some(v) = attrs.get(span).filter(|v| !v.is_null())
                        && !whole_in(v, 1.0, 20.0)
                    {
                        return Ok(Some(format!("{at}: {span} is a whole number from 1 to 20.")));
                    }
                }
            }
            "orderedList" => {
                if let Some(start) = attrs.get("start").filter(|v| !v.is_null())
                    && !whole_in(start, 0.0, 100_000.0)
                {
                    return Ok(Some(format!("{at}: a list starts at a whole number.")));
                }
            }
            "fillable" => {
                if let Some(found) = fillable_problem(attrs, at) {
                    return Ok(Some(found));
                }
                let id = shown(attrs.get("id"));
                if self.ids.contains(&id) {
                    return Ok(Some(format!("{at}: two fields share the id \"{id}\"; each field needs its own.")));
                }
                self.ids.push(id);
                if self.ids.len() > PROSE_LIMITS.fields {
                    return Ok(Some(format!("A document holds at most {} fields.", PROSE_LIMITS.fields)));
                }
                return Ok(None);
            }
            _ => {}
        }
        let Some(content) = n.get("content") else {
            return Ok(None);
        };
        let Some(content) = content.as_array() else {
            return Ok(Some(format!("{at}.content must be a list.")));
        };
        if holds(type_).is_none() {
            return Ok(Some(format!("{at}: a {type_} holds nothing.")));
        }
        for (i, child) in content.iter().enumerate() {
            if let Some(found) = self.walk(child, type_, depth + 1, &format!("{at}.content.{i}"))? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }
}

pub fn prose_problem(value: &Value) -> Result<Option<String>, Error> {
    let Some(doc) = value.as_object().filter(|d| d.get("type").and_then(Value::as_str) == Some("doc")) else {
        return Ok(Some("The document must be a tree whose top node is { \"type\": \"doc\" }.".to_owned()));
    };
    let Some(content) = doc.get("content").and_then(Value::as_array) else {
        return Ok(Some("The document needs its content: a list of blocks.".to_owned()));
    };
    let mut walk = ProseWalk { nodes: 0, text: 0, ids: Vec::new() };
    for (i, child) in content.iter().enumerate() {
        if let Some(found) = walk.walk(child, "doc", 1, &format!("content.{i}"))? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn fillable_problem(attrs: &JsonObject, at: &str) -> Option<String> {
    let id = attrs.get("id").and_then(Value::as_str);
    if !id.is_some_and(|id| FIELD_ID.test(id) && id != "__proto__") {
        return Some(format!("{at}: a field's id is 1 to 64 letters, digits, - or _."));
    }
    let kind = attrs.get("kind").and_then(Value::as_str);
    if !kind.is_some_and(|k| FILL_KINDS.contains(&k)) {
        return Some(format!("{at}: a field's kind is one of {}.", FILL_KINDS.join(", ")));
    }
    if !attrs.get("role").and_then(Value::as_str).is_some_and(|role| !js_trim(role).is_empty() && js_length(role) <= 60) {
        return Some(format!("{at}: a field names the role that fills it (\"Client\"), at most 60 characters."));
    }
    if attrs.get("required").is_some_and(|r| !r.is_boolean()) {
        return Some(format!("{at}: required is true or false."));
    }
    if let Some(label) = attrs.get("label").filter(|l| !l.is_null())
        && !label.as_str().is_some_and(|l| js_length(l) <= 200)
    {
        return Some(format!("{at}: a field's label is at most 200 characters."));
    }
    let options = attrs.get("options");
    if kind == Some("dropdown") {
        let Some(options) = options.and_then(Value::as_array).filter(|o| !o.is_empty() && o.len() <= 50) else {
            return Some(format!("{at}: a dropdown has 1 to 50 options."));
        };
        let mut seen: Vec<&str> = Vec::new();
        for o in options {
            let Some(o) = o.as_str().filter(|o| !js_trim(o).is_empty() && js_length(o) <= 200) else {
                return Some(format!("{at}: each option is text of at most 200 characters."));
            };
            if seen.contains(&o) {
                return Some(format!("{at}: the option \"{o}\" is there twice."));
            }
            seen.push(o);
        }
    } else if let Some(options) = options.filter(|o| !o.is_null())
        && !options.as_array().is_some_and(Vec::is_empty)
    {
        return Some(format!("{at}: only a dropdown has options."));
    }
    None
}

fn truthy(value: &Value) -> bool {
    madops_base_core::js::truthy(value)
}

pub fn fillables_in(value: &Value) -> Vec<Fillable> {
    let mut out = Vec::new();
    walk_fillables(Some(value), &mut out);
    out
}

fn walk_fillables(node: Option<&Value>, out: &mut Vec<Fillable>) {
    let Some(node) = node else { return };
    if let Some(items) = node.as_array() {
        for item in items {
            walk_fillables(Some(item), out);
        }
        return;
    }
    let Some(n) = node.as_object() else { return };
    let type_ = n.get("type").and_then(Value::as_str);
    if type_ == Some("fillable")
        && let Some(attrs) = n.get("attrs").filter(|a| truthy(a))
    {
        let a = attrs.as_object();
        let get = |key: &str| a.and_then(|a| a.get(key));
        out.push(Fillable {
            id: shown(get("id")),
            kind: get("kind").cloned(),
            role: js_trim(&shown(get("role"))).to_owned(),
            required: get("required") != Some(&Value::Bool(false)),
            label: get("label").and_then(Value::as_str).unwrap_or("").to_owned(),
            options: get("options").and_then(Value::as_array).map(|o| o.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default(),
        });
        return;
    }
    walk_fillables(n.get("content"), out);
    walk_fillables(n.get("body"), out);
    walk_fillables(n.get("children"), out);
    if type_ == Some("prose") {
        walk_fillables(n.get("props").and_then(Value::as_object).and_then(|p| p.get("doc")), out);
    }
}

pub fn map_prose_text(value: &Value, fill: &mut dyn FnMut(&str) -> String) -> Result<Value, Error> {
    match value {
        Value::Object(_) | Value::Array(_) => map_node(value, fill),
        other => Ok(other.clone()),
    }
}

fn map_node(node: &Value, fill: &mut dyn FnMut(&str) -> String) -> Result<Value, Error> {
    let Some(n) = node.as_object() else {
        if node.is_null() {
            return Err(Error::other("Cannot read properties of null (reading 'type')"));
        }
        return Ok(node.clone());
    };
    if n.get("type").and_then(Value::as_str) == Some("text")
        && let Some(text) = n.get("text").and_then(Value::as_str)
    {
        let mut out = n.clone();
        out.insert("text".into(), Value::String(fill(text)));
        return Ok(Value::Object(out));
    }
    if let Some(content) = n.get("content").and_then(Value::as_array) {
        let mut out = n.clone();
        let mapped = content.iter().map(|child| map_node(child, fill)).collect::<Result<Vec<_>, _>>()?;
        out.insert("content".into(), Value::Array(mapped));
        return Ok(Value::Object(out));
    }
    Ok(node.clone())
}

pub fn filled_in_schema() -> Schema {
    z::object([("text", z::string().max(2_000).optional()), ("image", z::string().optional()), ("checked", z::boolean().optional()), ("at", z::string().optional())])
}
