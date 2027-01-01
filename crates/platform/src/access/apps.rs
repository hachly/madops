// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::json::js_cmp;
use madops_base::record::{db_of, forbidden, invalid, not_found, rows};
use madops_base::roles::{BuiltInRole, Role, allows};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{
    ACTIONS, APP, DEVELOPER_APP, KEY, app_schema, capped_by, developer_app_placed, developer_app_schema, hold_reach, put_all, reach_of_new, refuse_beyond,
    revoke_reach, strings, unique,
};
use super::subscriptions::end_subscriptions;
use crate::store::{FindOptions, IN_LIVE_PLACE, NewObject, PlatformObject, create, find, find_here, list, save, save_as};
use crate::util::{EXAMPLE_ID, defaults, derived_id, hash, id, is_https, migrator, platform_of, platform_tool, require_user, role_here, scope_schema, secret};
use madops_base::json::str_of as text_of;
use crate::util::permissions;
use crate::util::with;

const INSTALLABLE: &str = "marketplace.apps.installable";
const LISTING_UPDATE: &str = "marketplace.listings.update";

fn developer_app_out(d: &PlatformObject) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("id".into(), Value::String(d.id.clone()));
    for (key, value) in d.data_map() {
        if key != "clientSecretHash" && key != "brandId" {
            out.insert(key, value);
        }
    }
    out
}

fn placed(d: &PlatformObject) -> Value {
    let mut out = developer_app_out(d);
    out.insert("subAccountId".into(), d.sub_account_id.clone().map_or(Value::Null, Value::String));
    Value::Object(out)
}

fn app_out(a: &PlatformObject) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), Value::String(a.id.clone()));
    for (key, value) in a.data_map() {
        if key != "credentialHash" && key != "cappedByBuiltIn" {
            out.insert(key, value);
        }
    }
    Value::Object(out)
}

fn key_as_app(k: &PlatformObject) -> Value {
    let mut scopes: Vec<Value> = Vec::new();
    if let Some(Value::Object(rights)) = k.get("rights") {
        for (module, actions) in rights {
            for action in actions.as_array().into_iter().flatten() {
                scopes.push(Value::String(format!("{module}.{}", madops_base::z::value_string(action))));
            }
        }
    }
    for kind in k.get("sensitive").and_then(Value::as_array).into_iter().flatten() {
        scopes.push(Value::String(format!("sensitive.{}", madops_base::z::value_string(kind))));
    }
    json!({
        "id": k.id,
        "name": k.get("name").cloned().unwrap_or(Value::Null),
        "kind": "key",
        "developerAppId": null,
        "subAccountIds": k.get("subAccountIds").cloned().unwrap_or(Value::Null),
        "installedBy": k.get("createdBy").cloned().unwrap_or(Value::Null),
        "cappedByRoleId": k.get("cappedByRoleId").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null),
        "scopes": scopes,
        "status": if k.text("status") == Some("revoked") { "uninstalled" } else { "active" },
    })
}

fn scope_title(action: &str) -> String {
    let known = [
        ("view", "See"),
        ("create", "Add"),
        ("edit", "Change"),
        ("delete", "Delete"),
        ("export", "Export"),
        ("send", "Send"),
        ("publish", "Publish"),
        ("refund", "Refund"),
        ("manage-settings", "Manage settings of"),
    ];
    match known.iter().find(|(name, _)| *name == action) {
        Some((_, title)) => (*title).to_owned(),
        None if action == "constructor" => "function Object() { [native code] }".to_owned(),
        None => action.to_owned(),
    }
}

fn two_parts(scope: &str) -> (&str, &str) {
    let mut parts = scope.split('.');
    (parts.next().unwrap_or(""), parts.next().unwrap_or(""))
}

fn screen_of(scopes: &[String]) -> Value {
    Value::Array(
        scopes
            .iter()
            .map(|scope| {
                let (module, action) = two_parts(scope);
                let sensitive = module == "sensitive";
                let title = if sensitive { format!("A Sensitive action: {}", action.replace('-', " ")) } else { format!("{} {}", scope_title(action), module.replace('-', " ")) };
                json!({ "scope": scope, "title": title, "sensitive": sensitive })
            })
            .collect(),
    )
}

fn scopes_beyond(role: Option<&Role>, scopes: &[String]) -> Vec<String> {
    scopes
        .iter()
        .filter(|scope| {
            let (module, action) = two_parts(scope);
            let Some(role) = role else { return true };
            if module == "sensitive" {
                return role.built_in != Some(BuiltInRole::Owner) && role.built_in != Some(BuiltInRole::Admin);
            }
            match RoleAction::parse(action).filter(|_| ACTIONS.contains(&action)) {
                None => true,
                Some(action) => !allows(role, module, action),
            }
        })
        .cloned()
        .collect()
}

fn check_urls(input: &Value) -> Result<(), Error> {
    for (n, uri) in strings(input.get("redirectUris")).unwrap_or_default().iter().enumerate() {
        if !is_https(uri) {
            return Err(invalid(format!("redirectUris.{n}"), format!("{uri} is not an https address.")).into());
        }
    }
    for key in ["webhookUrl", "uninstallUrl"] {
        if let Some(url) = text_of(input, key) {
            if !is_https(url) {
                return Err(invalid(key, format!("{url} is not an https address.")).into());
            }
        }
    }
    Ok(())
}

async fn dev_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    check_urls(&input)?;
    let client_secret = secret("pss");
    let name = text_of(&input, "name").unwrap_or_default();
    let derived = derived_id(&["client", &ctx.tenant.account_id, name, &ctx.now().to_string()]).replace('-', "");
    let client_id = format!("app_{}", &derived[..24.min(derived.len())]);
    let mut data = Map::new();
    data.insert("clientId".into(), json!(client_id));
    data.insert("clientSecretHash".into(), json!(hash(&client_secret)));
    data.insert("name".into(), json!(name));
    data.insert("redirectUris".into(), input.get("redirectUris").cloned().unwrap_or(Value::Null));
    data.insert("scopes".into(), json!(unique(strings(input.get("scopes")).unwrap_or_default())));
    data.insert("webhookUrl".into(), input.get("webhookUrl").cloned().unwrap_or(Value::Null));
    data.insert("uninstallUrl".into(), input.get("uninstallUrl").cloned().unwrap_or(Value::Null));
    data.insert("installsOn".into(), input.get("installsOn").cloned().unwrap_or_else(|| json!("both")));
    data.insert("listing".into(), json!("private"));
    data.insert("brandId".into(), ctx.tenant.brand_id.clone().map_or(Value::Null, Value::String));
    let made = create(&ctx, NewObject::new(DEVELOPER_APP, Value::Object(data))).await?;
    Ok(json!({ "id": made.id, "developerApp": developer_app_out(&made), "clientSecret": client_secret }))
}

async fn own_developer_app(ctx: &Ctx, id: &str) -> Result<PlatformObject, Error> {
    find_here(ctx, DEVELOPER_APP, id, true, false).await?.ok_or_else(|| not_found().into())
}

async fn dev_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    check_urls(&input)?;
    let d = own_developer_app(&ctx, text_of(&input, "id").unwrap_or_default()).await?;
    let mut entries = Vec::new();
    for key in ["name", "redirectUris", "scopes", "webhookUrl"] {
        entries.push((key, input.get(key).or_else(|| d.get(key)).cloned().unwrap_or(Value::Null)));
    }
    let next = with(&d.data, entries);
    let saved = save(&ctx, &d, next).await?;
    let out = Value::Object(developer_app_out(&saved));
    Ok(if saved == d { kept(&ctx, out) } else { out })
}

async fn refuse_in_use(ctx: &Ctx, d: &PlatformObject) -> Result<(), Error> {
    let name = d.text("name").unwrap_or_default();
    let used = format!("o.kind = 'app' AND o.deleted_at IS NULL AND o.data->>'developerAppId' = $1 AND o.data->>'status' <> 'uninstalled' AND ({IN_LIVE_PLACE})");
    let id = [Param::from(d.id.as_str())];
    let seen = rows(
        db_of(ctx)?,
        &format!("SELECT coalesce(s.name, 'the Account') AS name FROM platform_objects o LEFT JOIN sub_accounts s ON s.id = o.sub_account_id WHERE o.account_id = tenancy.account_id() AND {used} ORDER BY o.created_at"),
        &id,
    )
    .await?;
    let everywhere = migrator(&platform_of(ctx)?).await?.query(&format!("SELECT 1 FROM platform_objects o WHERE {used}"), &id).await?.len();
    if everywhere > 0 {
        let mut places = unique(seen.iter().map(|r| r.string("name")));
        match everywhere.saturating_sub(seen.len()) {
            0 => {}
            1 => places.push("one place you do not reach".to_owned()),
            n => places.push(format!("{n} places you do not reach")),
        }
        return Err(invalid("id", format!("{name} is still installed in {}. Uninstall it there first.", places.join(", "))).into());
    }
    Ok(())
}

async fn dev_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let d = own_developer_app(&ctx, text_of(&input, "id").unwrap_or_default()).await?;
    refuse_in_use(&ctx, &d).await?;
    match ctx.tools().call(LISTING_UPDATE, json!({ "developerAppId": d.id, "listed": false })).await? {
        CallResult::Ok { .. } => {}
        CallResult::Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::UnknownTool) => {}
        CallResult::Err(error) => return Err(error.into()),
    }
    let gone = save_as(&ctx, &d, d.data.clone(), Some(true)).await?;
    Ok(Value::Object(developer_app_out(&gone)))
}

async fn dev_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let d = find_here(&ctx, DEVELOPER_APP, text_of(&input, "id").unwrap_or_default(), false, false).await?.ok_or_else(not_found)?;
    Ok(placed(&d))
}

async fn dev_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here = ctx.tenant.sub_account_id.clone();
    let apps: Vec<Value> = list(db_of(&ctx)?, DEVELOPER_APP, "true", &[]).await?.iter().filter(|d| d.sub_account_id == here).map(placed).collect();
    Ok(json!({ "apps": apps }))
}

async fn dev_rotate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let d = own_developer_app(&ctx, text_of(&input, "id").unwrap_or_default()).await?;
    let client_secret = secret("pss");
    let client_secret_hash = hash(&client_secret);
    let saved = save(&ctx, &d, with(&d.data, vec![("clientSecretHash", json!(client_secret_hash))])).await?;
    let mut event = Map::new();
    event.insert("developerAppId".into(), json!(d.id));
    event.insert("clientSecretHash".into(), json!(client_secret_hash));
    ctx.activity.event(BusinessEventInput::new("developer-apps.secret.rotated", event));
    Ok(json!({ "developerApp": developer_app_out(&saved), "clientSecret": client_secret }))
}

struct Installing {
    id: String,
    name: Value,
    scopes: Vec<String>,
    account_id: Option<Value>,
}

struct Installed {
    name: Value,
    screen: Value,
    app: Option<PlatformObject>,
    token: Option<String>,
}

fn unknown_scope(scopes: &[String], asked: &[String]) -> Result<(), Error> {
    if let Some(n) = scopes.iter().position(|s| !asked.contains(s)) {
        return Err(invalid(format!("scopes.{n}"), format!("The app does not ask for {}.", scopes[n])).into());
    }
    Ok(())
}

fn refuse_scopes_beyond(role: Option<&Role>, scopes: &[String]) -> Result<(), Error> {
    let beyond = scopes_beyond(role, scopes);
    if !beyond.is_empty() {
        return Err(forbidden(format!("You may not approve scopes beyond your own Role: {}.", beyond.join(", ")), None).into());
    }
    Ok(())
}

fn sorted(mut items: Vec<String>) -> Vec<String> {
    items.sort_by(|a, b| js_cmp(a, b));
    items
}

async fn install_app(ctx: &Ctx, d: &Installing, input: &Value, marketplace: bool) -> Result<Installed, Error> {
    let screen = screen_of(&d.scopes);
    let scopes = strings(input.get("scopes")).unwrap_or_else(|| d.scopes.clone());
    unknown_scope(&scopes, &d.scopes)?;
    let role = role_here(ctx).await?;
    refuse_scopes_beyond(role.as_ref(), &scopes)?;
    if input.get("preview") == Some(&Value::Bool(true)) {
        let mut event = Map::new();
        event.insert("developerAppId".into(), json!(d.id));
        ctx.activity.event(BusinessEventInput::new("apps.install.previewed", event));
        return Ok(Installed { name: d.name.clone(), screen, app: None, token: None });
    }
    let sub_account_ids = reach_of_new(ctx, strings(input.get("subAccountIds"))).await?;
    let token = secret("psa");
    let name = d.name.as_str().unwrap_or_default();
    let automation = d.scopes.iter().any(|s| s.starts_with("workflows.")) && {
        let lower = name.to_lowercase();
        lower.contains("zapier") || lower.contains("n8n") || lower.contains("automation")
    };
    let kind = if marketplace { "marketplace" } else if automation { "automation" } else { "oauth" };
    let mut data = Map::new();
    data.insert("name".into(), d.name.clone());
    data.insert("kind".into(), json!(kind));
    data.insert("developerAppId".into(), json!(d.id));
    data.insert("subAccountIds".into(), json!(sub_account_ids));
    data.insert("installedBy".into(), json!(require_user(&ctx.tenant)?));
    put_all(&mut data, capped_by(role.as_ref(), ctx));
    data.insert("scopes".into(), json!(unique(scopes)));
    data.insert("status".into(), json!("active"));
    data.insert("credentialHash".into(), json!(hash(&token)));
    if marketplace {
        if let Some(account_id) = &d.account_id {
            data.insert("developerAccountId".into(), account_id.clone());
        }
    }
    data.insert("asked".into(), json!(sorted(unique(d.scopes.clone()))));
    let made = create(ctx, NewObject::new(APP, Value::Object(data))).await?;
    hold_reach(ctx, &made.id, sub_account_ids.as_deref()).await?;
    Ok(Installed { name: d.name.clone(), screen, app: Some(made), token: Some(token) })
}

async fn marketplace_says(ctx: &Ctx, developer_app_id: &str, link: Option<&str>) -> Result<Value, Error> {
    let mut asked = Map::new();
    asked.insert("developerAppId".into(), json!(developer_app_id));
    if let Some(link) = link {
        asked.insert("link".into(), json!(link));
    }
    match ctx.tools().call(INSTALLABLE, Value::Object(asked)).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(json!({ "blocked": false, "listing": null })),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn app_install(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let developer_app_id = text_of(&input, "developerAppId").unwrap_or_default();
    let own = find(db_of(&ctx)?, DEVELOPER_APP, developer_app_id, FindOptions::default()).await?;
    let says = marketplace_says(&ctx, developer_app_id, text_of(&input, "link")).await?;
    let listing = says.get("listing").filter(|l| !l.is_null());
    let d = match (&own, listing) {
        (Some(own), _) => Some(Installing {
            id: own.id.clone(),
            name: own.get("name").cloned().unwrap_or(Value::Null),
            scopes: strings(own.get("scopes")).unwrap_or_default(),
            account_id: None,
        }),
        (None, Some(listing)) => Some(Installing {
            id: developer_app_id.to_owned(),
            name: listing.get("name").cloned().unwrap_or(Value::Null),
            scopes: strings(listing.get("scopes")).unwrap_or_default(),
            account_id: listing.get("accountId").cloned(),
        }),
        (None, None) => None,
    };
    let Some(d) = d else { return Err(not_found().into()) };
    if own.is_none() {
        let registered = migrator(&platform_of(&ctx)?).await?.query("SELECT data->'scopes' AS scopes FROM platform_objects WHERE kind = $1 AND id = $2::uuid AND deleted_at IS NULL", &[Param::from(DEVELOPER_APP), Param::from(d.id.as_str())]).await?;
        let Some(registered) = registered.first() else { return Err(not_found().into()) };
        let now = strings(Some(&registered.value("scopes"))).unwrap_or_default();
        let more = d.scopes.iter().any(|scope| scope.starts_with("sensitive.") && !now.contains(scope));
        if more && input.get("scopes").is_none() && ctx.not_by_a_person() && !ctx.yes_of_a_person() {
            return Err(invalid("scopes", "Name the scopes to approve.").into());
        }
    }
    if madops_base::js::truthy(says.get("blocked").unwrap_or(&Value::Null)) {
        let reason = says.get("reason").and_then(Value::as_str).unwrap_or("The Account blocked this app.");
        return Err(forbidden(reason, None).into());
    }
    let installed = install_app(&ctx, &d, &input, own.is_none()).await?;
    Ok(json!({
        "name": installed.name,
        "screen": installed.screen,
        "app": installed.app.as_ref().map_or(Value::Null, app_out),
        "credential": installed.token.map_or(Value::Null, |token| json!({ "token": token })),
    }))
}

async fn app_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = text_of(&input, "id").unwrap_or_default();
    if let Some(app) = find_here(&ctx, APP, id, false, false).await? {
        return Ok(app_out(&app));
    }
    if let Some(key) = find_here(&ctx, KEY, id, false, false).await? {
        return Ok(key_as_app(&key));
    }
    Err(not_found().into())
}

async fn app_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here = ctx.tenant.sub_account_id.clone();
    let developer_app_id = input.get("developerAppId");
    let include_uninstalled = input.get("includeUninstalled") == Some(&Value::Bool(true));
    let apps: Vec<Value> = list(db_of(&ctx)?, APP, IN_LIVE_PLACE, &[])
        .await?
        .iter()
        .filter(|a| here.is_none() || a.sub_account_id == here)
        .filter(|a| developer_app_id.is_none() || a.get("developerAppId") == developer_app_id)
        .filter(|a| include_uninstalled || a.text("status") != Some("uninstalled"))
        .map(app_out)
        .collect();
    Ok(json!({ "apps": apps }))
}

async fn scopes_approve(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = text_of(&input, "id").unwrap_or_default();
    if let Some(key) = find_here(&ctx, KEY, id, true, false).await? {
        if key.text("status") == Some("revoked") {
            return Err(not_found().into());
        }
        let role = role_here(&ctx).await?;
        if let Some(Value::Object(rights)) = key.get("rights") {
            refuse_beyond(role.as_ref(), rights, "a key")?;
        }
        let mut entries = vec![("approvedBy", json!(require_user(&ctx.tenant)?))];
        entries.extend(capped_by(role.as_ref(), &ctx));
        let saved = save(&ctx, &key, with(&key.data, entries)).await?;
        let out = key_as_app(&saved);
        return Ok(if saved == key { kept(&ctx, out) } else { out });
    }
    let app = find_here(&ctx, APP, id, true, false).await?;
    let Some(app) = app.filter(|a| a.text("status") != Some("uninstalled")) else { return Err(not_found().into()) };
    let held = strings(app.get("scopes")).unwrap_or_default();
    let scopes = strings(input.get("scopes")).unwrap_or_else(|| held.clone());
    let developer_app_id = app.text("developerAppId").unwrap_or_default().to_owned();
    let own = find(db_of(&ctx)?, DEVELOPER_APP, &developer_app_id, FindOptions { deleted: true, ..FindOptions::default() }).await?;
    let asked = match &own {
        Some(own) => strings(own.get("scopes")).unwrap_or_default(),
        None => {
            let says = marketplace_says(&ctx, &developer_app_id, None).await?;
            strings(says.get("listing").and_then(|l| l.get("scopes"))).unwrap_or(held)
        }
    };
    unknown_scope(&scopes, &asked)?;
    let role = role_here(&ctx).await?;
    refuse_scopes_beyond(role.as_ref(), &scopes)?;
    let mut entries = vec![("scopes", json!(unique(scopes))), ("approvedBy", json!(require_user(&ctx.tenant)?))];
    entries.extend(capped_by(role.as_ref(), &ctx));
    entries.push(("status", json!("active")));
    entries.push(("asked", json!(sorted(unique(asked)))));
    let saved = save(&ctx, &app, with(&app.data, entries)).await?;
    let out = app_out(&saved);
    Ok(if saved == app { kept(&ctx, out) } else { out })
}

async fn app_uninstall(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let app = find_here(&ctx, APP, text_of(&input, "id").unwrap_or_default(), true, false).await?;
    let Some(app) = app.filter(|a| a.text("status") != Some("uninstalled")) else { return Err(not_found().into()) };
    let here = ctx.tenant.sub_account_id.as_deref();
    if ctx.tenant.principal.kind == PrincipalKind::System && (here.is_none() || app.sub_account_id.as_deref() != here) {
        return Err(not_found().into());
    }
    revoke_reach(&ctx, &app.id).await?;
    let saved = save(&ctx, &app, with(&app.data, vec![("status", json!("uninstalled"))])).await?;
    end_subscriptions(&ctx, &app.id).await?;
    let mut event = Map::new();
    event.insert("appId".into(), json!(app.id));
    event.insert("developerAppId".into(), app.get("developerAppId").cloned().unwrap_or(Value::Null));
    ctx.activity.event(BusinessEventInput::new("apps.uninstalled", event));
    Ok(app_out(&saved))
}

fn id_input() -> z::Schema {
    z::object([("id", id())])
}

fn developer_app_input() -> Vec<(&'static str, z::Schema)> {
    vec![
        ("name", z::string().trim().min(1)),
        ("redirectUris", z::array(z::string()).min(1)),
        ("scopes", z::array(scope_schema()).min(1)),
        ("webhookUrl", z::string().optional()),
        ("uninstallUrl", z::string().optional()),
        ("installsOn", z::enumeration(&["sub-account", "account", "both"]).optional()),
    ]
}

pub fn tools() -> Vec<Tool> {
    vec![
        platform_tool(Tool {
            name: "developer-apps.create",
            title: "Register a developer app",
            description: "Registers an OAuth app you build: its redirect addresses (https only), the scopes it asks for, its webhook address (where its webhook subscriptions deliver when they name no other) and its uninstall address. It starts private to this Account. The client secret is shown once.",
            input: z::object(developer_app_input()),
            output: z::object([("id", id()), ("developerApp", developer_app_schema()), ("clientSecret", z::string().min(24))]),
            shown_once: vec!["clientSecret"],
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "apps", action: RoleAction::ManageSettings },
            examples: vec![json!({ "name": "Bookings sync", "redirectUris": ["https://apps.example/callback"], "scopes": ["calendars.view"] })],
            handler: handler(dev_create),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "developer-apps.update",
            title: "Change a developer app",
            description: "Changes a developer app\u{2019}s name, redirect addresses, scopes or webhook address (null takes the address away). Installed Apps keep the scopes they were approved for until approved again.",
            input: z::object([
                ("id", id()),
                ("name", z::string().trim().min(1).optional()),
                ("redirectUris", z::array(z::string()).optional()),
                ("scopes", z::array(scope_schema()).optional()),
                ("webhookUrl", z::string().nullable().optional()),
            ]),
            output: developer_app_schema(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "apps", action: RoleAction::ManageSettings },
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Bookings sync 2" })],
            handler: handler(dev_update),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "developer-apps.delete",
            title: "Delete a developer app",
            description: "Deletes a developer app that is installed nowhere: its client secret stops working, its private install link opens nothing and it leaves the marketplace. While it is installed anywhere it stays, and the refusal says where.",
            input: id_input(),
            output: developer_app_schema(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: Permission { module: "apps", action: RoleAction::ManageSettings },
            includes: vec![LISTING_UPDATE],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(dev_delete),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "developer-apps.get",
            title: "Read a developer app",
            description: "One of your developer apps: its name, redirect addresses, scopes, webhook and uninstall addresses, where it installs, and the place it was registered in (subAccountId, null for the Account). From a Sub-account session, only that Sub-account's own.",
            input: id_input(),
            output: developer_app_placed(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "apps", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(dev_get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "developer-apps.list",
            title: "List developer apps",
            description: "The developer apps registered here, oldest first: from a Sub-account session those registered in it, at Account scope the Account's own. Each as developer-apps.get reads it; client secrets are never shown again.",
            input: z::object(Vec::<(&str, z::Schema)>::new()),
            output: z::object([("apps", z::array(developer_app_placed()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "apps", action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(dev_list),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "developer-apps.secret.rotate",
            ends_access: Some(("journaled", "developer-apps.secret.rotated")),
            title: "Rotate a developer app's secret",
            description: "Gives a developer app a new client secret, shown once. The old one stops working at once.",
            input: id_input(),
            output: z::object([("developerApp", developer_app_schema()), ("clientSecret", z::string().min(24))]),
            shown_once: vec!["clientSecret"],
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            permission: Permission { module: "apps", action: RoleAction::ManageSettings },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(dev_rotate),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "apps.install",
            title: "Install an App",
            description: "Installs a developer app or automation connection here, or from Account scope on chosen Sub-accounts, with the scopes you approve (all it asks for when none are named). Each scope is named on the install screen, Sensitive actions on their own. It belongs here, capped by your Role. Another Account's app installs at the version the marketplace lists, or, with its private link (link), at the version under review. An app the Account blocked cannot be installed. The App's credential is answered once. With preview, only the screen is answered.",
            input: z::object([
                ("developerAppId", id()),
                ("subAccountIds", z::array(id()).optional()),
                ("scopes", z::array(scope_schema()).optional()),
                ("preview", z::boolean().optional()),
                ("link", z::string().min(1).max(200).optional()),
            ]),
            output: z::object([
                ("name", z::string()),
                ("screen", z::array(z::object([("scope", scope_schema()), ("title", z::string()), ("sensitive", z::boolean())]))),
                ("app", app_schema().nullable()),
                ("credential", z::object([("token", z::string().min(24))]).nullable()),
            ]),
            shown_once: vec!["credential.token"],
            tables: vec!["platform_objects"],
            action_class: ActionClass::Compensatable,
            sensitive: permissions(),
            permission: Permission { module: "apps", action: RoleAction::ManageSettings },
            account_shared: vec!["developerAppId"],
            includes: vec![INSTALLABLE],
            examples: vec![json!({ "developerAppId": EXAMPLE_ID })],
            handler: handler(app_install),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "apps.get",
            title: "Read an App",
            description: "Reads an App installed here, or a key, with its approved scopes, who installed it and the Role that caps it.",
            input: id_input(),
            output: app_schema(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "apps", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(app_get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "apps.list",
            title: "List installed Apps",
            description: "The Apps installed here, oldest first: from a Sub-account session, those installed in it (as apps.get reads them); at Account scope, all of the Account's. developerAppId narrows them to one developer app; uninstalled ones show only with includeUninstalled. Keys are listed by keys.list.",
            input: z::object([("developerAppId", id().optional()), ("includeUninstalled", z::boolean().optional())]),
            output: z::object([("apps", z::array(app_schema()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "apps", action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(app_list),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "apps.scopes.approve",
            title: "Approve an App's scopes",
            description: "Approves an App's scopes again under your own Role, which then caps it. A scope beyond your Role is refused, naming it.",
            input: z::object([("id", id()), ("scopes", z::array(scope_schema()).optional())]),
            output: app_schema(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Compensatable,
            sensitive: permissions(),
            permission: Permission { module: "apps", action: RoleAction::ManageSettings },
            includes: vec![INSTALLABLE],
            examples: vec![json!({ "id": EXAMPLE_ID, "scopes": [] }), json!({ "id": EXAMPLE_ID })],
            handler: handler(scopes_approve),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "apps.uninstall",
            ends_access: Some(("journaled", "apps.uninstalled")),
            title: "Uninstall an App",
            description: "Uninstalls an App, which ends it at once: its credential stops working and its webhook subscriptions end. Install it again to bring it back.",
            input: id_input(),
            output: app_schema(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            permission: Permission { module: "apps", action: RoleAction::ManageSettings },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(app_uninstall),
            ..defaults()
        }),
    ]
}
