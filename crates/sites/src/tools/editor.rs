// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::Module;
use madops_base::Platform;
use madops_base::collate::locale_compare;
use madops_base::context::{CallResult, Ctx, OutsideAgain, OutsideOptions};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ToolError};
use madops_base::identity::authenticate::SecretQuery;
use madops_base::identity::{SCOPED_PREFIX, ScopedCredential, ScopedCredentialLookup, ScopedHolder};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::{at_account_price, bearer_text};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, one, place_of, record_tool, rows};
use madops_base::seams::declared::sites::{DrawError, SiteDrawing};
use madops_base::seams::pages::token_ref;
use madops_base::shared::ai::dictation_audio;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, Permission, RoleAction, Spends, Tool, UndoRule, handler};
use madops_base::z;
use rand::RngExt;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::components::read_component;
use crate::deps::{deps, now_iso};
use crate::drawing::Renderer;
use crate::format::{Files, custom_name, keys, page_of, site_of};
use crate::library::library;
use crate::prop_labels::prop_label;
use crate::save::refuse;
use crate::format::Problem;
use crate::schemas::instant;
use crate::store::{LoadOptions, MODULE, require_project};
use madops_base::json::text_of as text;

pub const EDITOR_SECONDS: i64 = 60 * 60;
pub const LEASE_SECONDS: i64 = 2 * 60;

pub const EDITOR_TOOLS: [&str; 13] = [
    "sites.editor.forms",
    "sites.editor.generation",
    "sites.editor.media",
    "sites.editor.media.upload",
    "sites.files.read",
    "sites.files.write",
    "sites.pages.update",
    "sites.previews.create",
    "sites.projects.publish",
    "sites.versions.list",
    "sites.versions.restore",
    "sites.editor.components",
    "sites.editor.transcribe",
];

pub struct EditorCredentials {
    pub platform: Platform,
    pub editor: Option<(String, String)>,
}

#[async_trait]
impl ScopedCredentialLookup for EditorCredentials {
    async fn find(&self, query: &SecretQuery) -> Result<Option<ScopedCredential>, Error> {
        let hash = query.secret_hash.clone();
        let account = query.account_id.clone();
        let now = iso_ms(self.platform.now());
        let found = self
            .platform
            .database
            .system(|db| async move {
                Ok(db
                    .query(
                        "SELECT e.sub_account_id::text, e.project_id::text, e.principal_id, e.expires_at, e.created_at, p.site_key FROM sites_editor_sessions e
           LEFT JOIN sites_projects p ON p.sub_account_id = e.sub_account_id AND p.account_id = e.account_id AND p.id = e.project_id
         WHERE e.token_hash = $1 AND e.account_id = $2 AND e.principal_kind = 'user' AND e.closed_at IS NULL AND e.expires_at > $3",
                        &[Param::from(hash.as_str()), Param::from(account.as_str()), Param::from(now.as_str())],
                    )
                    .await?)
            })
            .await?;
        let Some(row) = found.first() else { return Ok(None) };
        let site_key = row.str("site_key");
        let origin = match (&self.editor, site_key) {
            (Some((scheme, domain)), Some(key)) => Some(format!("{scheme}://{key}.{domain}")),
            _ => None,
        };
        Ok(Some(ScopedCredential {
            sub_account_id: row.string("sub_account_id"),
            tools: EDITOR_TOOLS.iter().map(|t| (*t).to_owned()).collect(),
            object: row.string("project_id"),
            expires_at: row.ms("expires_at").unwrap_or(0),
            origin,
            holder: ScopedHolder::User { user_id: row.string("principal_id"), opened_at: row.ms("created_at").unwrap_or(0) },
        }))
    }
}

pub fn editor_credentials(platform: &Platform, editor: Option<(String, String)>) -> Arc<dyn ScopedCredentialLookup> {
    Arc::new(EditorCredentials { platform: platform.clone(), editor })
}

pub type LimitedObject = Arc<dyn Fn(Value, Ctx) -> futures::future::BoxFuture<'static, Result<Option<String>, Error>> + Send + Sync>;

pub fn project_of_input() -> Option<LimitedObject> {
    Some(Arc::new(|input: Value, _ctx: Ctx| Box::pin(async move { Ok(input.get("projectId").and_then(Value::as_str).map(str::to_owned)) })))
}

pub fn hash_editor_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

struct Holder {
    principal_kind: String,
    principal_id: String,
    name: String,
}

fn same_caller(ctx: &Ctx, kind: &str, id: &str) -> bool {
    kind == ctx.tenant.principal.kind.as_str() && id == ctx.tenant.principal.id
}

async fn holder_of(db: &Db, place: &Place, project_id: &str, page_id: &str, now: &str) -> Result<Option<Holder>, Error> {
    let found = one(
        db,
        "SELECT principal_kind, principal_id, name FROM sites_editor_sessions
     WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND page_id = $4 AND mode = 'edit' AND closed_at IS NULL AND coalesce(held_until, expires_at) > $5
     ORDER BY created_at LIMIT 1",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(project_id), Param::from(page_id), Param::from(now)],
    )
    .await?;
    Ok(found.map(|row| Holder { principal_kind: row.string("principal_kind"), principal_id: row.string("principal_id"), name: row.string("name") }))
}

pub struct MadeFor {
    pub kind: String,
    pub id: String,
}

pub async fn check_locks(ctx: &Ctx, db: &Db, place: &Place, project_id: &str, page_ids: &[String], now: &str, made_for: Option<&MadeFor>) -> Result<(), Error> {
    let mut seen: Vec<&String> = Vec::new();
    for page_id in page_ids {
        if seen.contains(&page_id) {
            continue;
        }
        seen.push(page_id);
        let holder = holder_of(db, place, project_id, page_id, now).await?;
        let Some(holder) = holder else { continue };
        let theirs = made_for.is_some_and(|m| holder.principal_kind == m.kind && holder.principal_id == m.id);
        if !theirs && !same_caller(ctx, &holder.principal_kind, &holder.principal_id) {
            return Err(refuse(&[Problem::new(
                "expectedVersion",
                format!("{} is editing this page in the visual editor, so it cannot be saved now; nothing of their work is overwritten. Try again once they leave the page.", holder.name),
            )]));
        }
    }
    Ok(())
}

static TOUCHED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:pages|content/[a-z]{2})/([0-9a-f-]{36})\.json$").expect("touched"));

pub fn pages_touched(before: &Files, after: &Files) -> Vec<String> {
    let mut paths: Vec<String> = keys(before);
    for path in keys(after) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    let mut ids: Vec<String> = Vec::new();
    for path in paths {
        if before.get(&path) == after.get(&path) {
            continue;
        }
        if let Some(found) = TOUCHED.captures(&path) {
            let id = found[1].to_owned();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

pub async fn parts_of(renderer: &Renderer, files: &Files, page_id: &str) -> Result<Vec<Value>, Error> {
    let Some(page) = page_of(files, page_id) else { return Ok(Vec::new()) };
    let mut custom: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
    for path in keys(files) {
        if !path.starts_with("components/") {
            continue;
        }
        let source = files.get(&path).and_then(Value::as_str).unwrap_or("");
        if let Some(info) = read_component(&path, source)?.info {
            custom.insert(info.name.clone(), info.editable.iter().map(|e| (e.name.clone(), e.label.clone())).collect());
        }
    }
    let lib = library(renderer).await?;
    let mut out = Vec::new();
    fn walk(nodes: &[Value], base: &str, lib: &crate::library::Library, custom: &HashMap<String, Vec<(String, Option<String>)>>, out: &mut Vec<Value>) {
        for (i, node) in nodes.iter().enumerate() {
            let path = format!("{base}.{i}");
            let type_ = node.get("type").and_then(Value::as_str).unwrap_or("");
            let spec = lib.spec(type_);
            let name = custom_name(type_);
            let empty = serde_json::Map::new();
            let props = node.get("props").and_then(Value::as_object).unwrap_or(&empty);
            let overrides: Vec<String> = spec
                .map(|s| s.props.iter().filter(|p| p.token.is_some() && props.get(&p.name).is_some() && token_ref(&props[&p.name]).is_none()).filter_map(|p| p.token.clone()).collect())
                .unwrap_or_default();
            let controls: Vec<(String, Option<String>)> = match spec {
                Some(s) => s.props.iter().map(|p| (p.name.clone(), None)).collect(),
                None => custom.get(name.as_deref().unwrap_or("")).cloned().unwrap_or_default(),
            };
            let mut labels = serde_json::Map::new();
            for (control, label) in &controls {
                labels.insert(control.clone(), json!(prop_label(control, label.as_deref())));
            }
            out.push(json!({
                "path": path,
                "type": type_,
                "editable": spec.is_some(),
                "custom": name.is_some(),
                "controls": controls.iter().map(|(c, _)| c.clone()).collect::<Vec<_>>(),
                "labels": labels,
                "overrides": overrides,
            }));
            if let Some(Value::Array(children)) = node.get("children") {
                walk(children, &format!("{path}.children"), lib, custom, out);
            }
        }
    }
    let body = page.get("body").and_then(Value::as_array).cloned().unwrap_or_default();
    walk(&body, "body", lib, &custom, &mut out);
    Ok(out)
}

fn sub(place: &Place) -> Param {
    Param::from(place.sub_account_id.as_str())
}

fn acc(place: &Place) -> Param {
    Param::from(place.account_id.as_str())
}

async fn standing(ctx: &Ctx, db: &Db, place: &Place, project_id: &str, page_id: &str, now: &str) -> Result<(&'static str, Value), Error> {
    let may_edit = ctx.services.may_do(MODULE, RoleAction::Edit).await?;
    let other = holder_of(db, place, project_id, page_id, now).await?.filter(|h| !same_caller(ctx, &h.principal_kind, &h.principal_id));
    let mode = if may_edit && other.is_none() { "edit" } else { "read-only" };
    Ok((mode, other.map_or(Value::Null, |h| json!({ "kind": h.principal_kind, "id": h.principal_id, "name": h.name }))))
}

async fn open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, text(&input, "projectId"), &now, LoadOptions::default()).await?;
    let site = site_of(&row.files);
    let pages = site["pages"].as_array().cloned().unwrap_or_default();
    let page_id = match input.get("pageId").and_then(Value::as_str) {
        Some(id) => Some(id.to_owned()),
        None => pages.first().and_then(|p| p.get("id")).and_then(Value::as_str).map(str::to_owned),
    };
    let Some(page_id) = page_id.filter(|id| pages.iter().any(|p| p.get("id").and_then(Value::as_str) == Some(id))) else {
        return Err(madops_base::record::not_found().into());
    };
    let (mode, locked_by) = standing(&ctx, db, &place, &row.id, &page_id, &now).await?;
    let principal = &ctx.tenant.principal;
    let kind = principal.kind;
    let id = principal.id.clone();
    let on_behalf_of = principal.on_behalf_of.clone();
    let mut name = if kind == PrincipalKind::User { id.clone() } else { "An assistant".to_owned() };
    let person = if kind == PrincipalKind::User { Some(id.clone()) } else { on_behalf_of.clone() };
    if let Some(person) = person {
        if let CallResult::Ok { data, .. } = ctx.tools().call("users.get", json!({ "id": person })).await?
            && let Some(Value::String(named)) = data.get("name")
            && !named.is_empty()
        {
            name = named.clone();
        }
        if kind != PrincipalKind::User {
            name = format!("An assistant for {name}");
        }
    }
    let mut bytes = [0u8; 32];
    rand::rng().fill(&mut bytes[..]);
    let token = format!("{SCOPED_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes));
    let session_id = new_id();
    let expires_at = iso_ms(ctx.now() + EDITOR_SECONDS * 1000);
    let created_at = iso_ms(ctx.now());
    let held_until = (input.get("renews") == Some(&Value::Bool(true))).then(|| iso_ms(ctx.now() + LEASE_SECONDS * 1000));
    let own = (mode == "edit").then(|| vec![sub(&place), acc(&place), Param::from(row.id.as_str()), Param::from(page_id.as_str()), Param::from(kind.as_str()), Param::from(id.as_str()), Param::from(now.as_str())]);
    let insert = vec![
        sub(&place),
        acc(&place),
        Param::from(session_id.as_str()),
        Param::from(row.id.as_str()),
        Param::from(page_id.as_str()),
        Param::from(hash_editor_token(&token).as_str()),
        Param::from(kind.as_str()),
        Param::from(id.as_str()),
        on_behalf_of.as_deref().map_or(Param::Null, Param::from),
        Param::from(name.as_str()),
        Param::from(mode),
        Param::from(expires_at.as_str()),
        Param::from(created_at.as_str()),
        held_until.as_deref().map_or(Param::Null, Param::from),
    ];
    ctx.keep(Box::new(move |tx: Db| {
        Box::pin(async move {
            if let Some(own) = own {
                tx.query(
                    "UPDATE sites_editor_sessions SET held_until = $7
               WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND page_id = $4 AND principal_kind = $5 AND principal_id = $6 AND closed_at IS NULL AND held_until IS NULL AND expires_at > $7",
                    &own,
                )
                .await?;
            }
            tx.query(
                "INSERT INTO sites_editor_sessions (sub_account_id, account_id, id, project_id, page_id, token_hash, principal_kind, principal_id, on_behalf_of, name, mode, expires_at, created_at, held_until)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
                &insert,
            )
            .await?;
            Ok(())
        })
    }));
    let parts = parts_of(&all.renderer, &row.files, &page_id).await?;
    Ok(json!({
        "id": session_id,
        "url": format!("{}://{}.{}/?page={page_id}", all.sites_scheme, row.site_key, all.editor_domain),
        "token": token,
        "expiresAt": expires_at,
        "mode": mode,
        "lockedBy": locked_by,
        "pageId": page_id,
        "parts": parts,
    }))
}

async fn renew(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let principal = &ctx.tenant.principal;
    let session = one(
        db,
        "SELECT id, project_id, page_id FROM sites_editor_sessions WHERE sub_account_id = $1 AND account_id = $2 AND token_hash = $3 AND principal_kind = $4 AND principal_id = $5 AND closed_at IS NULL",
        &[sub(&place), acc(&place), Param::from(hash_editor_token(text(&input, "token")).as_str()), Param::from(principal.kind.as_str()), Param::from(principal.id.as_str())],
    )
    .await?;
    let Some(session) = session else { return Err(madops_base::record::not_found().into()) };
    let (mode, locked_by) = standing(&ctx, db, &place, &session.string("project_id"), &session.string("page_id"), &now_iso(&ctx)).await?;
    let held = vec![sub(&place), acc(&place), Param::from(session.string("id")), Param::from(mode), Param::from(iso_ms(ctx.now() + LEASE_SECONDS * 1000))];
    ctx.keep(Box::new(move |tx: Db| {
        Box::pin(async move {
            tx.query("UPDATE sites_editor_sessions SET mode = $4, held_until = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND closed_at IS NULL", &held).await?;
            Ok(())
        })
    }));
    Ok(json!({ "mode": mode, "lockedBy": locked_by }))
}

async fn close(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let principal = &ctx.tenant.principal;
    let args = vec![sub(&place), acc(&place), Param::from(hash_editor_token(text(&input, "token")).as_str()), Param::from(principal.kind.as_str()), Param::from(principal.id.as_str())];
    let where_ = "sub_account_id = $1 AND account_id = $2 AND token_hash = $3 AND principal_kind = $4 AND principal_id = $5 AND closed_at IS NULL";
    let open = one(db_of(&ctx)?, &format!("SELECT id FROM sites_editor_sessions WHERE {where_}"), &args).await?;
    if open.is_none() {
        return Ok(json!({ "closed": false }));
    }
    let mut update = args;
    update.push(Param::from(iso_ms(ctx.now()).as_str()));
    let sql = format!("UPDATE sites_editor_sessions SET closed_at = $6 WHERE {where_}");
    ctx.keep(Box::new(move |tx: Db| {
        Box::pin(async move {
            tx.query(&sql, &update).await?;
            Ok(())
        })
    }));
    Ok(json!({ "closed": true }))
}

async fn forms(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    require_project(db, &place, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let found = rows(
        db,
        "SELECT p.name, f.id::text AS form_id FROM sites_projects p JOIN sites_forms f ON f.sub_account_id = p.sub_account_id AND f.account_id = p.account_id AND f.project_id = p.id
          WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.type = 'form' AND p.deleted_at IS NULL ORDER BY p.name LIMIT 500",
        &[sub(&place), acc(&place)],
    )
    .await?;
    Ok(json!({ "forms": found.iter().map(|f| json!({ "name": f.string("name"), "formId": f.string("form_id") })).collect::<Vec<_>>() }))
}

async fn media(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_project(db_of(&ctx)?, &place_of(&ctx.tenant)?, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    if !ctx.services.may_do("media", RoleAction::View).await? {
        return Ok(json!({ "pictures": [] }));
    }
    let mut ask = json!({ "kind": "image", "limit": 60 });
    if let Some(query) = input.get("query").and_then(Value::as_str).filter(|q| !q.is_empty()) {
        ask["query"] = json!(query);
    }
    let CallResult::Ok { data, .. } = ctx.tools().call("media.files.search", ask).await? else {
        return Ok(json!({ "pictures": [] }));
    };
    let files = data.get("files").and_then(Value::as_array).cloned().unwrap_or_default();
    Ok(json!({ "pictures": files.iter().map(|f| json!({ "id": f.get("id"), "name": f.get("name"), "url": f.get("publicUrl"), "width": f.get("width"), "height": f.get("height") })).collect::<Vec<_>>() }))
}

async fn media_upload(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_project(db_of(&ctx)?, &place_of(&ctx.tenant)?, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    if !ctx.services.may_do("media", RoleAction::Create).await? {
        return Err(ToolError::forbidden("Uploading a picture needs the right to add files to the media library.").into());
    }
    let made = ctx.tools().call("media.files.upload", json!({ "name": input["name"], "contentType": input["contentType"], "contentBase64": input["contentBase64"] })).await?;
    match made {
        CallResult::Ok { data, .. } => Ok(json!({ "id": data.get("id"), "name": data.get("name"), "url": data.get("publicUrl") })),
        CallResult::Err(error) => Err(error.into()),
    }
}

type Bundled = Mutex<Vec<(String, String)>>;
static BUNDLED: LazyLock<Bundled> = LazyLock::new(|| Mutex::new(Vec::new()));

fn first_line(message: &str) -> String {
    let line = message.split('\n').next().unwrap_or("");
    madops_base::shared::js::slice(line, 0, Some(500))
}

async fn components(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let row = require_project(db_of(&ctx)?, &place_of(&ctx.tenant)?, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    let mut infos = Vec::new();
    for path in keys(&row.files) {
        if !path.starts_with("components/") {
            continue;
        }
        let source = row.files.get(&path).and_then(Value::as_str).unwrap_or("");
        if let Some(info) = read_component(&path, source)?.info {
            infos.push(info);
        }
    }
    infos.sort_by(|a, b| locale_compare(&a.name, &b.name));
    let names: Vec<String> = infos.iter().map(|i| i.name.clone()).collect();
    let listed: Vec<Value> = infos
        .iter()
        .map(|info| json!({ "name": info.name, "controls": info.editable.iter().map(|e| json!({ "name": e.name, "label": prop_label(&e.name, e.label.as_deref()) })).collect::<Vec<_>>() }))
        .collect();
    if names.is_empty() {
        return Ok(json!({ "names": names, "components": listed, "module": "", "problem": null }));
    }
    let key = format!("{}:{}", row.id, row.draft_version);
    let cached = BUNDLED.lock().map_err(|_| Error::other("bundle cache poisoned"))?.iter().find(|(k, _)| *k == key).map(|(_, m)| m.clone());
    if let Some(module) = cached {
        return Ok(json!({ "names": names, "components": listed, "module": module, "problem": null }));
    }
    let renderer = all.renderer.clone();
    let files = row.files.clone();
    let wanted = names.clone();
    let work: madops_base::context::OutsideWork = Box::new(move |_caller| {
        Box::pin(async move {
            match renderer.editor_components(files, wanted).await {
                Ok(module) => Ok(json!({ "ok": module })),
                Err(DrawError::Build(failure)) => Ok(json!({ "error": failure.message })),
                Err(DrawError::Other(error)) => Ok(json!({ "error": error.to_string() })),
            }
        })
    });
    let done = ctx.services.outside(work, Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) })).await?;
    match done.get("ok").and_then(Value::as_str) {
        Some(module) => {
            let mut cache = BUNDLED.lock().map_err(|_| Error::other("bundle cache poisoned"))?;
            cache.push((key, module.to_owned()));
            if cache.len() > 20 {
                cache.remove(0);
            }
            Ok(json!({ "names": names, "components": listed, "module": module, "problem": null }))
        }
        None => {
            let message = done.get("error").and_then(Value::as_str).unwrap_or("");
            Ok(json!({ "names": names, "components": listed, "module": "", "problem": first_line(message) }))
        }
    }
}

async fn transcribe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_project(db_of(&ctx)?, &place_of(&ctx.tenant)?, text(&input, "projectId"), &now_iso(&ctx), LoadOptions::default()).await?;
    match ctx.tools().call("ai.speech.transcribe", json!({ "audio": input["audio"] })).await? {
        CallResult::Ok { data, .. } => Ok(json!({ "text": data.get("text") })),
        CallResult::Err(error) => Err(error.into()),
    }
}

fn view() -> Permission {
    Permission { module: MODULE, action: RoleAction::View }
}

fn locked_by_schema() -> z::Schema {
    z::object([("kind", z::string()), ("id", z::string()), ("name", z::string())]).nullable()
}

pub fn tools() -> Vec<Tool> {
    let id = || ID.clone();
    vec![
        record_tool(Tool {
            name: "sites.editor.open",
            title: "Open a page in the visual editor",
            description: "Opens a page of a project (its first page unless named) in the visual editor, which runs on the editor's own domain, a host for this project that holds no app session. It answers the editor's address and a token, living at most an hour, that reads, saves and previews this one project only, which the app hands the editor. One person edits a page at a time: while someone else edits it, or without the right to edit, it opens read-only (lockedBy names who edits). An editor that renews its session (renews, then sites.editor.renew at least every two minutes) holds the page while it is open; without renews it holds it for the hour or until sites.editor.close. Opening the page again takes the place of your own session before. It also answers the page's parts as the editor shows them: library components as editable parts, custom code as one block with its controls, and the tokens each part overrides.",
            input: z::object([("projectId", id()), ("pageId", id().optional()), ("renews", z::boolean().optional())]),
            output: z::object([
                ("id", id()),
                ("url", z::url()),
                ("token", z::string()),
                ("expiresAt", instant()),
                ("mode", z::enumeration(&["edit", "read-only"])),
                ("lockedBy", locked_by_schema()),
                ("pageId", id()),
                (
                    "parts",
                    z::array(z::object([
                        ("path", z::string()),
                        ("type", z::string()),
                        ("editable", z::boolean()),
                        ("custom", z::boolean()),
                        ("controls", z::array(z::string())),
                        ("labels", z::record(z::string(), z::string())),
                        ("overrides", z::array(z::string())),
                    ])),
                ),
            ]),
            answers_credential: Some(Some("an editor token that reads, saves and previews the project as the caller for an hour")),
            action_class: ActionClass::Read,
            permission: view(),
            includes: vec!["users.get"],
            examples: vec![json!({"projectId": EXAMPLE_ID})],
            handler: handler(open),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.editor.renew",
            title: "Stay in the visual editor",
            description: "For an open editor, at least every two minutes: keeps the page held by the person editing it, and answers how it stands now. A page nobody holds any more becomes theirs to edit; while someone else edits it, it is read-only and lockedBy names them. A session that was closed is not found: open the page again.",
            input: z::object([("token", bearer_text(z::string().min(1).max(200)))]),
            output: z::object([("mode", z::enumeration(&["edit", "read-only"])), ("lockedBy", locked_by_schema())]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({"token": "editor-token"})],
            handler: handler(renew),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.editor.close",
            title: "Leave the visual editor",
            description: "Ends an editor session when its person leaves the page: its token stops working and the page's edit lock is released, so the next person may edit it. A session already ended stays as it is.",
            input: z::object([("token", bearer_text(z::string().min(1).max(200)))]),
            output: z::object([("closed", z::boolean())]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({"token": "editor-token"})],
            handler: handler(close),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.editor.forms",
            title: "List the forms a page's Form block may place",
            description: "The Sub-account's forms by name, for the visual editor's Form block, which places one by name: the editor's token reads them on its project, as it may list no projects.",
            input: z::object([("projectId", id())]),
            output: z::object([("forms", z::array(z::object([("name", z::string()), ("formId", id())])))]),
            action_class: ActionClass::Read,
            permission: view(),
            limited_object: project_of_input(),
            examples: vec![json!({"projectId": EXAMPLE_ID})],
            handler: handler(forms),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.editor.media",
            title: "List the media library's pictures for a page",
            description: "The Sub-account's media library pictures, newest first, by name (query finds any part of it), each with its public address to place on a page: the visual editor's picture picker reads them with its token on its project, as it may read no media library tool itself.",
            input: z::object([("projectId", id()), ("query", z::string().max(255).optional())]),
            output: z::object([(
                "pictures",
                z::array(z::object([("id", id()), ("name", z::string()), ("url", z::string()), ("width", z::number().nullable()), ("height", z::number().nullable())])),
            )]),
            action_class: ActionClass::Read,
            permission: view(),
            limited_object: project_of_input(),
            includes: vec!["media.files.search"],
            examples: vec![json!({"projectId": EXAMPLE_ID})],
            handler: handler(media),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.editor.media.upload",
            title: "Upload a picture for a page",
            description: "Adds a picture to the Sub-account's media library from the visual editor (the editor's token, on its project, uploads nothing else) and answers its public address to place on a page. The library checks it as any upload: its real type read from its bytes, at most 5 MB here.",
            input: z::object([
                ("projectId", id()),
                ("name", z::string().trim().min(1).max(200)),
                ("contentType", z::string().regex(r"^image\/(png|jpeg|webp|gif|svg\+xml)$", Some("A picture: PNG, JPEG, WebP, GIF or SVG."))),
                ("contentBase64", z::string().max(7_000_000)),
            ]),
            output: z::object([("id", id()), ("name", z::string()), ("url", z::string())]),
            tables: vec!["media_files", "media_file_versions", "owned_files", "record_file_blobs"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            limited_object: project_of_input(),
            includes: vec!["media.files.upload"],
            examples: vec![json!({"projectId": EXAMPLE_ID, "name": "hero.png", "contentType": "image/png", "contentBase64": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC"})],
            handler: handler(media_upload),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.editor.components",
            title: "Load a project's components for the editor",
            description: "The project's own components as one browser module for the visual editor's canvas, which mounts each where a page places it (its own React, the site packages): the draft's, bundled once per version. A component that does not bundle answers problem and none.",
            input: z::object([("projectId", id())]),
            output: z::object([
                ("names", z::array(z::string())),
                ("components", z::array(z::object([("name", z::string()), ("controls", z::array(z::object([("name", z::string()), ("label", z::string())])))]))),
                ("module", z::string()),
                ("problem", z::string().nullable()),
            ]),
            action_class: ActionClass::Read,
            permission: view(),
            limited_object: project_of_input(),
            examples: vec![json!({"projectId": EXAMPLE_ID})],
            handler: handler(components),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.editor.transcribe",
            title: "Write down what was said, in the editor",
            description: "Use this from the visual editor's Ask AI box to turn a short recording (at most about a minute) into text the person reads before sending. Nothing is saved; it is charged to the Wallet as AI (ai.speech.transcribe), and refused when drafting is switched off.",
            input: z::object([("projectId", id()), ("audio", dictation_audio())]),
            output: z::object([("text", z::string())]),
            tables: vec!["ai_calls"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Writing down what was said saves nothing; what the model call cost stays charged."),
            spends: Some(Spends {
                estimate: at_account_price(
                    vec![(madops_base::pricing::NEON_ITEM, 1.0)],
                    CostEstimate { amount_micros: 30_000, currency: "USD".to_owned(), description: "Writing down what was said, a few cents at most".to_owned() },
                ),
                reserve: None,
                when_refused: None,
                named: None,
            }),
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            limited_object: project_of_input(),
            includes: vec!["ai.speech.transcribe"],
            examples: vec![json!({"projectId": EXAMPLE_ID, "audio": {"name": "spoken.webm", "contentType": "audio/webm", "contentBase64": "GkXfow=="}})],
            handler: handler(transcribe),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
