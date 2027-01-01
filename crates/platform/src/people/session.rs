// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::permission::ModuleSwitches;
use madops_base::record::{ACCOUNT_CURRENCY, account_zone, acting_user, db_of, not_found, one};
use madops_base::roles::BuiltInRole;
use madops_base::seams::declared::brands::brands;
use madops_base::shared::brand_look::{menu, theme};
use madops_base::shared::person_name::one_line;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::preferences::{PREFERENCES, preferences_id};
use crate::store::{FindOptions, find};
use crate::util::{PEOPLE, defaults, id, instant, migrator, platform_of, platform_tool, role_here};

fn named() -> z::Schema {
    z::object([("id", id()), ("name", z::string())])
}

pub fn session_out() -> z::Schema {
    z::object([
        ("principal", z::object([("kind", z::string()), ("id", z::string())])),
        ("user", z::object([("id", id()), ("name", z::string()), ("email", z::string()), ("language", z::string())]).nullable()),
        ("account", named().extend([("kind", z::enumeration(&["agency", "single-business"])), ("createdAt", instant())])),
        ("brand", named().nullable()),
        ("subAccountId", id().nullable()),
        ("country", z::string().nullable()),
        ("currency", z::string().nullable()),
        ("timeZone", z::string().describe("The Sub-account's time zone, or the Account's outside one.")),
        (
            "subAccounts",
            z::array(z::object([
                ("id", id()),
                ("name", z::string()),
                ("roleName", z::string()),
                ("otherBrand", z::boolean().describe("Opening this business needs its own Brand's app host.")),
            ])),
        ),
        ("grant", z::object([("access", z::enumeration(&["full", "read-draft"])), ("wholeAccount", z::boolean())]).nullable()),
    ])
}

fn grant_shaped(text: &str) -> bool {
    text.chars().count() == 36 && text.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn role_name(s: &Row) -> String {
    let built_in = s.str("sub_built_in").or_else(|| if s.str("sub_role").is_none() { s.str("acc_built_in") } else { None });
    if let Some(role) = built_in.as_deref().and_then(BuiltInRole::parse) {
        return role.name().to_owned();
    }
    s.str("sub_role").or_else(|| s.str("acc_role")).unwrap_or_default()
}

async fn session_of(ctx: &Ctx, with_offer: bool) -> Result<(Map<String, Value>, Value), Error> {
    let db = db_of(ctx)?;
    let tenant = &ctx.tenant;
    let account_id = tenant.account_id.as_str();
    let sub_account_id = tenant.sub_account_id.clone();
    let principal = &tenant.principal;
    let user_id = acting_user(tenant);
    let row = one(
        db,
        &format!("SELECT a.id, a.name, a.kind, a.created_at,
              CASE WHEN u.id IS NOT NULL THEN json_build_object('id', u.id, 'name', u.name, 'email', u.email) END AS actor,
              c.country, coalesce(c.currency, {ACCOUNT_CURRENCY}) AS currency, c.time_zone, p.data AS preferences,
              CASE WHEN $5 THEN (SELECT json_build_object('subAccount', o.sub_account_name, 'fromAccount', o.from_account_name) FROM public.account_handover_offers() o LIMIT 1) END AS offer
       FROM accounts a
       LEFT JOIN users u ON u.account_id = a.id AND u.id = $1
       LEFT JOIN client_settings c ON c.account_id = a.id AND c.sub_account_id = $2
       LEFT JOIN platform_objects p ON p.account_id = a.id AND p.id = $3 AND p.kind = $4 AND p.deleted_at IS NULL
       WHERE a.id = tenancy.account_id()"),
        &[Param::from(user_id.clone()), Param::from(sub_account_id.clone()), Param::from(user_id.as_deref().map(|u| preferences_id(account_id, u))), Param::from(PREFERENCES), Param::from(with_offer)],
    )
    .await?;
    let reached = match &user_id {
        None => Vec::new(),
        Some(user) => {
            let platform = platform_of(ctx)?;
            let m = migrator(&platform).await?;
            m.query(
                "SELECT s.id, s.name, s.brand_id, sr.built_in AS sub_built_in, srr.name AS sub_role, ar.built_in AS acc_built_in, arr.name AS acc_role
           FROM sub_accounts s JOIN users u ON u.account_id = s.account_id AND u.id = $2
           LEFT JOIN sub_account_user_roles sr ON sr.sub_account_id = s.id AND sr.account_id = s.account_id AND sr.user_id = u.id
           LEFT JOIN roles srr ON srr.account_id = s.account_id AND srr.id = sr.role_id AND srr.deleted_at IS NULL
           LEFT JOIN account_user_roles ar ON ar.account_id = s.account_id AND ar.user_id = u.id
           LEFT JOIN roles arr ON arr.account_id = s.account_id AND arr.id = ar.role_id AND arr.deleted_at IS NULL
           WHERE s.account_id = $1 AND s.deleted_at IS NULL AND u.deactivated_at IS NULL
             AND (u.reach = 'all' OR EXISTS (SELECT 1 FROM user_reach r WHERE r.account_id = s.account_id AND r.user_id = u.id AND r.sub_account_id = s.id))
           ORDER BY lower(s.name), s.id",
                &[Param::from(account_id), Param::from(user.as_str())],
            )
            .await?
        }
    };
    let Some(row) = row else { return Err(not_found().into()) };
    let mut account = Map::new();
    account.insert("id".into(), row.value("id"));
    account.insert("name".into(), row.value("name"));
    account.insert("kind".into(), row.value("kind"));
    account.insert("createdAt".into(), row.ms("created_at").map_or(Value::Null, |ms| Value::String(iso_ms(ms))));
    let language = match &user_id {
        None => json!("en"),
        Some(_) => match row.value("preferences") {
            Value::Object(stored) if stored.contains_key("language") => stored.get("language").cloned().unwrap_or(Value::Null),
            _ => json!("en"),
        },
    };
    let mut reachable: Vec<&Row> = reached.iter().collect();
    let mut grant = Value::Null;
    if principal.kind != PrincipalKind::User && grant_shaped(&principal.id) {
        if let Some(found) = find(db, "grant", &principal.id, FindOptions::default()).await? {
            let whole_account = found.get("accountScope") == Some(&Value::Bool(true));
            if !whole_account {
                let ids = found.get("subAccountIds").and_then(Value::as_array);
                if ids.is_none() && !reached.is_empty() {
                    return Err(Error::other("Cannot read properties of undefined (reading 'includes')"));
                }
                let ids = ids.cloned().unwrap_or_default();
                reachable = reached.iter().filter(|s| ids.contains(&s.value("id"))).collect();
            }
            let access = if found.text("access") == Some("full") { "full" } else { "read-draft" };
            grant = json!({ "access": access, "wholeAccount": whole_account });
        }
    }
    let here = sub_account_id.as_ref().and_then(|sub| reached.iter().find(|s| s.str("id").as_deref() == Some(sub.as_str())));
    let brand_param = match here.and_then(|s| s.str("brand_id")) {
        Some(brand) => Some(brand),
        None if principal.kind == PrincipalKind::User => None,
        None => tenant.brand_id.clone(),
    };
    let brand = one(
        db,
        "SELECT id, name FROM brands WHERE account_id = tenancy.account_id() AND ($1::uuid IS NULL OR id = $1) ORDER BY is_default DESC, created_at LIMIT 1",
        &[Param::from(brand_param)],
    )
    .await?;
    let mut out = Map::new();
    out.insert("principal".into(), json!({ "kind": principal.kind.as_str(), "id": principal.id }));
    out.insert(
        "user".into(),
        match row.value("actor") {
            Value::Object(mut actor) => {
                actor.insert("language".into(), language);
                Value::Object(actor)
            }
            _ => Value::Null,
        },
    );
    out.insert("account".into(), Value::Object(account));
    out.insert("brand".into(), brand.map_or(Value::Null, |b| json!({ "id": b.value("id"), "name": b.value("name") })));
    out.insert("subAccountId".into(), sub_account_id.clone().map_or(Value::Null, Value::String));
    out.insert("country".into(), row.value("country"));
    out.insert("currency".into(), row.value("currency"));
    out.insert(
        "timeZone".into(),
        match &sub_account_id {
            None => json!(account_zone(db, account_id).await?),
            Some(_) => row.str("time_zone").map_or_else(|| json!("UTC"), Value::String),
        },
    );
    let sub_accounts: Vec<Value> = reachable
        .iter()
        .map(|s| {
            let other_brand = tenant.brand_id.as_ref().is_some_and(|brand| s.str("brand_id").as_deref() != Some(brand.as_str()));
            json!({ "id": s.value("id"), "name": s.value("name"), "roleName": role_name(s), "otherBrand": other_brand })
        })
        .collect();
    out.insert("subAccounts".into(), Value::Array(sub_accounts));
    out.insert("grant".into(), grant);
    let mut offer = row.value("offer");
    if let Value::Object(names) = &mut offer {
        for name in names.values_mut() {
            *name = json!(one_line(name.as_str().unwrap_or_default()));
        }
    }
    Ok((out, offer))
}

async fn may_of(ctx: &Ctx, tools: Option<&Value>) -> Result<Vec<String>, Error> {
    let asked: Vec<String> = tools.and_then(Value::as_array).map(|list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    let callable = if asked.is_empty() { Vec::new() } else { ctx.services.callable(&asked).await? };
    let mut may: Vec<String> = Vec::new();
    let mut seen: Vec<&String> = Vec::new();
    for tool in &asked {
        if seen.contains(&tool) {
            continue;
        }
        seen.push(tool);
        if callable.contains(tool) {
            may.push(tool.clone());
        }
    }
    Ok(may)
}

async fn session_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let may = may_of(&ctx, input.get("tools")).await?;
    let (mut current, _) = session_of(&ctx, false).await?;
    if let Some(open) = input.get("openSubAccountId").and_then(Value::as_str) {
        let target = current.get("subAccounts").and_then(Value::as_array).and_then(|subs| subs.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(open))).cloned();
        let Some(target) = target else { return Err(not_found().into()) };
        if ctx.tenant.principal.kind != PrincipalKind::User || ctx.tenant.sub_account_id.is_some() {
            return Err(not_found().into());
        }
        if target.get("otherBrand") == Some(&Value::Bool(true)) {
            let platform = platform_of(&ctx)?;
            let app_host = match brands(&platform.seams) {
                None => None,
                Some(brands) => brands.app_host(&ctx.tenant.account_id, target.get("id").and_then(Value::as_str), true).await?,
            };
            let Some(app_host) = app_host.filter(|h| !h.is_empty()) else { return Err(not_found().into()) };
            current.insert("may".into(), json!(may));
            current.insert("appHost".into(), Value::String(app_host));
            return Ok(Value::Object(current));
        }
    }
    current.insert("may".into(), json!(may));
    Ok(Value::Object(current))
}

pub fn session_tool() -> Tool {
    platform_tool(Tool {
        name: "session.get",
        title: "Read the signed-in session",
        mcp_core: true,
        asked_as: vec!["whoami", "who am i", "my account", "who am i signed in as"],
        description: "Use this to see who you are signed in as, and which Sub-account and Brand you are acting in: the User, Account, Brand and the Sub-accounts you may work in (the ids sub_account takes), and whether your access is full or read and draft. Given tool names, it says which of them you may call here.",
        input: z::object([
            ("tools", z::array(z::string().max(200)).max(200).optional()),
            ("openSubAccountId", id().optional().describe("A reached business to open from the current Brand's Account scope.")),
        ]),
        output: session_out().extend([
            ("appHost", z::string().optional().describe("The active app host for opening the named business when it belongs to another Brand.")),
            ("may", z::array(z::string())),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        caller_own: true,
        signs_in: true,
        examples: vec![json!({})],
        handler: handler(session_get),
        ..defaults()
    })
}

const FINAL: [&str; 5] = ["forbidden", "not_found", "invalid_input", "unauthenticated", "unknown_tool"];

fn part(data: z::Schema) -> z::Schema {
    z::union(vec![
        z::object([("ok", z::literal(true)), ("data", data)]),
        z::object([("ok", z::literal(false)), ("code", z::string()), ("message", z::string())]),
    ])
}

async fn read(ctx: &Ctx, name: &str) -> Result<Value, Error> {
    match ctx.tools().call(name, json!({})).await? {
        CallResult::Ok { data, .. } => Ok(json!({ "ok": true, "data": data })),
        CallResult::Err(error) => {
            let code = error.code.as_str();
            if !FINAL.contains(&code) {
                return Err(Error::other(format!("{name} failed inside session.boot: {code}: {}", error.message)));
            }
            Ok(json!({ "ok": false, "code": code, "message": error.message }))
        }
    }
}

fn parked(ctx: &Ctx) -> Result<Vec<String>, Error> {
    let platform = platform_of(ctx)?;
    Ok(madops_base::front::config::list(platform.env("MADOS_PARKED_MODULES")).into_iter().map(|m| m.to_lowercase()).collect())
}

async fn session_boot(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (session, offer) = session_of(&ctx, true).await?;
    let theme = read(&ctx, "brands.theme.get").await?;
    let menu = if ctx.tenant.sub_account_id.is_none() { Value::Null } else { read(&ctx, "brands.menu.get").await? };
    let may = may_of(&ctx, input.get("tools")).await?;
    let off = match platform_of(&ctx)?.seams.find::<dyn ModuleSwitches>() {
        Some(switches) => switches.off(&ctx.tenant).await?,
        None => Vec::new(),
    };
    let only_assigned = role_here(&ctx).await?.is_some_and(|role| role.only_assigned);
    Ok(json!({ "session": session, "theme": theme, "menu": menu, "may": may, "parked": parked(&ctx)?, "off": off, "offer": offer, "onlyAssigned": only_assigned }))
}

pub fn boot_tool() -> Tool {
    platform_tool(Tool {
        name: "session.boot",
        title: "Read what the app shows everywhere here",
        description: "What every screen of the app needs in the place the call is in, in one read: the signed-in session as session.get answers it, the Brand's look as brands.theme.get answers it, the Sub-account's own menu as brands.menu.get answers it (null at Account scope), given tool names, which of them the session may call here now (session.get's may), the modules this install parks, which the app shows as coming soon (their tools still answer), the modules switched off in this Sub-account (off), and the newest handover offered to the User, or null (offer; handovers.offered lists them all), and whether the User's Role shows only the Records they own or follow (onlyAssigned). A part that its own read refuses says so with the refusal's code.",
        input: z::object([("tools", z::array(z::string().max(200)).max(200).optional())]),
        output: z::object([
            ("session", session_out()),
            ("theme", part(theme())),
            ("menu", part(menu()).nullable()),
            ("may", z::array(z::string())),
            ("parked", z::array(z::string())),
            ("off", z::array(z::string())),
            ("offer", z::object([("subAccount", z::string()), ("fromAccount", z::string())]).nullable()),
            ("onlyAssigned", z::boolean()),
        ]),
        principals: PEOPLE.to_vec(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        caller_own: true,
        examples: vec![json!({})],
        handler: handler(session_boot),
        ..defaults()
    })
}
