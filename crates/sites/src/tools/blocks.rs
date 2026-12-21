// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Module;
use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::{same_value, stringify};
use madops_base::params;
use madops_base::record::schemas::ID;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{EXAMPLE_ID, Place, changed, db_of, not_found, one, place_of, record_tool, rows};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::blocks::{BLOCK_KIND, BLOCK_SELECT, BLOCK_TYPE, BlockRow, block_ids_in, holds_block, node_at, replace_at, without_ids};
use crate::deps::{deps, now_iso};
use crate::drawing::Renderer;
use crate::format::{FileKind, Files, Problem, SITE_FILE, STYLE_FILE, check_files, empty_site, file_kind, page_of, page_path, site_node, site_of, write_json};
use crate::save::{SaveOptions, refuse, save_files};
use crate::schemas::document_node;
use crate::store::{LoadOptions, MODULE, require_project};

fn block_schema() -> Schema {
    z::object([("id", ID.clone()), ("name", z::string()), ("kind", z::enumeration(&["global", "saved"])), ("component", document_node()), ("version", z::number().int())])
}

fn usage_schema() -> Schema {
    z::object([("projectId", ID.clone()), ("projectName", z::string()), ("pageId", ID.clone()), ("published", z::boolean())])
}

fn block_out(row: &BlockRow) -> Value {
    json!({ "id": row.id, "name": row.name, "kind": row.kind, "component": row.component, "version": row.version })
}

fn state_of(row: &BlockRow) -> Value {
    json!({ "name": row.name, "kind": row.kind, "component": row.component, "deletedAt": row.deleted_at })
}

async fn load_block(db: &Db, place: &Place, id: &str, lock: bool) -> Result<BlockRow, Error> {
    let sql = format!("{BLOCK_SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL {}", if lock { "FOR UPDATE" } else { "" });
    let row = one(db, &sql, params![&place.sub_account_id, &place.account_id, id]).await?;
    row.as_ref().map(BlockRow::from_row).ok_or_else(|| not_found().into())
}

async fn write_block(db: &Db, place: &Place, id: &str, state: &Value, now: &str) -> Result<i64, Error> {
    let deleted_at = state.get("deletedAt").filter(|v| !v.is_null()).map_or(Param::Null, Param::from);
    let row = one(
        db,
        "UPDATE sites_blocks SET name = $4, kind = $5, component = $6, deleted_at = $7, updated_at = greatest($8::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id),
            Param::from(&state["name"]),
            Param::from(&state["kind"]),
            Param::from(stringify(&state["component"])),
            deleted_at,
            Param::from(now),
        ],
    )
    .await?;
    let Some(row) = row else { return Err(Error::other(format!("block {id} vanished during the call"))) };
    Ok(row.i64("version").unwrap_or(0))
}

pub struct BlockTarget;

#[async_trait]
impl RecordUndoTarget for BlockTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM sites_blocks WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, record_id]).await?;
        Ok(row.map(|r| r.i64("version").unwrap_or(0)))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let at = one(db, "SELECT now() AS now", &[]).await?.and_then(|r| r.str("now")).unwrap_or_default();
        let current = one(db, &format!("{BLOCK_SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), params![&place.sub_account_id, &place.account_id, record_id]).await?;
        let Some(current) = current.as_ref().map(BlockRow::from_row) else { return Err(Error::other(format!("block {record_id} is gone"))) };
        let next = if state.is_null() {
            let mut next = state_of(&current);
            next["deletedAt"] = json!(at);
            next
        } else {
            state.clone()
        };
        Ok(Restored { version: write_block(db, place, record_id, &next, &at).await?, ..Restored::default() })
    }
}

pub fn block_undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(BLOCK_KIND, Arc::new(BlockTarget))]
}

async fn check_component(renderer: &Renderer, files: &Files, component: &Value, path: &str) -> Result<(), Error> {
    if holds_block(component)? {
        return Err(refuse(&[Problem::new(path, "A block cannot hold another block.")]));
    }
    let probe_id = "00000000-0000-7000-8000-000000000000";
    let site = site_of(files);
    let mut probe = files.clone();
    probe.insert(page_path(probe_id), Value::String(write_json(&json!({ "format": 1, "kind": "web", "body": [component] }))));
    let mut next_site = site.clone();
    let mut pages = site["pages"].as_array().cloned().unwrap_or_default();
    pages.push(json!({ "id": probe_id, "name": "Block", "path": "/x-block-check" }));
    next_site["pages"] = Value::Array(pages);
    probe.insert("site.json".to_owned(), Value::String(write_json(&next_site)));
    let (_, problems) = check_files(renderer, &probe).await?;
    let prefix = page_path(probe_id);
    let found: Vec<Problem> = problems
        .into_iter()
        .filter(|p| p.path.starts_with(&prefix))
        .map(|p| {
            let at = p.path.find("#body.0").map_or(-1, |i| js::unit_of_byte(&p.path, i) as i64);
            Problem::new(format!("{path}{}", js::slice(&p.path, at + "#body.0".len() as i64, None)), p.message)
        })
        .collect();
    if !found.is_empty() {
        return Err(refuse(&found));
    }
    Ok(())
}

async fn uses_of(db: &Db, place: &Place, id: &str) -> Result<Vec<Value>, Error> {
    let found = rows(
        db,
        "SELECT p.id, p.name, (p.live IS NOT NULL) AS published, v.files FROM sites_projects p
       JOIN sites_versions v ON v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id AND v.version = p.draft_version
       WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.deleted_at IS NULL AND p.purged_at IS NULL AND v.files::text LIKE '%' || $3 || '%'
       ORDER BY p.created_at, p.id",
        params![&place.sub_account_id, &place.account_id, id],
    )
    .await?;
    let mut out = Vec::new();
    for project in &found {
        let files: Files = project.value("files").as_object().cloned().unwrap_or_default();
        let site = site_of(&files);
        for page in site["pages"].as_array().map_or(&[][..], Vec::as_slice) {
            let page_id = page["id"].as_str().unwrap_or("");
            let body: Vec<Value> = page_of(&files, page_id).and_then(|p| p.get("body").and_then(Value::as_array).cloned()).unwrap_or_default();
            let suffix = format!("/{page_id}.json");
            let in_translation = files.iter().any(|(path, text)| file_kind(path) == Some(FileKind::Content) && path.ends_with(&suffix) && text.as_str().unwrap_or("").contains(id));
            if block_ids_in(&body)?.iter().any(|b| b == id) || in_translation {
                out.push(json!({ "projectId": project.string("id"), "projectName": project.string("name"), "pageId": page_id, "published": project.bool("published").unwrap_or(false) }));
            }
        }
    }
    Ok(out)
}

async fn save(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let project = require_project(db, &place, input["projectId"].as_str().unwrap_or(""), &now, LoadOptions { lock: true, trash: false }).await?;
    let page_id = input["pageId"].as_str().unwrap_or("");
    let Some(page) = page_of(&project.files, page_id) else { return Err(refuse(&[Problem::new("pageId", "This project has no such page.")])) };
    let path = input["path"].as_str().unwrap_or("");
    let body: Vec<Value> = page.get("body").and_then(Value::as_array).cloned().unwrap_or_default();
    let Some(node) = node_at(&body, path).cloned() else { return Err(refuse(&[Problem::new("path", format!("This page has nothing at {path}: name a part such as body.1."))])) };
    let name = input["name"].as_str().unwrap_or("").to_owned();
    let kind = input["kind"].as_str().unwrap_or("").to_owned();
    let named = node.get("props").and_then(|p| p.get("blockId")).and_then(Value::as_str).filter(|_| node.get("type").and_then(Value::as_str) == Some(BLOCK_TYPE));
    let already = match named {
        Some(block) => one(db, &format!("{BLOCK_SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL"), params![&place.sub_account_id, &place.account_id, block]).await?.as_ref().map(BlockRow::from_row),
        None => None,
    };
    if let Some(already) = already
        && kind == "global"
        && already.kind == "global"
        && already.name == name
    {
        return Ok(kept(&ctx, block_out(&already)));
    }
    if holds_block(&node)? {
        return Err(refuse(&[Problem::new("path", "This part already is, or holds, a block; save the parts around it instead.")]));
    }
    let component = without_ids(&node);
    let id = new_id();
    let state = json!({ "name": name, "kind": kind, "component": component, "deletedAt": null });
    db.execute(
        "INSERT INTO sites_blocks (sub_account_id, account_id, id, name, kind, component, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $7)",
        params![&place.sub_account_id, &place.account_id, &id, &name, &kind, stringify(&component), &now],
    )
    .await?;
    changed(&ctx, BLOCK_KIND, &id, None, (&state, 1));
    if kind == "global" {
        let next_body = replace_at(&body, path, &json!({ "type": BLOCK_TYPE, "props": { "blockId": id } }));
        let mut next_page = page.as_object().cloned().unwrap_or_default();
        next_page.insert("body".into(), Value::Array(next_body));
        let mut files = project.files.clone();
        files.insert(page_path(page_id), Value::String(write_json(&Value::Object(next_page))));
        save_files(&ctx, &all.renderer, db, &place, &project, &files, &now, SaveOptions { summary: format!("Saved {name} as a global section"), ..SaveOptions::default() }).await?;
    }
    Ok(block_out(&load_block(db, &place, &id, false).await?))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = load_block(db, &place, input["id"].as_str().unwrap_or(""), true).await?;
    let uses = if row.kind == "global" { uses_of(db, &place, &row.id).await? } else { Vec::new() };
    if input.get("delete") == Some(&Value::Bool(true)) {
        if !uses.is_empty() {
            let mut where_: Vec<String> = Vec::new();
            for u in &uses {
                let name = u["projectName"].as_str().unwrap_or("").to_owned();
                if !where_.contains(&name) {
                    where_.push(name);
                }
            }
            return Err(refuse(&[Problem::new("delete", format!("{} is still used in {}. Take it out of those pages first.", row.name, where_.join(", ")))]));
        }
        let mut next = state_of(&row);
        next["deletedAt"] = json!(now);
        let version = write_block(db, &place, &row.id, &next, &now).await?;
        changed(&ctx, BLOCK_KIND, &row.id, Some((&state_of(&row), row.version)), (&next, version));
        let mut block = block_out(&row);
        block["version"] = json!(version);
        return Ok(json!({ "block": block, "affected": [] }));
    }
    let mut component = row.component.clone();
    if let Some(given) = input.get("component") {
        let files = match uses.first() {
            None => {
                let mut files = Files::new();
                files.insert(SITE_FILE.to_owned(), Value::String(write_json(&empty_site())));
                files.insert(STYLE_FILE.to_owned(), Value::String(write_json(&json!({ "tokens": {}, "css": "", "fonts": [] }))));
                files
            }
            Some(first) => require_project(db, &place, first["projectId"].as_str().unwrap_or(""), &now, LoadOptions::default()).await?.files,
        };
        check_component(&all.renderer, &files, given, "component").await?;
        component = without_ids(given);
    }
    let mut next = state_of(&row);
    next["name"] = json!(input.get("name").and_then(Value::as_str).unwrap_or(&row.name));
    next["component"] = component;
    if same_value(&next, &state_of(&row)) {
        return Ok(kept(&ctx, json!({ "block": block_out(&row), "affected": uses })));
    }
    let version = write_block(db, &place, &row.id, &next, &now).await?;
    changed(&ctx, BLOCK_KIND, &row.id, Some((&state_of(&row), row.version)), (&next, version));
    Ok(json!({ "block": block_out(&load_block(db, &place, &row.id, false).await?), "affected": uses }))
}

async fn usage(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = load_block(db, &place, input["id"].as_str().unwrap_or(""), false).await?;
    let uses = if row.kind == "global" { uses_of(db, &place, &row.id).await? } else { Vec::new() };
    Ok(json!({ "uses": uses }))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db_of(&ctx)?,
        &format!("{BLOCK_SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND ($3::text IS NULL OR kind = $3) ORDER BY lower(name), id LIMIT 500"),
        params![&place.sub_account_id, &place.account_id, input.get("kind").and_then(Value::as_str)],
    )
    .await?;
    let blocks: Vec<Value> = found.iter().map(|r| block_out(&BlockRow::from_row(r))).collect();
    Ok(json!({ "blocks": blocks }))
}

pub fn tools() -> Vec<Tool> {
    let edit = || Permission { module: MODULE, action: RoleAction::Edit };
    let view = || Permission { module: MODULE, action: RoleAction::View };
    vec![
        record_tool(Tool {
            name: "sites.blocks.save",
            title: "Save part of a page as a block",
            description: "Saves the part of a page at `path` (\"body.1\", \"body.0.children.2\") as a global section or a saved block, under a name. A page uses one as { type: \"block\", props: { blockId } }. A global section stays shared, and the page it came from uses it from now on; a saved block is copied into each page that takes it, when that page is saved.",
            input: z::object([("projectId", ID.clone()), ("pageId", ID.clone()), ("path", z::string().max(200)), ("name", z::string().trim().min(1).max(120)), ("kind", z::enumeration(&["global", "saved"]))]),
            output: block_schema(),
            tables: vec!["sites_blocks", "sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            examples: vec![
                json!({ "projectId": EXAMPLE_ID, "pageId": EXAMPLE_ID, "path": "body.0", "name": "Footer", "kind": "global" }),
                json!({ "projectId": EXAMPLE_ID, "pageId": EXAMPLE_ID, "path": "body.0", "name": "Hero", "kind": "saved" }),
            ],
            handler: handler(save),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.blocks.update",
            title: "Change or delete a block",
            description: "Changes a block's component or name: a global section changes every draft that uses it at once (affected names each, so they can be republished together with sites.projects.publish ids), a saved block only what pages take from now on. With delete, sends it to the trash: refused while a global section is used, naming where.",
            input: z::object([("id", ID.clone()), ("component", site_node().optional()), ("name", z::string().trim().min(1).max(120).optional()), ("delete", z::boolean().optional())]),
            output: z::object([("block", block_schema()), ("affected", z::array(usage_schema()))]),
            tables: vec!["sites_blocks"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Footer" }), json!({ "id": EXAMPLE_ID, "delete": true })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.blocks.usage",
            title: "Where a block is used",
            description: "Every draft page of the Sub-account's projects that uses a global section, with whether its project is published, so a change can be checked before it is saved. A saved block is copied into pages, so it lists none.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("uses", z::array(usage_schema()))]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(usage),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.blocks.list",
            title: "List global sections and saved blocks",
            description: "The Sub-account's global sections and saved blocks (kind narrows them), by name: each with its component, which a page places as { type: \"block\", props: { blockId } }. Deleted ones are left out.",
            input: z::object([("kind", z::enumeration(&["global", "saved"]).optional())]),
            output: z::object([("blocks", z::array(block_schema()))]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({}), json!({ "kind": "global" })],
            handler: handler(list),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
