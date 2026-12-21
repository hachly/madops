// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex, Weak};

use madops_base_schema::{Def, Node, Schema};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NamedBy {
    Staff,
    Record,
    Read(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathPart {
    Key(String),
    Index(usize),
}

impl std::fmt::Display for PathPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Key(key) => f.write_str(key),
            Self::Index(at) => write!(f, "{at}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedId {
    pub path: Vec<PathPart>,
    pub id: String,
    pub names: NamedBy,
}

static NAMES: Mutex<Vec<(Weak<Node>, NamedBy)>> = Mutex::new(Vec::new());

fn names_of(schema: &Schema) -> Option<NamedBy> {
    let held = NAMES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    held.iter().find(|(node, _)| std::ptr::eq(node.as_ptr(), Arc::as_ptr(&schema.0))).map(|(_, names)| names.clone())
}

pub fn names_id(names: NamedBy) -> Schema {
    names_id_of(names, madops_base_schema::uuid())
}

pub fn names_id_of(names: NamedBy, schema: Schema) -> Schema {
    let mut held = NAMES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    held.retain(|(node, _)| node.strong_count() > 0);
    let pointer = Arc::as_ptr(&schema.0);
    match held.iter_mut().find(|(node, _)| std::ptr::eq(node.as_ptr(), pointer)) {
        Some(slot) => slot.1 = names,
        None => held.push((Arc::downgrade(&schema.0), names)),
    }
    schema
}

pub fn named_ids(schema: &Schema, input: &Value) -> Vec<NamedId> {
    let mut out: Vec<(String, NamedId)> = Vec::new();
    visit(schema, input, &[], 0, &mut out);
    out.into_iter().map(|(_, named)| named).collect()
}

fn visit(node: &Schema, value: &Value, path: &[PathPart], depth: usize, out: &mut Vec<(String, NamedId)>) {
    if depth > 24 || value.is_null() {
        return;
    }
    if let Some(names) = names_of(node) {
        if let Value::String(id) = value {
            let key = path.iter().map(ToString::to_string).collect::<Vec<_>>().join("\u{0}");
            let named = NamedId { path: path.to_vec(), id: id.clone(), names };
            match out.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = named,
                None => out.push((key, named)),
            }
        }
        return;
    }
    let deeper = |part: PathPart| {
        let mut next = path.to_vec();
        next.push(part);
        next
    };
    match node.def() {
        Def::Optional(inner) | Def::Nullable(inner) | Def::Default(inner, _) | Def::Prefault(inner, _) | Def::NonOptional(inner) | Def::Readonly(inner) | Def::Catch(inner, _) => {
            visit(inner, value, path, depth + 1, out);
        }
        Def::Pipe(input, _) => visit(input, value, path, depth + 1, out),
        Def::Lazy(lazy) => visit(lazy.inner(), value, path, depth + 1, out),
        Def::Array(element) => {
            if let Value::Array(items) = value {
                for (i, item) in items.iter().enumerate() {
                    visit(element, item, &deeper(PathPart::Index(i)), depth + 1, out);
                }
            }
        }
        Def::Object { shape, .. } => {
            if let Value::Object(map) = value {
                for (key, field) in shape {
                    if let Some(item) = map.get(key) {
                        visit(field, item, &deeper(PathPart::Key(key.clone())), depth + 1, out);
                    }
                }
            }
        }
        Def::Record { value: item_schema, .. } => {
            if let Value::Object(map) = value {
                for (key, item) in map {
                    visit(item_schema, item, &deeper(PathPart::Key(key.clone())), depth + 1, out);
                }
            }
        }
        Def::Union(options) | Def::DiscriminatedUnion { options, .. } => {
            for option in options {
                visit(option, value, path, depth + 1, out);
            }
        }
        _ => {}
    }
}
