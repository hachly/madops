// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::editor::{check_locks, hash_editor_token, project_of_input};
use super::publish::{BuildErr, BuildOptions, build_project, files_of};
use crate::blocks::with_global_blocks;
use crate::deps::{deps, now_iso};
use crate::format::{Files, content_of, content_path, custom_name, page_path, site_of, write_json};
use crate::jsjson::js_parse;
use crate::save::{SaveOptions, refuse_one, save_files};
use crate::store::{LoadOptions, MODULE, ProjectRow, require_project};
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::{EXAMPLE_ID, db_of, place_of, record_tool, schemas::ID};
use madops_base::seams::declared::sites::SiteDrawing;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::{Module, z};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub fn is_key(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())
}
fn key(text: &str) -> String {
    hash_editor_token(text)[..32].to_owned()
}
pub fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
pub fn stale() -> Error {
    refuse_one("expectedVersion", "The page changed. Reopen the draft and select the element again.")
}
fn page_source(files: &Files, id: &str) -> Result<Value, Error> {
    let raw = files.get(&page_path(id)).and_then(Value::as_str).ok_or_else(stale)?;
    js_parse(raw).map_err(|_| stale())
}

const LISTS: [&str; 4] = ["items", "plans", "bullets", "links"];
fn identities(page: &mut Value, page_id: &str) {
    fn visit(node: &mut Value, f: &mut impl FnMut(&mut Value)) {
        f(node);
        if custom_name(text(node, "type")).is_none() {
            for list in LISTS {
                if let Some(items) = node.get_mut("props").and_then(|p| p.get_mut(list)).and_then(Value::as_array_mut) {
                    for item in items.iter_mut().filter(|v| v.is_object()) {
                        f(item)
                    }
                }
            }
        }
        for child in node.get_mut("children").and_then(Value::as_array_mut).into_iter().flatten() {
            visit(child, f)
        }
    }
    let salt = key(&format!("{page_id}:{page}"));
    let mut counts = HashMap::<String, usize>::new();
    let identity = |v: &Value| {
        if is_key(text(v, "_editorId")) {
            text(v, "_editorId").to_owned()
        } else {
            key(&format!("{page_id}:{v}"))
        }
    };
    let Some(body) = page["body"].as_array_mut() else {
        return;
    };
    for node in body.iter_mut() {
        visit(node, &mut |v| *counts.entry(identity(v)).or_default() += 1)
    }
    let mut at = 0;
    for node in body {
        visit(node, &mut |v| {
            let id = identity(v);
            at += 1;
            v["_editorId"] = json!(if counts.get(&id) == Some(&1) { id } else { key(&format!("{salt}:{at}")) });
        })
    }
}

pub struct Source {
    pub page: Value,
    pub elements: Vec<Value>,
    pub file: String,
}

impl Source {
    pub fn read(files: &Files, page_id: &str) -> Result<Self, Error> {
        let mut page = page_source(files, page_id)?;
        identities(&mut page, page_id);
        let mut elements = Vec::new();
        if let Some(body) = page["body"].as_array() {
            for (i, node) in body.iter().enumerate() {
                walk(files, node, &format!("/body/{i}"), &i.to_string(), &mut elements)?;
            }
        }
        Ok(Self {
            page,
            elements,
            file: page_path(page_id),
        })
    }
    pub fn find(&self, target: &str) -> Result<&Value, Error> {
        let mut found = self.elements.iter().filter(|e| e["id"] == target);
        let missing = || refuse_one("operations", format!("This page has no element {target}. Read the canvas again and use one of its element ids."));
        let first = found.next().ok_or_else(missing)?;
        if found.next().is_some() {
            return Err(missing());
        }
        Ok(first)
    }
    pub fn apply(mut self, files: &mut Files, ops: &Value) -> Result<(), Error> {
        let operations = ops.as_array().filter(|v| !v.is_empty() && v.len() <= 100).ok_or_else(stale)?;
        for op in operations {
            if op["op"] == "append" && op["target"] == "page" {
                let kind = text(&op["value"], "type");
                if !matches!(
                    kind,
                    "heading" | "text" | "button" | "image" | "hero" | "features" | "cta" | "header" | "footer" | "feature-row" | "section"
                ) && custom_name(kind).is_none()
                {
                    return Err(refuse_one("value", "Choose a supported section or a Site component."));
                }
                let mut node = json!({"type":kind,"props":op["value"]["props"],"_editorId":key(&madops_base::ids::new_id())});
                renew(&mut node);
                self.page["body"].as_array_mut().ok_or_else(stale)?.push(node);
                continue;
            }
            let e = self.find(text(op, "target"))?.clone();
            let pointer = text(&e, "pointer");
            let field = text(&e, "field");
            let pos = text(&e, "node");
            let node = self.page.pointer_mut(pos).ok_or_else(stale)?;
            if text(node, "type") == "block" {
                return Err(refuse_one("target", "This is shared content. Edit its source or detach it first."));
            }
            match text(op, "op") {
                "set" if !field.is_empty() && op["value"].is_string() => {
                    *self.page.pointer_mut(pointer).ok_or_else(stale)? = op["value"].clone();
                }
                "style" if e["style"].is_string() => {
                    let style = op["value"].as_object().ok_or_else(stale)?;
                    if !node["props"].is_null() && !node["props"].is_object() {
                        return Err(stale());
                    }
                    let mut look = &mut node["props"]["look"];
                    if !look.is_null() && !look.is_object() {
                        return Err(stale());
                    }
                    let part = text(&e, "style");
                    if !part.is_empty() {
                        look = &mut look["parts"][part];
                    }
                    for (name, value) in style {
                        if !matches!(name.as_str(), "background" | "colour" | "fontSize" | "padding" | "radius" | "lineHeight") {
                            return Err(refuse_one("operations", "Style sets only background, colour, fontSize, padding, radius and lineHeight."));
                        }
                        look[name] = value.clone();
                    }
                }
                "move" | "duplicate" | "remove" if operations.len() == 1 => {
                    let path = e["item"].as_str().unwrap_or(pos);
                    let (parent, at) = path.rsplit_once('/').ok_or_else(stale)?;
                    let at = at.parse::<usize>().map_err(|_| stale())?;
                    if path == pos && files.keys().any(|p| p.starts_with("content/") && p.ends_with(&self.file[5..])) {
                        return Err(refuse_one("target", "Reorder translated pages together with their translations."));
                    }
                    let siblings = self.page.pointer_mut(parent).and_then(Value::as_array_mut).ok_or_else(stale)?;
                    if at >= siblings.len() {
                        return Err(stale());
                    }
                    match text(op, "op") {
                        "move" => {
                            let last = siblings.len() - 1;
                            let to = op["value"].as_u64().filter(|v| *v <= last as u64).ok_or_else(|| refuse_one("operations", format!("Move to a position from 0 to {last}.")))?;
                            let item = siblings.remove(at);
                            siblings.insert(to as usize, item);
                        }
                        "duplicate" => {
                            let mut copy = siblings[at].clone();
                            renew(&mut copy);
                            siblings.insert(at + 1, copy);
                        }
                        _ => {
                            siblings.remove(at);
                        }
                    }
                }
                _ => {
                    return Err(refuse_one("operations", "Choose an editable field and a supported change."));
                }
            }
        }
        files.insert(self.file, Value::String(write_json(&self.page)));
        Ok(())
    }
}

fn renew(value: &mut Value) {
    if let Some(obj) = value.as_object_mut() {
        if obj.contains_key("_editorId") {
            obj.insert("_editorId".into(), json!(key(&madops_base::ids::new_id())));
        }
        for child in obj.values_mut() {
            renew(child)
        }
    } else if let Some(list) = value.as_array_mut() {
        for child in list {
            renew(child)
        }
    }
}

fn walk(files: &Files, node: &Value, at: &str, path: &str, out: &mut Vec<Value>) -> Result<(), Error> {
    let component = text(node, "type");
    let id = text(node, "_editorId");
    let custom = custom_name(component);
    let mut fields = HashSet::new();
    let mut source = None;
    if let Some(name) = &custom {
        for ext in ["tsx", "jsx"] {
            let file = format!("components/{name}.{ext}");
            if let Some(code) = files.get(&file).and_then(Value::as_str) {
                if let Some(info) = crate::components::read_component(&file, code)?.info {
                    fields.extend(info.editable.into_iter().map(|p| p.name));
                    source = Some(file);
                }
                break;
            }
        }
    }
    out.push(json!({"id":id,"path":path,"component":component,"node":at,"pointer":at,"field":"","style":if component=="block"{None}else{Some("")},"source":source}));
    if component == "block" {
        return Ok(());
    }
    let mut add = |owner: &Value, prefix: &str, name: &str, v: &Value, item: Option<String>| {
        if !v.is_string() || name.starts_with('_') || name.contains(['/', '~']) || matches!(name, "id" | "html" | "blockId" | "formId") {
            return;
        }
        let field = format!("{prefix}{name}");
        let owner_id = text(owner, "_editorId");
        let target = format!("{owner_id}:{}", if item.is_some() { name } else { &field });
        let style = if item.is_some() || !prefix.is_empty() || custom.is_some() {
            None
        } else {
            match name {
                "headline" => Some("headline"),
                "title" if component != "guarantee" && component != "logos" => Some("title"),
                "subheadline" | "intro" => Some("lead"),
                "buttonText" => Some("button"),
                "secondaryText" => Some("secondary"),
                "image" => Some("image"),
                "text" if matches!(component, "heading" | "text") => Some(""),
                "text" if matches!(component, "cta" | "feature-row") => Some("lead"),
                "src" if component == "image" => Some(""),
                _ => None,
            }
        };
        out.push(
            json!({"id":target,"nodeId":id,"path":path,"node":at,"field":field,"style":style,"pointer":format!("{at}/props/{field}"),"component":component,"value":v,"item":item,"source":source}),
        );
    };
    if let Some(props) = node["props"].as_object() {
        for (name, v) in props {
            if custom.is_some() && !fields.contains(name) {
                continue;
            }
            add(node, "", name, v, None);
            if custom.is_some() {
                continue;
            }
            if LISTS.contains(&name.as_str())
                && let Some(items) = v.as_array()
            {
                for (i, item) in items.iter().enumerate() {
                    if let Some(map) = item.as_object() {
                        for (k, value) in map {
                            add(item, &format!("{name}/{i}/"), k, value, Some(format!("{at}/props/{name}/{i}")))
                        }
                    }
                }
            }
            if name == "breakpoints" {
                for device in ["tablet", "phone"] {
                    if let Some(map) = v[device].as_object() {
                        for (k, value) in map {
                            add(node, &format!("breakpoints/{device}/"), k, value, None)
                        }
                    }
                }
            }
        }
    }
    for (i, child) in node["children"].as_array().into_iter().flatten().enumerate() {
        walk(files, child, &format!("{at}/children/{i}"), &format!("{path}.{i}"), out)?
    }
    Ok(())
}

fn localized(files: &Files, page: &str, language: &str) -> Result<Source, Error> {
    let mut src = Source::read(files, page)?;
    if language.is_empty() {
        return Ok(src);
    }
    if !site_of(files)["languages"]["others"].as_array().is_some_and(|all| all.iter().any(|l| l == language)) {
        return Err(stale());
    }
    let content = content_of(files, language, page).unwrap_or_else(|| json!({"texts":{}}));
    src.file = content_path(language, page);
    let keys = crate::languages::texts_of(src.page["body"].as_array().ok_or_else(stale)?, "body");
    src.elements.retain_mut(|e| {
        e["style"] = Value::Null;
        e["id"] = json!(format!("{language}:{}", text(e, "id")));
        e["pointer"] = Value::Null;
        if text(e, "field").is_empty() {
            return true;
        }
        e["nodeId"] = json!(format!("{language}:{}", text(e, "nodeId")));
        let key = format!("{}.{}", text(e, "node").trim_start_matches('/').replace('/', "."), text(e, "field"));
        if !keys.contains_key(&key) {
            return false;
        }
        e["pointer"] = json!(format!("/texts/{key}"));
        if let Some(value) = content["texts"].get(&key) {
            e["value"] = value.clone()
        }
        true
    });
    src.page = content;
    Ok(src)
}

fn edit_translation(files: &mut Files, page: &str, language: &str, ops: &Value) -> Result<(), Error> {
    let mut src = localized(files, page, language)?;
    for op in ops.as_array().ok_or_else(stale)? {
        let pointer = text(src.find(text(op, "target"))?, "pointer");
        let name = pointer.strip_prefix("/texts/").ok_or_else(stale)?.to_owned();
        if op["op"] != "set" || !op["value"].is_string() {
            return Err(stale());
        }
        src.page["texts"][name] = op["value"].clone();
    }
    files.insert(src.file, Value::String(write_json(&src.page)));
    Ok(())
}

pub async fn render(ctx: &Ctx, row: &ProjectRow, files: &Files, page: &str, revision: i64, language: &str) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let all = deps(ctx)?;
    let src = localized(files, page, language)?;
    let expanded = with_global_blocks(db_of(ctx)?, &place, files).await?;
    let resolved = page_source(&expanded, page)?;
    for el in &src.elements {
        let actual = resolved.pointer(text(el, "node")).ok_or_else(stale)?;
        if el["component"] != "block" && actual["type"] != el["component"] {
            return Err(stale());
        }
    }
    let path = site_of(files)["pages"]
        .as_array()
        .and_then(|list| list.iter().find(|entry| entry["id"] == page))
        .and_then(|entry| entry["path"].as_str())
        .ok_or_else(stale)?
        .to_owned();
    let built = build_project(&all, &place.sub_account_id, row, &expanded, &row.saved_at, BuildOptions { preview: true, editing: true })
        .await
        .map_err(BuildErr::into_error)?;
    let path = if language.is_empty() { path } else { format!("/{language}{path}") };
    let file = all.renderer.file_for(&path).await?;
    let html = built.get(&file).and_then(|f| f["body"].as_str()).ok_or_else(stale)?;
    Ok(json!({"pageId":page,"file":src.file,"revision":revision,"elements":src.elements,"html":html,"sourceHash":key(&src.page.to_string())}))
}

async fn read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = require_project(db_of(&ctx)?, &place_of(&ctx.tenant)?, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let target = files_of(&ctx, &row, input["version"].as_i64()).await?;
    render(&ctx, &row, &target.files, text(&input, "pageId"), target.version, text(&input, "language")).await
}
async fn edit(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let page = text(&input, "pageId");
    let row = require_project(db, &place, text(&input, "projectId"), &now, LoadOptions { lock: true, ..Default::default() }).await?;
    if input["expectedVersion"].as_i64() != Some(row.draft_version) {
        return Err(stale());
    }
    check_locks(&ctx, db, &place, &row.id, &[page.to_owned()], &now, None).await?;
    let mut files = row.files.clone();
    let language = text(&input, "language");
    if language.is_empty() {
        Source::read(&files, page)?.apply(&mut files, &input["operations"])?;
    } else {
        edit_translation(&mut files, page, language, &input["operations"])?;
    }
    let saved = save_files(
        &ctx,
        &deps(&ctx)?.renderer,
        db,
        &place,
        &row,
        &files,
        &now,
        SaveOptions {
            summary: "Edited the page".into(),
            expected_version: Some(row.draft_version),
            ..Default::default()
        },
    )
    .await?;
    Ok(json!({"version":saved.draft_version}))
}

pub fn operations() -> z::Schema {
    z::array(z::object([
        ("op", z::enumeration(&["set", "style", "move", "duplicate", "remove", "append"])),
        ("target", z::string().max(250)),
        ("value", z::unknown().optional()),
    ]))
    .min(1)
    .max(100)
}
pub fn wire(module: Module) -> Module {
    module.tools(vec![
        record_tool(Tool{
            name:"sites.canvas.read",title:"Read an editable Site page",description:"Use this to render a page and locate its elements. Match data-ps-path and data-ps-field to path and field, and send the matching id and revision with each change.",
            input:z::object([("projectId",ID.clone()),("pageId",ID.clone()),("language",z::string().max(30).optional()),("version",z::number().int().positive().optional())]),
            output:z::object([("html",z::string()),("file",z::string()),("pageId",ID.clone()),("revision",z::number().int()),("sourceHash",z::string()),("elements",z::array(z::unknown()))]),
            action_class:ActionClass::Read,permission:Permission{module:MODULE,action:RoleAction::View},limited_object:project_of_input(),
            examples:vec![json!({"projectId":EXAMPLE_ID,"pageId":EXAMPLE_ID})],handler:handler(read),..Tool::default()
        }),
        record_tool(Tool{
            name:"sites.canvas.edit",title:"Edit selected Site elements",description:"Use this to save a batch as one Site version. Set a string field, style an element, or move to a zero-based position, duplicate or remove one section or list item. Append to target page with value {type, props}. Read the canvas again after a conflict.",
            input:z::object([("projectId",ID.clone()),("pageId",ID.clone()),("language",z::string().max(30).optional()),("expectedVersion",z::number().int().positive()),("operations",operations())]),
            output:z::object([("version",z::number().int())]),tables:vec!["sites_projects","sites_versions"],
            action_class:ActionClass::Reversible,permission:Permission{module:MODULE,action:RoleAction::Edit},limited_object:project_of_input(),
            examples:vec![json!({"projectId":EXAMPLE_ID,"pageId":EXAMPLE_ID,"expectedVersion":1,"operations":[{"op":"set","target":"heading:text","value":"Visit us"}]})],handler:handler(edit),..Tool::default()
        })
    ])
}
