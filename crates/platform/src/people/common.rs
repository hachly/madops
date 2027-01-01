// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashSet};

use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, NeedsPerson};
use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::kit::postgres_error;
use madops_base::permission::RoleRef;
use madops_base::record::{CallReach, Place, acting_user, call_reach_of, db_of, forbidden, invalid, not_found, one, rows};
use madops_base::roles::{INVITATION_REACHED, PERSON_REACHED, Role, allows, approval_reached, assign_role, find_role, reaches_user, role_of_user, widening_reason};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ROLE_ACTIONS, RoleAction, SensitiveKind, Tool};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::preferences::manages_staff;
use crate::auth::company::decide_made_by;
use crate::sign_in::given_by_copy;
use crate::store::PlatformObject;
use crate::util::{capitalised, db_now, derived_id, id, instant, migrator, platform_of, role_here};

pub const INVITATION: &str = "invitation";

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
        ("beyondReach", z::boolean().describe("Whether it names a Sub-account you do not reach: `reach` leaves that out, and you cannot cancel or replace it.")),
        ("brandId", id()),
        ("status", z::enumeration(&["waiting", "accepted", "cancelled", "expired"])),
        ("expiresAt", instant()),
        ("days", z::number().int().describe("How many days its link works for, from when it was sent.")),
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

fn modules(ctx: &Ctx) -> Result<BTreeSet<&'static str>, Error> {
    let asks = |tool: &Tool| tool.principals.contains(&PrincipalKind::User) && tool.nested_in.is_none() && !tool.any_role && !tool.caller_own;
    Ok(platform_of(ctx)?.catalogue().iter().filter(|tool| asks(tool)).map(|tool| tool.permission.module).collect())
}

fn rights_of(ctx: &Ctx, role: &Role) -> Result<Value, Error> {
    if let Some(rights) = &role.rights {
        return Ok(Value::Object(rights.iter().map(|(module, actions)| (module.clone(), json!(actions.iter().map(|a| a.as_str()).collect::<Vec<_>>()))).collect()));
    }
    let mut out = Map::new();
    for module in modules(ctx)? {
        let actions: Vec<&str> = ROLE_ACTIONS.iter().filter(|action| allows(role, module, **action)).map(|a| a.as_str()).collect();
        if !actions.is_empty() {
            out.insert(module.to_owned(), json!(actions));
        }
    }
    Ok(Value::Object(out))
}

pub fn built_in_id(built_in: &str) -> String {
    derived_id(&["built-in-role", built_in])
}

pub fn role_out(ctx: &Ctx, role: &Role) -> Result<Value, Error> {
    let id = role.id.clone().unwrap_or_else(|| built_in_id(role.built_in.map_or("user", |b| b.as_str())));
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("name".into(), json!(role.name));
    out.insert("builtIn".into(), role.built_in.map_or(Value::Null, |b| json!(b.as_str())));
    out.insert("rights".into(), rights_of(ctx, role)?);
    out.insert("onlyAssigned".into(), json!(role.only_assigned));
    out.insert("hiddenFields".into(), json!(role.hidden_fields));
    Ok(Value::Object(out))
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
        "SELECT u.id, u.email, u.name, u.reach, u.deactivated_at, u.moved_away_at, u.permission_version, {PERSON_REACHED} AS reached FROM users u WHERE u.account_id = tenancy.account_id() AND u.id = $1 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    one(db, &sql, &[Param::from(user_id)]).await
}

pub async fn managed_user(ctx: &Ctx, user_id: &str, lock: bool) -> Result<Row, Error> {
    let db = db_of(ctx)?;
    let Some(user) = user_row(db, user_id, lock).await?.filter(|user| user.bool("reached") == Some(true)) else { return Err(not_found().into()) };
    if ctx.tenant.sub_account_id.is_some()
        && one(db, "SELECT 1 FROM account_user_roles WHERE account_id = tenancy.account_id() AND user_id = $1", &[Param::from(user_id)]).await?.is_some()
    {
        return Err(forbidden(format!("{} is Account staff, so only the Account can change them.", user.string("name")), None).into());
    }
    Ok(user)
}

pub const REACHES_ALL_OF: &str = "permissions.caller_reaches_all_of";

const ASK: &str = "Ask an Owner or Admin who reaches every Sub-account.";

pub async fn reaches_all_of(ctx: &Ctx, user_id: &str) -> Result<bool, Error> {
    Ok(one(db_of(ctx)?, &format!("SELECT {REACHES_ALL_OF}($1) AS v"), &[Param::from(user_id)]).await?.and_then(|row| row.bool("v")) == Some(true))
}

pub async fn require_all_of(ctx: &Ctx, user_id: &str) -> Result<(), Error> {
    if reaches_all_of(ctx, user_id).await? {
        return Ok(());
    }
    Err(forbidden(
        match ctx.tenant.sub_account_id {
            Some(_) => "This person also works outside this Sub-account, so only the Account can change them or take them off it.".to_owned(),
            None => format!("You cannot change someone who works in a Sub-account you do not reach. {ASK}"),
        },
        None,
    )
    .into())
}

pub fn reach_ids(reach: &Value) -> HashSet<&str> {
    reach.get("subAccountIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect()
}

pub fn reach_has(reach: &Value, sub_account_id: &str) -> bool {
    reach.get("all").is_some() || reach_ids(reach).contains(sub_account_id)
}

async fn no_more_yet(ctx: &Ctx, user_id: &str) -> Result<Error, Error> {
    let name = user_row(db_of(ctx)?, user_id, false).await?.map(|user| user.string("name")).unwrap_or_default();
    Ok(forbidden(format!("{name} hasn't confirmed their email address yet. Once they do, you can give them more."), None).into())
}

pub async fn require_change_in_reach(ctx: &Ctx, user_id: &str, before: &Value, after: &Value) -> Result<(), Error> {
    if let Some(given) = given_by_copy(db_of(ctx)?, &ctx.tenant.account_id, user_id).await? {
        let given = &given["reach"];
        if given.get("all").is_none() && (after.get("all").is_some() || reach_ids(after).difference(&reach_ids(before)).any(|id| !reach_has(given, id))) {
            return Err(no_more_yet(ctx, user_id).await?);
        }
    }
    let mine = call_reach_of(ctx).await?;
    let within = match (before.get("all").is_some(), after.get("all").is_some()) {
        (true, false) => reaches_all_of(ctx, user_id).await?,
        (false, true) => mine.whole,
        _ => reach_ids(before).symmetric_difference(&reach_ids(after)).all(|id| mine.has(id)),
    };
    if within {
        return Ok(());
    }
    Err(forbidden(format!("This would add or take away a Sub-account you do not reach. {ASK}"), None).into())
}

const WHOSE: &str = "SELECT x.id, coalesce(o.user_id::text, o.data ->> 'sponsorId', (
         SELECT coalesce(l.after ->> 'userId', l.before ->> 'userId') FROM activity_log_lines l
          WHERE l.account_id = tenancy.account_id() AND l.record_id = x.id AND coalesce(l.after ->> 'userId', l.before ->> 'userId') IS NOT NULL LIMIT 1)) AS user_id
       FROM unnest($1::uuid[]) AS x(id) LEFT JOIN platform_objects o ON o.account_id = tenancy.account_id() AND o.id = x.id";

async fn ids_where(ctx: &Ctx, asked: &str, reached: &str, ids: &[String]) -> Result<HashSet<String>, Error> {
    let sql = format!("SELECT x.id FROM {asked} WHERE (SELECT tenancy.whole_account()) OR {reached}");
    Ok(rows(db_of(ctx)?, &sql, &[Param::array(ids)]).await?.iter().map(|row| row.string("id")).collect())
}

const ASKED: &str = "unnest($1::uuid[]) AS x(id)";

pub async fn owners_of(ctx: &Ctx, ids: &[String]) -> Result<Vec<(String, Option<String>)>, Error> {
    Ok(rows(db_of(ctx)?, WHOSE, &[Param::array(ids)]).await?.iter().map(|row| (row.string("id"), row.str("user_id"))).collect())
}

pub async fn people_in_reach(ctx: Ctx, ids: Vec<String>) -> Result<HashSet<String>, Error> {
    ids_where(&ctx, ASKED, &reaches_user("x.id::text"), &ids).await
}

pub async fn owners_in_reach(ctx: Ctx, ids: Vec<String>) -> Result<HashSet<String>, Error> {
    ids_where(&ctx, &format!("({WHOSE}) x"), &reaches_user("x.user_id"), &ids).await
}

pub async fn invitations_in_reach(ctx: Ctx, ids: Vec<String>) -> Result<HashSet<String>, Error> {
    ids_where(&ctx, ASKED, &format!("EXISTS (SELECT 1 FROM platform_objects o WHERE o.account_id = tenancy.account_id() AND o.id = x.id AND o.kind = '{INVITATION}' AND {INVITATION_REACHED})"), &ids).await
}

pub async fn approvals_in_reach(ctx: Ctx, ids: Vec<String>) -> Result<HashSet<String>, Error> {
    ids_where(&ctx, ASKED, &format!("EXISTS (SELECT 1 FROM approvals WHERE account_id = tenancy.account_id() AND approvals.id = x.id AND {})", approval_reached()), &ids).await
}

pub async fn person_in_reach(ctx: &Ctx, user_id: &str) -> Result<bool, Error> {
    Ok(!people_in_reach(ctx.clone(), vec![user_id.to_owned()]).await?.is_empty())
}

pub async fn require_invitation_in_reach(ctx: &Ctx, id: &str) -> Result<(), Error> {
    if invitations_in_reach(ctx.clone(), vec![id.to_owned()]).await?.is_empty() {
        return Err(not_found().into());
    }
    let named = one(db_of(ctx)?, "SELECT data -> 'reach' AS reach FROM platform_objects WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(id)]).await?;
    if beyond(&call_reach_of(ctx).await?, &named.map_or(Value::Null, |row| row.value("reach"))) {
        return Err(forbidden(format!("This invitation names a Sub-account you do not reach. {ASK}"), None).into());
    }
    Ok(())
}

pub fn beyond(mine: &CallReach, reach: &Value) -> bool {
    !mine.whole && (reach.get("all").is_some() || reach_ids(reach).into_iter().any(|id| !mine.has(id)))
}

pub fn reach_shown(mine: &CallReach, reach: Value) -> Value {
    if reach.get("subAccountIds").is_none() || !beyond(mine, &reach) {
        return reach;
    }
    json!({ "subAccountIds": reach["subAccountIds"].as_array().into_iter().flatten().filter(|id| id.as_str().is_some_and(|id| mine.has(id))).collect::<Vec<_>>() })
}

pub async fn reach_logged_as(ctx: Ctx, snapshot: Value) -> Result<Value, Error> {
    let hidden = snapshot.get("subAccountIds").is_some() && beyond(&call_reach_of(&ctx).await?, &snapshot);
    Ok(if hidden { Value::Null } else { snapshot })
}

pub async fn invitation_logged_as(ctx: Ctx, mut snapshot: Value) -> Result<Value, Error> {
    if let Some(reach) = snapshot.get_mut("reach") {
        *reach = reach_logged_as(ctx, reach.take()).await?;
    }
    Ok(snapshot)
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

pub struct Removal {
    pub at: Option<i64>,
    pub version_before: i64,
    pub version_after: i64,
    pub sign_ins: Vec<Value>,
}

pub async fn removed_by_account(ctx: &Ctx, user_ids: &[String]) -> Result<HashSet<String>, Error> {
    let platform = platform_of(ctx)?;
    let found = migrator(&platform)
        .await?
        .query(
            "SELECT u.id::text AS id FROM users u WHERE u.account_id = $1 AND u.id = ANY ($2::uuid[]) AND u.deactivated_at IS NOT NULL AND NOT coalesce((
               SELECT e.sub_account_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM account_user_roles r WHERE r.account_id = e.account_id AND r.user_id::text = coalesce(e.on_behalf_of, e.principal_id))
                 FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
                WHERE l.account_id = u.account_id AND l.record_id = u.id AND l.record_kind = 'platform.user' AND l.after ->> 'status' = 'removed'
                ORDER BY e.at DESC LIMIT 1), false)",
            &[Param::from(ctx.tenant.account_id.as_str()), Param::array(user_ids)],
        )
        .await?;
    Ok(found.iter().map(|row| row.string("id")).collect())
}

pub async fn acts_for_account(ctx: &Ctx) -> Result<bool, Error> {
    Ok(ctx.tenant.sub_account_id.is_none()
        || one(db_of(ctx)?, "SELECT 1 FROM account_user_roles WHERE account_id = tenancy.account_id() AND user_id = $1", &[Param::from(acting_user(&ctx.tenant))]).await?.is_some())
}

async fn refuse_removed_by_account(ctx: &Ctx, user_id: &str) -> Result<(), Error> {
    if acts_for_account(ctx).await? || removed_by_account(ctx, &[user_id.to_owned()]).await?.is_empty() {
        return Ok(());
    }
    let name = user_row(db_of(ctx)?, user_id, false).await?.map(|user| user.string("name")).unwrap_or_default();
    Err(forbidden(format!("The Account removed {name}, so only the Account can restore them."), None).into())
}

pub fn gives_an_admin(ctx: &Ctx, message: &str) -> Result<(), Error> {
    if ctx.approved || !ctx.not_by_a_person() {
        return Ok(());
    }
    Err(NeedsPerson { kind: SensitiveKind::KeysPermissionsPayments, message: message.to_owned(), count: None, cost: None, later: false }.into())
}

pub async fn set_removed(ctx: &Ctx, user_id: &str, removed: bool, asked: Option<&Value>) -> Result<Removal, Error> {
    let db = db_of(ctx)?;
    let sign_ins = if removed { decide_made_by(ctx, user_id, asked).await? } else { Vec::new() };
    if !removed {
        refuse_removed_by_account(ctx, user_id).await?;
        let sql = "SELECT 1 FROM (SELECT user_id, account_id, built_in FROM account_user_roles UNION ALL SELECT user_id, account_id, built_in FROM sub_account_user_roles) r
          WHERE r.account_id = $1 AND r.user_id = $2 AND r.built_in IN ('owner', 'admin') LIMIT 1";
        let found = migrator(&platform_of(ctx)?).await?.query(sql, &[Param::from(ctx.tenant.account_id.as_str()), Param::from(user_id)]).await?;
        if !found.is_empty() {
            gives_an_admin(ctx, "This brings an Admin back, so a person must approve it.")?;
        }
    }
    let version_before = version_of(db, user_id).await?;
    let row = as_caller(one(db, "SELECT removed_at, permission_version FROM staff_user_remove($1, $2)", &[Param::from(user_id), Param::from(removed)]).await)?;
    Ok(Removal { at: row.as_ref().and_then(|r| r.ms("removed_at")), version_before, version_after: number_of(row.as_ref(), "permission_version"), sign_ins })
}

pub struct RoleChange {
    pub version_before: i64,
    pub version_after: i64,
    pub sign_ins: Vec<Value>,
}

async fn wider_than(db: &Db, now: &Value, given: &Value) -> Result<bool, Error> {
    let of = |role: &Value| role["builtIn"].as_str().map_or_else(|| RoleRef::RoleId(role["roleId"].as_str().unwrap_or_default().to_owned()), |name| RoleRef::BuiltIn(name.to_owned()));
    let (now, given) = (find_role(db, &of(now)).await?, find_role(db, &of(given)).await?);
    Ok(!matches!((now, given), (Some(now), Some(given)) if widening_reason(&now, &given).is_none()))
}

pub async fn set_role(ctx: &Ctx, user_id: &str, role: Option<&RoleRef>, asked: &Value) -> Result<RoleChange, Error> {
    let db = db_of(ctx)?;
    let sub_account_id = ctx.tenant.sub_account_id.as_deref();
    let stops_owning = sub_account_id.is_none() && !matches!(role, Some(RoleRef::BuiltIn(name)) if name == "owner") && assignment_in(db, None, user_id).await?.get("builtIn") == Some(&json!("owner"));
    let sign_ins = if stops_owning { decide_made_by(ctx, user_id, Some(asked)).await? } else { Vec::new() };
    let version_before = version_of(db, user_id).await?;
    match role {
        Some(role) => assign_role(db, &ctx.tenant, user_id, role).await.map(|_| ())?,
        None => as_caller(db.query("SELECT staff_assignment_set($1, $2, NULL, NULL, true)", &[Param::from(user_id), Param::from(sub_account_id)]).await.map(|_| ()).map_err(Error::from))?,
    }
    if let Some(given) = given_by_copy(db, &ctx.tenant.account_id, user_id).await? {
        let now = assignment_in(db, sub_account_id, user_id).await?;
        let elsewhere = sub_account_id.is_none() && !given["subAccountId"].is_null();
        if !now.is_null() && (elsewhere || wider_than(db, &now, &given["role"]).await?) {
            return Err(no_more_yet(ctx, user_id).await?);
        }
    }
    Ok(RoleChange { version_before, version_after: version_of(db, user_id).await?, sign_ins })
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
    let Some(here) = ctx.tenant.sub_account_id.clone() else { return require_all_of(ctx, user_id).await };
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
    require_all_of(ctx, user_id).await
}

pub fn same_hash(given: &str, kept: Option<&str>) -> bool {
    kept.is_some_and(|kept| given.len() == kept.len() && given.bytes().zip(kept.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0)
}

pub fn days_of(ms: i64) -> i64 {
    ((ms + 43_200_000) / 86_400_000).max(1)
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
    let lasts = object.text("expiresAt").and_then(date_parse).zip(date_parse(&object.created_at)).map_or(7, |(ends, made)| days_of(ends - made));
    out.insert("days".into(), json!(lasts));
    Value::Object(out)
}

pub async fn invitations_seen(ctx: &Ctx, objects: &[PlatformObject]) -> Result<Vec<Value>, Error> {
    let (now, mine) = (db_now(ctx).await?, call_reach_of(ctx).await?);
    Ok(objects
        .iter()
        .map(|object| {
            let mut shown = invitation_out(object, now);
            let reach = shown["reach"].take();
            shown["beyondReach"] = json!(beyond(&mine, &reach));
            shown["reach"] = reach_shown(&mine, reach);
            shown
        })
        .collect())
}

pub async fn invitation_seen(ctx: &Ctx, object: &PlatformObject) -> Result<Value, Error> {
    Ok(invitations_seen(ctx, std::slice::from_ref(object)).await?.swap_remove(0))
}

pub fn invitation_status(shown: &Value) -> Option<&str> {
    shown.get("status").and_then(Value::as_str)
}
