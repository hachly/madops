// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::Module;
use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::same_value;
use madops_base::kit::bearer_text;
use madops_base::params;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, one, place_of, record_tool};
use madops_base::shared::words::words;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, PublicToken, RoleAction, Tool, UndoRule, VisitorEntry, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::deps::{deps, now_iso};
use crate::format::SCRIPT_PURPOSES;
use crate::store::{LoadOptions, MODULE, ProjectRow, require_project, set_settings};
use crate::visitors::consent::{Banner, CONNECTED_SINCE, CONNECTED_WORDING, DEFAULT_WORDING, MODES, OUTSIDE_WORDING, REGIONS, banner_of, connected_since, loads_for, may_track, purpose_of, region_of, scripts_in};
use crate::visitors::limits::{count_tracking, tracking_limits};
use crate::visitors::place::visitor_place;
use crate::visitors::site::{Where, device_hash, visitor_hosts, visitor_token, where_is};

pub const CONSENTED: &str = "sites.visitor.consented";

fn visitor_token_in() -> Schema {
    bearer_text(z::string().min(24).max(200))
}

static SITES_DOMAIN: LazyLock<String> = LazyLock::new(|| std::env::var("MADOS_WEB_SITES_DOMAIN").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "web.madops.localhost".to_owned()));

pub fn site_token() -> Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> {
    let token = visitor_token(SITES_DOMAIN.clone());
    Arc::new(move |input: &Value| token(input))
}

pub fn visitor_entry(tracking: bool, forms: bool) -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: site_token(),
        host: false,
        portal_host: false,
        form_on: None,
        may_call: Vec::new(),
        own_object: false,
        proves: None,
        allowed_hosts: Some(Arc::new(move |_input: Value, ctx: Ctx| {
            Box::pin(async move {
                let deps = deps(&ctx)?;
                visitor_hosts(db_of(&ctx)?, &place_of(&ctx.tenant)?, &deps.sites_domain, &deps.form_base, tracking, forms).await
            })
        })),
    }
}

pub async fn choice_of_device(db: &Db, place: &Place, hash: &str) -> Result<Option<Value>, Error> {
    let found = one(db, "SELECT choices FROM sites_visitor_choices WHERE sub_account_id = $1 AND account_id = $2 AND visitor_hash = $3 ORDER BY at DESC, id DESC LIMIT 1", params![&place.sub_account_id, &place.account_id, hash]).await?;
    Ok(found.map(|r| r.value("choices")).filter(|v| !v.is_null()))
}

pub async fn choice_of(db: &Db, place: &Place, token: Option<&str>) -> Result<Option<Value>, Error> {
    match token {
        None => Ok(None),
        Some(token) => choice_of_device(db, place, &device_hash(token)).await,
    }
}

pub async fn connects_from(db: &Db, place: &Place, project: &ProjectRow, country: Option<&str>, hash: &str) -> Result<Option<String>, Error> {
    let Some(since) = connected_since(&project.settings) else { return Ok(None) };
    match banner_of(&project.settings).mode(region_of(country)) {
        "ask" => {
            let last = one(db, "SELECT choices, project_id, at, at >= $4::timestamptz AS fresh FROM sites_visitor_choices WHERE sub_account_id = $1 AND account_id = $2 AND visitor_hash = $3 ORDER BY at DESC, id DESC LIMIT 1", params![&place.sub_account_id, &place.account_id, hash, since]).await?;
            Ok(last.filter(|c| c.bool("fresh") == Some(true) && c.str("project_id").as_deref() == Some(project.id.as_str()) && may_track("ask", Some(&c.value("choices")))).map(|c| c.string("at")))
        }
        mode => Ok(may_track(mode, choice_of_device(db, place, hash).await?.as_ref()).then(|| since.to_owned())),
    }
}

fn banner_out(project_id: &str, settings: &Value) -> Value {
    let banner = banner_of(settings);
    json!({ "projectId": project_id, "wording": banner.wording, "regions": banner.regions_json(), "pagesOnContact": connected_since(settings).is_some() })
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let project_id = input["projectId"].as_str().unwrap_or("");
    let project = require_project(db, &place, project_id, &now, LoadOptions { lock: true, ..LoadOptions::default() }).await?;
    let current = banner_of(&project.settings);
    let given: Vec<(String, String)> = input.get("regions").and_then(Value::as_object).map(|r| r.iter().filter_map(|(k, v)| v.as_str().map(|m| (k.clone(), m.to_owned()))).collect()).unwrap_or_default();
    let mut regions = current.regions.clone();
    for (region, mode) in given {
        match regions.iter_mut().find(|(r, _)| *r == region) {
            Some(entry) => entry.1 = mode,
            None => regions.push((region, mode)),
        }
    }
    let next = Banner { wording: input.get("wording").and_then(Value::as_str).map_or_else(|| current.wording.clone(), str::to_owned), regions };
    let connected = connected_since(&project.settings).is_some();
    let connect = input.get("pagesOnContact").and_then(Value::as_bool).unwrap_or(connected);
    if connect == connected && same_value(&next.to_json(), &current.to_json()) && project.settings.get("consentBanner").is_some() {
        return Ok(kept(&ctx, banner_out(&project.id, &project.settings)));
    }
    let mut settings = project.settings.as_object().cloned().unwrap_or_default();
    settings.insert("consentBanner".into(), next.to_json());
    if !connect {
        settings.shift_remove(CONNECTED_SINCE);
    } else if !connected || current.regions != next.regions {
        settings.insert(CONNECTED_SINCE.into(), json!(now));
    }
    let settings = Value::Object(settings);
    set_settings(&ctx, db, &place, &project, &settings, &now).await?;
    Ok(banner_out(&project.id, &settings))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let project = require_project(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["projectId"].as_str().unwrap_or(""), &now_iso(&ctx), LoadOptions::default()).await?;
    let current = banner_of(&project.settings);
    let scripts: Vec<Value> = scripts_in(&project.files)
        .iter()
        .map(|script| json!({ "name": script.get("name").cloned().unwrap_or(Value::Null), "purpose": purpose_of(script), "tracking": script.get("tracking") == Some(&Value::Bool(true)) }))
        .collect();
    Ok(json!({ "projectId": project.id, "wording": current.wording, "regions": current.regions_json(), "pagesOnContact": connected_since(&project.settings).is_some(), "floor": {}, "scripts": scripts }))
}

async fn shown_wording(db: &Db, place: &Place, where_: &Where, wording: String) -> Result<String, Error> {
    let key = match wording.as_str() {
        DEFAULT_WORDING => "server.cookies.wording",
        CONNECTED_WORDING => "server.cookies.connectedWording",
        _ => return Ok(wording),
    };
    Ok(words(where_.language(db, place).await?, key, &[]))
}

async fn banner(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let where_ = where_is(db, &place, &deps.sites_domain, &now_iso(&ctx), input["url"].as_str().unwrap_or(""), input.get("siteKey").and_then(Value::as_str)).await?;
    let mut settings = crate::tools::tracking::banner_for(&where_);
    let scripts = match &where_ {
        Where::Site { files, .. } => scripts_in(files),
        Where::Outside { .. } => {
            settings.wording = DEFAULT_WORDING.to_owned();
            Vec::new()
        }
    };
    let country = visitor_place(&ctx).country;
    let mode = settings.mode(region_of(country.as_deref())).to_owned();
    let token = input.get("visitorToken").and_then(Value::as_str);
    let choice = choice_of(db, &place, token).await?;
    let ask_again = match (&where_, token) {
        (Where::Site { project, .. }, Some(token)) if choice.is_some() && may_track(&mode, choice.as_ref()) && connected_since(&project.settings).is_some() => connects_from(db, &place, project, country.as_deref(), &device_hash(token)).await?.is_none(),
        _ => false,
    };
    let scripts: Vec<Value> = scripts
        .iter()
        .map(|s| json!({ "name": s.get("name").cloned().unwrap_or(Value::Null), "purpose": purpose_of(s), "loads": loads_for(s, &mode, choice.as_ref()) }))
        .collect();
    let wording = shown_wording(db, &place, &where_, settings.wording).await?;
    Ok(json!({ "show": mode == "ask" && (choice.is_none() || ask_again), "wording": wording, "scripts": scripts, "optOutLink": mode != "off", "choice": choice }))
}

async fn consent(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let where_ = where_is(db, &place, &deps.sites_domain, &now, input["url"].as_str().unwrap_or(""), input.get("siteKey").and_then(Value::as_str)).await?;
    if matches!(where_, Where::Outside { .. }) {
        count_tracking(&ctx, false).await?;
    }
    let wording = match &where_ {
        Where::Site { project, .. } => banner_of(&project.settings).wording,
        Where::Outside { .. } if input["banner"] == true => DEFAULT_WORDING.to_owned(),
        Where::Outside { .. } => OUTSIDE_WORDING.to_owned(),
    };
    let wording = shown_wording(db, &place, &where_, wording).await?;
    let region = region_of(visitor_place(&ctx).country.as_deref());
    let given = |purpose: &str| input["choices"].get(purpose) == Some(&Value::Bool(true));
    let choices = json!({ "necessary": true, "preferences": given("preferences"), "analytics": given("analytics"), "marketing": given("marketing") });
    let device = match input.get("visitorToken").and_then(Value::as_str) {
        Some(token) => token.to_owned(),
        None => URL_SAFE_NO_PAD.encode(rand::random::<[u8; 24]>()),
    };
    let id = new_id();
    let (project_id, host) = match &where_ {
        Where::Site { project, .. } => (Some(project.id.clone()), None),
        Where::Outside { url, .. } => (None, Some(url.hostname.to_lowercase())),
    };
    db.execute(
        "INSERT INTO sites_visitor_choices (sub_account_id, account_id, id, project_id, host, visitor_hash, choices, wording, region, at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        params![&place.sub_account_id, &place.account_id, &id, project_id.clone(), host, device_hash(&device), madops_base::json::stringify(&choices), &wording, region, &now],
    )
    .await?;
    let data = json!({ "projectId": project_id, "choiceId": id, "region": region, "choices": choices });
    ctx.activity.event(BusinessEventInput::new(CONSENTED, data.as_object().cloned().unwrap_or_default()));
    Ok(json!({ "choiceId": id, "visitorToken": device, "wording": wording, "at": now }))
}

pub fn tools() -> Vec<Tool> {
    let regions_out = || z::record(z::string(), z::enumeration(&MODES));
    vec![
        record_tool(Tool {
            name: "sites.consent-banner.get",
            title: "Read a project's consent banner",
            description: "A project's cookie and tracking consent banner: whether the pages people open show on their Contact (pagesOnContact), its wording, what it does per region of the visitor's country (ask, notice or off), and the draft's scripts with the purpose each waits for (a necessary one loads at once; one that tracks and has no purpose counts as analytics).",
            input: z::object([("projectId", ID.clone())]),
            output: z::object([
                ("projectId", ID.clone()),
                ("wording", z::string()),
                ("regions", regions_out()),
                ("pagesOnContact", z::boolean()),
                ("floor", regions_out()),
                ("scripts", z::array(z::object([("name", z::string()), ("purpose", z::enumeration(&SCRIPT_PURPOSES).nullable()), ("tracking", z::boolean())]))),
            ]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.consent-banner.update",
            title: "Change a project's consent banner",
            description: "Sets the cookie and tracking consent banner's wording and, per region of the visitor's country (eu, uk, us, other), whether it asks before any script that needs consent (ask), loads them and offers a way to opt out (notice), or shows nothing (off). Every region shows nothing until set. pagesOnContact (off unless turned on) shows the pages people open on this site on their Contact, from the moment they give details that make a new Contact (marked as an unverified visitor) or prove who they are: only visitors who allow analytics, and where the banner asks, only after a yes given since it was turned on. A banner with words of its own should then say that visits are connected with the details people give. Takes effect at once on the published site.",
            input: z::object([("projectId", ID.clone()), ("wording", z::string().trim().min(1).max(2000).optional()), ("regions", z::partial_record(z::enumeration(&REGIONS), z::enumeration(&MODES)).optional()), ("pagesOnContact", z::boolean().optional())]),
            output: z::object([("projectId", ID.clone()), ("wording", z::string()), ("regions", regions_out()), ("pagesOnContact", z::boolean())]),
            tables: vec!["sites_projects"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({ "projectId": EXAMPLE_ID, "regions": { "us": "notice" } })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.visitor.banner",
            title: "What the consent banner does on a page",
            description: "For a published page's consent script: whether the banner shows for this visitor (by their country, as our edge tells us, and their earlier choice on this device), its wording, when each script loads (now, after-consent or never), whether the footer offers the link to change the choice, and the choice made.",
            input: z::object([("url", z::string().max(2000)), ("visitorToken", visitor_token_in().optional()), ("siteKey", z::string().max(100).optional())]),
            output: z::object([
                ("show", z::boolean()),
                ("wording", z::string()),
                ("scripts", z::array(z::object([("name", z::string()), ("purpose", z::enumeration(&SCRIPT_PURPOSES).nullable()), ("loads", z::enumeration(&["now", "after-consent", "never"]))]))),
                ("optOutLink", z::boolean()),
                ("choice", z::record(z::string(), z::boolean()).nullable()),
            ]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(visitor_entry(true, false)),
            examples: vec![json!({ "url": "https://0190a1b2c3d4e5f6a7b8c9d0e1f2a3b4.web.madops.localhost/" })],
            handler: handler(banner),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.visitor.consent",
            title: "Keep a visitor's consent choice",
            description: "For a published page's consent banner, or the tracking script on a listed outside website passing on the choice made in that website's own banner (its consent call): the visitor's choice per purpose (necessary is always on), kept with the banner's wording (an outside website's: that it asked in its own banner) and the time, on this device (the visitorToken it answers, which the page keeps). It holds on every site of the Sub-account and every website the tracking script lists until the visitor changes it; analytics false withdraws tracking.",
            input: z::object([
                ("url", z::string().max(2000)),
                ("choices", z::partial_record(z::enumeration(&SCRIPT_PURPOSES), z::boolean())),
                ("banner", z::boolean().optional()),
                ("visitorToken", visitor_token_in().optional()),
                ("siteKey", z::string().max(100).optional()),
            ]),
            output: z::object([("choiceId", ID.clone()), ("visitorToken", z::string()), ("wording", z::string()), ("at", z::bounded_instant())]),
            not_shown_once: vec!["visitorToken"],
            tables: vec!["sites_visitor_choices"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A visitor changes their choice from the footer link; each choice is kept as it was made."),
            permission: Permission { module: MODULE, action: RoleAction::Create },
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(visitor_entry(true, false)),
            attempt_limits: tracking_limits(),
            examples: vec![json!({ "url": "https://0190a1b2c3d4e5f6a7b8c9d0e1f2a3b4.web.madops.localhost/", "choices": { "analytics": true, "marketing": false } })],
            handler: handler(consent),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
