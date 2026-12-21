// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::tool::Tool;
use madops_base_schema::{self as z, Def, Schema};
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

fn marked(schema: &Schema) -> bool {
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

fn unwrapped(schema: &Schema) -> &Schema {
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
