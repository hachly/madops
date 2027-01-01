// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, LazyLock};

use madops_base::Module;
use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{same_value, stringify};
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::record::contact_answers::{CONTACT_FIELDS, Mappable};
use madops_base::record::access::{own_people, users_by_email};
use madops_base::record::country::place_language;
use madops_base::record::schemas::ID;
use madops_base::record::util::row_snapshot;
use madops_base::record::{EXAMPLE_ID, Place, changed, db_of, not_found, one, place_of, record_tool};
use madops_base::shared::css::scoped_css_problem;
use madops_base::shared::form_fields::form_field;
use madops_base::shared::hidden_addresses::with_other_forms;
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolNeed, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::deps::{Deps, deps, now_iso};
use crate::executables::{CodeChange, hold_new_code, may_hold_code};
use crate::form_host::{block_html_of, form_preview_url};
use crate::format::{Problem, TOKEN_NAME, token_value_problem};
use crate::forms::definition::{DefinitionCheck, after, consent_problem, definition_problems, delivery_part, empty_definition, fields_of, form_checks, form_design, kept_mapping, map_to, saved_under, scoring, slide, warnings, with_fresh_consent};
use crate::forms::designs::design_starters;
use crate::forms::html::{allow_host, embed_schema, html_embed, mode_schema};
use crate::forms::store::{ANSWERS_CLOSED, FORM_KIND, FormRow, THEME_KIND, change_form, form_state_of, forms_using_theme, insert_form, list_forms, load_form, reads_answers, require_form, target_fields};
use crate::new_project::{NewProject, brand_styles, insert_new_project};
use crate::save::{refuse, refuse_one};
use crate::schemas::instant;
use crate::starters::{person_fields, start_files};
use crate::store::MODULE;
use crate::tools::publish::publishing_grant;
use crate::tools::store::PRODUCT_GET;
use crate::visitors::consent::FRAME_LOADER;
use madops_base::json::object_of as json_map;
use madops_base::json::strings;
use madops_base::json::text_of as text;

const NUMBERS: &str = "phone-numbers.list";

pub const FORM_TOKEN: &str = "sites.form";

const INPUT_KEYS: [&str; 15] = ["fields", "notify", "emailTo", "contactless", "paymentAccountId", "themeId", "css", "opensAt", "closesAt", "closedMessage", "submitText", "after", "slides", "scoring", "design"];

fn id() -> Schema {
    ID.clone()
}

pub fn form_out_schema() -> Schema {
    z::object([
        ("id", id()),
        ("projectId", id()),
        ("kind", z::enumeration(&["form", "survey", "quiz"])),
        ("name", z::string()),
        ("status", z::enumeration(&["draft", "published", "closed"])),
        ("fields", z::array(form_field())),
        ("notify", z::array(id()).nullable()),
        ("emailTo", z::array(z::string())),
        ("contactless", z::boolean()),
        ("paymentAccountId", id().nullable()),
        ("themeId", id().nullable()),
        ("css", z::string()),
        ("url", z::string().nullable()),
        ("opensAt", instant().nullable()),
        ("closesAt", instant().nullable()),
        ("closedMessage", z::string().nullable()),
        ("submitText", z::string().nullable()),
        ("after", after().nullable()),
        ("slides", z::array(slide())),
        ("scoring", scoring().nullable()),
        ("design", form_design().nullable()),
        ("previewUrl", z::string()),
        ("version", z::number().int()),
        ("changed", z::boolean()),
        ("warnings", z::array(z::object([("field", z::string().nullable()), ("message", z::string())]))),
    ])
}

fn form_input() -> Vec<(&'static str, Schema)> {
    vec![
        ("name", z::string().trim().min(1).max(255)),
        ("fields", z::array(form_field()).max(200)),
        ("notify", z::array(id()).max(50).nullable().optional().describe("The Users told of each submission. Null, as a new form has it: the Contact's owner, else the business's Owner and Admins.")),
        ("emailTo", z::array(z::email()).max(20).optional()),
        ("contactless", z::boolean().optional()),
        ("paymentAccountId", id().nullable().optional()),
        ("themeId", id().nullable().optional()),
        ("css", z::string().max(100_000).optional()),
        ("opensAt", instant().nullable().optional()),
        ("closesAt", instant().nullable().optional()),
        ("closedMessage", z::string().max(1000).optional()),
        ("submitText", z::string().trim().min(1).max(60).nullable().optional()),
        ("after", after().nullable().optional()),
        ("slides", z::array(slide()).max(100).optional()),
        ("scoring", scoring().nullable().optional()),
        ("design", form_design().nullable().optional()),
    ]
}

pub fn copied_draft_schema() -> Schema {
    z::object([
        ("fields", z::array(form_field()).max(200)),
        ("contactless", z::boolean()),
        ("css", z::string().max(100_000)),
        ("opensAt", instant().nullable()),
        ("closesAt", instant().nullable()),
        ("closedMessage", z::string().max(1000).nullable()),
        ("submitText", z::string().max(60).nullable().optional()),
        ("after", after().nullable().optional()),
        ("slides", z::array(slide()).max(100)),
        ("scoring", scoring().nullable()),
        ("design", form_design().nullable().optional()),
    ])
}

pub fn copied_draft(draft: &Value) -> Value {
    let or_null = |key: &str| draft.get(key).cloned().unwrap_or(Value::Null);
    json!({
        "fields": or_null("fields"),
        "contactless": or_null("contactless"),
        "css": or_null("css"),
        "opensAt": or_null("opensAt"),
        "closesAt": or_null("closesAt"),
        "closedMessage": or_null("closedMessage"),
        "submitText": or_null("submitText"),
        "after": or_null("after"),
        "slides": or_null("slides"),
        "scoring": or_null("scoring"),
        "design": or_null("design")
    })
}

fn with_input(base: &Value, input: &Value) -> Value {
    let mut out = base.clone();
    for key in INPUT_KEYS {
        if let Some(value) = input.get(key) {
            out[key] = value.clone();
        }
    }
    if let Some(notify) = input.get("notify") {
        out["notifyChosen"] = json!(!notify.is_null());
        if notify.is_null() {
            out["notify"] = json!([]);
        }
    }
    out
}

pub async fn names_to_tell(db: &Db, place: &Place, definition: &Value) -> Result<Value, Error> {
    let named = definition["notify"].clone();
    if definition["notifyChosen"] == false {
        return Ok(Value::Null);
    }
    if named.as_array().is_none_or(Vec::is_empty) || definition["notifyChosen"] == true {
        return Ok(named);
    }
    let own = own_people(db, place).await?;
    let kept: Vec<String> = strings(Some(&named)).into_iter().filter(|id| own.contains(id)).collect();
    Ok(if own.is_empty() { named } else if kept.is_empty() { Value::Null } else { json!(kept) })
}

pub async fn mappable(ctx: &Ctx) -> Result<Mappable, Error> {
    let mut out = Mappable { text: CONTACT_FIELDS.iter().map(|k| format!("contact.{k}")).collect(), ..Mappable::default() };
    if let CallResult::Ok { data, .. } = ctx.tools().call("custom-fields.list", json!({ "kind": "contact" })).await? {
        for field in data.get("fields").and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
            if let Some(key) = field.get("key").and_then(Value::as_str) {
                out.add(format!("contact.{key}"), text(field, "type"));
            }
        }
    }
    Ok(out)
}

async fn business_name(ctx: &Ctx) -> Result<Option<String>, Error> {
    match ctx.tools().call("sending-businesses.list", json!({})).await? {
        CallResult::Ok { data, .. } => Ok(data.get("sendingBusinesses").and_then(Value::as_array).and_then(|b| b.first()).and_then(|b| b.get("name")).and_then(Value::as_str).map(str::to_owned)),
        CallResult::Err(_) => Ok(None),
    }
}

async fn check_definition(ctx: &Ctx, definition: Value, touched: &Value, before: Option<&Value>) -> Result<Value, Error> {
    let fields = fields_of(&definition);
    let named = if fields.iter().any(|f| f.kind == "consent") { business_name(ctx).await? } else { None };
    let mappable = if touched.get("fields").is_some() || touched.get("scoring").is_some() {
        mappable(ctx).await?
    } else {
        let mut out = Mappable::default();
        for field in &fields {
            if let Some(target) = map_to(field) {
                out.add(target.to_owned(), &field.kind);
            }
        }
        if let Some(save_to) = definition.get("scoring").and_then(|s| s.get("saveTo")).and_then(Value::as_str) {
            out.text.insert(save_to.to_owned());
        }
        out
    };
    let kept = before.map(|before| {
        let mappings = fields_of(before).iter().filter(|f| map_to(f).is_some_and(|m| !m.is_empty())).map(kept_mapping).collect();
        let save_to = before.get("scoring").and_then(|s| s.get("saveTo")).and_then(Value::as_str).map(str::to_owned);
        (mappings, save_to)
    });
    let mut problems = definition_problems(&definition, &DefinitionCheck { mappable, kept });
    if let Some(tokens) = touched.get("design").and_then(|d| d.get("tokens")).and_then(Value::as_object) {
        for (name, value) in tokens {
            let problem = if TOKEN_NAME.is_match(name) { token_value_problem(name, value.as_str().unwrap_or("")) } else { Some(format!("\"{name}\" is not a token name, such as colour.primary.")) };
            if let Some(problem) = problem {
                problems.push(Problem::new(format!("design.tokens.{name}"), problem));
            }
        }
    }
    if let Some(css) = touched.get("css").and_then(Value::as_str)
        && let Some(problem) = scoped_css_problem(css)
    {
        problems.push(Problem::new("css", format!("The CSS has a syntax error: {problem}.")));
    }
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    match named {
        Some(named) if saved_under(&definition) != Some(named.as_str()) && !fields.iter().any(|f| consent_problem(f, Some(&named), saved_under(&definition)).is_some()) => {
            let mut next = definition;
            next["consentBusiness"] = json!(named);
            Ok(next)
        }
        _ => Ok(definition),
    }
}

fn as_published(definition: &Value) -> Value {
    let mut rest = definition.clone();
    if let Some(map) = rest.as_object_mut() {
        map.shift_remove("publishedUnder");
    }
    rest
}

fn outside_warning(address: &str) -> String {
    format!("{address} is not a User of this Sub-account: it receives every answer, whatever a Role hides, unless it is a User of the Account who cannot work here, who receives none.")
}

pub async fn outside_addresses(ctx: &Ctx, place: &Place, emails: &[String]) -> Result<Vec<String>, Error> {
    if emails.is_empty() {
        return Ok(Vec::new());
    }
    let users = users_by_email(db_of(ctx)?, place, emails).await?;
    Ok(emails.iter().filter(|e| !users.contains_key(&js::to_lower(js::trim(e)))).cloned().collect())
}

struct Hidden {
    index: usize,
    key: String,
    label: String,
    field: String,
}

fn collects_hidden(definition: &Value, hidden: &BTreeSet<String>) -> Vec<Hidden> {
    let mut out = Vec::new();
    for (index, f) in fields_of(definition).iter().enumerate() {
        if let Some(target) = map_to(f).and_then(|m| m.strip_prefix("contact.").or_else(|| delivery_part(m))) {
            for field in target_fields(target).into_iter().filter(|t| hidden.contains(t)) {
                out.push(Hidden { index, key: f.key.clone(), label: f.label.clone(), field });
            }
        }
    }
    out
}

async fn require_outside_allowed(ctx: &Ctx, place: &Place, next: &Value, before: Option<&Value>) -> Result<(), Error> {
    let hidden: BTreeSet<String> = with_other_forms(ctx.visibility.hidden_fields.iter().cloned()).into_iter().collect();
    let reads = reads_answers(ctx, place).await?;
    let hides = collects_hidden(next, &hidden);
    if reads && hides.is_empty() {
        return Ok(());
    }
    let email_to = strings(next.get("emailTo"));
    let outside = outside_addresses(ctx, place, &email_to).await?;
    if outside.is_empty() {
        return Ok(());
    }
    let lower = |e: &str| js::to_lower(js::trim(e));
    let had: HashSet<String> = strings(before.and_then(|b| b.get("emailTo"))).iter().map(|e| lower(e)).collect();
    let mut seen = Vec::new();
    for h in &hides {
        if !seen.contains(&h.field) {
            seen.push(h.field.clone());
        }
    }
    let fields = seen.join(", ");
    let mut problems: Vec<Problem> = email_to
        .iter()
        .enumerate()
        .filter(|(_, e)| outside.contains(e) && !had.contains(&lower(e)))
        .map(|(i, e)| {
            Problem::new(
                format!("emailTo.{i}"),
                if reads {
                    format!("{e} is not a User of this Sub-account, so it would receive every answer, and this form collects {fields}, which your Role hides: send its answers to a User instead.")
                } else {
                    format!("{e} is not a User of this Sub-account, so it would receive every answer. {ANSWERS_CLOSED} Send them to a User instead.")
                },
            )
        })
        .collect();
    let empty = json!({ "fields": [] });
    let collected: HashSet<String> = collects_hidden(before.unwrap_or(&empty), &hidden).iter().map(|h| format!("{}:{}", h.key, h.field)).collect();
    for h in &hides {
        if !collected.contains(&format!("{}:{}", h.key, h.field)) {
            problems.push(Problem::new(
                format!("fields.{}.mapTo", h.index),
                format!("{} would collect {}, which your Role hides, and this form emails every answer to {}, which is not a User of this Sub-account.", h.label, h.field, outside.join(", ")),
            ));
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(refuse(&problems)) }
}

pub fn form_out(deps: &Deps, row: &FormRow, outside: &[String], notify: Value) -> Result<Value, Error> {
    let d = &row.draft;
    let get = |key: &str| d.get(key).cloned().unwrap_or(Value::Null);
    let status = if !row.open {
        "closed"
    } else if row.live().is_none() {
        "draft"
    } else {
        "published"
    };
    let changed = row.live().is_some_and(|live| !same_value(&as_published(d), &as_published(live)));
    let mut warned = warnings(d);
    warned.extend(outside.iter().map(|address| json!({ "field": "emailTo", "message": outside_warning(address) })));
    Ok(json!({
        "id": row.id,
        "projectId": row.project_id,
        "kind": row.kind,
        "name": row.name,
        "status": status,
        "fields": get("fields"),
        "notify": notify,
        "emailTo": get("emailTo"),
        "contactless": get("contactless"),
        "paymentAccountId": get("paymentAccountId"),
        "themeId": get("themeId"),
        "css": get("css"),
        "url": format!("{}{}", deps.form_base, row.id),
        "opensAt": get("opensAt"),
        "closesAt": get("closesAt"),
        "closedMessage": get("closedMessage"),
        "submitText": get("submitText"),
        "after": get("after"),
        "slides": get("slides"),
        "scoring": get("scoring"),
        "design": get("design"),
        "previewUrl": form_preview_url(deps, &row.id)?,
        "version": row.draft_version,
        "changed": changed,
        "warnings": warned
    }))
}

async fn out(ctx: &Ctx, row: &FormRow) -> Result<Value, Error> {
    let deps = deps(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let outside = outside_addresses(ctx, &place, &strings(row.draft.get("emailTo"))).await?;
    form_out(&deps, row, &outside, names_to_tell(db_of(ctx)?, &place, &row.draft).await?)
}

async fn published(ctx: &Ctx, id: &str, kind: &str, draft: &Value, previous: Option<&Value>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let deps = deps(ctx)?;
    let errors: Vec<Problem> = form_checks(draft, kind, id, None)
        .iter()
        .filter(|c| c.get("level").and_then(Value::as_str) == Some("error"))
        .map(|e| Problem::new("publish", text(e, "message")))
        .collect();
    if !errors.is_empty() {
        return Err(refuse(&errors));
    }
    if previous.is_none() {
        add_public_token(db, &NewPublicToken { kind: FORM_TOKEN.to_owned(), value: Some(id.to_owned()), expires_at: None, plain: true }).await?;
    }
    if may_hold_code(ctx) {
        let blocks = |d: Option<&Value>| d.map(|d| json_map(json!({ "blocks.html": { "contentType": "text/html", "body": block_html_of(d) } })));
        if let Some(next) = blocks(Some(draft)) {
            hold_new_code(ctx, &deps.renderer, &deps.form_base, &[CodeChange { next, live: blocks(previous) }]).await?;
        }
    }
    let grant = publishing_grant(ctx);
    Ok(if grant.is_null() {
        draft.clone()
    } else {
        let mut next = draft.clone();
        next["publishedUnder"] = grant;
        next
    })
}

pub async fn make_form(ctx: &Ctx, db: &Db, place: &Place, kind: &str, input: &Value) -> Result<FormRow, Error> {
    let mut input = input.clone();
    if kind == "form" && input.get("fields").is_none() {
        input["fields"] = Value::Array(person_fields(place_language(db, place).await?));
    }
    let input = &input;
    let definition = check_definition(ctx, with_input(&empty_definition(), input), input, None).await?;
    require_outside_allowed(ctx, place, &definition, None).await?;
    let now = now_iso(ctx);
    let project_id = new_id();
    let form_id = new_id();
    let name = input.get("name").and_then(Value::as_str).unwrap_or("");
    let files = start_files(kind, name, &form_id, &brand_styles(ctx).await?, None, &[], None);
    insert_new_project(ctx, db, place, &project_id, NewProject { name, type_: kind, origin: json!({ "kind": "blank" }) }, &files, &now).await?;
    let live = if input["publish"] == true { published(ctx, &form_id, kind, &definition, None).await? } else { Value::Null };
    let state = json!({ "name": name, "kind": kind, "projectId": project_id, "draft": definition, "live": live, "open": true, "draftVersion": 1 });
    insert_form(db, place, &form_id, &state, &now).await?;
    changed(ctx, FORM_KIND, &form_id, None, (&state, 1));
    require_form(db, place, &form_id, false).await
}

pub async fn make_form_project(ctx: &Ctx, db: &Db, place: &Place, kind: &str, name: &str) -> Result<String, Error> {
    Ok(make_form(ctx, db, place, kind, &json!({ "name": name })).await?.project_id)
}

pub async fn copy_form(ctx: &Ctx, db: &Db, place: &Place, kind: &str, name: &str, draft: &Value) -> Result<FormRow, Error> {
    let here = mappable(ctx).await?;
    let keeps = |to: Option<&Value>, kind: &str| match to {
        None | Some(Value::Null) => true,
        Some(Value::String(t)) => delivery_part(t).is_some() || here.of(kind).contains(t),
        Some(_) => false,
    };
    let fields: Vec<Value> = draft
        .get("fields")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|f| {
            if keeps(f.get("mapTo"), text(f, "type")) {
                f.clone()
            } else {
                let mut next = f.clone();
                next["mapTo"] = Value::Null;
                next
            }
        })
        .collect();
    let mut input = Map::new();
    input.insert("name".into(), json!(name));
    input.insert("fields".into(), Value::Array(fields));
    for key in ["contactless", "css", "opensAt", "closesAt"] {
        input.insert(key.into(), draft.get(key).cloned().unwrap_or(Value::Null));
    }
    if let Some(message) = draft.get("closedMessage").filter(|m| !m.is_null()) {
        input.insert("closedMessage".into(), message.clone());
    }
    if let Some(text) = draft.get("submitText").filter(|m| !m.is_null()) {
        input.insert("submitText".into(), text.clone());
    }
    let elsewhere = draft["after"]["url"].as_str().is_some_and(|url| !url.starts_with('/'));
    input.insert("after".into(), if elsewhere { Value::Null } else { draft["after"].clone() });
    input.insert("slides".into(), draft.get("slides").cloned().unwrap_or(Value::Null));
    let scoring = match draft.get("scoring") {
        None | Some(Value::Null) => Value::Null,
        Some(s) if keeps(s.get("saveTo"), "text") => s.clone(),
        Some(s) => {
            let mut next = s.clone();
            next["saveTo"] = Value::Null;
            next
        }
    };
    input.insert("scoring".into(), scoring);
    if let Some(design) = draft.get("design").filter(|m| !m.is_null()) {
        input.insert("design".into(), design.clone());
    }
    make_form(ctx, db, place, kind, &Value::Object(input)).await
}

pub async fn copy_shared_form(ctx: &Ctx, db: &Db, place: &Place, form_id: &str, type_: &str, name: &str) -> Result<Option<String>, Error> {
    let Some(form) = load_form(db, place, form_id, false).await? else { return Ok(None) };
    if form.kind != type_ {
        return Err(refuse_one("type", format!("That template is a {}, not a {type_}: pass type {}.", form.kind, form.kind)));
    }
    Ok(Some(copy_form(ctx, db, place, &form.kind, name, &copied_draft(&form.draft)).await?.project_id))
}

async fn create_kind(kind: &'static str, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = make_form(&ctx, db, &place, kind, &input).await?;
    let mut answer = out(&ctx, &row).await?;
    if input["publish"] == true {
        answer["embed"] = embed_for(&ctx, &row, input["mode"].as_str().unwrap_or("inline"))?;
    }
    Ok(answer)
}

async fn create_form(input: Value, ctx: Ctx) -> Result<Value, Error> {
    create_kind("form", input, ctx).await
}

async fn create_survey(input: Value, ctx: Ctx) -> Result<Value, Error> {
    create_kind("survey", input, ctx).await
}

async fn create_quiz(input: Value, ctx: Ctx) -> Result<Value, Error> {
    create_kind("quiz", input, ctx).await
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = require_form(db, &place, text(&input, "id"), false).await?;
    let mut form = out(&ctx, &row).await?;
    if let Some(id) = form["themeId"].as_str() {
        let sql = "SELECT id, name, tokens FROM sites_form_themes WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL";
        if let Some(theme) = one(db, sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id)]).await? {
            form["theme"] = json!({"id": id, "name": theme.string("name"), "tokens": theme.value("tokens")});
        }
    }
    Ok(form)
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = require_form(db, &place, text(&input, "id"), true).await?;
    let mut draft = with_input(&row.draft, &input);
    let name = input.get("name").and_then(Value::as_str);
    let draft_changed = !same_value(&draft, &row.draft) || name.is_some_and(|n| n != row.name);
    if draft_changed {
        draft = check_definition(&ctx, draft, &input, Some(&row.draft)).await?;
    }
    if input.get("emailTo").is_some() || input.get("fields").is_some() {
        require_outside_allowed(&ctx, &place, &draft, Some(&row.draft)).await?;
    }
    let live = if input["publish"] == true {
        published(&ctx, &row.id, &row.kind, &draft, row.live()).await?
    } else {
        row.live.clone()
    };
    let connected = if let Some(connection) = input.get("allowHost") { allow_host(&ctx, &row, connection).await? } else { false };
    let mut next = form_state_of(&row);
    next["name"] = json!(name.unwrap_or(&row.name));
    next["draft"] = draft;
    next["live"] = live;
    next["open"] = input.get("open").cloned().unwrap_or(json!(row.open));
    next["draftVersion"] = json!(if draft_changed { row.draft_version + 1 } else { row.draft_version });
    if same_value(&next, &form_state_of(&row)) {
        let made = out(&ctx, &row).await?;
        return Ok(if connected { made } else { kept(&ctx, made) });
    }
    let saved = change_form(&ctx, db, &place, &row, &next, &now).await?;
    out(&ctx, &saved).await
}

async fn sending_number(ctx: &Ctx) -> Result<Option<bool>, Error> {
    Ok(match ctx.tools().call(NUMBERS, json!({})).await? {
        CallResult::Ok { data, .. } => Some(data.get("numbers").and_then(Value::as_array).is_some_and(|n| !n.is_empty())),
        CallResult::Err(_) => None,
    })
}

async fn check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let dismiss = input.get("dismiss").and_then(Value::as_str);
    let row = require_form(db, &place, text(&input, "id"), dismiss.is_some()).await?;
    let numbers = if fields_of(&row.draft).iter().any(|f| f.kind == "phone" && f.verify == Some(true)) { sending_number(&ctx).await? } else { None };
    let checks = form_checks(&row.draft, &row.kind, &row.id, numbers);
    let Some(dismiss) = dismiss else { return Ok(kept(&ctx, json!({ "checks": checks }))) };
    if !ctx.services.may_do(MODULE, RoleAction::Edit).await? {
        return Err(ToolError::forbidden("Dismissing a recommendation needs the right to edit in Sites.").into());
    }
    let target = checks.iter().find(|c| c.get("id").and_then(Value::as_str) == Some(dismiss));
    let Some(target) = target.filter(|t| t.get("level").and_then(Value::as_str) == Some("recommendation")) else {
        let ids: Vec<&str> = checks.iter().filter(|c| c.get("level").and_then(Value::as_str) == Some("recommendation")).map(|c| text(c, "id")).collect();
        let listed = if ids.is_empty() { "none".to_owned() } else { ids.join(", ") };
        return Err(refuse_one("dismiss", format!("This form has no recommendation \"{dismiss}\" to dismiss. Its recommendations are: {listed}.")));
    };
    if target.get("dismissed") == Some(&Value::Bool(true)) {
        return Ok(kept(&ctx, json!({ "checks": checks })));
    }
    let mut draft = row.draft.clone();
    let mut dismissed = draft.get("dismissed").and_then(Value::as_array).cloned().unwrap_or_default();
    dismissed.push(json!(text(target, "id")));
    draft["dismissed"] = Value::Array(dismissed);
    let mut next = form_state_of(&row);
    next["draft"] = draft;
    let saved = change_form(&ctx, db, &place, &row, &next, &now_iso(&ctx)).await?;
    Ok(json!({ "checks": form_checks(&saved.draft, &saved.kind, &saved.id, numbers) }))
}

fn origin_of_url(url: &str) -> String {
    let Some(at) = url.find("://") else { return "null".to_owned() };
    let rest = &url[at + 3..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    format!("{}{}", &url[..at + 3], &rest[..end])
}

async fn embed(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = require_form(db_of(&ctx)?, &place_of(&ctx.tenant)?, text(&input, "id"), false).await?;
    embed_for(&ctx, &row, input["mode"].as_str().unwrap_or("inline"))
}

fn embed_for(ctx: &Ctx, row: &FormRow, mode: &str) -> Result<Value, Error> {
    let deps = deps(ctx)?;
    let url = format!("{}{}", deps.form_base, row.id);
    let origin = origin_of_url(&url);
    let title: String = row.name.chars().filter(|c| !matches!(c, '<' | '>' | '"' | '&')).collect();
    let frame = format!("<iframe src=\"{url}\" title=\"{title}\" style=\"width:100%;min-height:480px;border:0\" loading=\"lazy\" sandbox=\"allow-scripts allow-forms allow-popups allow-same-origin\"></iframe>");
    if mode == "html" { return html_embed(ctx, row, &url, &origin, &frame); }
    let code = if mode == "inline" {
        format!("{frame}<script>{FRAME_LOADER}</script>")
    } else {
        format!(
            "<script>(function(){{var mode={};var f=document.createElement('div');f.innerHTML={};var box=document.createElement('div');box.setAttribute('role','dialog');box.style.cssText=mode==='sticky-bar'?'position:fixed;left:0;right:0;bottom:0;z-index:99999;background:#fff':'position:fixed;inset:10%;z-index:99999;background:#fff;box-shadow:0 0 24px rgba(0,0,0,.3)';function show(){{if(!box.parentNode){{box.appendChild(f.firstChild);document.body.appendChild(box);}}}}if(mode==='popup-timer')setTimeout(show,5000);else if(mode==='popup-exit')document.addEventListener('mouseleave',show,{{once:true}});else if(mode==='sticky-bar')show();else document.addEventListener('click',function(e){{var t=e.target&&e.target.closest&&e.target.closest('[data-form-open]');if(t){{e.preventDefault();show();}}}});}})();</script>",
            stringify(&json!(mode)),
            stringify(&json!(frame))
        )
    };
    Ok(json!({ "code": code, "url": url, "frameOrigin": origin }))
}

fn theme_line(name: &str, tokens: &Value) -> Value {
    let mut value = Map::new();
    value.insert("name".into(), json!(name));
    value.insert("tokens".into(), tokens.clone());
    Value::Object(row_snapshot("public.sites_form_themes", &value))
}

async fn theme_save(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let name = text(&input, "name");
    let tokens = input.get("tokens").cloned().unwrap_or_else(|| json!({}));
    let mut problems = Vec::new();
    for (token, value) in tokens.as_object().into_iter().flatten() {
        if !TOKEN_NAME.is_match(token) {
            problems.push(Problem::new(format!("tokens.{token}"), format!("\"{token}\" is not a token name, such as colour.primary.")));
        } else if let Some(problem) = token_value_problem(token, value.as_str().unwrap_or("")) {
            problems.push(Problem::new(format!("tokens.{token}"), problem));
        }
    }
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let Some(theme_id) = input.get("id").and_then(Value::as_str) else {
        let id = new_id();
        db.query(
            "INSERT INTO sites_form_themes (sub_account_id, account_id, id, name, tokens, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $6)",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id.as_str()), Param::from(name), Param::json(&tokens), Param::from(now.as_str())],
        )
        .await?;
        changed(&ctx, THEME_KIND, &id, None, (&theme_line(name, &tokens), 1));
        return Ok(json!({ "id": id, "name": name, "tokens": tokens, "usedBy": [] }));
    };
    let current = one(
        db,
        "SELECT name, tokens, version::text AS version FROM sites_form_themes WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(theme_id)],
    )
    .await?;
    let Some(current) = current else { return Err(not_found().into()) };
    let used_by = forms_using_theme(db, &place, theme_id).await?;
    let (current_name, current_tokens) = (current.string("name"), current.value("tokens"));
    if current_name == name && same_value(&current_tokens, &tokens) {
        return Ok(kept(&ctx, json!({ "id": theme_id, "name": current_name, "tokens": current_tokens, "usedBy": used_by })));
    }
    let saved = one(
        db,
        "UPDATE sites_form_themes SET name = $4, tokens = $5, updated_at = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(theme_id), Param::from(name), Param::json(&tokens), Param::from(now.as_str())],
    )
    .await?;
    let version = crate::store::number(&current, "version");
    changed(&ctx, THEME_KIND, theme_id, Some((&theme_line(&current_name, &current_tokens), version)), (&theme_line(name, &tokens), saved.map_or(0, |r| crate::store::number(&r, "version"))));
    Ok(json!({ "id": theme_id, "name": name, "tokens": tokens, "usedBy": used_by }))
}

fn consent_items(rows: &[FormRow], name: Option<&str>) -> Vec<Value> {
    rows.iter()
        .filter_map(|row| {
            let mut problems: Vec<String> = Vec::new();
            for definition in std::iter::once(&row.draft).chain(row.live()) {
                for problem in fields_of(definition).iter().filter_map(|f| consent_problem(f, name, saved_under(definition))) {
                    if !problems.contains(&problem) {
                        problems.push(problem);
                    }
                }
            }
            (!problems.is_empty()).then(|| json!({ "id": row.id, "kind": row.kind, "name": row.name, "problem": problems.join(" "), "fix": format!("/sites/forms/{}#consent", row.id) }))
        })
        .collect()
}

async fn consent_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let name = business_name(&ctx).await?;
    let Some(fix) = input.get("fix").and_then(Value::as_str) else {
        let items = consent_items(&list_forms(db, &place).await?, name.as_deref());
        return Ok(kept(&ctx, json!({ "items": items })));
    };
    if !ctx.services.may_do(MODULE, RoleAction::Edit).await? {
        return Err(ToolError::forbidden("Fixing consent wording needs the right to edit in Sites.").into());
    }
    let row = require_form(db, &place, fix, true).await?;
    let Some(name) = name else { return Err(refuse_one("fix", "Add a Sending business first: consent wording names who sends.")) };
    let mut next = form_state_of(&row);
    next["draft"] = with_fresh_consent(&row.draft, &name);
    next["live"] = row.live().map_or(Value::Null, |live| with_fresh_consent(live, &name));
    if !same_value(&next, &form_state_of(&row)) {
        change_form(&ctx, db, &place, &row, &next, &now_iso(&ctx)).await?;
    } else {
        kept(&ctx, ());
    }
    Ok(json!({ "items": consent_items(&list_forms(db, &place).await?, Some(&name)) }))
}

async fn designs(_input: Value, _ctx: Ctx) -> Result<Value, Error> {
    Ok(json!({ "designs": design_starters() }))
}

static CREATE_DESCRIPTIONS: LazyLock<[String; 3]> = LazyLock::new(|| {
    let what = [
        "Builds a form, asking for a name and an email unless given fields. Set publish to true for an immediate embed (mode html for your own design, inline by default), then call sites.connect.",
        "Builds a survey, which asks one question or slide at a time (each field names its slide) with a progress bar, back and next, saving answers as the visitor goes.",
        "Builds a quiz, scored on our server by points, right answers or categories (scoring), each score range or leading category leading to its result.",
    ];
    what.map(|what| format!("{what} It is a draft in the Brand's styles until published, with a hosted link and a project of its own in the sites list. Each submission tells the Users in notify; left out, that is whoever builds it (the User an assistant works for), and [] tells nobody. Each field maps to a Contact field (\"contact.email\", \"contact.name\", \"contact.<custom field key>\") or only the submission (mapTo null); a field the caller's Role hides is unknown. Fields can be required, checked by type, hidden, prefilled from the page address (prefillFrom), shown or required when an earlier answer holds (showWhen, requiredWhen), or worked out from others (formula). Its look is free: design sets the layout (one page, or one screen at a time), heading, intro, logo, cover and background pictures, width, card, columns (1 or 2), answer boxes (box or line), labels (top, left or hidden), question spacing and any design token or font, css restyles anything, and a content field shows words (text) or your own HTML, CSS and scripts (html) between questions, run in a sandboxed frame. For a wholly custom form, write a component on a site page that sends to sites.forms.submit."))
});

fn creator(name: &'static str, title: &'static str, description: &'static str, run: fn(Value, Ctx) -> futures::future::BoxFuture<'static, Result<Value, Error>>) -> Tool {
    record_tool(Tool {
        name,
        title,
        description,
        input: if name == "sites.forms.create" { z::object(form_input()).extend([("fields", z::array(form_field()).max(200).optional()), ("publish", goes_live()), ("mode", mode_schema())]) } else { z::object(form_input()) },
        output: if name == "sites.forms.create" { form_out_schema().extend([("embed", embed_schema().optional())]) } else { form_out_schema() },
        needs: if name == "sites.forms.create" { vec![ToolNeed { action: RoleAction::Publish, module: None, for_: "putting the form live", when: Some(Arc::new(|input: &Value| input["publish"] == true)) }] } else { vec![] },
        tables: vec!["sites_projects", "sites_versions", "sites_forms"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Create },
        includes: vec!["brands.theme.get", "custom-fields.list", "sending-businesses.list", "send-limits.check"],
        examples: vec![json!({ "name": "Quote request", "fields": [{ "key": "email", "label": "Email", "type": "email", "mapTo": "contact.email", "required": true }] })],
        handler: handler(run),
        ..Tool::default()
    })
}

fn goes_live() -> Schema {
    z::boolean().optional().describe("true puts it in front of visitors at once; without it, it is saved as a draft.")
}

fn update_input() -> Schema {
    let mut fields: Vec<(&'static str, Schema)> = vec![("id", id())];
    fields.extend(form_input().into_iter().map(|(k, v)| (k, v.optional())));
    fields.push(("publish", goes_live()));
    fields.push(("open", z::boolean().optional()));
    fields.push(("allowHost", z::object([("host", z::string().max(253)), ("thankYouUrl", z::string().max(2000).optional())]).optional()));
    z::object(fields)
}

pub const FORM_PRICES: &str = "sites.forms.prices";

async fn form_prices(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ids: Vec<String> = input["priceIds"].as_array().into_iter().flatten().filter_map(|id| id.as_str().map(str::to_owned)).collect();
    Ok(json!({ "prices": sold_prices(&ctx, &ids).await? }))
}

pub async fn sold_prices(ctx: &Ctx, ids: &[String]) -> Result<Vec<Value>, Error> {
    let mut prices = Vec::new();
    for id in ids {
        let product = match ctx.tools().call(PRODUCT_GET, json!({ "priceId": id })).await? {
            CallResult::Err(error) if error.code == ErrorCode::NotFound => continue,
            CallResult::Err(error) => return Err(error.into()),
            CallResult::Ok { data, .. } => data,
        };
        let named = |id: &Value| product["prices"].as_array().into_iter().flatten().find(|p| p["id"] == *id);
        let price = named(&json!(id)).and_then(|p| if p["active"] == true { Some(p) } else { named(&p["replacedBy"]) });
        prices.extend(price.map(|p| json!({ "id": id, "name": product["name"], "amount": p["amount"], "recurring": p["recurring"] })));
    }
    Ok(prices)
}

pub fn tools() -> Vec<Tool> {
    let view = Permission { module: MODULE, action: RoleAction::View };
    vec![
        creator("sites.forms.create", "Build a form", CREATE_DESCRIPTIONS[0].as_str(), |i, c| Box::pin(create_form(i, c))),
        creator("sites.surveys.create", "Build a survey", CREATE_DESCRIPTIONS[1].as_str(), |i, c| Box::pin(create_survey(i, c))),
        creator("sites.quizzes.create", "Build a quiz", CREATE_DESCRIPTIONS[2].as_str(), |i, c| Box::pin(create_quiz(i, c))),
        record_tool(Tool {
            name: FORM_PRICES,
            title: "What a form's payment questions sell",
            description: "The platform's own read for a form's hosted page: the product and price behind each price its payment questions sell, as the catalogue has them at the moment of the view. One no longer sold is left out.",
            input: z::object([("priceIds", z::array(id()).max(100))]),
            output: z::object([("prices", z::array(z::object([("id", id()), ("name", z::string()), ("amount", z::object([("amountMicros", z::number().int()), ("currency", z::string())])), ("recurring", z::record(z::string(), z::unknown()).nullable())])))]),
            action_class: ActionClass::Read,
            permission: view.clone(),
            principals: vec![PrincipalKind::System],
            platform_calls: vec![PRODUCT_GET],
            examples: vec![json!({ "priceIds": [EXAMPLE_ID] })],
            handler: handler(form_prices),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.forms.get",
            title: "Read a form",
            description: "A form, survey or quiz as its draft is now: its fields and their mappings, conditions, slides, scoring and settings, its status (draft, published or closed), hosted link, and warnings such as a field that can never show.",
            input: z::object([("id", id())]),
            output: form_out_schema().extend([("theme", z::object([("id", id()), ("name", z::string()), ("tokens", z::record(z::string(), z::string()))]).optional())]),
            action_class: ActionClass::Read,
            permission: view,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.forms.update",
            title: "Change a form",
            description: "Saves a form's draft: its fields, notifications, settings, conditions, slides, scoring and design (its look: layout, heading, intro, pictures, width, card, columns, answer boxes, labels, spacing, tokens, fonts; css for anything further; content fields with text or sandboxed html). previewUrl shows the draft with sending off. publish copies the draft live, so every page and embed that shows the form shows it at once; a check error blocks it (sites.forms.check). open switches the form on or off: off, every embed and link says it is closed. Changing the Payment account is a payment setting: an internal agent waits for a person.",
            input: update_input(),
            output: form_out_schema(),
            tables: vec!["sites_forms", "sites_projects"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            needs: vec![ToolNeed { action: RoleAction::Publish, module: None, for_: "putting the form live", when: Some(Arc::new(|input: &Value| input.get("publish") == Some(&Value::Bool(true)))) }],
            copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
            sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| input.get("paymentAccountId").is_some())), ..Sensitivity::always(SensitiveKind::KeysPermissionsPayments) }),
            includes: vec!["custom-fields.list", "sending-businesses.list", "shared-items.override", "send-limits.check"],
            examples: vec![
                json!({ "id": EXAMPLE_ID, "name": "Quote request" }),
                json!({ "id": EXAMPLE_ID, "design": { "layout": "one-at-a-time", "title": "Find your smile plan", "tokens": { "colour.primary": "#0f766e", "font.heading": "Georgia, serif" } } }),
                json!({ "id": EXAMPLE_ID, "publish": true }),
            ],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.forms.check",
            title: "A form's checks",
            description: "The checks of a form, survey or quiz before it is published, each with a link to its fix: errors (a quiz with no scoring, a payment field with no Payment account or no price, two fields mapped to one Contact field) block publishing; recommendations (a phone field with no SMS consent field, a phone checked by SMS in a Sub-account with no number to text from, no field saving to the Contact's email or phone, answers that make no Contact and tell nobody) can be dismissed for this form with dismiss, which needs the right to edit.",
            input: z::object([("id", id()), ("dismiss", z::string().optional())]),
            output: z::object([(
                "checks",
                z::array(z::object([
                    ("id", z::string()),
                    ("level", z::enumeration(&["error", "recommendation"])),
                    ("message", z::string()),
                    ("fix", z::string()),
                    ("dismissed", z::boolean()),
                ])),
            )]),
            tables: vec!["sites_forms"],
            action_class: ActionClass::Reversible,
            permission: view,
            includes: vec![NUMBERS],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(check),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.forms.embed-code",
            title: "A form's embed code",
            description: "Embed code for any website. Mode html returns the published fields, revision and POST form for your own design, or a hosted continuation for interactive checks. Use sites.connect to allow your host. Frame options include inline, as a popup on a click, a timer or exit intent, or as a sticky bar. The form runs in our hosted frame, so the host page's scripts cannot read the answers, and each submission records the host page.",
            input: z::object([("id", id()), ("mode", mode_schema())]),
            output: embed_schema(),
            action_class: ActionClass::Read,
            permission: view,
            examples: vec![json!({ "id": EXAMPLE_ID, "mode": "inline" })],
            handler: handler(embed),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.form-themes.save",
            title: "Save a form theme",
            description: "Saves a theme for forms, surveys and quizzes (colours, fonts, field and button styles as tokens), new or changed: every form that uses it shows the change. A form on a site page follows the site's styles; on its own, its theme over the Brand's.",
            input: z::object([("id", id().optional()), ("name", z::string().trim().min(1).max(120)), ("tokens", z::record(z::string(), z::string()))]),
            output: z::object([("id", id()), ("name", z::string()), ("tokens", z::record(z::string(), z::string())), ("usedBy", z::array(id()))]),
            tables: vec!["sites_form_themes"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({ "name": "Dark rounded", "tokens": { "colour.primary": "#111111", "radius.button": "12px" } })],
            handler: handler(theme_save),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.consent.check",
            title: "Check consent wording",
            description: "Every form, survey and quiz whose consent wording is missing or out of date: it still says the name the Sending business had before. Each item says what is wrong and links its fix; fix (a form's id, with the right to edit) updates that form's wording, in its draft and its live copy, putting the current name in place of the old one.",
            input: z::object([("fix", id().optional())]),
            output: z::object([(
                "items",
                z::array(z::object([("id", id()), ("kind", z::enumeration(&["form", "survey", "quiz", "page"])), ("name", z::string()), ("problem", z::string()), ("fix", z::string())])),
            )]),
            tables: vec!["sites_forms"],
            action_class: ActionClass::Reversible,
            permission: view,
            includes: vec!["sending-businesses.list"],
            examples: vec![json!({})],
            handler: handler(consent_check),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.form-designs.list",
            title: "List starting designs",
            description: "Use this to start a form, survey, quiz, Site or funnel from a finished look: each starting design has a name, a line on what it suits, its design and css for a form (sites.forms.update's design and css), and the same look as a Site's style tokens (sites.styles.update's tokens). None uses a picture; add one as a design's cover or background.",
            input: z::object([]),
            output: z::object([(
                "designs",
                z::array(z::object([("id", z::string()), ("name", z::string()), ("description", z::string()), ("design", form_design()), ("css", z::string()), ("siteTokens", z::record(z::string(), z::string()))])),
            )]),
            action_class: ActionClass::Read,
            permission: view,
            examples: vec![json!({})],
            handler: handler(designs),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
