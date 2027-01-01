// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use madops_base::{Module, Platform};
use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::front::erasing::{PORTION_ROWS, Pass, SITE_DOMAINS, SITE_UPLOADS, SITES, erase_in_portions};
use madops_base::json::iso_ms;
use madops_base::kit::{AGENT_BULK_LIMIT, COPIES_LIST};
use madops_base::params;
use madops_base::record::references::{INSERTS, WORKFLOW_USAGE, inserts_pattern};
use madops_base::record::schemas::ID;
use madops_base::record::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, changed, db_of, place_of, record_tool, rows};
use madops_base::record::cursor::{list_key, read_cursor, write_cursor};
use madops_base::shared::js;
use madops_base::shared::templates::{TemplateCard, TemplatePreview, SavedFrom, card_matches, template_cards_page, template_list_input_with};
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::deps::{deps, now_iso, project_out, site_url};
use crate::format::{PROJECT_TYPES, UPLOADED};
use crate::forms::definition::FORM_KINDS;
use crate::gone::{ADS_USING, anyway, asked_in_use};
use crate::new_project::{NewProject, brand_styles, insert_new_project, require_site_room};
use crate::save::{checked, refuse_one};
use crate::schemas::{LIST_TYPES, instant, list_item, page_input, project, project_type};
use crate::starters::{StartPage, TEMPLATES, Template, TemplateForm, person_fields, sign_up_form, start_files, store_pages, template, template_pages};
use crate::store::{ListFilter, LoadOptions, MODULE, PROJECT_KIND, ProjectRow, change_project, list_projects, purge_at_from, require_project, start_settings, state_of};
use crate::visitors::consent::with_banner;
use madops_base::json::str_of as text;

pub const EMPTIED: &str = "sites.trash.emptied";
const TEMPLATE_ITEM_KINDS: [&str; 2] = ["site", "form"];

fn form_creator(kind: &str) -> &'static str {
    match kind {
        "form" => "sites.forms.create",
        "survey" => "sites.surveys.create",
        _ => "sites.quizzes.create",
    }
}

fn type_name(type_: &str) -> &'static str {
    match type_ {
        "website" => "Websites",
        "funnel" => "Funnels",
        "store" => "Stores",
        "webinar" => "Webinars",
        "blog" => "Blogs",
        "form" => "Forms",
        "survey" => "Surveys",
        "quiz" => "Quizzes",
        "chat-widget" => "Chat widgets",
        _ => "QR codes",
    }
}

fn dashed(text: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    for c in text.chars() {
        if js::is_space(c) {
            if !space {
                out.push('-');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out
}

fn type_named(word: &str) -> Option<&'static str> {
    let w = dashed(&js::to_lower(js::trim(word)));
    LIST_TYPES.into_iter().find(|type_| w == *type_ || w == dashed(&js::to_lower(type_name(type_))) || w == format!("{type_}s"))
}

fn ids_input() -> Schema {
    z::preprocess(
        |value, _| match value {
            None => None,
            Some(Value::Array(items)) => Some(Value::Array(items)),
            Some(other) => Some(Value::Array(vec![other])),
        },
        z::array(ID.clone()).max(500),
    )
    .optional()
}

fn start_schema() -> Schema {
    z::discriminated_union(
        "kind",
        vec![
            z::object([("kind", z::literal(json!("blank")))]),
            z::object([("kind", z::literal(json!("template"))), ("templateId", z::string())]),
            z::object([("kind", z::literal(json!("import"))), ("url", z::url())]),
            z::object([("kind", z::literal(json!("shared-item"))), ("id", ID.clone().describe("The id of a card sites.templates.list answers with source shared-item."))]),
        ],
    )
}

async fn shared_template_cards(ctx: &Ctx) -> Result<Vec<TemplateCard>, Error> {
    let copies = match ctx.tools().call(COPIES_LIST, json!({ "kinds": TEMPLATE_ITEM_KINDS })).await? {
        CallResult::Ok { data, .. } => data.get("copies").and_then(Value::as_array).cloned().unwrap_or_default(),
        CallResult::Err(_) => return Ok(Vec::new()),
    };
    if copies.is_empty() {
        return Ok(Vec::new());
    }
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let ids: Vec<String> = copies.iter().map(|c| c.get("objectId").and_then(Value::as_str).unwrap_or("").to_owned()).collect();
    let found = rows(
        db,
        "SELECT p.id, p.type, p.updated_at FROM sites_projects p
      WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = ANY ($3::uuid[]) AND p.deleted_at IS NULL AND p.purged_at IS NULL
     UNION ALL
     SELECT f.id, f.kind AS type, f.updated_at FROM sites_forms f
       JOIN sites_projects p ON p.sub_account_id = f.sub_account_id AND p.account_id = f.account_id AND p.id = f.project_id
      WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = ANY ($3::uuid[]) AND p.deleted_at IS NULL AND p.purged_at IS NULL",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&ids)],
    )
    .await?;
    let by_id: HashMap<String, (String, String)> = found.iter().map(|r| (r.string("id"), (r.string("type"), r.string("updated_at")))).collect();
    let mut out = Vec::new();
    for copy in &copies {
        let object_id = copy.get("objectId").and_then(Value::as_str).unwrap_or("");
        let row = by_id.get(object_id);
        let copy_type = copy.get("type");
        let wanted = match copy_type.and_then(Value::as_str) {
            Some(type_) => Some(type_.to_owned()),
            None => row.map(|(type_, _)| type_.clone()),
        };
        let Some(type_) = PROJECT_TYPES.into_iter().find(|t| Some(*t) == wanted.as_deref()) else { continue };
        if copy_type.is_none() && row.is_none() {
            continue;
        }
        let updated_at = if copy_type.is_none() { row.map(|(_, at)| at.clone()) } else { None };
        let saved = match copy.get("saved") {
            Some(Value::Object(saved)) => Some(SavedFrom { by: saved.get("userName").and_then(Value::as_str).map(str::to_owned), from: saved.get("subAccountName").and_then(Value::as_str).map(str::to_owned) }),
            _ => None,
        };
        out.push(TemplateCard {
            id: object_id.to_owned(),
            kind: type_.to_owned(),
            name: copy.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
            description: None,
            category: None,
            tags: Vec::new(),
            source: "shared-item".to_owned(),
            updated_at,
            preview: TemplatePreview::None,
            saved: Some(saved),
        });
    }
    Ok(out)
}

async fn out(ctx: &Ctx, row: &ProjectRow) -> Result<Value, Error> {
    let all = deps(ctx)?;
    project_out(&all, row).await
}

async fn from_shared_template(ctx: &Ctx, type_: &str, name: &str, id: &str) -> Result<(ProjectRow, Vec<String>), Error> {
    let not_shared = || refuse_one("start.id", "That is not a template the Account shared here: pass the id of a card sites.templates.list answers with source shared-item.");
    let copy = match ctx.tools().call(COPIES_LIST, json!({ "objectIds": [id], "definitions": true })).await? {
        CallResult::Ok { data, .. } => data.get("copies").and_then(Value::as_array).and_then(|copies| copies.iter().find(|c| c.get("objectId").and_then(Value::as_str) == Some(id)).cloned()),
        CallResult::Err(_) => None,
    };
    let Some(copy) = copy else { return Err(not_shared()) };
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(ctx);
    let renderer = deps(ctx)?.renderer.clone();
    if copy.get("type").is_some() {
        let site = match copy.get("definition") {
            Some(Value::Object(definition)) => definition.get("site"),
            _ => None,
        };
        let banner = site.and_then(|s| s.get("banner"));
        let (work_type, files, warnings) = crate::tools::share::copied_work_of(ctx, db, &place, site, type_).await?;
        if let Some(raw) = files.get(UPLOADED).and_then(Value::as_str) {
            return Ok((crate::tools::publish::copy_upload(ctx, &*deps(ctx)?, raw, None, name, banner).await?, warnings));
        }
        checked(&renderer, &files, None).await?;
        let project_id = madops_base::ids::new_id();
        insert_new_project(ctx, db, &place, &project_id, NewProject { name, type_: &work_type, origin: json!({ "kind": "copy" }) }, &files, &now).await?;
        if let Some(settings) = with_banner(&Value::Null, banner, &now) {
            start_settings(db, &place, &project_id, &settings).await?;
        }
        return Ok((require_project(db, &place, &project_id, &now, LoadOptions::default()).await?, warnings));
    }
    match crate::tools::forms::copy_shared_form(ctx, db, &place, id, type_, name).await? {
        Some(project_id) => Ok((require_project(db, &place, &project_id, &now, LoadOptions::default()).await?, Vec::new())),
        None => Err(not_shared()),
    }
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let given_type = text(&input, "type").unwrap_or("");
    let Some(type_) = PROJECT_TYPES.into_iter().find(|t| *t == given_type) else {
        return Err(refuse_one("type", format!("There is no project type \"{given_type}\". The types are: {}.", PROJECT_TYPES.join(", "))));
    };
    let name = text(&input, "name").unwrap_or("");
    let start = input.get("start").cloned().unwrap_or_else(|| json!({ "kind": "blank" }));
    let start_kind = text(&start, "kind").unwrap_or("blank");
    if start_kind == "shared-item" {
        let (row, warnings) = from_shared_template(&ctx, type_, name, text(&start, "id").unwrap_or("")).await?;
        let mut made = out(&ctx, &row).await?;
        if !warnings.is_empty() {
            made["warnings"] = json!(warnings);
        }
        return Ok(made);
    }
    let kind = FORM_KINDS.into_iter().find(|k| *k == type_);
    if let Some(kind) = kind
        && start_kind != "blank"
    {
        let path = if start_kind == "import" { "start.url" } else { "start.templateId" };
        return Err(refuse_one(
            path,
            format!("A {kind} starts blank: leave start out, then set its fields with sites.forms.update, or make it with its fields at once with {}.", form_creator(kind)),
        ));
    }
    let from = if start_kind == "template" { template(text(&start, "templateId").unwrap_or("")) } else { None };
    if start_kind == "template" && from.is_none() {
        let ids: Vec<&str> = TEMPLATES.iter().map(|t| t.id).collect();
        return Err(refuse_one("start.templateId", format!("There is no template \"{}\". The templates are: {}.", text(&start, "templateId").unwrap_or(""), ids.join(", "))));
    }
    if let Some(from) = from
        && from.type_ != type_
    {
        return Err(refuse_one("start.templateId", format!("The template {} is a {}, not a {type_}.", from.name, from.type_)));
    }
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let db = db_of(&ctx)?;
    if let Some(kind) = kind {
        let project_id = crate::tools::forms::make_form_project(&ctx, db, &place, kind, name).await?;
        return out(&ctx, &require_project(db, &place, &project_id, &now, LoadOptions::default()).await?).await;
    }
    let id = madops_base::ids::new_id();
    let tokens = brand_styles(&ctx).await?;
    let files = if start_kind == "import" {
        let url = text(&start, "url").unwrap_or("");
        match crate::import::import_page(&ctx, url).await? {
            Err(problem) => return Err(refuse_one("start.url", problem)),
            Ok((notes, pages)) => start_files(type_, name, &id, &tokens, None, &notes, Some(pages)),
        }
    } else if let Some(from) = from {
        let pages = template_start(&ctx, from).await?;
        start_files(type_, name, &id, &tokens, Some(from), &[], Some(pages))
    } else if type_ == "store" {
        let form_id = contact_form(&ctx).await?;
        let pages = store_pages(name, form_id.as_deref());
        start_files(type_, name, &id, &tokens, None, &[], Some(pages))
    } else {
        start_files(type_, name, &id, &tokens, None, &[], None)
    };
    checked(&deps(&ctx)?.renderer, &files, None).await?;
    let origin = match (from, start_kind) {
        (Some(from), _) => json!({ "kind": "template", "template": from.id }),
        (None, "import") => json!({ "kind": "import", "url": text(&start, "url").unwrap_or("") }),
        _ => json!({ "kind": "blank" }),
    };
    insert_new_project(&ctx, db, &place, &id, NewProject { name, type_, origin }, &files, &now).await?;
    out(&ctx, &require_project(db, &place, &id, &now, LoadOptions::default()).await?).await
}

fn filled(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned)
}

pub async fn new_form(ctx: &Ctx, name: &str, submit: &str, extra: Vec<Value>) -> Result<Option<String>, Error> {
    let mut fields = person_fields("en");
    fields.extend(extra);
    let place = place_of(&ctx.tenant)?;
    let taken: Vec<String> = rows(db_of(ctx)?, "SELECT name FROM sites_forms WHERE sub_account_id = $1 AND account_id = $2 AND starts_with(name, $3)", params![&place.sub_account_id, &place.account_id, name]).await?.iter().map(|r| r.string("name")).collect();
    let name = std::iter::once(name.to_owned()).chain((2..).map(|n| format!("{name} {n}"))).find(|name| !taken.contains(name)).unwrap_or_default();
    match ctx.tools().call("sites.forms.create", json!({ "name": name, "fields": fields, "submitText": submit })).await? {
        CallResult::Ok { data, .. } => Ok(filled(&data["id"])),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn contact_form(ctx: &Ctx) -> Result<Option<String>, Error> {
    let more = vec![
        json!({ "key": "phone", "label": "Phone", "type": "phone", "mapTo": "contact.phone", "required": false }),
        json!({ "key": "message", "label": "How can we help?", "type": "text", "multiline": true, "mapTo": null, "required": true }),
    ];
    new_form(ctx, "Contact form", "Send message", more).await
}

pub async fn template_start(ctx: &Ctx, from: &Template) -> Result<Vec<StartPage>, Error> {
    let form_id = match from.form {
        None => None,
        Some(TemplateForm::Contact) => contact_form(ctx).await?,
        Some(TemplateForm::SignUp) => match sign_up_form("opt-in") {
            Some((name, submit)) => new_form(ctx, name, submit, vec![]).await?,
            None => None,
        },
    };
    Ok(template_pages(from.id, form_id.as_deref(), ctx.now()))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = require_project(db_of(&ctx)?, &place_of(&ctx.tenant)?, text(&input, "id").unwrap_or(""), &now_iso(&ctx), LoadOptions { lock: false, trash: true }).await?;
    out(&ctx, &row).await
}

fn item(ctx_deps: &crate::deps::Deps, row: &ProjectRow) -> Value {
    json!({
        "id": row.id,
        "type": row.type_,
        "source": if row.files.contains_key("static.upload") { "static" } else { "rendered" },
        "name": row.form_name.as_ref().unwrap_or(&row.name),
        "status": if row.published { "published" } else { "draft" },
        "domain": row.domain,
        "url": match (&row.form_id, &row.domain) {
            (Some(id), _) if row.published && row.live.is_null() => format!("{}{id}", ctx_deps.form_base),
            (_, Some(domain)) => format!("https://{domain}/"),
            _ => site_url(ctx_deps, &row.site_key),
        },
        "formId": row.form_id,
        "updatedAt": row.updated_at,
        "deletedAt": row.deleted_at,
    })
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut type_: Option<&str> = None;
    if let Some(given) = text(&input, "type")
        && !js::trim(given).is_empty()
    {
        type_ = LIST_TYPES.into_iter().find(|t| *t == given);
        if type_.is_none() {
            return Err(refuse_one("type", format!("There is no type \"{given}\". The types are: {}.", LIST_TYPES.join(", "))));
        }
    }
    let query = text(&input, "query").map(js::trim).unwrap_or("").to_owned();
    let query_type = if query.is_empty() { None } else { type_named(&query) };
    let by_name = if query.is_empty() || query_type.is_some() { None } else { Some(query.clone()) };
    let status = input.get("status").and_then(Value::as_str);
    let trash = input.get("trash").and_then(Value::as_bool).unwrap_or(false);
    let key = list_key(&json!({ "list": "sites.projects.list", "type": type_, "query": query, "status": status, "trash": trash, "inserts": input.get("inserts") }));
    let offset = match text(&input, "cursor") {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let want = type_.or(query_type);
    if want == Some("chat-widget") || want == Some("qr-code") {
        return Ok(json!({ "projects": [], "cursor": null }));
    }
    let filter = ListFilter { types: want.map(|w| vec![w.to_owned()]), published: status.map(|s| s == "published"), search: by_name, trash, inserts: text(&input, "inserts").map(inserts_pattern) };
    let found = list_projects(db_of(&ctx)?, &place_of(&ctx.tenant)?, &now_iso(&ctx), &filter, limit, offset).await?;
    let all_deps = deps(&ctx)?;
    let projects: Vec<Value> = found.iter().take(limit as usize).map(|row| item(&all_deps, row)).collect();
    let cursor = if found.len() as i64 > limit { Value::String(write_cursor(offset + limit, &key)) } else { Value::Null };
    Ok(json!({ "projects": projects, "cursor": cursor }))
}

fn ids_of(input: &Value) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let one = text(input, "id").filter(|id| !id.is_empty()).map(str::to_owned);
    let many = input.get("ids").and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>()).unwrap_or_default();
    for id in one.into_iter().chain(many) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ids = ids_of(&input);
    if ids.is_empty() {
        return Err(refuse_one("id", "Name the project to delete (id), or several (ids)."));
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let mut found: Vec<ProjectRow> = Vec::new();
    for id in &ids {
        found.push(require_project(db, &place, id, &now, LoadOptions { lock: true, trash: true }).await?);
    }
    let answer = |rows: &[ProjectRow]| {
        json!({ "deleted": rows.iter().map(|row| json!({ "id": row.id, "deletedAt": row.deleted_at.clone().unwrap_or_else(|| now.clone()), "purgeAt": row.purge_at.clone().unwrap_or_else(|| now.clone()) })).collect::<Vec<_>>() })
    };
    let live: Vec<&ProjectRow> = found.iter().filter(|row| row.deleted_at.is_none()).collect();
    if live.is_empty() {
        return Ok(kept(&ctx, answer(&found)));
    }
    asked_in_use(&ctx, &live, input["anyway"] == true).await?;
    let purge_at = purge_at_from(ctx.now());
    let mut done: HashMap<String, ProjectRow> = HashMap::new();
    for row in live {
        let mut next = state_of(row);
        next["live"] = Value::Null;
        next["deletedAt"] = json!(now);
        next["purgeAt"] = json!(purge_at);
        done.insert(row.id.clone(), change_project(&ctx, db, &place, row, &next, &now).await?);
    }
    let rows: Vec<ProjectRow> = found.iter().map(|row| done.get(&row.id).cloned().unwrap_or_else(|| row.clone())).collect();
    Ok(answer(&rows))
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_project(db, &place, text(&input, "id").unwrap_or(""), &now, LoadOptions { lock: true, trash: true }).await?;
    if row.deleted_at.is_none() {
        let made = out(&ctx, &row).await?;
        return Ok(kept(&ctx, made));
    }
    if crate::format::is_site(&row.type_) {
        require_site_room(&ctx, db, &place, "id").await?;
    }
    let mut next = state_of(&row);
    next["live"] = Value::Null;
    next["deletedAt"] = Value::Null;
    next["purgeAt"] = Value::Null;
    db.query(
        "UPDATE sites_versions SET deleted_at = NULL WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND deleted_at = $4::timestamptz",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(row.id.as_str()), Param::from(row.deleted_at.clone())],
    )
    .await?;
    let restored = change_project(&ctx, db, &place, &row, &next, &now).await?;
    out(&ctx, &restored).await
}

async fn rename(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let name = text(&input, "name").unwrap_or("");
    let row = require_project(db, &place, text(&input, "id").unwrap_or(""), &now, LoadOptions { lock: true, trash: false }).await?;
    let form = match &row.form_id {
        None => None,
        Some(form_id) => Some(crate::forms::store::require_form(db, &place, form_id, true).await?),
    };
    if row.name == name && form.as_ref().is_none_or(|f| f.name == name) {
        let made = out(&ctx, &row).await?;
        return Ok(kept(&ctx, made));
    }
    let renamed = if row.name == name {
        row.clone()
    } else {
        let mut next = state_of(&row);
        next["name"] = json!(name);
        change_project(&ctx, db, &place, &row, &next, &now).await?
    };
    if let Some(form) = form.as_ref().filter(|f| f.name != name) {
        let mut next = crate::forms::store::form_state_of(form);
        next["name"] = json!(name);
        crate::forms::store::change_form(&ctx, db, &place, form, &next, &now).await?;
    }
    out(&ctx, &renamed).await
}

async fn empty(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let ids: Option<Vec<String>> = input.get("ids").and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    if let Some(ids) = &ids {
        for id in ids {
            require_project(db, &place, id, &now, LoadOptions { lock: false, trash: true }).await?;
        }
    }
    let ids_param = ids.as_ref().map_or(Param::Null, |ids| Param::array(ids));
    let purged = rows(
        db,
        "UPDATE sites_projects p SET purged_at = $3, version = p.version + 1
         WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.deleted_at IS NOT NULL AND p.purged_at IS NULL AND p.purge_at > $3
           AND ($4::uuid[] IS NULL OR p.id = ANY ($4::uuid[]))
         RETURNING p.id, p.name, (p.version - 1)::text AS row_version,
           json_build_object('name', p.name, 'type', p.type, 'draftVersion', p.draft_version, 'lastVersion', p.last_version, 'live', p.live, 'origin', p.origin,
             'deletedAt', p.deleted_at, 'purgeAt', p.purge_at) AS state",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(now.as_str()), ids_param],
    )
    .await?;
    let purged_ids: Vec<String> = purged.iter().map(|p| p.string("id")).collect();
    if !purged.is_empty() {
        db.query(
            "UPDATE owned_files SET deleted_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND owner_kind = 'site-upload' AND owner_id = ANY ($3::uuid[]) AND deleted_at IS NULL",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&purged_ids)],
        )
        .await?;
        for table in ["sites_versions", "sites_builds", "sites_previews"] {
            db.query(
                &format!("UPDATE {table} SET files = '{{}}'::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND project_id = ANY ($3::uuid[])"),
                &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&purged_ids)],
            )
            .await?;
        }
        db.query(
            "DELETE FROM sites_form_uploads u USING sites_forms f
              WHERE u.sub_account_id = $1 AND u.account_id = $2 AND f.sub_account_id = u.sub_account_id AND f.account_id = u.account_id AND f.id = u.form_id AND f.project_id = ANY ($3::uuid[])",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&purged_ids)],
        )
        .await?;
    }
    for p in &purged {
        let state = p.value("state");
        let version = p.i64("row_version").unwrap_or(0);
        let mut after = state.clone();
        after["purgedAt"] = json!(now);
        changed(&ctx, PROJECT_KIND, &p.string("id"), Some((&state, version)), (&after, version + 1));
    }
    let data = json!({ "purged": purged.len(), "projectIds": purged_ids });
    ctx.activity.event(BusinessEventInput::new(EMPTIED, data.as_object().cloned().unwrap_or_default()));
    Ok(json!({ "purged": purged.len(), "names": purged.iter().map(|p| p.string("name")).collect::<Vec<_>>() }))
}

pub const TRASH_WORKER: &str = "sites.trash";

pub async fn purge_due(platform: Platform, pass: Pass) -> Result<(), Error> {
    let now = iso_ms(platform.now());
    let over = "p.deleted_at IS NOT NULL AND p.purged_at IS NULL AND p.purge_at <= $1::timestamptz
              AND EXISTS (SELECT 1 FROM sub_accounts s JOIN accounts a ON a.id = s.account_id AND a.closed_at IS NULL WHERE s.account_id = p.account_id AND s.id = p.sub_account_id AND s.deleted_at IS NULL)";
    let due = format!(
        "SELECT p.sub_account_id, p.account_id, p.id, 0 AS hours, 'its time in the trash is over' AS because,
           (SELECT coalesce(sum(pg_column_size(x.files)), 0) FROM (
              SELECT v.files FROM sites_versions v WHERE v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id
              UNION ALL SELECT b.files FROM sites_builds b WHERE b.sub_account_id = p.sub_account_id AND b.account_id = p.account_id AND b.project_id = p.id
              UNION ALL SELECT w.files FROM sites_previews w WHERE w.sub_account_id = p.sub_account_id AND w.account_id = p.account_id AND w.project_id = p.id) x)
           + (SELECT coalesce(sum(octet_length(u.content)), 0) FROM sites_forms f JOIN sites_form_uploads u ON u.sub_account_id = f.sub_account_id AND u.account_id = f.account_id AND u.form_id = f.id
               WHERE f.sub_account_id = p.sub_account_id AND f.account_id = p.account_id AND f.project_id = p.id) AS bytes
         FROM sites_projects p WHERE {over} ORDER BY p.purge_at"
    );
    let emptied = ["versions", "builds", "previews"]
        .map(|table| format!("{table} AS (UPDATE sites_{table} x SET files = '{{}}'::jsonb FROM gone WHERE x.sub_account_id = gone.sub_account_id AND x.account_id = gone.account_id AND x.project_id = gone.id)"))
        .join(", ");
    let erase = format!(
        "WITH {PORTION_ROWS}, gone AS (
            UPDATE sites_projects p SET purged_at = now(), version = p.version + 1 FROM due
             WHERE p.sub_account_id = due.sub_account_id AND p.account_id = due.account_id AND p.id = due.id AND p.deleted_at IS NOT NULL AND p.purged_at IS NULL AND p.purge_at <= '{now}'::timestamptz
            RETURNING p.sub_account_id, p.account_id, p.id), {emptied},
          unsent AS (DELETE FROM sites_form_uploads u USING gone, sites_forms f
             WHERE f.sub_account_id = gone.sub_account_id AND f.account_id = gone.account_id AND f.project_id = gone.id
               AND u.sub_account_id = f.sub_account_id AND u.account_id = f.account_id AND u.form_id = f.id)
          INSERT INTO outbox_events (event_id, account_id, sub_account_id, kind, event_type, schema_version, data)
          SELECT gen_random_uuid(), account_id, sub_account_id, 'business', '{EMPTIED}', 1, jsonb_build_object('purged', count(*), 'projectIds', jsonb_agg(id)) FROM gone GROUP BY account_id, sub_account_id"
    );
    let at = [Param::from(now)];
    erase_in_portions(&platform.database, pass, SITES, &due, &at, &erase).await?;
    let uploads = format!(
        "SELECT f.sub_account_id, f.account_id, f.id, f.size AS bytes, 0 AS hours, 'their Site is purged' AS because
         FROM owned_files f
         JOIN sites_projects p ON p.sub_account_id = f.sub_account_id AND p.account_id = f.account_id AND p.id = f.owner_id AND (p.purged_at IS NOT NULL OR {over})
         JOIN record_file_blobs b ON b.sub_account_id = f.sub_account_id AND b.account_id = f.account_id AND b.storage_key = f.storage_key AND octet_length(b.content) > 0
        WHERE f.owner_kind = 'site-upload' AND NOT EXISTS (
          SELECT 1 FROM sites_versions v JOIN sites_projects o ON o.sub_account_id = v.sub_account_id AND o.account_id = v.account_id AND o.id = v.project_id AND o.purged_at IS NULL
           WHERE v.account_id = f.account_id AND v.project_id <> f.owner_id AND v.hosting_bytes > 0 AND strpos(v.files ->> 'static.upload', f.id::text) > 0)"
    );
    let erase = format!(
        r"WITH {PORTION_ROWS}, gone AS (
            UPDATE owned_files f SET deleted_at = coalesce(f.deleted_at, now()), version = f.version + 1 FROM due, sites_projects p
             WHERE f.sub_account_id = due.sub_account_id AND f.account_id = due.account_id AND f.id = due.id
               AND p.sub_account_id = f.sub_account_id AND p.account_id = f.account_id AND p.id = f.owner_id AND p.purged_at IS NOT NULL
            RETURNING f.sub_account_id, f.account_id, f.storage_key)
          UPDATE record_file_blobs b SET content = '\x'::bytea FROM gone
           WHERE b.sub_account_id = gone.sub_account_id AND b.account_id = gone.account_id AND b.storage_key = gone.storage_key"
    );
    erase_in_portions(&platform.database, pass, SITE_UPLOADS, &uploads, &at, &erase).await?;
    let held = format!(
        "SELECT d.sub_account_id, d.account_id, d.id, 0 AS bytes, 0 AS hours, 'their Site is purged' AS because
           FROM sites_domains d JOIN sites_projects p ON p.sub_account_id = d.sub_account_id AND p.account_id = d.account_id AND p.id = d.project_id AND p.purged_at < $1::timestamptz - interval '1 hour'
          WHERE d.purpose = 'site' AND d.status IN ('pending', 'verified')
            AND NOT EXISTS (SELECT 1 FROM outbox_events e WHERE e.kind = 'business' AND e.event_type = '{EMPTIED}' AND e.created_at > $1::timestamptz - interval '1 day' AND e.sub_account_id = d.sub_account_id)"
    );
    let say = format!(
        "WITH {PORTION_ROWS}
          INSERT INTO outbox_events (event_id, account_id, sub_account_id, kind, event_type, schema_version, data)
          SELECT gen_random_uuid(), account_id, sub_account_id, 'business', '{EMPTIED}', 1, jsonb_build_object('purged', 0, 'projectIds', '[]'::jsonb) FROM due GROUP BY account_id, sub_account_id"
    );
    erase_in_portions(&platform.database, pass, SITE_DOMAINS, &held, &at, &say).await
}

async fn empty_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let ids: Option<Vec<String>> = input.get("ids").and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    let found = rows(
        db,
        "SELECT id, name, deleted_at FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NOT NULL AND purged_at IS NULL AND purge_at > $3
           AND ($4::uuid[] IS NULL OR id = ANY ($4::uuid[])) ORDER BY deleted_at DESC LIMIT 200",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(now_iso(&ctx)), ids.as_ref().map_or(Param::Null, |ids| Param::array(ids))],
    )
    .await?;
    let projects: Vec<Value> = found.iter().map(|p| json!({ "id": p.string("id"), "name": p.string("name"), "deletedAt": p.string("deleted_at") })).collect();
    Ok(json!({ "projects": projects, "purges": found.len(), "restorable": false }))
}

fn built_in_card(t: &crate::starters::Template) -> TemplateCard {
    TemplateCard {
        id: t.id.to_owned(),
        kind: t.type_.to_owned(),
        name: t.name.to_owned(),
        description: Some(t.description.to_owned()),
        category: None,
        tags: Vec::new(),
        source: "built-in".to_owned(),
        updated_at: None,
        preview: TemplatePreview::None,
        saved: None,
    }
}

async fn templates(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let type_ = text(&input, "type");
    let query = text(&input, "query");
    let category = text(&input, "category");
    let source = text(&input, "source");
    let wanted = |card: &TemplateCard| type_.is_none_or(|t| card.kind == t) && card_matches(card, query, category, source);
    let shared: Vec<TemplateCard> = if source.is_none() || source == Some("shared-item") { shared_template_cards(&ctx).await?.into_iter().filter(|c| wanted(c)).collect() } else { Vec::new() };
    let found: Vec<&crate::starters::Template> = TEMPLATES.iter().filter(|t| wanted(&built_in_card(t))).collect();
    let mut listed: Vec<Value> = shared.iter().map(|c| json!({ "id": c.id, "name": c.name, "type": c.kind, "description": c.description.clone().unwrap_or_default(), "source": "shared-item" })).collect();
    listed.extend(found.iter().map(|t| json!({ "id": t.id, "name": t.name, "type": t.type_, "description": t.description, "source": "library" })));
    let mut cards: Vec<Value> = shared.iter().map(|c| serde_json::to_value(c).unwrap_or(Value::Null)).collect();
    cards.extend(found.iter().map(|t| serde_json::to_value(built_in_card(t)).unwrap_or(Value::Null)));
    Ok(json!({ "templates": listed, "cards": cards, "nextCursor": null }))
}

fn tools() -> Vec<Tool> {
    let id = || ID.clone();
    let shape: Vec<(String, Schema)> = template_cards_page().shape().map(<[(String, Schema)]>::to_vec).unwrap_or_default();
    vec![
        record_tool(Tool {
            name: "sites.projects.create",
            title: "Create a site, funnel or other project",
            description: r#"Use this to start a Site, funnel or other project (website, funnel, store, webinar, blog, form, survey, quiz) as an unpublished draft in the Brand's styles: blank, from a template (sites.templates.list: start { kind: "template", templateId } for a ready-made one, { kind: "shared-item", id } for one the Account shared here), or by importing a public page, whose layout, text and images become components while its scripts and forms are dropped and named in notes. Then write it with sites.files.write (and add pages with sites.pages.create), preview it with sites.previews.create and publish it with sites.projects.publish. It comes with a style file and the pages its type needs (a funnel: one step). A form, survey or quiz starts blank with its form (formId), whose fields sites.forms.update sets, or from a template the Account shared, keeping its fields, design and scoring. A website, funnel or store past the Account's Plan's Site limit (Free: 1 in a Sub-account) is refused, naming the limit and the Plan that allows more."#,
            input: z::object([("type", z::string()), ("name", z::string().trim().min(1).max(255)), ("start", start_schema().optional())]),
            output: project().extend([("warnings", z::array(z::string()).optional().describe("What a start from a shared template left out, such as a style token the rules refuse now."))]),
            tables: vec!["sites_projects", "sites_versions", "sites_forms"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Create },
            mcp_core: true,
            asked_as: vec!["start a website", "create a website", "make a website", "build a website", "start a website from a template", "new website"],
            includes: vec!["brands.theme.get", "custom-fields.list", "sending-businesses.list", COPIES_LIST, ACCOUNT_PLAN_LIMIT, "sites.forms.create", "calendars.list"],
            examples: vec![
                json!({"type": "funnel", "name": "Spring sale"}),
                json!({"type": "website", "name": "Acme home", "start": {"kind": "template", "templateId": "local-business"}}),
                json!({"type": "form", "name": "New patient form", "start": {"kind": "shared-item", "id": EXAMPLE_ID}}),
            ],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.get",
            title: "Read a project",
            description: "A project as its draft is now: its type, status (draft or published), the draft's version, its style file, its own components, its pages with their documents, addresses and SEO details, its languages and its live site. One in the trash reads too, until it is purged.",
            input: z::object([("id", id())]),
            output: project(),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.list",
            title: "List sites and page projects",
            description: r#"Use this to find the Sub-account's Sites, funnels and other projects, with each one's id. Every project of the Sub-account in one list, newest change first, with its status, domain and last change: by type (website, funnel, store, webinar, blog, form, survey, quiz, chat-widget, qr-code), by status (draft or published), by words of its name or its type's familiar name ("funnels"), or the trash."#,
            input: z::object(page_input().into_iter().chain([
                ("type", z::string().optional()),
                ("query", z::string().max(200).optional()),
                ("status", z::enumeration(&["draft", "published"]).optional()),
                ("trash", z::query_boolean().optional()),
                ("inserts", INSERTS.clone()),
            ])),
            output: z::object([("projects", z::array(list_item())), ("cursor", z::string().nullable())]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            mcp_core: true,
            examples: vec![json!({"limit": 50}), json!({"type": "funnel", "status": "published"})],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.delete",
            title: "Delete projects",
            description: "Moves projects (id, or ids) to the trash for 90 days, unpublishing each at once, with their pages, versions and submissions; what a Contact sent stays readable at the Contact, and their domains stay reserved for them. Restore one with sites.projects.restore. An internal agent deleting more than 20 in one call waits for a person.",
            input: z::object([("id", id().optional()), ("ids", ids_input()), ("anyway", anyway())]),
            output: z::object([("deleted", z::array(z::object([("id", id()), ("deletedAt", instant()), ("purgeAt", instant())])))]),
            tables: vec!["sites_projects"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Delete },
            includes: vec![ADS_USING, WORKFLOW_USAGE],
            sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| ids_of(input).len() > AGENT_BULK_LIMIT as usize)), ..Sensitivity::always(SensitiveKind::BulkDelete) }),
            examples: vec![json!({"id": EXAMPLE_ID}), json!({"ids": [EXAMPLE_ID]})],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.restore",
            title: "Restore a project from the trash",
            description: "Brings a project back from the trash, within 90 days of its delete, as an unpublished draft with its pages, versions, submissions and domain; publishing it serves its addresses again. A form, survey or quiz that was open when it was deleted takes answers again at once. A website, funnel or store past the Account's Plan's Site limit is refused, as sites.projects.create is.",
            input: z::object([("id", id())]),
            output: project(),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Delete },
            includes: vec![ACCOUNT_PLAN_LIMIT],
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: handler(restore),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.rename",
            title: "Rename a project",
            description: "Gives a project a new name, as the list, the editor and the Activity log show it; a form, survey or quiz's own name changes with it. Its addresses, pages, versions and what is live stay as they are. Undo brings the old name back.",
            input: z::object([("id", id()), ("name", z::string().trim().min(1).max(255))]),
            output: project(),
            tables: vec!["sites_projects", "sites_forms"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({"id": EXAMPLE_ID, "name": "Spring offer"})],
            handler: handler(rename),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.trash.empty",
            title: "Empty the sites trash",
            description: "Purges the projects in the trash now (all of them, or the ones named), for good, with their pages, versions, builds and the files a visitor added to their form and never sent: none can be restored afterwards, and their domains are given back. An internal agent waits for a person, who sees which projects go.",
            input: z::object([("ids", ids_input())]),
            output: z::object([("purged", z::number().int().nonnegative()), ("names", z::array(z::string()))]),
            tables: vec!["sites_projects", "sites_versions", "sites_builds", "owned_files", "sites_previews", "sites_form_uploads"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Purged projects are gone for good."),
            permission: Permission { module: MODULE, action: RoleAction::Delete },
            sensitive: Some(Sensitivity::always(SensitiveKind::Permanent)),
            examples: vec![json!({})],
            handler: handler(empty),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.trash.empty.preview",
            title: "What emptying the sites trash would purge",
            description: "The projects sites.trash.empty would purge for good (all of the trash, or the ones named), by name, before anyone confirms: none of them can be restored afterwards.",
            input: z::object([("ids", ids_input())]),
            output: z::object([("projects", z::array(z::object([("id", id()), ("name", z::string()), ("deletedAt", instant())]))), ("purges", z::number().int().nonnegative()), ("restorable", z::literal(json!(false)))]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(empty_preview),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.templates.list",
            title: "List templates",
            description: r#"Use this to find a template to start a Site, funnel, form, survey or quiz from, by type or words: ready-made projects (source built-in: pass to sites.projects.create as start { kind: "template", templateId }) and the ones the Account saved and shared here (source shared-item, with who saved each from which Sub-account: start { kind: "shared-item", id }), also as template cards (cards)."#,
            input: template_list_input_with([("type", project_type().optional())]),
            output: z::object([("templates", z::array(z::object([("id", z::string()), ("name", z::string()), ("type", project_type()), ("description", z::string()), ("source", z::enumeration(&["library", "shared-item"]))])))])
                .extend(shape.iter().map(|(key, schema)| (key.as_str(), schema.clone()))),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            mcp_core: true,
            asked_as: vec!["website templates", "site templates"],
            includes: vec![COPIES_LIST],
            examples: vec![json!({}), json!({"type": "funnel"}), json!({"type": "form", "source": "shared-item"})],
            handler: handler(templates),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
