// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::stringify;
use madops_base::record::{Place, db_of, not_found, rows};
use regex::Regex;
use serde_json::{Map, Value};

use crate::booking_block::with_booking_addresses;
use crate::format::{FileKind, Files, file_kind, keys, write_json};
use crate::jsjson::js_parse;
use madops_base::js::truthy_at as truthy;

pub const BLOCK_KIND: &str = "sites-block";
pub const BLOCK_TYPE: &str = "block";

#[derive(Clone, Debug)]
pub struct BlockRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub component: Value,
    pub version: i64,
    pub deleted_at: Option<String>,
}

impl BlockRow {
    pub fn from_row(row: &madops_base::db::Row) -> Self {
        Self {
            id: row.string("id"),
            name: row.string("name"),
            kind: row.string("kind"),
            component: row.value("component"),
            version: row.i64("version").unwrap_or(0),
            deleted_at: row.str("deleted_at"),
        }
    }
}

pub const BLOCK_SELECT: &str = "SELECT id, name, kind, component, version::text AS version, deleted_at FROM sites_blocks";

pub async fn live_blocks(db: &Db, place: &Place, ids: &[String]) -> Result<HashMap<String, BlockRow>, Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut unique: Vec<String> = Vec::new();
    for id in ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    let found = rows(
        db,
        &format!("{BLOCK_SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL"),
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&unique)],
    )
    .await?;
    Ok(found.iter().map(BlockRow::from_row).map(|b| (b.id.clone(), b)).collect())
}

static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid"));

fn type_error(what: &str) -> Error {
    Error::other(format!("TypeError: {what}"))
}

fn prop<'a>(node: &'a Value, key: &str) -> Result<Option<&'a Value>, Error> {
    match node {
        Value::Null => Err(type_error(&format!("Cannot read properties of null (reading '{key}')"))),
        Value::Object(map) => Ok(map.get(key)),
        _ => Ok(None),
    }
}

fn children_of(node: &Value) -> Result<Option<&Vec<Value>>, Error> {
    let children = prop(node, "children")?;
    if !truthy(children) {
        return Ok(None);
    }
    match children {
        Some(Value::Array(items)) => Ok(Some(items)),
        _ => Err(type_error("node.children is not iterable")),
    }
}

pub enum BlockId {
    NotBlock,
    Bad,
    Id(String),
}

pub fn block_id_of(node: &Value) -> Result<BlockId, Error> {
    if prop(node, "type")?.and_then(Value::as_str) != Some(BLOCK_TYPE) {
        return Ok(BlockId::NotBlock);
    }
    let id = node.get("props").and_then(|p| p.get("blockId")).and_then(Value::as_str);
    Ok(match id {
        Some(id) if UUID.is_match(id) => BlockId::Id(id.to_owned()),
        _ => BlockId::Bad,
    })
}

pub fn without_ids(node: &Value) -> Value {
    let mut out = Map::new();
    if let Some(type_) = node.get("type") {
        out.insert("type".into(), type_.clone());
    }
    if let Some(props) = node.get("props") {
        let rest = match props {
            Value::Object(map) => Value::Object(keys(map).into_iter().filter(|key| key != "id").map(|key| (key.clone(), map[&key].clone())).collect()),
            _ => Value::Object(Map::new()),
        };
        out.insert("props".into(), rest);
    }
    if let Some(children) = node.get("children") {
        let items = children.as_array().map(|items| items.iter().map(without_ids).collect()).unwrap_or_default();
        out.insert("children".into(), Value::Array(items));
    }
    Value::Object(out)
}

pub fn holds_block(node: &Value) -> Result<bool, Error> {
    if prop(node, "type")?.and_then(Value::as_str) == Some(BLOCK_TYPE) {
        return Ok(true);
    }
    let Some(children) = node.get("children").filter(|c| !c.is_null()) else { return Ok(false) };
    let Value::Array(children) = children else { return Err(type_error("node.children.some is not a function")) };
    for child in children {
        if holds_block(child)? {
            return Ok(true);
        }
    }
    Ok(false)
}

struct Body {
    path: String,
    doc: Map<String, Value>,
}

fn bodies(files: &Files) -> Vec<Body> {
    let mut out = Vec::new();
    for path in keys(files) {
        let kind = file_kind(&path);
        if kind != Some(FileKind::Page) && kind != Some(FileKind::Content) {
            continue;
        }
        let Some(text) = files.get(&path).and_then(Value::as_str) else { continue };
        if let Ok(Value::Object(doc)) = js_parse(text)
            && doc.get("body").is_some_and(Value::is_array)
        {
            out.push(Body { path, doc });
        }
    }
    out
}

fn body_of(doc: &Map<String, Value>) -> &[Value] {
    doc.get("body").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn ids_in(nodes: &[Value], into: &mut Vec<String>) -> Result<(), Error> {
    for node in nodes {
        if let BlockId::Id(id) = block_id_of(node)?
            && !into.contains(&id)
        {
            into.push(id);
        }
        if let Some(Value::String(_)) = node.get("children") {
            continue;
        }
        if let Some(children) = children_of(node)? {
            ids_in(children, into)?;
        }
    }
    Ok(())
}

pub fn block_ids_in(nodes: &[Value]) -> Result<Vec<String>, Error> {
    let mut ids = Vec::new();
    ids_in(nodes, &mut ids)?;
    Ok(ids)
}

fn with_body(doc: &Map<String, Value>, body: Vec<Value>) -> String {
    let mut next = doc.clone();
    next.insert("body".into(), Value::Array(body));
    write_json(&Value::Object(next))
}

pub async fn resolve_saved_blocks(db: &Db, place: &Place, files: &Files) -> Result<Files, Error> {
    let docs = bodies(files);
    let mut ids = Vec::new();
    for body in &docs {
        ids_in(body_of(&body.doc), &mut ids)?;
    }
    let marker = format!("\"type\":\"{BLOCK_TYPE}\"");
    let has_reference = docs.iter().any(|body| stringify(&Value::Array(body_of(&body.doc).to_vec())).contains(&marker));
    if !has_reference {
        return Ok(files.clone());
    }
    let found = live_blocks(db, place, &ids).await?;
    let mut out = files.clone();
    for body in &docs {
        let mut copied = false;
        let walked = walk_saved(body_of(&body.doc), &found, &mut copied)?;
        if copied {
            out.insert(body.path.clone(), Value::String(with_body(&body.doc, walked)));
        }
    }
    Ok(out)
}

fn walk_saved(nodes: &[Value], found: &HashMap<String, BlockRow>, copied: &mut bool) -> Result<Vec<Value>, Error> {
    let mut out = Vec::with_capacity(nodes.len());
    for node in nodes {
        match block_id_of(node)? {
            BlockId::NotBlock => match children_of(node)? {
                Some(children) => {
                    let mut next = node.clone();
                    next["children"] = Value::Array(walk_saved(children, found, copied)?);
                    out.push(next);
                }
                None => out.push(node.clone()),
            },
            BlockId::Bad => return Err(not_found().into()),
            BlockId::Id(id) => {
                let Some(block) = found.get(&id) else { return Err(not_found().into()) };
                if block.kind == "global" {
                    out.push(node.clone());
                } else {
                    *copied = true;
                    out.push(without_ids(&block.component));
                }
            }
        }
    }
    Ok(out)
}

pub fn names_blocks(files: &Files) -> Result<bool, Error> {
    for body in bodies(files) {
        for node in body_of(&body.doc) {
            if holds_block(node)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub async fn drawn_files(ctx: &Ctx, place: &Place, files: &Files) -> Result<Files, Error> {
    with_booking_addresses(ctx, crate::business_name::named_files(with_global_blocks(db_of(ctx)?, place, files).await?)).await
}

async fn with_global_blocks(db: &Db, place: &Place, files: &Files) -> Result<Files, Error> {
    let docs = bodies(files);
    let mut ids = Vec::new();
    for body in &docs {
        ids_in(body_of(&body.doc), &mut ids)?;
    }
    if ids.is_empty() {
        return Ok(files.clone());
    }
    let found = live_blocks(db, place, &ids).await?;
    let mut out = files.clone();
    for body in &docs {
        let mut holds = false;
        for node in body_of(&body.doc) {
            if holds_block(node)? {
                holds = true;
                break;
            }
        }
        if !holds {
            continue;
        }
        out.insert(body.path.clone(), Value::String(with_body(&body.doc, walk_global(body_of(&body.doc), &found)?)));
    }
    Ok(out)
}

fn walk_global(nodes: &[Value], found: &HashMap<String, BlockRow>) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for node in nodes {
        match block_id_of(node)? {
            BlockId::NotBlock => match children_of(node)? {
                Some(children) => {
                    let mut next = node.clone();
                    next["children"] = Value::Array(walk_global(children, found)?);
                    out.push(next);
                }
                None => out.push(node.clone()),
            },
            BlockId::Bad => {}
            BlockId::Id(id) => {
                if let Some(block) = found.get(&id) {
                    out.push(without_ids(&block.component));
                }
            }
        }
    }
    Ok(out)
}

fn index_of(part: &str) -> Option<usize> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(part.parse::<usize>().unwrap_or(usize::MAX))
}

pub fn node_at<'a>(body: &'a [Value], path: &str) -> Option<&'a Value> {
    let parts: Vec<&str> = path.split('.').collect();
    if parts[0] != "body" || parts.len() % 2 != 0 {
        return None;
    }
    let mut nodes: &[Value] = body;
    let mut found: Option<&Value> = None;
    let mut i = 1;
    while i < parts.len() {
        let index = index_of(parts[i])?;
        let here = nodes.get(index)?;
        found = Some(here);
        if i + 1 < parts.len() {
            if parts[i + 1] != "children" {
                return None;
            }
            nodes = here.get("children").and_then(Value::as_array).map_or(&[], Vec::as_slice);
        }
        i += 2;
    }
    found
}

pub fn replace_at(body: &[Value], path: &str, next: &Value) -> Vec<Value> {
    let parts: Vec<f64> = path.split('.').skip(1).filter(|p| *p != "children").map(|p| madops_base::shared::js::number(p)).collect();
    fn go(nodes: &[Value], depth: usize, parts: &[f64], next: &Value) -> Vec<Value> {
        nodes
            .iter()
            .enumerate()
            .map(|(i, node)| {
                if parts.get(depth).copied() != Some(i as f64) {
                    return node.clone();
                }
                if depth == parts.len() - 1 {
                    return next.clone();
                }
                let children = node.get("children").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
                let mut out = match node {
                    Value::Object(map) => map.clone(),
                    _ => Map::new(),
                };
                out.insert("children".into(), Value::Array(go(children, depth + 1, parts, next)));
                Value::Object(out)
            })
            .collect()
    }
    go(body, 0, &parts, next)
}
