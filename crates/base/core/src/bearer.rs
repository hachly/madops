// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::borrow::Cow;
use std::sync::LazyLock;

use crate::tool::Tool;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base_schema::{self as z, Def, Schema};
use regex::{Captures, Regex};
use serde_json::Value;

use crate::marks::{Marks, inner_or_out, union_options};

static BEARER: Marks<()> = Marks::new();
static CREDENTIAL: Marks<String> = Marks::new();

pub fn bearer_text(schema: Schema) -> Schema {
    BEARER.set(&schema, ());
    schema
}

pub fn bearer_string() -> Schema {
    bearer_text(z::string())
}

pub fn credential_text(what: &str, schema: Schema) -> Schema {
    CREDENTIAL.set(&schema, what.to_owned());
    bearer_text(schema)
}

pub const BEARER_PREFIX: &str = "CQ0KIAkN";
pub const SIGNED_LEAD: &str = "\t\r\n \t\r";
const BEARER_UUID: &str = "5ec2e7ed";
pub const CODE_MASK: &str = "******";
pub const HIDDEN: &str = "\u{2022}\u{2022}\u{2022}\u{2022}";

pub fn new_bearer() -> String {
    let mut bytes = [0u8; 24];
    rand::fill(&mut bytes[..]);
    format!("{BEARER_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
}

pub fn new_bearer_uuid() -> String {
    format!("{BEARER_UUID}{}", &uuid::Uuid::new_v4().to_string()[BEARER_UUID.len()..])
}

pub fn is_bearer(value: &str) -> bool {
    BEARER_TOKEN.is_match(value)
}

pub fn bare_token(given: &str) -> &str {
    given.strip_prefix(BEARER_PREFIX).unwrap_or(given)
}

static BEARER_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"{BEARER_PREFIX}[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]{{43}})?|{BEARER_UUID}-[0-9a-f]{{4}}-4[0-9a-f]{{3}}-[89ab][0-9a-f]{{3}}-[0-9a-f]{{12}}")).expect("a fixed pattern"));

const PORTAL_LINKS: &str = "/portal/[^/?#\\s]+/(?:join|reset|sign-in|delete-account)\\?link=";

static CUSTOMER_LINKS: LazyLock<[(String, String); 8]> = LazyLock::new(|| {
    let id = "[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}";
    let of = |n: usize| format!("[A-Za-z0-9_-]{{{n}}}");
    [
        (format!("/book/manage/{id}/|/(?:estimates|purchase-review|snapshots/shared)/|/video/[^/?#\\s]+\\?response="), of(32)),
        (format!("/book/details/{id}/|/trials/"), format!("{id}\\.{}", of(24))),
        ("/(?:campaign-review|cards|documents|invoices|social-invite|testimonial)/".to_owned(), of(43)),
        ("/watch/".to_owned(), format!("[0-9a-f]{{32}}{}", of(43))),
        ("/site-review/".to_owned(), "[0-9a-f]{48}".to_owned()),
        ("/checkouts/".to_owned(), id.to_owned()),
        ("/reviews/[^/?#\\s]+\\?request=|/_ps/review-link/".to_owned(), "[0-9a-f]{24}".to_owned()),
        ("/(?:consent/confirm|email/(?:unsubscribe|preferences|confirm)|reports/unsubscribe)\\?token=".to_owned(), format!("(?:eyJ|WyJ)[A-Za-z0-9_-]+\\.{}", of(43))),
    ]
});

static OLD_LINKS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let portal = (PORTAL_LINKS.to_owned(), "[A-Za-z0-9_-]{43}".to_owned());
    CUSTOMER_LINKS.iter().chain([&portal]).map(|(at, token)| Regex::new(&format!("({at})({token})([^A-Za-z0-9_-]|$)")).expect("a fixed pattern")).collect()
});

static SENT_WHOLE: LazyLock<Regex> = LazyLock::new(|| {
    let at = CUSTOMER_LINKS.iter().map(|(at, _)| at.as_str()).collect::<Vec<_>>().join("|");
    Regex::new(&format!("(?:{at})[A-Za-z0-9._-]+|{BEARER_UUID}-[0-9a-f-]{{27}}")).expect("a fixed pattern")
});

pub fn hide_secrets(text: &str) -> String {
    let short = |token: &str| format!("{}{HIDDEN}", &token[..4]);
    let mut out = BEARER_TOKEN.replace_all(text, |c: &Captures| short(&c[0]));
    for old in OLD_LINKS.iter() {
        let next = old.replace_all(&out, |c: &Captures| {
            let random = c[2].bytes().any(|b| b.is_ascii_uppercase()) || c[2].bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
            if random { format!("{}{}{}", &c[1], short(&c[2]), &c[3]) } else { c[0].to_owned() }
        });
        if let Cow::Owned(changed) = next {
            out = Cow::Owned(changed);
        }
    }
    out.into_owned()
}

pub fn hide_sign_ins(text: &str) -> String {
    let (mut out, mut at) = (String::new(), 0);
    for whole in SENT_WHOLE.find_iter(text) {
        out.push_str(&hide_secrets(&text[at..whole.start()]));
        out.push_str(whole.as_str());
        at = whole.end();
    }
    out + &hide_secrets(&text[at..])
}

pub fn with_code(text: &str, code: Option<&str>) -> String {
    code.map_or_else(|| text.to_owned(), |code| text.replace(CODE_MASK, code))
}

pub fn hide_secrets_in(value: &Value) -> Value {
    each_text(value, hide_secrets)
}

pub fn hide_sign_ins_in(value: &Value) -> Value {
    each_text(value, hide_sign_ins)
}

fn each_text(value: &Value, hide: fn(&str) -> String) -> Value {
    match value {
        Value::String(text) => Value::String(hide(text)),
        Value::Array(items) => Value::Array(items.iter().map(|item| each_text(item, hide)).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), each_text(v, hide))).collect()),
        other => other.clone(),
    }
}

pub(crate) fn marked(schema: &Schema) -> bool {
    let mut node = Some(schema);
    for _ in 0..8 {
        let Some(at) = node else { return false };
        if BEARER.get(at).is_some() {
            return true;
        }
        node = inner_or_out(at);
    }
    false
}

fn credential_mark(schema: &Schema) -> Option<String> {
    let mut node = Some(schema);
    for _ in 0..8 {
        let at = node?;
        if let Some(what) = CREDENTIAL.get(at) {
            return Some(what);
        }
        node = inner_or_out(at);
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextLeaf {
    pub path: String,
    pub key: String,
    pub bearer: bool,
    pub credential: Option<String>,
}

pub(crate) fn unwrapped(schema: &Schema) -> &Schema {
    let mut at = schema;
    while let Some(next) = inner_or_out(at) {
        at = next;
    }
    at
}

pub fn text_leaves(schema: &Schema) -> Vec<TextLeaf> {
    let mut out = Vec::new();
    leaves(schema, "", 0, &mut out);
    out
}

fn leaves(schema: &Schema, prefix: &str, depth: usize, out: &mut Vec<TextLeaf>) {
    let def = unwrapped(schema);
    if depth > 6 {
        return;
    }
    if let Def::Array(element) = &def.0.def {
        return leaves(element, prefix, depth + 1, out);
    }
    if let Some(options) = union_options(def) {
        for option in options {
            leaves(option, prefix, depth + 1, out);
        }
        return;
    }
    let Def::Object { shape, .. } = &def.0.def else { return };
    for (key, node) in shape {
        let inner = unwrapped(node);
        let array_element = match &inner.0.def {
            Def::Array(element) => Some(element),
            _ => None,
        };
        let element = array_element.unwrap_or(inner);
        let path = format!("{prefix}{key}");
        if matches!(element.0.def, Def::String { .. }) && !out.iter().any(|leaf| leaf.path == path) {
            let credential = credential_mark(node).or_else(|| array_element.and_then(credential_mark));
            let bearer = marked(node) || array_element.is_some_and(marked);
            out.push(TextLeaf { path: path.clone(), key: key.clone(), bearer, credential });
        }
        leaves(node, &format!("{path}."), depth + 1, out);
    }
}

pub fn covered_by(path: &str, listed: &[&str]) -> bool {
    listed.iter().any(|p| path == *p || path.starts_with(&format!("{p}.")))
}

pub fn credential_of(tool: &Tool) -> Option<String> {
    match tool.answers_credential {
        Some(Some(what)) => return Some(what.to_owned()),
        Some(None) => {}
        None => {}
    }
    let bearer: Vec<&str> = tool.bearer.as_ref().map(|(paths, _)| paths.clone()).unwrap_or_default();
    text_leaves(&tool.output).into_iter().find(|leaf| leaf.credential.is_some() && !covered_by(&leaf.path, &bearer)).and_then(|leaf| leaf.credential)
}

pub fn has_path(schema: &Schema, path: &str) -> bool {
    let mut parts = path.split('.');
    let head = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    let mut def = schema;
    loop {
        match &def.0.def {
            Def::Array(element) => def = element,
            _ => match inner_or_out(def) {
                Some(next) => def = next,
                None => break,
            },
        }
    }
    if let Some(options) = union_options(def) {
        return options.iter().any(|option| has_path(option, path));
    }
    let Def::Object { shape, .. } = &def.0.def else { return false };
    let Some((_, node)) = shape.iter().find(|(key, _)| key == head) else { return rest.is_empty() && z::OBJECT_PROTOTYPE.contains(&head) };
    rest.is_empty() || has_path(node, &rest.join("."))
}

pub fn without_secrets_of(tool: &Tool, data: &Value) -> Value {
    let mut paths: Vec<&str> = Vec::new();
    paths.extend(tool.shown_once.iter().copied());
    paths.extend(tool.not_shown_once.iter().copied());
    if let Some((bearer, _)) = &tool.bearer {
        paths.extend(bearer.iter().copied());
    }
    without_bearer(data, &paths)
}

pub fn without_bearer(data: &Value, paths: &[&str]) -> Value {
    let mut out = data.clone();
    for path in paths {
        let parts: Vec<&str> = path.split('.').collect();
        out = nulled(&out, &parts);
    }
    out
}

fn nulled(value: &Value, path: &[&str]) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(|item| nulled(item, path)).collect()),
        Value::Object(record) => {
            let Some((head, rest)) = path.split_first() else { return value.clone() };
            let Some(found) = record.get(*head) else { return value.clone() };
            let mut out = record.clone();
            out.insert((*head).to_owned(), if rest.is_empty() { Value::Null } else { nulled(found, rest) });
            Value::Object(out)
        }
        _ => value.clone(),
    }
}
