// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx, NestedCallOptions, kept};
use madops_base::db::{Param, Row};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::iso_ms;
use madops_base::record::{call_reach_of, db_of, forbidden, invalid, rows};
use madops_base::shared::js::cmp16;
use madops_base::shared::wall_clock::time_zone;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{assignment_in, log_user, managed_user, reach_has, reach_of, reach_ids, reach_schema, reach_shown, reaches_all_of, refuse_only_owner, refuse_wider_user, require_all_of, require_change_in_reach, role_ref_of, role_ref_schema, set_removed, set_role, usable_role, write_reach};
use super::invitations::passwords_of;
use super::leaving::{CONNECTIONS_HERE, follow_connections};
use super::preferences::{LANGUAGES, PREFERENCE_KEYS, PREFERENCES, VIDEO_SEEN, base_language, business_clock, default_preferences, preferences_answer, preferences_id, spread, stored_preferences};
use crate::auth::company;
use crate::store::{FindOptions, NewObject, create, find, list, save, save_as};
use crate::util::{EXAMPLE_ID, PEOPLE, defaults, id, instant, migrator, platform_of, platform_tool, require_user, same};
use crate::util::event;
use crate::util::permissions;
use crate::util::text_of;

const DAY_MS: i64 = 86_400_000;

fn removed_user() -> z::Schema {
    z::object([
        ("userId", id()),
        ("status", z::enumeration(&["active", "removed"])),
        ("removedAt", instant().nullable()),
        ("restorableUntil", instant().nullable()),
        ("companySignIns", company::decision_output()),
    ])
}

fn with_sign_ins(mut out: Value, decided: Vec<Value>) -> Value {
    if !decided.is_empty() {
        out["companySignIns"] = Value::Array(decided);
    }
    out
}

fn removed_out(user_id: &str, removed_at: Option<i64>) -> Value {
    json!({
        "userId": user_id,
        "status": if removed_at.is_none() { "active" } else { "removed" },
        "removedAt": removed_at.map(iso_ms),
        "restorableUntil": removed_at.map(|at| iso_ms(at + 30 * DAY_MS)),
    })
}

fn permission_version(user: &Row) -> i64 {
    user.i64("permission_version").unwrap_or(0)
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
    require_all_of(&ctx, &user_id).await?;
    let given = match input.get("toUserIds") {
        None => Value::Null,
        Some(to) => match ctx.tools().call("users.hand-over", json!({ "userId": user_id, "toUserIds": to })).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(refused) => return Err(refused.into()),
        },
    };
    follow_connections(&ctx, &user_id, |_| false).await?;
    let removal = set_removed(&ctx, &user_id, true, Some(&input)).await?;
    let removed_at = removal.at.unwrap_or_else(|| ctx.now());
    let before = match deactivated {
        None => json!({ "status": "active", "removedAt": null }),
        Some(at) => json!({ "status": "removed", "removedAt": iso_ms(at) }),
    };
    log_user(&ctx, "platform.user", &user_id, Some(before), json!({ "status": "removed", "removedAt": iso_ms(removed_at) }), removal.version_before, removal.version_after);
    for grant in list(db, "grant", "o.data->>'sponsorId' = $2 AND o.data->>'status' = 'active'", &[Param::from(user_id.as_str())]).await? {
        let mut data = grant.data_map();
        data.insert("status".into(), json!("ended"));
        save(&ctx, &grant, Value::Object(data)).await?;
    }
    event(&ctx, "users.removed", json!({ "userId": user_id, "removedAt": iso_ms(removed_at) }));
    let mut out = with_sign_ins(removed_out(&user_id, Some(removed_at)), removal.sign_ins);
    if let (Value::Object(out), Value::Object(given)) = (&mut out, given) {
        out.extend(given);
    }
    Ok(out)
}

pub fn remove_tool() -> Tool {
    platform_tool(Tool {
        name: "users.remove",
        ends_access: Some(("journaled", "users.removed")),
        title: "Remove a staff User",
        description: "Removes a staff User: their next request is refused, their assistants' Grants end, and the keys and Apps they made keep working because they belong to the Account. Their private mailboxes and their calendar and video accounts are disconnected and take in nothing more; mail already taken in stays, private. A mailbox they shared with the team stays connected until someone disconnects it (mailboxes.disconnect). Say in toUserIds who gets the Contacts, open Opportunities and other Records they own, their Tasks still to do, the conversations and open Tickets assigned to them, the calls and texts they were to make by hand, and their appointments ahead (users.holdings counts them): one User for everything, several to share it out, empty for nobody; one undo puts all of it back, but for what was disconnected, which only they can connect again. Without toUserIds all of it stays theirs until users.hand-over. A company sign-in an Owner connected is disconnected with them unless companySignIn says keep. Restore within 30 days. An Account always keeps one Owner.",
        input: z::object([("userId", id()), ("companySignIn", company::decision_input()), ("toUserIds", z::array(id()).max(50).optional())]),
        output: removed_user().extend(super::leaving::given_fields().into_iter().map(|(key, schema)| (key, schema.optional()))),
        includes: vec!["users.hand-over", CONNECTIONS_HERE],
        tables: vec!["users", "platform_objects", "email_mailboxes", "calendar_objects", "bookings"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        sensitive: permissions(),
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        examples: vec![json!({ "userId": EXAMPLE_ID, "toUserIds": [EXAMPLE_ID] })],
        handler: handler(remove),
        ..defaults()
    })
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user = managed_user(&ctx, &text_of(&input, "userId"), true).await?;
    let user_id = user.string("id");
    let Some(deactivated) = user.ms("deactivated_at") else { return Ok(kept(&ctx, removed_out(&user_id, None))) };
    if ctx.now() - deactivated > 30 * DAY_MS {
        return Err(invalid("userId", format!("{} was removed more than 30 days ago and cannot be restored. The Account can invite them again.", user.string("name"))).into());
    }
    require_all_of(&ctx, &user_id).await?;
    let restored = set_removed(&ctx, &user_id, false, None).await?;
    log_user(
        &ctx,
        "platform.user",
        &user_id,
        Some(json!({ "status": "removed", "removedAt": iso_ms(deactivated) })),
        json!({ "status": "active", "removedAt": null }),
        permission_version(&user),
        restored.version_after,
    );
    let reach = reach_of(db_of(&ctx)?, &user_id).await?;
    follow_connections(&ctx, &user_id, |place| reach_has(&reach, place)).await?;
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
        description: "Brings back a User removed in the last 30 days, with the Role they had. Grants that ended stay ended, and the mailboxes, calendars and video accounts disconnected with them are not connected again: they are asked to sign in to each one again.",
        input: z::object([("userId", id())]),
        output: removed_user(),
        includes: vec![CONNECTIONS_HERE],
        tables: vec!["users", "email_mailboxes", "calendar_objects"],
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
    let role_ref = role.get("none").is_none().then(|| role_ref_of(&role));
    let field = if role.get("roleId").is_some() { "role.roleId" } else { "role" };
    if let Some(role_ref) = &role_ref {
        usable_role(&ctx, role_ref, field).await?;
    }
    let user = managed_user(&ctx, &text_of(&input, "userId"), true).await?;
    let user_id = user.string("id");
    let sub = ctx.tenant.sub_account_id.clone();
    if sub.is_none() {
        require_all_of(&ctx, &user_id).await?;
    }
    let before = assignment_in(db, sub.as_deref(), &user_id).await?;
    let next_built_in = role.get("builtIn").cloned().unwrap_or(Value::Null);
    let next_role_id = role.get("roleId").cloned().unwrap_or(Value::Null);
    let none = json!({ "subAccountId": sub, "builtIn": null, "roleId": null, "none": true });
    let next = if role_ref.is_none() { none.clone() } else { json!({ "subAccountId": sub, "builtIn": next_built_in, "roleId": next_role_id }) };
    let before = if before.is_null() { none } else { before };
    if before == next {
        return Ok(kept(&ctx, json!({ "userId": user_id, "role": role, "permissionVersion": permission_version(&user) })));
    }
    if sub.is_none() && next_built_in != json!("owner") {
        refuse_only_owner(db, &user).await?;
    }
    let changed = match set_role(&ctx, &user_id, role_ref.as_ref(), &input).await {
        Err(error) if error.as_tool().is_some_and(|e| e.code == ErrorCode::InvalidInput) => return Err(invalid(field, "That Role does not exist here.").into()),
        changed => changed?,
    };
    log_user(&ctx, "platform.user-role", &user_id, Some(before), next, changed.version_before, changed.version_after);
    Ok(with_sign_ins(json!({ "userId": user_id, "role": role, "permissionVersion": changed.version_after }), changed.sign_ins))
}

fn role_or_none() -> z::Schema {
    z::union(vec![role_ref_schema(), z::object([("none", z::literal(true))])])
}

pub fn role_set_tool() -> Tool {
    platform_tool(Tool {
        name: "users.role.set",
        title: "Change a User's Role",
        description: "Gives a User a Role here: in this Sub-account, or as Account staff from Account scope. Never wider than your own Role. { none: true } takes away the Role they have here; an Account's only Owner keeps theirs. Their next request uses it. A company sign-in an Owner connected is disconnected when they stop being one, unless companySignIn says keep. A Role change is a Sensitive action for an internal agent.",
        input: z::object([("userId", id()), ("role", role_or_none()), ("companySignIn", company::decision_input())]),
        output: z::object([("userId", id()), ("role", role_or_none()), ("permissionVersion", z::number().int()), ("companySignIns", company::decision_output())]),
        tables: vec!["sub_account_user_roles", "account_user_roles", "platform_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::none("Give the earlier Role again instead, or none if they had none."),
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
    let before = reach_of(db, &user_id).await?;
    let mine = call_reach_of(&ctx).await?;
    let hidden: Vec<String> = reach_ids(&before).into_iter().filter(|id| !mine.has(id)).map(str::to_owned).collect();
    let named: Option<Vec<String>> = reach.get("subAccountIds").and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    if let Some(named) = named.as_ref().filter(|_| hidden.is_empty()) {
        let known = rows(db, "SELECT id FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = ANY ($1::uuid[])", &[Param::array(named)]).await?;
        let known: Vec<String> = known.iter().map(|k| k.string("id")).collect();
        if let Some(missing) = named.iter().position(|id| !known.contains(id) && !reach_ids(&before).contains(id.as_str())) {
            return Err(invalid(format!("reach.subAccountIds.{missing}"), "No such Sub-account in this Account.").into());
        }
    }
    let sorted = if reach.get("all").is_some() || (named.is_none() && hidden.is_empty()) {
        reach
    } else {
        let mut unique = named.unwrap_or_default();
        if !hidden.is_empty() {
            unique.retain(|id| mine.has(id));
            unique.extend(hidden);
        }
        unique.sort_unstable_by(|a, b| cmp16(a, b));
        unique.dedup();
        json!({ "subAccountIds": unique })
    };
    let answer = |beyond: bool, version: i64| json!({ "userId": user_id, "reach": reach_shown(&mine, sorted.clone()), "beyondReach": beyond, "permissionVersion": version });
    if same(&before, &sorted) {
        return Ok(kept(&ctx, answer(!mine.whole && !reaches_all_of(&ctx, &user_id).await?, permission_version(&user))));
    }
    require_change_in_reach(&ctx, &user_id, &before, &sorted).await?;
    follow_connections(&ctx, &user_id, |place| reach_has(&sorted, place)).await?;
    let version_after = write_reach(db, &user_id, &sorted).await?;
    let added: Vec<Option<String>> = match (before.get("all"), sorted.get("all")) {
        (Some(_), _) => Vec::new(),
        (None, Some(_)) => vec![None],
        (None, None) => reach_ids(&sorted).difference(&reach_ids(&before)).map(|id| Some((*id).to_owned())).collect(),
    };
    log_user(&ctx, "platform.user-reach", &user_id, Some(before), sorted.clone(), permission_version(&user), version_after);
    if let Some(role) = input.get("role") {
        for place in added {
            let there = NestedCallOptions { sub_account_id: place.clone(), key: place, ..NestedCallOptions::default() };
            if let CallResult::Err(refused) = ctx.tools().call_with("users.role.set", json!({ "userId": user_id, "role": role }), there).await? {
                return Err(refused.into());
            }
        }
    }
    Ok(answer(!mine.whole && !reaches_all_of(&ctx, &user_id).await?, version_after))
}

pub fn reach_set_tool() -> Tool {
    platform_tool(Tool {
        name: "users.reach.set",
        title: "Change which Sub-accounts a User reaches",
        description: "Sets the Sub-accounts an Account staff User reaches: all, chosen ones, or none. Only the Account changes reach. Sub-accounts you do not reach stay as they are, whatever the list names, and beyondReach says that there are some. Their next request in a Sub-account they no longer reach is refused, without signing them out, and the private mailboxes, calendars and video accounts they connected there are disconnected; those in other Sub-accounts stay.",
        input: z::object([("userId", id()), ("reach", reach_schema()), ("role", role_ref_schema().optional().describe("Their Role in the Sub-accounts this adds, for someone whose Role is not for the whole Account."))]),
        includes: vec!["users.role.set", CONNECTIONS_HERE],
        output: z::object([("userId", id()), ("reach", reach_schema()), ("beyondReach", z::boolean()), ("permissionVersion", z::number().int())]),
        tables: vec!["users", "user_reach", "platform_objects", "email_mailboxes", "calendar_objects", "bookings"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::none("Choose the earlier Sub-accounts again instead."),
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
        any_role: true,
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
        any_role: true,
        examples: vec![json!({})],
        handler: handler(preferences_get),
        ..defaults()
    })
}
