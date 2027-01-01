// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use base64::Engine;
use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::js::{js_keys, truthy};
use madops_base::json::{JsonObject, iso_ms, stringify};
use madops_base::kit::bearer_text;
use madops_base::record::schemas::ID;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, Place, changed, db_of, not_found, one, place_of, record_tool, rows};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolNeed, handler};
use madops_base::z::{self, Schema};
use madops_base::{Module, Platform, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::booking_block::own_booking_blocks;
use crate::deps::{Deps, deps, now_iso, project_out};
use crate::format::{Files, Problem, STYLE_FILE, TOKEN_NAME, UPLOADED, file_kind, styles_of, token_value_problem, write_json};
use crate::forms::definition::FORM_KINDS;
use crate::new_project::{NewProject, brand_styles, insert_new_project};
use crate::save::{SaveOptions, checked, refuse};
use crate::schemas::project;
use crate::starters::{TEMPLATES, start_files, template as find_template};
use crate::store::{LoadOptions, MODULE, ProjectRow, require_project, start_settings};
use crate::tools::editor::LimitedObject;
use crate::tools::forms::{copied_draft, copied_draft_schema, copy_form};
use crate::tools::publish::{copy_upload, upload_of};
use crate::visitors::consent::{MODES, REGIONS, own_banner, with_banner};

pub const SHARE_KIND: &str = "sites-share";
const FORM_TYPES: [&str; 3] = ["form", "survey", "quiz"];
const COPYABLE: [&str; 5] = ["website", "funnel", "store", "webinar", "blog"];

pub fn work_schema() -> Schema {
    z::object([
        ("type", z::enumeration(&COPYABLE)),
        ("files", z::record(z::string().max(300), z::string())),
        ("forms", z::array(z::object([("id", ID.clone()), ("kind", z::enumeration(&FORM_KINDS)), ("name", z::string().trim().min(1).max(255)), ("draft", copied_draft_schema())])).max(100)),
        ("banner", z::object([("wording", z::string().max(2000)), ("regions", z::partial_record(z::enumeration(&REGIONS), z::enumeration(&MODES)))]).optional().describe("The cookie banner the Site was given; left out where nobody set one.")),
    ])
}

struct ShareRow {
    generation: i64,
    is_on: bool,
    version: i64,
    deleted_at: Option<String>,
}

pub fn share_token(key: &[u8], project_id: &str, generation: i64) -> String {
    let mac = madops_base::identity::crypto::hmac_sha256(key, format!("sites.share:{project_id}:{generation}").as_bytes());
    let tag = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mac);
    format!("{}{tag}", project_id.replace('-', ""))
}

async fn load_share(db: &Db, place: &Place, project_id: &str) -> Result<Option<ShareRow>, Error> {
    let row = one(
        db,
        "SELECT generation, is_on, version::text AS version, deleted_at FROM sites_shares WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 FOR UPDATE",
        params![&place.sub_account_id, &place.account_id, project_id],
    )
    .await?;
    Ok(row.map(|r| ShareRow { generation: r.i64("generation").unwrap_or(0), is_on: r.bool("is_on").unwrap_or(false), version: r.i64("version").unwrap_or(0), deleted_at: r.str("deleted_at") }))
}

async fn write_share(key: &[u8], db: &Db, place: &Place, project_id: &str, on: bool, generation: i64, now: &str) -> Result<i64, Error> {
    let hash = Sha256::digest(share_token(key, project_id, generation).as_bytes()).to_vec();
    let row = one(
        db,
        "INSERT INTO sites_shares (sub_account_id, account_id, project_id, generation, token_hash, is_on, created_at, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $7)
     ON CONFLICT (sub_account_id, account_id, project_id) DO UPDATE SET generation = EXCLUDED.generation, token_hash = EXCLUDED.token_hash, is_on = EXCLUDED.is_on, deleted_at = NULL,
       version = sites_shares.version + 1, updated_at = greatest(EXCLUDED.updated_at, sites_shares.updated_at + interval '1 millisecond')
     RETURNING version::text AS version",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(project_id),
            Param::from(generation),
            Param::bytea(&hash),
            Param::from(on),
            Param::from(now),
        ],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(0))
}

pub struct ShareTarget(Platform);

#[async_trait]
impl RecordUndoTarget for ShareTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_share(db, place, record_id).await?.map(|r| r.version))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = iso_ms(self.0.now());
        if state.is_null() {
            let row = one(
                db,
                "UPDATE sites_shares SET is_on = false, deleted_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 RETURNING version::text AS version",
                params![&place.sub_account_id, &place.account_id, record_id, &now],
            )
            .await?;
            return Ok(Restored { version: row.and_then(|r| r.i64("version")).unwrap_or(0), ..Restored::default() });
        }
        let key = self.0.seams.find::<Deps>().ok_or_else(|| Error::other("sites deps are not registered"))?.preview_key()?;
        let on = state.get("on").and_then(Value::as_bool).unwrap_or(false);
        let generation = state.get("generation").and_then(Value::as_i64).unwrap_or(0);
        Ok(Restored { version: write_share(&key, db, place, record_id, on, generation, &now).await?, ..Restored::default() })
    }
}

pub fn share_undo_targets(platform: &Platform) -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(SHARE_KIND, Arc::new(ShareTarget(platform.clone())))]
}

fn problem_of(name: &str, value: &str) -> Option<String> {
    if TOKEN_NAME.is_match(name) {
        token_value_problem(name, value)
    } else {
        Some(format!("\"{name}\" is not a token name: write words joined by dots, such as colour.primary or space.card."))
    }
}

fn in_js_order(object: Map<String, Value>) -> Map<String, Value> {
    let order: Vec<String> = js_keys(&object).into_iter().cloned().collect();
    let mut object = object;
    order.into_iter().filter_map(|k| object.shift_remove(&k).map(|v| (k, v))).collect()
}

fn copied_files(source: &Files, brand: &JsonObject) -> (Files, Vec<String>) {
    let mut out = Files::new();
    for (path, content) in source {
        if file_kind(path).is_some() {
            out.insert(path.clone(), content.clone());
        }
    }
    let styles = styles_of(&out);
    let text = |v: &Value| v.as_str().map(str::to_owned).unwrap_or_else(|| stringify(v));
    let look: Map<String, Value> = brand.iter().filter(|(name, value)| problem_of(name, &text(value)).is_none()).map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut merged = styles.get("tokens").and_then(Value::as_object).cloned().unwrap_or_default();
    for (name, value) in &look {
        merged.insert(name.clone(), value.clone());
    }
    let mut warnings = Vec::new();
    let mut tokens = Map::new();
    for (name, value) in in_js_order(merged) {
        if look.contains_key(&name) {
            tokens.insert(name, value);
            continue;
        }
        match problem_of(&name, &text(&value)) {
            Some(problem) => warnings.push(format!("The style token \"{name}\" was left out of the copy. {problem}")),
            None => {
                tokens.insert(name, value);
            }
        }
    }
    let mut written = styles.as_object().cloned().unwrap_or_default();
    written.insert("tokens".into(), Value::Object(tokens));
    out.insert(STYLE_FILE.into(), Value::String(write_json(&Value::Object(written))));
    (out, warnings)
}

pub struct CopiedForm {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub draft: Value,
}

pub struct WorkOf {
    pub type_: &'static str,
    pub files: Files,
    pub forms: Vec<CopiedForm>,
}

pub async fn work_of(ctx: &Ctx, db: &Db, place: &Place, row: &ProjectRow) -> Result<Option<WorkOf>, Error> {
    let Some(type_) = COPYABLE.into_iter().find(|t| *t == row.type_) else { return Ok(None) };
    let mut files: Files = row.files.iter().filter(|(path, _)| file_kind(path).is_some()).map(|(k, v)| (k.clone(), v.clone())).collect();
    if let Some(raw) = row.files.get(UPLOADED).and_then(Value::as_str) {
        files.insert(UPLOADED.into(), Value::String(stringify(&upload_of(ctx, &*deps(ctx)?, raw).await?)));
    }
    let placed = rows(
        db,
        "SELECT f.id, f.kind, f.name, f.draft FROM sites_forms f
       JOIN sites_projects p ON p.sub_account_id = f.sub_account_id AND p.account_id = f.account_id AND p.id = f.project_id
      WHERE f.sub_account_id = $1 AND f.account_id = $2 AND p.deleted_at IS NULL AND p.purged_at IS NULL AND strpos($3, f.id::text) > 0
      ORDER BY f.id",
        params![&place.sub_account_id, &place.account_id, &stringify(&Value::Object(files.clone()))],
    )
    .await?;
    let forms = placed.iter().map(|f| CopiedForm { id: f.string("id"), kind: f.string("kind"), name: f.string("name"), draft: copied_draft(&f.value("draft")) }).collect();
    Ok(Some(WorkOf { type_, files, forms }))
}

pub async fn copied_work(ctx: &Ctx, db: &Db, place: &Place, files: &Files, forms: &[CopiedForm], brand: &JsonObject) -> Result<(Files, Vec<String>), Error> {
    let (mut files, mut warnings) = copied_files(files, brand);
    warnings.extend(own_booking_blocks(ctx, &mut files).await?);
    for form in forms {
        let made = copy_form(ctx, db, place, &form.kind, &form.name, &form.draft).await?;
        files = files
            .into_iter()
            .map(|(path, content)| {
                let next = match (&content, path.ends_with(".json")) {
                    (Value::String(text), true) => Value::String(text.split(form.id.as_str()).collect::<Vec<_>>().join(&made.id)),
                    _ => content,
                };
                (path, next)
            })
            .collect();
    }
    Ok((files, warnings))
}

fn forms_of(value: &Value) -> Vec<CopiedForm> {
    value
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|f| CopiedForm {
            id: f.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
            kind: f.get("kind").and_then(Value::as_str).unwrap_or("").to_owned(),
            name: f.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
            draft: f.get("draft").cloned().unwrap_or(Value::Null),
        })
        .collect()
}

pub async fn copied_work_of(ctx: &Ctx, db: &Db, place: &Place, site: Option<&Value>, type_: &str) -> Result<(String, Files, Vec<String>), Error> {
    let work = match work_schema().parse_opt(site) {
        Ok(work) => work.unwrap_or(Value::Null),
        Err(issues) => {
            let detail = match issues.first() {
                None => "its definition".to_owned(),
                Some(issue) => {
                    let path = issue.path.iter().map(ToString::to_string).collect::<Vec<_>>().join(".");
                    format!("{}: {}", if path.is_empty() { "its definition" } else { &path }, issue.message)
                }
            };
            return Err(refuse(&[Problem::new("start.id", format!("That template holds no site this place can copy ({detail}): ask the Account to publish it again from a project."))]));
        }
    };
    let work_type = work["type"].as_str().unwrap_or("").to_owned();
    if work_type != type_ {
        return Err(refuse(&[Problem::new("type", format!("That template is a {work_type}, not a {type_}: pass type {work_type}."))]));
    }
    let files = work["files"].as_object().cloned().unwrap_or_default();
    if files.contains_key(UPLOADED) {
        return Ok((work_type, files, Vec::new()));
    }
    let brand = brand_styles(ctx).await?;
    let (files, warnings) = copied_work(ctx, db, place, &files, &forms_of(&work["forms"]), &brand).await?;
    Ok((work_type, files, warnings))
}

fn share_link() -> Schema {
    z::object([("on", z::boolean()), ("url", bearer_text(z::string()).nullable()), ("token", bearer_text(z::string()).nullable())])
}

fn link_of(all: &Deps, key: &[u8], project_id: &str, generation: i64) -> Value {
    let token = share_token(key, project_id, generation);
    json!({ "on": true, "url": format!("{}://{}/share/{token}", all.sites_scheme, all.sites_domain), "token": token })
}

fn off() -> Value {
    json!({ "on": false, "url": null, "token": null })
}

async fn share(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let key = all.preview_key()?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let on = input["on"].as_bool().unwrap_or(false);
    let project = require_project(db, &place, input["id"].as_str().unwrap_or(""), &now, LoadOptions { lock: true, ..LoadOptions::default() }).await?;
    let found = load_share(db, &place, &project.id).await?;
    let row = found.as_ref().filter(|f| f.deleted_at.is_none());
    if on && row.is_some_and(|r| r.is_on) {
        return Ok(kept(&ctx, link_of(&all, &key, &project.id, row.map_or(0, |r| r.generation))));
    }
    if !on && !row.is_some_and(|r| r.is_on) {
        return Ok(kept(&ctx, off()));
    }
    let generation = if on { found.as_ref().map_or(1, |f| f.generation + 1) } else { row.map_or(1, |r| r.generation) };
    let version = write_share(&key, db, &place, &project.id, on, generation, &now).await?;
    let before = row.map(|r| (json!({ "on": r.is_on, "generation": r.generation }), r.version));
    changed(&ctx, SHARE_KIND, &project.id, before.as_ref().map(|(v, n)| (v, *n)), (&json!({ "on": on, "generation": generation }), version));
    Ok(if on { link_of(&all, &key, &project.id, generation) } else { off() })
}

async fn share_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = require_project(db, &place, input["id"].as_str().unwrap_or(""), &now_iso(&ctx), LoadOptions::default()).await?;
    let found = one(db, "SELECT generation, is_on, deleted_at FROM sites_shares WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3", params![&place.sub_account_id, &place.account_id, &project.id]).await?;
    match found {
        Some(r) if r.str("deleted_at").is_none() && r.bool("is_on").unwrap_or(false) => Ok(link_of(&all, &all.preview_key()?, &project.id, r.i64("generation").unwrap_or(0))),
        _ => Ok(off()),
    }
}

async fn copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let template_id = input.get("templateId").and_then(Value::as_str);
    let share_token_given = input.get("shareToken").and_then(Value::as_str);
    let definition = input.get("definition");
    let name_given = input.get("name").and_then(Value::as_str);
    let sources = [template_id.is_some(), share_token_given.is_some(), definition.is_some()].into_iter().filter(|g| *g).count();
    if sources != 1 {
        return Err(refuse(&[Problem::new("templateId", "Name the template to copy (templateId), give a share link (shareToken) or a definition, one of them.")]));
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let target = match input.get("into").and_then(Value::as_str) {
        None => None,
        Some(into) => Some(require_project(db, &place, into, &now, LoadOptions { lock: true, ..LoadOptions::default() }).await?),
    };
    if let Some(target) = &target
        && !COPYABLE.contains(&target.type_.as_str())
    {
        return Err(refuse(&[Problem::new("into", "Only a website, funnel, store, webinar or blog takes a copy into it.")]));
    }
    let brand = brand_styles(&ctx).await?;
    let id = new_id();
    let keep = async |name: &str, type_: &str, files: &Files, origin: Value, banner: Option<&Value>| -> Result<Value, Error> {
        checked(&all.renderer, files, None).await?;
        match &target {
            None => {
                insert_new_project(&ctx, db, &place, &id, NewProject { name, type_, origin }, files, &now).await?;
                if let Some(settings) = with_banner(&Value::Null, banner, &now) {
                    start_settings(db, &place, &id, &settings).await?;
                }
                project_out(&all, &require_project(db, &place, &id, &now, LoadOptions::default()).await?).await
            }
            Some(target) => {
                if type_ != target.type_ {
                    return Err(refuse(&[Problem::new("into", format!("This is a {type_}; it goes only into a {type_}, and '{}' is a {}.", target.name, target.type_))]));
                }
                let saved = crate::save::save_files(&ctx, &all.renderer, db, &place, target, files, &now, SaveOptions { summary: "Copied in".into(), settings: with_banner(&target.settings, banner, &now), ..SaveOptions::default() }).await?;
                project_out(&all, &saved).await
            }
        }
    };
    if let Some(template_id) = template_id {
        let Some(from) = find_template(template_id) else { return Err(not_found().into()) };
        let name = name_given.unwrap_or(from.name);
        let project_id = target.as_ref().map_or(id.as_str(), |t| t.id.as_str());
        let pages = crate::tools::projects::template_start(&ctx, from).await?;
        let files = start_files(from.type_, name, project_id, &brand, Some(from), &[], Some(pages));
        return keep(name, from.type_, &files, json!({ "kind": "template", "template": from.id }), None).await;
    }
    let (work_name, work_type, work_files, forms, banner) = if let Some(definition) = definition {
        let name = name_given.map(str::to_owned).or_else(|| target.as_ref().map(|t| t.name.clone())).unwrap_or_else(|| "Copy".to_owned());
        (name, definition["type"].as_str().unwrap_or("").to_owned(), definition["files"].as_object().cloned().unwrap_or_default(), forms_of(&definition["forms"]), definition.get("banner").cloned())
    } else {
        let opened = one(db, "SELECT public.sites_share_open($1) AS shared", params![share_token_given.unwrap_or("")]).await?;
        let shared = opened.map(|r| r.value("shared")).unwrap_or(Value::Null);
        if shared.is_null() {
            return Err(not_found().into());
        }
        if !truthy(shared.get("on").unwrap_or(&Value::Null)) {
            return Err(refuse(&[Problem::new("shareToken", "This share link was switched off, so it no longer works. Ask whoever shared it for a new link.")]));
        }
        let (Some(shared_type), Some(shared_files), Some(shared_name)) = (shared.get("type"), shared.get("files"), shared.get("name")) else {
            return Err(ToolError::new(ErrorCode::Internal, "The shared project could not be read; nothing was copied.").into());
        };
        let forms = forms_of(shared.get("forms").unwrap_or(&Value::Null));
        let shared_type = shared_type.as_str().unwrap_or("").to_owned();
        if FORM_TYPES.contains(&shared_type.as_str()) {
            if target.is_some() {
                return Err(refuse(&[Problem::new("into", "A shared form is copied as a form of its own, never into a project.")]));
            }
            let Some(form) = forms.iter().find(|f| f.kind == shared_type) else { return Err(not_found().into()) };
            let made = copy_form(&ctx, db, &place, &form.kind, name_given.unwrap_or(&form.name), &form.draft).await?;
            return project_out(&all, &require_project(db, &place, &made.project_id, &now, LoadOptions::default()).await?).await;
        }
        let name = name_given.map(str::to_owned).unwrap_or_else(|| shared_name.as_str().unwrap_or("").to_owned());
        (name, shared_type, shared_files.as_object().cloned().unwrap_or_default(), forms, shared.get("banner").cloned())
    };
    if let Some(raw) = work_files.get(UPLOADED).and_then(Value::as_str) {
        return project_out(&all, &copy_upload(&ctx, &all, raw, target.as_ref(), &work_name, banner.as_ref()).await?).await;
    }
    let (files, warnings) = copied_work(&ctx, db, &place, &work_files, &forms, &brand).await?;
    let made = keep(&work_name, &work_type, &files, json!({ "kind": "copy" }), banner.as_ref()).await?;
    if warnings.is_empty() {
        return Ok(made);
    }
    let mut out = made.as_object().cloned().unwrap_or_default();
    out.insert("warnings".into(), json!(warnings));
    Ok(Value::Object(out))
}

async fn export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_project(db, &place, input["id"].as_str().unwrap_or(""), &now_iso(&ctx), LoadOptions::default()).await?;
    let Some(work) = work_of(&ctx, db, &place, &row).await? else { return Err(not_found().into()) };
    let forms: Vec<Value> = work.forms.iter().map(|f| json!({ "id": f.id, "kind": f.kind, "name": f.name, "draft": f.draft })).collect();
    let mut out = json!({ "name": row.name, "type": work.type_, "files": work.files, "forms": forms });
    if let Some(banner) = own_banner(&row.settings) {
        out["banner"] = banner;
    }
    Ok(out)
}

static COPY_DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "Makes this Sub-account's own draft from a template of the library (templateId: {}; sites.templates.list) or from a share link (shareToken, the end of the link sites.projects.share gave), in the Brand's styles. A share link copies the pages, components, styles, cookie banner and the forms the pages place (each a new form here, with no submissions, recipients, payment account or theme of the source's), never a domain, analytics or a secret. A definition (what sites.projects.export answers, as a Snapshot carries it) is copied the same way. With into, the copy goes into an existing website, funnel, store, webinar or blog of this place as its next draft version, which keeps its id, domain and what it publishes until it is published again; a cookie banner that comes along shows at once. Later changes to the source never reach the copy.",
        TEMPLATES.iter().map(|t| t.id).collect::<Vec<_>>().join(", ")
    )
});

fn id_of_input() -> Option<LimitedObject> {
    Some(Arc::new(|input: Value, _ctx: Ctx| Box::pin(async move { Ok(input.get("id").and_then(Value::as_str).map(str::to_owned)) })))
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "sites.projects.share",
            title: "Share a project by link",
            description: "Switches a project's share link on or off. Anyone who may create in Sites, in any Sub-account, copies the project's pages, components, styles, cookie banner and the forms it places through the link (sites.projects.copy with shareToken), never its domain, submissions, analytics or secrets. A link switched off no longer works; switching it on again gives a new one. The link (url and token) is answered only to a person whose Role may edit in Sites; anyone else, and code, gets null there.",
            input: z::object([("id", ID.clone()), ("on", z::boolean())]),
            output: share_link(),
            tables: vec!["sites_shares"],
            action_class: ActionClass::Reversible,
            bearer: Some((vec!["url", "token"], RoleAction::Edit)),
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({ "id": EXAMPLE_ID, "on": true }), json!({ "id": EXAMPLE_ID, "on": false })],
            handler: handler(share),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.share.get",
            title: "Read a project's share link",
            description: "Whether a project's share link is on, and the link while it is (the same one sites.projects.share answered), so a screen shows it without switching it on. The link (url and token) is answered only to a person whose Role may edit in Sites; anyone else, and code, gets null there.",
            input: z::object([("id", ID.clone())]),
            output: share_link(),
            action_class: ActionClass::Read,
            bearer: Some((vec!["url", "token"], RoleAction::Edit)),
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(share_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.copy",
            title: "Copy a template or a shared project",
            description: COPY_DESCRIPTION.as_str(),
            input: z::object([
                ("templateId", z::string().max(100).optional()),
                ("shareToken", bearer_text(z::string().max(200)).optional()),
                ("definition", work_schema().optional()),
                ("name", z::string().trim().min(1).max(255).optional()),
                ("into", ID.clone().optional()),
            ]),
            output: project().extend([("warnings", z::array(z::string()).optional().describe("What the copy left out, such as a style token the rules refuse now."))]),
            tables: vec!["sites_projects", "sites_versions", "sites_forms"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Create },
            needs: vec![ToolNeed { action: RoleAction::Edit, module: None, for_: "replacing a project's draft (into)", when: Some(Arc::new(|input: &Value| input.get("into").is_some())) }],
            includes: vec!["brands.theme.get", "custom-fields.list", "sending-businesses.list", ACCOUNT_PLAN_LIMIT, "sites.forms.create", "calendars.list"],
            examples: vec![json!({ "templateId": "local-business", "name": "Acme home" })],
            handler: handler(copy),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.export",
            title: "Read a project's work to copy it",
            description: "A website's, funnel's, store's, webinar's or blog's work as a copy takes it: its files (pages, components, styles, translations, assets and its settings file, its own code as written; an uploaded Site's are under static.upload, as sites.projects.upload takes them), the cookie banner it was given and the forms its pages place, as drafts with nobody to notify or email and no payment account or theme; never its domain, submissions, analytics, tracking key, secrets or share link. sites.projects.copy takes it back as a definition, here or in another place. A form, survey or quiz is not exported this way.",
            input: z::object([("id", ID.clone())]),
            output: work_schema().extend([("name", z::string())]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            limited_object: id_of_input(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(export),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
