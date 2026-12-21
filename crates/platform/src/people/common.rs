// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::kit::postgres_error;
use madops_base::permission::RoleRef;
use madops_base::record::{Place, acting_user, db_of, forbidden, invalid, not_found, one, rows};
use madops_base::roles::{Role, allows, find_role, role_of_user, widening_reason};
use madops_base::tool::{ROLE_ACTIONS, RoleAction};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::preferences::manages_staff;
use crate::store::PlatformObject;
use crate::util::{capitalised, derived_id, id, instant, role_here};

pub const INVITATION: &str = "invitation";

pub const KNOWN_MODULES: [&str; 32] = [
    "settings", "users", "roles", "keys", "apps", "operator-access", "approvals", "integrations", "shared-items", "snapshots", "contacts", "notes",
    "companies", "tasks", "opportunities", "custom-objects", "calendars", "workflows", "conversations", "email", "phone", "payments", "billing",
    "wallet", "brands", "sites", "memberships", "reporting", "marketing", "reputation", "consent", "ai",
];

pub fn action_schema() -> z::Schema {
    z::enumeration(&ROLE_ACTIONS.map(RoleAction::as_str))
}

pub fn rights_schema() -> z::Schema {
    z::record(z::string(), z::array(action_schema()))
}

pub fn role_ref_schema() -> z::Schema {
    z::union(vec![z::object([("builtIn", z::enumeration(&["owner", "admin", "user"]))]), z::object([("roleId", id())])])
}

pub fn reach_schema() -> z::Schema {
    z::union(vec![z::object([("all", z::literal(true))]), z::object([("subAccountIds", z::array(id()))]), z::object([("none", z::literal(true))])])
}

pub fn role_out_schema() -> z::Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("builtIn", z::enumeration(&["owner", "admin", "user"]).nullable()),
        ("rights", rights_schema()),
        ("onlyAssigned", z::boolean()),
        ("hiddenFields", z::array(z::string())),
    ])
}

pub fn invitation_schema() -> z::Schema {
    z::object([
        ("id", id()),
        ("email", z::string()),
        ("subAccountId", id().nullable()),
        ("role", role_ref_schema()),
        ("reach", reach_schema().nullable()),
        ("brandId", id()),
        ("status", z::enumeration(&["waiting", "accepted", "cancelled", "expired"])),
        ("expiresAt", instant()),
    ])
}

pub fn role_ref_of(value: &Value) -> RoleRef {
    match value.get("builtIn") {
        Some(built_in) => RoleRef::BuiltIn(built_in.as_str().unwrap_or_default().to_owned()),
        None => RoleRef::RoleId(value.get("roleId").and_then(Value::as_str).unwrap_or_default().to_owned()),
    }
}

pub fn place_sub(place: &Place) -> Option<String> {
    (!place.sub_account_id.is_empty()).then(|| place.sub_account_id.clone())
}

pub fn number_of(row: Option<&Row>, column: &str) -> i64 {
    row.and_then(|r| r.i64(column)).unwrap_or(0)
}

fn rights_of(role: &Role) -> Value {
    if let Some(rights) = &role.rights {
        return Value::Object(rights.iter().map(|(module, actions)| (module.clone(), json!(actions.iter().map(|a| a.as_str()).collect::<Vec<_>>()))).collect());
    }
    let mut out = Map::new();
    for module in KNOWN_MODULES {
        let actions: Vec<&str> = ROLE_ACTIONS.iter().filter(|action| allows(role, module, **action)).map(|a| a.as_str()).collect();
        if !actions.is_empty() {
            out.insert(module.to_owned(), json!(actions));
        }
    }
    Value::Object(out)
}

pub fn built_in_id(built_in: &str) -> String {
    derived_id(&["built-in-role", built_in])
}

pub fn role_out(role: &Role) -> Value {
    let id = role.id.clone().unwrap_or_else(|| built_in_id(role.built_in.map_or("user", |b| b.as_str())));
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("name".into(), json!(role.name));
    out.insert("builtIn".into(), role.built_in.map_or(Value::Null, |b| json!(b.as_str())));
    out.insert("rights".into(), rights_of(role));
    out.insert("onlyAssigned".into(), json!(role.only_assigned));
    out.insert("hiddenFields".into(), json!(role.hidden_fields));
    Value::Object(out)
}

pub fn role_state(role: &Role, now: i64) -> JsonObject {
    let mut rights: Vec<String> = match &role.rights {
        None => Vec::new(),
        Some(rights) => rights.iter().flat_map(|(m, actions)| actions.iter().map(move |a| format!("{m}:{}", a.as_str()))).collect(),
    };
    rights.sort_by(|a, b| madops_base::shared::js::cmp16(a, b));
    let mut out = Map::new();
    out.insert("name".into(), json!(role.name));
    out.insert("rights".into(), json!(rights));
    out.insert("onlyAssigned".into(), json!(role.only_assigned));
    out.insert("hiddenFields".into(), json!(role.hidden_fields));
    out.insert("subAccountId".into(), role.sub_account_id.clone().map_or(Value::Null, Value::String));
    out.insert("deletedAt".into(), if role.deleted { json!(iso_ms(now)) } else { Value::Null });
    out
}

pub async fn role_version(db: &Db, role_id: &str) -> Result<i64, Error> {
    let row = one(db, "SELECT version FROM roles WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(role_id)]).await?;
    Ok(number_of(row.as_ref(), "version"))
}

pub fn log_role(ctx: &Ctx, before: Option<&Role>, before_version: Option<i64>, after: &Role, after_version: i64) {
    ctx.activity.change(ChangeLine::new(
        "platform.role",
        after.id.clone().unwrap_or_default(),
        before.map(|b| role_state(b, ctx.now())),
        Some(role_state(after, ctx.now())),
        before_version,
        after_version,
    ));
}

pub async fn user_row(db: &Db, user_id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let sql = format!(
        "SELECT id, email, name, reach, deactivated_at, moved_away_at, permission_version FROM users WHERE account_id = tenancy.account_id() AND id = $1 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    one(db, &sql, &[Param::from(user_id)]).await
}

pub async fn managed_user(ctx: &Ctx, user_id: &str, lock: bool) -> Result<Row, Error> {
    let db = db_of(ctx)?;
    let Some(user) = user_row(db, user_id, lock).await? else { return Err(not_found().into()) };
    if let Some(sub) = &ctx.tenant.sub_account_id {
        let reach = user.string("reach");
        let reaches = reach == "all"
            || (reach == "chosen" && one(db, "SELECT 1 FROM user_reach WHERE sub_account_id = $1 AND user_id = $2", &[Param::from(sub.as_str()), Param::from(user_id)]).await?.is_some());
        if !reaches {
            return Err(not_found().into());
        }
        if one(db, "SELECT 1 FROM account_user_roles WHERE account_id = tenancy.account_id() AND user_id = $1", &[Param::from(user_id)]).await?.is_some() {
            return Err(forbidden(format!("{} is Account staff, so only the Account can change them.", user.string("name")), None).into());
        }
    }
    Ok(user)
}

pub async fn usable_role(ctx: &Ctx, role_ref: &RoleRef, field: &str) -> Result<Role, Error> {
    let role = find_role(db_of(ctx)?, role_ref).await?;
    match role {
        Some(role) if !role.deleted && (role.sub_account_id.is_none() || role.sub_account_id == ctx.tenant.sub_account_id) => Ok(role),
        _ => Err(invalid(field, "That Role does not exist here.").into()),
    }
}

pub async fn refuse_only_owner(db: &Db, user: &Row) -> Result<(), Error> {
    let owners = rows(
        db,
        "SELECT r.user_id FROM account_user_roles r JOIN users u ON u.account_id = r.account_id AND u.id = r.user_id
     WHERE r.account_id = tenancy.account_id() AND r.built_in = 'owner' AND u.deactivated_at IS NULL",
        &[],
    )
    .await?;
    let id = user.string("id");
    if owners.iter().any(|o| o.string("user_id") == id) && owners.len() == 1 {
        return Err(invalid(
            "userId",
            format!("{} is the Account's only Owner, and an Account needs at least one Owner. Make another User an Owner first.", user.string("name")),
        )
        .into());
    }
    Ok(())
}

pub async fn refuse_wider_user(ctx: &Ctx, user_id: &str) -> Result<(), Error> {
    let Some(manager) = role_here(ctx).await? else { return Err(forbidden("Only a User with a Role here manages Users.", None).into()) };
    let db = db_of(ctx)?;
    let mut held = vec![role_of_user(db, ctx.tenant.sub_account_id.as_deref(), user_id).await?];
    if ctx.tenant.sub_account_id.is_some() {
        held.push(role_of_user(db, None, user_id).await?);
    }
    for role in held.iter().flatten() {
        if let Some(reason) = widening_reason(role, &manager) {
            return Err(forbidden(format!("You cannot change someone whose Role is wider than yours: {reason}."), None).into());
        }
    }
    Ok(())
}

pub fn log_user(ctx: &Ctx, kind: &str, user_id: &str, before: Option<Value>, after: Value, version_before: i64, version_after: i64) {
    let object = |value: Value| match value {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    ctx.activity.change(ChangeLine::new(kind, user_id, before.map(object), Some(object(after)), Some(version_before), version_after));
}

pub fn as_caller<T>(work: Result<T, Error>) -> Result<T, Error> {
    work.map_err(|error| match postgres_error(&error) {
        Some(pg) if pg.code == "42501" => forbidden(capitalised(&pg.message), None).into(),
        _ => error,
    })
}

pub async fn set_removed(db: &Db, user_id: &str, removed: bool) -> Result<(Option<i64>, i64), Error> {
    let row = as_caller(one(db, "SELECT removed_at, permission_version FROM staff_user_remove($1, $2)", &[Param::from(user_id), Param::from(removed)]).await)?;
    Ok((row.as_ref().and_then(|r| r.ms("removed_at")), number_of(row.as_ref(), "permission_version")))
}

pub async fn version_of(db: &Db, user_id: &str) -> Result<i64, Error> {
    Ok(number_of(user_row(db, user_id, false).await?.as_ref(), "permission_version"))
}

pub async fn lock_user_version(db: &Db, account_id: &str, id: &str) -> Result<Option<i64>, Error> {
    let row = one(db, "SELECT permission_version AS v FROM users WHERE account_id = $1 AND id = $2 FOR UPDATE", &[Param::from(account_id), Param::from(id)]).await?;
    Ok(row.map(|r| r.i64("v").unwrap_or(0)))
}

pub async fn assignment_in(db: &Db, sub_account_id: Option<&str>, user_id: &str) -> Result<Value, Error> {
    let row = match sub_account_id {
        None => one(db, "SELECT built_in, role_id FROM account_user_roles WHERE account_id = tenancy.account_id() AND user_id = $1", &[Param::from(user_id)]).await?,
        Some(sub) => {
            one(
                db,
                "SELECT built_in, role_id FROM sub_account_user_roles WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND user_id = $2",
                &[Param::from(sub), Param::from(user_id)],
            )
            .await?
        }
    };
    Ok(match row {
        None => Value::Null,
        Some(row) => json!({ "subAccountId": sub_account_id, "builtIn": row.value("built_in"), "roleId": row.value("role_id") }),
    })
}

pub async fn reach_of(db: &Db, user_id: &str) -> Result<Value, Error> {
    let user = user_row(db, user_id, false).await?;
    let reach = user.as_ref().map(|u| u.string("reach"));
    match reach.as_deref() {
        None | Some("none") => return Ok(json!({ "none": true })),
        Some("all") => return Ok(json!({ "all": true })),
        _ => {}
    }
    let chosen = rows(db, "SELECT sub_account_id AS id FROM user_reach WHERE account_id = tenancy.account_id() AND user_id = $1 ORDER BY sub_account_id", &[Param::from(user_id)]).await?;
    Ok(json!({ "subAccountIds": chosen.iter().map(|r| r.string("id")).collect::<Vec<_>>() }))
}

pub async fn write_reach(db: &Db, user_id: &str, reach: &Value) -> Result<i64, Error> {
    let kind = if reach.get("all").is_some() {
        "all"
    } else if reach.get("none").is_some() {
        "none"
    } else {
        "chosen"
    };
    let mut ids: Vec<String> = Vec::new();
    if let Some(given) = reach.get("subAccountIds").and_then(Value::as_array) {
        for id in given.iter().filter_map(Value::as_str) {
            if !ids.iter().any(|seen| seen == id) {
                ids.push(id.to_owned());
            }
        }
    }
    let row = as_caller(one(db, "SELECT staff_user_reach($1, $2, $3::uuid[]) AS v", &[Param::from(user_id), Param::from(kind), Param::array(&ids)]).await)?;
    Ok(number_of(row.as_ref(), "v"))
}

pub struct Names {
    pub first_name: Value,
    pub last_name: Value,
    pub name: Value,
    pub version: i64,
}

pub async fn write_names(db: &Db, user_id: &str, first_name: Option<&str>, last_name: Option<&str>) -> Result<Names, Error> {
    let found = one(db, "SELECT o_first, o_last, o_name, o_version FROM platform_user_names_set($1, $2, $3)", &[Param::from(user_id), Param::from(first_name), Param::from(last_name)]).await;
    match found {
        Ok(Some(row)) => Ok(Names { first_name: row.value("o_first"), last_name: row.value("o_last"), name: row.value("o_name"), version: row.i64("o_version").unwrap_or(0) }),
        Ok(None) => Err(not_found().into()),
        Err(error) => Err(match postgres_error(&error) {
            Some(pg) if pg.code == "42501" => forbidden(capitalised(&pg.message), None).into(),
            Some(pg) if pg.code == "22023" => invalid("firstName", capitalised(&pg.message)).into(),
            Some(pg) if pg.code == "P0002" => not_found().into(),
            _ => error,
        }),
    }
}

pub async fn lock_name_version(db: &Db, account_id: &str, id: &str) -> Result<Option<i64>, Error> {
    let row = one(db, "SELECT name_version AS v FROM users WHERE account_id = $1 AND id = $2 FOR UPDATE", &[Param::from(account_id), Param::from(id)]).await?;
    Ok(row.map(|r| r.i64("v").unwrap_or(0)))
}

pub async fn may_change_user(ctx: &Ctx, user_id: &str) -> Result<(), Error> {
    if acting_user(&ctx.tenant).as_deref() == Some(user_id) {
        return Ok(());
    }
    if !manages_staff(ctx).await? {
        return Err(forbidden("You may change only your own profile; changing another User's needs manage settings in Users.", None).into());
    }
    let user = managed_user(ctx, user_id, false).await?;
    let Some(here) = ctx.tenant.sub_account_id.clone() else { return Ok(()) };
    refuse_wider_user(ctx, user_id).await?;
    let account_role = match acting_user(&ctx.tenant) {
        None => None,
        Some(me) => role_of_user(db_of(ctx)?, None, &me).await?,
    };
    let elsewhere = one(
        db_of(ctx)?,
        "SELECT 1 FROM user_reach WHERE account_id = tenancy.account_id() AND user_id = $1 AND sub_account_id <> $2",
        &[Param::from(user_id), Param::from(here.as_str())],
    )
    .await?;
    if elsewhere.is_some() && !account_role.is_some_and(|role| allows(&role, "users", RoleAction::ManageSettings)) {
        return Err(forbidden(
            format!("{} works in other Sub-accounts too, so only they or the Account's Owners and Admins change their name and phone.", user.string("name")),
            None,
        )
        .into());
    }
    Ok(())
}

pub fn same_hash(given: &str, kept: Option<&str>) -> bool {
    kept.is_some_and(|kept| given.len() == kept.len() && given.bytes().zip(kept.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0)
}

pub fn invitation_out(object: &PlatformObject, now: i64) -> Value {
    let status = object.get("status");
    let expired = object.text("status") == Some("waiting") && object.text("expiresAt").and_then(date_parse).is_some_and(|at| at <= now);
    let mut out = Map::new();
    out.insert("id".into(), json!(object.id));
    let copy = |key: &str, out: &mut Map<String, Value>| {
        if let Some(value) = object.get(key) {
            out.insert(key.into(), value.clone());
        }
    };
    copy("email", &mut out);
    out.insert("subAccountId".into(), object.sub_account_id.clone().map_or(Value::Null, Value::String));
    copy("role", &mut out);
    copy("reach", &mut out);
    copy("brandId", &mut out);
    if expired {
        out.insert("status".into(), json!("expired"));
    } else if let Some(status) = status {
        out.insert("status".into(), status.clone());
    }
    copy("expiresAt", &mut out);
    Value::Object(out)
}

pub fn invitation_status(shown: &Value) -> Option<&str> {
    shown.get("status").and_then(Value::as_str)
}
