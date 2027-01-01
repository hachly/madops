// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::editor::{check_locks, hash_editor_token, project_of_input};
use super::publish::{BuildErr, BuildOptions, build_project, files_of};
use super::store::{PRODUCT_GET, REVIEW_SUMMARIES, shown_products};
use crate::blocks::drawn_files;
use crate::blog_serve::{BlogPlace, fill_posts, live_posts};
use crate::business_name::{business_name, in_html, named_page};
use crate::deps::{deps, now_iso};
use crate::form_host::canvas_forms;
use crate::format::{Files, STYLE_FILE, UPLOADED, content_of, content_path, custom_name, page_path, site_of, write_json};
use crate::jsjson::js_parse;
use crate::page_fields::{fields_of, language_of, page_fields};
use crate::save::{SaveOptions, any_changed_since, refuse_one, save_files, uploaded_as_files};
use crate::starters::sample;
use crate::store::{LoadOptions, MODULE, ProjectRow, require_project};
use crate::store_serve::fill_products;
use crate::webinar_serve::{fill_times, upcoming_times};
use madops_base::context::Ctx;
use madops_base::error::{Error, ErrorCode};
use madops_base::record::country::{place_language, place_zone};
use madops_base::db::Db;
use madops_base::record::{EXAMPLE_ID, Place, db_of, place_of, record_tool, schemas::ID};
use madops_base::seams::declared::sites::SiteDrawing;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::{Module, z};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
pub use madops_base::json::text_of as text;

pub fn is_key(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())
}
fn key(text: &str) -> String {
    hash_editor_token(text)[..32].to_owned()
}
pub fn stale() -> Error {
    refuse_one("expectedVersion", "The page changed. Reopen the draft and select the element again.")
}
pub async fn require_same_page(db: &Db, place: &Place, row: &ProjectRow, input: &Value, page: &str, language: &str) -> Result<(), Error> {
    let version = input["expectedVersion"].as_i64().ok_or_else(stale)?;
    if any_changed_since(db, place, row, version, &[page_path(page), content_path(language, page)]).await? {
        return Err(stale());
    }
    Ok(())
}
fn page_source(files: &Files, id: &str) -> Result<Value, Error> {
    if files.contains_key(UPLOADED) {
        return Err(uploaded_as_files());
    }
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
        named_page(&mut page);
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
    pub fn apply(mut self, files: &mut Files, ops: &Value, now_ms: i64) -> Result<(), Error> {
        let operations = ops.as_array().filter(|v| !v.is_empty() && v.len() <= 100).ok_or_else(stale)?;
        for op in operations {
            if op["op"] == "append" {
                let after = if op["target"] == "page" { None } else { text(self.find(text(op, "target"))?, "node").split('/').nth(2).and_then(|at| at.parse::<usize>().ok()) };
                let kind = text(&op["value"], "type");
                let mut node = new_node(kind, &op["value"]["props"], now_ms)?;
                node["_editorId"] = json!(key(&madops_base::ids::new_id()));
                let body = self.page["body"].as_array_mut().ok_or_else(stale)?;
                let end = body.len() - usize::from(body.last().is_some_and(|last| last["type"] == "footer") && kind != "footer");
                let at = after.map_or(end, |after| (after + 1).min(body.len()));
                if !PLAIN.contains(&kind) {
                    body.insert(at, node);
                } else if let Some(section) = at.checked_sub(1).and_then(|before| body.get_mut(before)).filter(|last| last["type"] == "section" && last["props"]["role"].is_null() && last["props"]["visibleWhen"].is_null()) {
                    if let Some(children) = section["children"].as_array_mut() {
                        children.push(node);
                    } else {
                        section["children"] = json!([node]);
                    }
                } else {
                    body.insert(at, json!({"type":"section","_editorId":key(&madops_base::ids::new_id()),"children":[node]}));
                }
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
                "set" if field == "level" => {
                    node["props"]["level"] = op["value"].as_i64().filter(|level| (1..=4).contains(level)).map(|level| json!(level)).ok_or_else(|| refuse_one("operations", "A heading's size is 1 to 4: 1 is the largest."))?;
                }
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

const PLAIN: [&str; 5] = ["heading", "text", "button", "image", "form"];

fn new_node(kind: &str, props: &Value, now_ms: i64) -> Result<Value, Error> {
    if !props.is_object()
        && let Some(finished) = sample(kind, now_ms)
    {
        return Ok(finished);
    }
    if matches!(kind, "video" | "countdown")
        && let Some(mut section) = sample(kind, now_ms)
    {
        for (name, value) in props.as_object().into_iter().flatten() {
            section["children"][0]["props"][name] = value.clone();
        }
        return Ok(section);
    }
    let section = matches!(kind, "header" | "hero" | "features" | "feature-row" | "testimonials" | "stats" | "logos" | "steps" | "faq" | "pricing" | "guarantee" | "cta" | "footer" | "section");
    if !section && !PLAIN.contains(&kind) && custom_name(kind).is_none() {
        return Err(refuse_one("value", "Choose a supported section or a Site component."));
    }
    Ok(json!({ "type": kind, "props": props }))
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
        if !v.is_string() || name.starts_with('_') || name.contains(['/', '~']) || matches!(name, "id" | "html" | "blockId") || (name == "formId" && component != "form") {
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
    if component == "heading" {
        out.push(json!({"id":format!("{id}:level"),"nodeId":id,"path":path,"node":at,"field":"level","style":null,"pointer":format!("{at}/props/level"),"component":component,"value":node["props"]["level"].as_i64().unwrap_or(1).to_string(),"item":null,"source":null}));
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

pub const DRAWN_WITH: [&str; 6] = ["calendars.get", "custom-values.list", "phone-numbers.list", "settings.business-hours.get", PRODUCT_GET, REVIEW_SUMMARIES];

pub async fn render(ctx: &Ctx, row: &ProjectRow, files: &Files, page: &str, revision: i64, language: &str) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let all = deps(ctx)?;
    let mut src = localized(files, page, language)?;
    let db = db_of(ctx)?;
    let business = business_name(db, &place).await?;
    let expanded = drawn_files(ctx, &place, files).await?;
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
    let built = build_project(&all, &place.sub_account_id, row, &expanded, &row.saved_at, BuildOptions { preview: true, editing: true, canvas: Some(ctx.now()) })
        .await
        .map_err(BuildErr::into_error)?;
    let path = if language.is_empty() { path } else { format!("/{language}{path}") };
    let file = all.renderer.file_for(&path).await?;
    let html = in_html(built.get(&file).and_then(|f| f["body"].as_str()).ok_or_else(stale)?, &business);
    let fields = page_fields(ctx, &business, &fields_of(&format!("{html}{}", src.page)), language_of(&html)).await?;
    let html = fields.in_editor(&html);
    let html = match row.type_.as_str() {
        "store" => {
            let products = match shown_products(ctx, &row.settings).await {
                Err(Error::Tool(error)) if error.code == ErrorCode::Forbidden => Vec::new(),
                read => read?,
            };
            let filled = fill_products(&html, &products, file == "index.html", place_language(db, &place).await?, |_| None);
            if products.is_empty() { filled.replace("<ul class=\"ps-products\"></ul>", "<div class=\"ps-hole\">The products you choose show here</div>") } else { filled }
        }
        "blog" => {
            let blog = BlogPlace { sub_account_id: place.sub_account_id.clone(), account_id: place.account_id.clone(), project_id: row.id.clone(), name: row.name.clone(), language: place_language(db, &place).await?, feed: false, zone: place_zone(db, &place).await? };
            fill_posts(&html, &blog, &live_posts(db, &blog, &now_iso(ctx)).await?)?
        }
        "webinar" => fill_times(&html, &upcoming_times(&row.settings, ctx.now())),
        _ => html,
    };
    let forms: Vec<String> = src.elements.iter().filter(|e| e["component"] == "form" && e["field"] == "formId").map(|e| text(e, "value").to_owned()).collect();
    let forms = canvas_forms(ctx, expanded.get(STYLE_FILE).and_then(Value::as_str), &forms).await?;
    for e in &mut src.elements {
        if let Some(value) = e["value"].as_str() {
            e["value"] = json!(fields.in_field(value));
        }
    }
    Ok(json!({"pageId":page,"file":src.file,"revision":revision,"elements":src.elements,"html":html,"forms":forms,"sourceHash":key(&src.page.to_string())}))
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
    let language = text(&input, "language");
    require_same_page(db, &place, &row, &input, page, language).await?;
    check_locks(&ctx, db, &place, &row.id, &[page.to_owned()], &now, None).await?;
    let mut files = row.files.clone();
    let source = localized(&files, page, language)?;
    let spoken = site_of(&files)["languages"]["default"].clone();
    let fields = page_fields(&ctx, &business_name(db, &place).await?, &fields_of(&source.page.to_string()), if language.is_empty() { spoken.as_str().unwrap_or("en") } else { language }).await?;
    let mut operations = input["operations"].clone();
    for op in operations.as_array_mut().into_iter().flatten().filter(|op| op["op"] == "set") {
        if let Some(typed) = op["value"].as_str()
            && let Ok(element) = source.find(text(op, "target"))
        {
            op["value"] = json!(fields.kept(text(element, "value"), typed));
        }
    }
    if language.is_empty() {
        source.apply(&mut files, &operations, ctx.now())?;
    } else {
        edit_translation(&mut files, page, language, &operations)?;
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
            output:z::object([("html",z::string()),("file",z::string()),("pageId",ID.clone()),("revision",z::number().int()),("sourceHash",z::string()),("elements",z::array(z::unknown())),("forms",z::record(z::string(),z::string()))]),
            includes:DRAWN_WITH.to_vec(),action_class:ActionClass::Read,permission:Permission{module:MODULE,action:RoleAction::View},limited_object:project_of_input(),
            examples:vec![json!({"projectId":EXAMPLE_ID,"pageId":EXAMPLE_ID})],handler:handler(read),..Tool::default()
        }),
        record_tool(Tool{
            name:"sites.canvas.edit",title:"Edit selected Site elements",description:"Use this to save a batch as one Site version. Set a string field, style an element, or move to a zero-based position, duplicate or remove one section or list item. Append with value {type, props} to target page, or to an element's id to add after its section; a heading's level is 1 (largest) to 4. Without props a section comes finished, with sample words to retype: hero, features (columns), feature-row (picture and text), video, countdown, testimonials, pricing (price box), faq, logos, steps, guarantee or cta. A video's props are {src}, a countdown's {until, message}, a form's {formId}, a calendar's {calendarId}. Read the canvas again after a conflict.",
            input:z::object([("projectId",ID.clone()),("pageId",ID.clone()),("language",z::string().max(30).optional()),("expectedVersion",z::number().int().positive()),("operations",operations())]),
            output:z::object([("version",z::number().int())]),tables:vec!["sites_projects","sites_versions"],includes:vec!["custom-values.list","phone-numbers.list","settings.business-hours.get"],
            action_class:ActionClass::Reversible,permission:Permission{module:MODULE,action:RoleAction::Edit},limited_object:project_of_input(),
            examples:vec![json!({"projectId":EXAMPLE_ID,"pageId":EXAMPLE_ID,"expectedVersion":1,"operations":[{"op":"set","target":"heading:text","value":"Visit us"}]})],handler:handler(edit),..Tool::default()
        })
    ])
}
