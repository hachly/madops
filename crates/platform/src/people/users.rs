// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Param, Row};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::{JsonObject, iso_ms};
use madops_base::record::{db_of, forbidden, invalid, rows};
use madops_base::roles::assign_role;
use madops_base::shared::js::cmp16;
use madops_base::shared::wall_clock::is_named_time_zone;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{assignment_in, log_user, managed_user, reach_of, reach_schema, refuse_only_owner, refuse_wider_user, role_ref_of, role_ref_schema, set_removed, usable_role, version_of, write_reach};
use super::invitations::passwords_of;
use super::preferences::{LANGUAGES, PREFERENCE_KEYS, PREFERENCES, VIDEO_SEEN, base_language, business_clock, default_preferences, preferences_answer, preferences_id, spread, stored_preferences};
use crate::store::{FindOptions, NewObject, create, find, list, save, save_as};
use crate::util::{EXAMPLE_ID, PEOPLE, defaults, id, instant, migrator, platform_of, platform_tool, require_user, same};

const DAY_MS: i64 = 86_400_000;

fn permissions() -> Option<Sensitivity> {
    Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments))
}

fn removed_user() -> z::Schema {
    z::object([
        ("userId", id()),
        ("status", z::enumeration(&["active", "removed"])),
        ("removedAt", instant().nullable()),
        ("restorableUntil", instant().nullable()),
    ])
}

fn removed_out(user_id: &str, removed_at: Option<i64>) -> Value {
    json!({
        "userId": user_id,
        "status": if removed_at.is_none() { "active" } else { "removed" },
        "removedAt": removed_at.map(iso_ms),
        "restorableUntil": removed_at.map(|at| iso_ms(at + 30 * DAY_MS)),
    })
}

fn text_of(input: &Value, key: &str) -> String {
    input.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn permission_version(user: &Row) -> i64 {
    user.i64("permission_version").unwrap_or(0)
}

fn event(ctx: &Ctx, kind: &str, data: Value) {
    let data = match data {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    };
    ctx.activity.event(BusinessEventInput::new(kind, data));
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let user = managed_user(&ctx, &text_of(&input, "userId"), true).await?;
    let user_id = user.string("id");
    let deactivated = user.ms("deactivated_at");
    let moved_away = user.ms("moved_away_at");
    let away_by_move = deactivated.is_some() && moved_away.is_some() && moved_away == deactivated;
    if deactivated.is_some() && !away_by_move {
        return Ok(kept(&ctx, removed_out(&user_id, deactivated)));
    }
    refuse_only_owner(db, &user).await?;
    refuse_wider_user(&ctx, &user_id).await?;
    let version_before = permission_version(&user);
    let (at, version_after) = set_removed(db, &user_id, true).await?;
    let removed_at = at.unwrap_or_else(|| ctx.now());
    let before = match deactivated {
        None => json!({ "status": "active", "removedAt": null }),
        Some(at) => json!({ "status": "removed", "removedAt": iso_ms(at) }),
    };
    log_user(&ctx, "platform.user", &user_id, Some(before), json!({ "status": "removed", "removedAt": iso_ms(removed_at) }), version_before, version_after);
    for grant in list(db, "grant", "o.data->>'sponsorId' = $2 AND o.data->>'status' = 'active'", &[Param::from(user_id.as_str())]).await? {
        let mut data = grant.data_map();
        data.insert("status".into(), json!("ended"));
        save(&ctx, &grant, Value::Object(data)).await?;
    }
    event(&ctx, "users.removed", json!({ "userId": user_id, "removedAt": iso_ms(removed_at) }));
    Ok(removed_out(&user_id, Some(removed_at)))
}

pub fn remove_tool() -> Tool {
    platform_tool(Tool {
        name: "users.remove",
        ends_access: Some(("journaled", "users.removed")),
        title: "Remove a staff User",
        description: "Removes a staff User: their next request is refused, their assistants' Grants end, and the keys and Apps they made keep working because they belong to the Account. Records they own keep them as owner until reassigned. Restore within 30 days. An Account always keeps one Owner.",
        input: z::object([("userId", id())]),
        output: removed_user(),
        tables: vec!["users", "platform_objects"],
        action_class: ActionClass::Reversible,
        sensitive: permissions(),
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        examples: vec![json!({ "userId": EXAMPLE_ID })],
        handler: handler(remove),
        ..defaults()
    })
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let user = managed_user(&ctx, &text_of(&input, "userId"), true).await?;
    let user_id = user.string("id");
    let Some(deactivated) = user.ms("deactivated_at") else { return Ok(kept(&ctx, removed_out(&user_id, None))) };
    if ctx.now() - deactivated > 30 * DAY_MS {
        return Err(invalid("userId", format!("{} was removed more than 30 days ago and cannot be restored.", user.string("name"))).into());
    }
    let (_, version_after) = set_removed(db, &user_id, false).await?;
    log_user(
        &ctx,
        "platform.user",
        &user_id,
        Some(json!({ "status": "removed", "removedAt": iso_ms(deactivated) })),
        json!({ "status": "active", "removedAt": null }),
        permission_version(&user),
        version_after,
    );
    if let Some(passwords) = passwords_of(&ctx) {
        let platform = platform_of(&ctx)?;
        let host = migrator(&platform)
            .await?
            .query("SELECT host FROM identity.hosts WHERE account_id = $1 AND kind = 'app' AND removed_at IS NULL ORDER BY created_at LIMIT 1", &[Param::from(ctx.tenant.account_id.as_str())])
            .await?;
        if let Some(at) = host.first().and_then(|r| r.str("host")) {
            if let Some(done) = passwords.set_active(&at, &user.string("email"), true).await {
                done?;
            }
        }
    }
    Ok(removed_out(&user_id, None))
}

pub fn restore_tool() -> Tool {
    platform_tool(Tool {
        name: "users.restore",
        title: "Restore a removed User",
        description: "Brings back a User removed in the last 30 days, with the Role they had. Grants that ended stay ended.",
        input: z::object([("userId", id())]),
        output: removed_user(),
        tables: vec!["users"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        examples: vec![json!({ "userId": EXAMPLE_ID })],
        handler: handler(restore),
        ..defaults()
    })
}

async fn role_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let role = input.get("role").cloned().unwrap_or(Value::Null);
    let role_ref = role_ref_of(&role);
    let field = if role.get("roleId").is_some() { "role.roleId" } else { "role" };
    usable_role(&ctx, &role_ref, field).await?;
    let user = managed_user(&ctx, &text_of(&input, "userId"), true).await?;
    let user_id = user.string("id");
    let sub = ctx.tenant.sub_account_id.clone();
    let before = assignment_in(db, sub.as_deref(), &user_id).await?;
    let next_built_in = role.get("builtIn").cloned().unwrap_or(Value::Null);
    let next_role_id = role.get("roleId").cloned().unwrap_or(Value::Null);
    let next = json!({ "subAccountId": sub, "builtIn": next_built_in, "roleId": next_role_id });
    if !before.is_null() && before.get("builtIn") == Some(&next_built_in) && before.get("roleId") == Some(&next_role_id) {
        return Ok(kept(&ctx, json!({ "userId": user_id, "role": role, "permissionVersion": permission_version(&user) })));
    }
    if sub.is_none() && next_built_in != json!("owner") {
        refuse_only_owner(db, &user).await?;
    }
    if let Err(error) = assign_role(db, &ctx.tenant, &user_id, &role_ref).await {
        if error.as_tool().is_some_and(|e| e.code == ErrorCode::InvalidInput) {
            return Err(invalid(field, "That Role does not exist here.").into());
        }
        return Err(error);
    }
    let version_after = version_of(db, &user_id).await?;
    let logged_before = if before.is_null() { json!({ "subAccountId": sub, "builtIn": null, "roleId": null, "none": true }) } else { before };
    log_user(&ctx, "platform.user-role", &user_id, Some(logged_before), next, permission_version(&user), version_after);
    Ok(json!({ "userId": user_id, "role": role, "permissionVersion": version_after }))
}

pub fn role_set_tool() -> Tool {
    platform_tool(Tool {
        name: "users.role.set",
        title: "Change a User's Role",
        description: "Gives a User a Role here: in this Sub-account, or as Account staff from Account scope. Never wider than your own Role. Their next request uses it. A Role change is a Sensitive action for an internal agent.",
        input: z::object([("userId", id()), ("role", role_ref_schema())]),
        output: z::object([("userId", id()), ("role", role_ref_schema()), ("permissionVersion", z::number().int())]),
        tables: vec!["sub_account_user_roles", "account_user_roles"],
        action_class: ActionClass::Reversible,
        sensitive: permissions(),
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        examples: vec![json!({ "userId": EXAMPLE_ID, "role": { "builtIn": "admin" } }), json!({ "userId": EXAMPLE_ID, "role": { "builtIn": "user" } })],
        handler: handler(role_set),
        ..defaults()
    })
}

async fn reach_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    if ctx.tenant.sub_account_id.is_some() {
        return Err(forbidden("Only the Account changes a User's reach; a Sub-account's own staff cannot.", None).into());
    }
    let user = managed_user(&ctx, &text_of(&input, "userId"), true).await?;
    let user_id = user.string("id");
    refuse_wider_user(&ctx, &user_id).await?;
    let reach = input.get("reach").cloned().unwrap_or(Value::Null);
    let named: Option<Vec<String>> = reach.get("subAccountIds").and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    if let Some(named) = &named {
        let known = rows(db, "SELECT id FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = ANY ($1::uuid[])", &[Param::array(named)]).await?;
        let known: Vec<String> = known.iter().map(|k| k.string("id")).collect();
        if let Some(missing) = named.iter().position(|id| !known.contains(id)) {
            return Err(invalid(format!("reach.subAccountIds.{missing}"), "No such Sub-account in this Account.").into());
        }
    }
    let before = reach_of(db, &user_id).await?;
    let sorted = match &named {
        Some(named) => {
            let mut unique = named.clone();
            unique.sort_unstable_by(|a, b| cmp16(a, b));
            unique.dedup();
            json!({ "subAccountIds": unique })
        }
        None => reach,
    };
    if same(&before, &sorted) {
        return Ok(kept(&ctx, json!({ "userId": user_id, "reach": sorted, "permissionVersion": permission_version(&user) })));
    }
    let version_after = write_reach(db, &user_id, &sorted).await?;
    log_user(&ctx, "platform.user-reach", &user_id, Some(before), sorted.clone(), permission_version(&user), version_after);
    Ok(json!({ "userId": user_id, "reach": sorted, "permissionVersion": version_after }))
}

pub fn reach_set_tool() -> Tool {
    platform_tool(Tool {
        name: "users.reach.set",
        title: "Change which Sub-accounts a User reaches",
        description: "Sets the Sub-accounts an Account staff User reaches: all, chosen ones, or none. Only the Account changes reach. Their next request in a Sub-account they no longer reach is refused, without signing them out.",
        input: z::object([("userId", id()), ("reach", reach_schema())]),
        output: z::object([("userId", id()), ("reach", reach_schema()), ("permissionVersion", z::number().int())]),
        tables: vec!["users", "user_reach"],
        action_class: ActionClass::Reversible,
        scope: ToolScope::Account,
        sensitive: permissions(),
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        examples: vec![json!({ "userId": EXAMPLE_ID, "reach": { "all": true } })],
        handler: handler(reach_set),
        ..defaults()
    })
}

fn date_format() -> z::Schema {
    z::enumeration(&["month-day-year", "day-month-year", "year-month-day"])
}

fn clock() -> z::Schema {
    z::enumeration(&["12h", "24h"])
}

fn locale() -> z::Schema {
    z::string().regex("^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$", None)
}

fn time_zone() -> z::Schema {
    z::string().refine(|value| value.as_str().is_some_and(is_named_time_zone), "not a time zone")
}

fn preferences_schema() -> z::Schema {
    z::object([
        ("userId", id()),
        ("language", z::string()),
        ("direction", z::enumeration(&["ltr", "rtl"])),
        ("timeZone", z::string()),
        ("dateFormat", date_format()),
        ("numberFormat", z::string()),
        ("clock", clock()),
        (VIDEO_SEEN, z::boolean()),
        (
            "saved",
            z::object([("language", z::boolean()), ("timeZone", z::boolean()), ("dateFormat", z::boolean()), ("numberFormat", z::boolean()), ("clock", z::boolean())])
                .describe("Which of these you set yourself; the others are defaults (UTC, English, 12 hours or your business country's clock), which an app may show its own way."),
        ),
    ])
}

fn shown(stored: &Map<String, Value>, business: &str) -> Value {
    let mut out = default_preferences();
    spread(&mut out, &Value::Object(stored.clone()));
    let clock = match stored.get("clock") {
        None | Some(Value::Null) => json!(business),
        Some(value) => value.clone(),
    };
    out.insert("clock".into(), clock);
    Value::Object(out)
}

async fn preferences_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    if input.get("userId").and_then(Value::as_str).is_some_and(|given| given != me) {
        return Err(forbidden("You may change only your own preferences, not another User's.", None).into());
    }
    if let Some(language) = input.get("language").and_then(Value::as_str) {
        if !LANGUAGES.contains(&base_language(language)) {
            return Err(invalid("language", format!("That language is not supported. Choose one of: {}.", LANGUAGES.join(", "))).into());
        }
    }
    let db = db_of(&ctx)?;
    let id = preferences_id(&ctx.tenant.account_id, &me);
    let found = find(db, PREFERENCES, &id, FindOptions { lock: true, deleted: true, account_id: None }).await?;
    let stored = match &found {
        Some(found) if found.deleted_at.is_none() => found.data_map(),
        _ => Map::new(),
    };
    let mut next = stored.clone();
    for key in PREFERENCE_KEYS.into_iter().chain([VIDEO_SEEN]) {
        if let Some(value) = input.get(key) {
            next.insert(key.into(), value.clone());
        }
    }
    let business = business_clock(db, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref()).await?;
    if same(&shown(&next, business.as_str()), &shown(&stored, business.as_str())) {
        return Ok(kept(&ctx, preferences_answer(&me, &stored, business)));
    }
    match &found {
        None => {
            create(&ctx, NewObject::new(PREFERENCES, Value::Object(next.clone())).with_id(id).account().of_user(me.clone())).await?;
        }
        Some(found) => {
            save_as(&ctx, found, Value::Object(next.clone()), Some(false)).await?;
        }
    }
    Ok(preferences_answer(&me, &next, business))
}

pub fn preferences_set_tool() -> Tool {
    platform_tool(Tool {
        name: "users.preferences.set",
        title: "Set your language, time zone and formats",
        description: "Sets your own language (right-to-left languages mirror the layout), time zone, date and number formats and clock, and whether you have seen the onboarding video (onboardingVideoSeen), which then no longer opens by itself. Notifications and emails to you follow them. Nobody changes another User's.",
        input: z::object([
            ("userId", id().optional()),
            ("language", locale().optional()),
            ("timeZone", time_zone().optional()),
            ("dateFormat", date_format().optional()),
            ("numberFormat", locale().optional()),
            ("clock", clock().optional()),
            (VIDEO_SEEN, z::boolean().optional()),
        ]),
        output: preferences_schema(),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        principals: PEOPLE.to_vec(),
        permission: Permission { module: "settings", action: RoleAction::View },
        examples: vec![json!({ "language": "es" }), json!({ "language": "fr" }), json!({ "clock": "24h" }), json!({ "language": "de" })],
        handler: handler(preferences_set),
        ..defaults()
    })
}

async fn preferences_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let stored = stored_preferences(db, &ctx.tenant.account_id, &me).await?;
    let business = business_clock(db, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref()).await?;
    Ok(preferences_answer(&me, &stored, business))
}

pub fn preferences_get_tool() -> Tool {
    platform_tool(Tool {
        name: "users.preferences.get",
        title: "Read your language, time zone and formats",
        description: "Your own language, time zone, date and number formats and clock, as you last set them, or the defaults; a clock you never chose is your business's country's (12 hours when it names none). `saved` says which you set. Times other tools show you follow them. onboardingVideoSeen: whether you closed or finished the onboarding video.",
        input: z::object([]),
        output: preferences_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: PEOPLE.to_vec(),
        permission: Permission { module: "settings", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(preferences_get),
        ..defaults()
    })
}
