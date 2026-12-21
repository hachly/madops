// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base_core::db::{Database, Db, Param, Row, TxOptions};
use madops_base_core::error::{Error, ToolError};
use madops_base_core::ids::new_id;
use madops_base_core::params;
use madops_base_core::permission::RoleRef;
use madops_base_core::tenant::{TenantContext, acting_user_of};
use madops_base_shared::js;
use madops_base_shared::never_hidden;
use serde_json::Value;

use crate::rights::{
    BUILT_IN_ROLES, BuiltInRole, RangeError, Rights, Role, RoleShape, built_in_role, normalise_field_keys, normalise_rights, rights_as_text,
    rights_from_rows, rights_to_rows, widening_reason,
};

const COLUMNS: &str = "id, sub_account_id, name, rights, only_assigned, hidden_fields, version, deleted_at";

fn strings(value: Value) -> Option<Vec<String>> {
    match value {
        Value::Array(items) => Some(
            items
                .into_iter()
                .map(|v| match v {
                    Value::String(s) => s,
                    other => other.to_string(),
                })
                .collect(),
        ),
        _ => None,
    }
}

fn range(error: RangeError) -> Error {
    Error::other(error.0)
}

fn number(text: &str) -> i64 {
    text.trim().parse::<i64>().unwrap_or_else(|_| text.trim().parse::<f64>().map_or(0, |f| f as i64))
}

struct RoleRow {
    id: String,
    sub_account_id: Option<String>,
    name: String,
    rights: Vec<String>,
    only_assigned: bool,
    hidden_fields: Vec<String>,
    version: String,
    deleted: bool,
}

fn role_row(row: &Row) -> RoleRow {
    RoleRow {
        id: row.string("id"),
        sub_account_id: row.str("sub_account_id"),
        name: row.string("name"),
        rights: strings(row.value("rights")).unwrap_or_default(),
        only_assigned: row.bool("only_assigned") == Some(true),
        hidden_fields: strings(row.value("hidden_fields")).unwrap_or_default(),
        version: row.string("version"),
        deleted: !row.value("deleted_at").is_null(),
    }
}

fn to_role(row: RoleRow) -> Result<Role, Error> {
    Ok(Role {
        id: Some(row.id),
        built_in: None,
        name: row.name,
        sub_account_id: row.sub_account_id,
        rights: Some(rights_from_rows(&row.rights).map_err(range)?),
        only_assigned: row.only_assigned,
        hidden_fields: row.hidden_fields,
        version: number(&row.version),
        deleted: row.deleted,
    })
}

fn json_texts<A: AsRef<str>>(values: &[A]) -> Param {
    Param::json(&Value::Array(values.iter().map(|v| Value::String(v.as_ref().to_owned())).collect()))
}

fn invalid(message: impl Into<String>, field: Option<&str>) -> Error {
    let message = message.into();
    let error = ToolError::invalid(message.clone());
    match field {
        Some(path) => error.with_field(path, message).into(),
        None => error.into(),
    }
}

fn not_found() -> Error {
    ToolError::not_found("Not found.").into()
}

fn forbidden(message: impl Into<String>) -> Error {
    ToolError::forbidden(message).into()
}

fn refuse_never_hidden(keys: Option<&[String]>) -> Result<(), Error> {
    for key in keys.unwrap_or_default() {
        if let Some(why) = never_hidden(key) {
            return Err(invalid(format!("\"{key}\" is {why}. Leave it out of hiddenFields."), Some("hiddenFields")));
        }
    }
    Ok(())
}

pub async fn find_role(db: &Db, role: &RoleRef) -> Result<Option<Role>, Error> {
    let id = match role {
        RoleRef::BuiltIn(built_in) => return Ok(BuiltInRole::parse(built_in).map(built_in_role)),
        RoleRef::RoleId(id) => id,
    };
    let row = db.query_opt(&format!("SELECT {COLUMNS} FROM roles WHERE id = $1::uuid"), params![id.as_str()]).await?;
    row.map(|r| to_role(role_row(&r))).transpose()
}

pub async fn list_roles(db: &Db, ctx: &TenantContext) -> Result<Vec<Role>, Error> {
    let rows = db
        .query(
            &format!(
                "SELECT {COLUMNS} FROM roles
        WHERE deleted_at IS NULL AND (sub_account_id IS NULL OR sub_account_id = $1::uuid)
        ORDER BY lower(name), id"
            ),
            params![ctx.sub_account_id.clone()],
        )
        .await?;
    let mut out: Vec<Role> = BUILT_IN_ROLES.iter().map(|b| built_in_role(*b)).collect();
    for row in &rows {
        out.push(to_role(role_row(row))?);
    }
    Ok(out)
}

pub async fn role_of_user(db: &Db, sub_account_id: Option<&str>, user_id: &str) -> Result<Option<Role>, Error> {
    let mut assignment: Option<Row> = None;
    if let Some(sub) = sub_account_id {
        assignment = db
            .query_opt(
                "SELECT built_in, role_id FROM sub_account_user_roles WHERE sub_account_id = $1::uuid AND user_id = $2::uuid",
                params![sub, user_id],
            )
            .await?;
    }
    if assignment.is_none() {
        assignment = db.query_opt("SELECT built_in, role_id FROM account_user_roles WHERE user_id = $1::uuid", params![user_id]).await?;
    }
    let Some(assignment) = assignment else { return Ok(None) };
    if let Some(built_in) = assignment.str("built_in").as_deref().and_then(BuiltInRole::parse) {
        return Ok(Some(built_in_role(built_in)));
    }
    let Some(role_id) = assignment.str("role_id") else { return Ok(None) };
    let role = find_role(db, &RoleRef::RoleId(role_id)).await?;
    Ok(role.filter(|r| !r.deleted))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suspension {
    Unpaid,
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaceStanding {
    pub name: String,
    pub paused: bool,
    pub deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    pub account_name: String,
    pub closed: bool,
    pub suspended: Option<Suspension>,
    pub account_staff: bool,
    pub account_owner: bool,
    pub sub_account: Option<PlaceStanding>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserAccess {
    pub version: Option<i64>,
    pub role: Option<Role>,
    pub standing: Option<Standing>,
}

fn suspension_of(value: Option<String>) -> Option<Suspension> {
    match value.as_deref() {
        Some("unpaid") => Some(Suspension::Unpaid),
        Some("ended") => Some(Suspension::Ended),
        _ => None,
    }
}

fn sub_standing(row: &Row) -> Option<PlaceStanding> {
    row.str("sub_name").map(|name| PlaceStanding {
        name,
        paused: row.bool("sub_paused") == Some(true),
        deleted: row.bool("sub_deleted") == Some(true),
    })
}

const ACCESS_COLUMNS: &str = "u.permission_version::text AS permission_version, a.assigned::boolean AS assigned, a.built_in::text AS built_in,
              r.id::uuid AS id, r.sub_account_id::uuid AS sub_account_id, r.name::text AS name, r.rights::text[] AS rights,
              r.only_assigned::boolean AS only_assigned, r.hidden_fields::text[] AS hidden_fields, r.version::text AS version,
              r.deleted_at::timestamptz AS deleted_at,
              acc.name::text AS account_name, (acc.closed_at IS NOT NULL)::boolean AS account_closed, acc.suspended_for::text AS account_suspended,
              (ar.user_id IS NOT NULL)::boolean AS account_staff, (ar.built_in IS NOT DISTINCT FROM 'owner')::boolean AS account_owner,
              s.name::text AS sub_name, (s.paused_at IS NOT NULL)::boolean AS sub_paused, (s.deleted_at IS NOT NULL)::boolean AS sub_deleted";

pub async fn user_access_in(db: &Db, sub_account_id: Option<&str>, user_id: &str) -> Result<UserAccess, Error> {
    let sql = format!(
        "SELECT {ACCESS_COLUMNS}
       FROM (SELECT 1) AS one
       LEFT JOIN users u ON u.id = $2::uuid AND u.deactivated_at IS NULL
       LEFT JOIN LATERAL (
         SELECT true AS assigned, x.built_in, x.role_id FROM (
           SELECT built_in, role_id, 0 AS rank FROM sub_account_user_roles WHERE $1::uuid IS NOT NULL AND sub_account_id = $1::uuid AND user_id = $2::uuid
           UNION ALL
           SELECT built_in, role_id, 1 AS rank FROM account_user_roles WHERE user_id = $2::uuid
         ) x ORDER BY x.rank LIMIT 1
       ) a ON true
       LEFT JOIN roles r ON r.id = a.role_id
       LEFT JOIN accounts acc ON acc.id = tenancy.account_id()
       LEFT JOIN account_user_roles ar ON ar.user_id = $2::uuid
       LEFT JOIN sub_accounts s ON $1::uuid IS NOT NULL AND s.id = $1::uuid"
    );
    let rows = db.query(&sql, params![sub_account_id, user_id]).await?;
    access_of(rows.first())
}

pub async fn user_access_across_in(db: &Db, sub_account_ids: &[String], user_id: &str) -> Result<Vec<(String, UserAccess)>, Error> {
    if sub_account_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut ids: Vec<String> = Vec::new();
    for id in sub_account_ids {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let sql = format!(
        "SELECT ids.id::text AS place, {ACCESS_COLUMNS}
       FROM unnest($1::uuid[]) AS ids(id)
       LEFT JOIN users u ON u.id = $2::uuid AND u.deactivated_at IS NULL
       LEFT JOIN LATERAL (
         SELECT true AS assigned, x.built_in, x.role_id FROM (
           SELECT built_in, role_id, 0 AS rank FROM sub_account_user_roles WHERE sub_account_id = ids.id AND user_id = $2::uuid
           UNION ALL
           SELECT built_in, role_id, 1 AS rank FROM account_user_roles WHERE user_id = $2::uuid
         ) x ORDER BY x.rank LIMIT 1
       ) a ON true
       LEFT JOIN roles r ON r.id = a.role_id AND (r.sub_account_id IS NULL OR r.sub_account_id = ids.id)
       LEFT JOIN accounts acc ON acc.id = tenancy.account_id()
       LEFT JOIN account_user_roles ar ON ar.user_id = $2::uuid
       LEFT JOIN sub_accounts s ON s.id = ids.id"
    );
    let rows = db.query(&sql, params![&ids, user_id]).await?;
    let mut out: Vec<(String, UserAccess)> = Vec::new();
    for row in &rows {
        let place = row.string("place");
        let access = access_of(Some(row))?;
        match out.iter_mut().find(|(p, _)| *p == place) {
            Some(slot) => slot.1 = access,
            None => out.push((place, access)),
        }
    }
    Ok(out)
}

fn access_of(row: Option<&Row>) -> Result<UserAccess, Error> {
    let Some(row) = row else { return Ok(UserAccess { version: None, role: None, standing: None }) };
    let version = row.str("permission_version").map(|v| number(&v));
    let standing = row.str("account_name").map(|account_name| {
        let account_staff = row.bool("account_staff") == Some(true);
        Standing {
            account_name,
            closed: row.bool("account_closed") == Some(true),
            suspended: suspension_of(row.str("account_suspended")),
            account_staff,
            account_owner: row.bool("account_owner") == Some(true) && account_staff,
            sub_account: sub_standing(row),
        }
    });
    if row.bool("assigned") != Some(true) {
        return Ok(UserAccess { version, role: None, standing });
    }
    if let Some(built_in) = row.str("built_in").as_deref().and_then(BuiltInRole::parse) {
        return Ok(UserAccess { version, role: Some(built_in_role(built_in)), standing });
    }
    let (Some(id), Some(name), Some(rights), Some(only_assigned), Some(hidden_fields), Some(role_version)) = (
        row.str("id"),
        row.str("name"),
        strings(row.value("rights")),
        row.bool("only_assigned"),
        strings(row.value("hidden_fields")),
        row.str("version"),
    ) else {
        return Ok(UserAccess { version, role: None, standing });
    };
    let role = to_role(RoleRow {
        id,
        sub_account_id: row.str("sub_account_id"),
        name,
        rights,
        only_assigned,
        hidden_fields,
        version: role_version,
        deleted: !row.value("deleted_at").is_null(),
    })?;
    Ok(UserAccess { version, role: if role.deleted { None } else { Some(role) }, standing })
}

pub async fn place_standing_in(db: &Db, sub_account_id: Option<&str>) -> Result<Option<Standing>, Error> {
    let row = db
        .query_opt(
            "SELECT acc.name::text AS account_name, (acc.closed_at IS NOT NULL)::boolean AS account_closed, acc.suspended_for::text AS account_suspended,
              s.name::text AS sub_name, (s.paused_at IS NOT NULL)::boolean AS sub_paused, (s.deleted_at IS NOT NULL)::boolean AS sub_deleted
       FROM (SELECT 1) AS one
       LEFT JOIN accounts acc ON acc.id = tenancy.account_id()
       LEFT JOIN sub_accounts s ON $1::uuid IS NOT NULL AND s.id = $1::uuid",
            params![sub_account_id],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let Some(account_name) = row.str("account_name") else { return Ok(None) };
    Ok(Some(Standing {
        account_name,
        closed: row.bool("account_closed") == Some(true),
        suspended: suspension_of(row.str("account_suspended")),
        account_staff: false,
        account_owner: false,
        sub_account: sub_standing(&row),
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountKind {
    Agency,
    SingleBusiness,
}

pub async fn account_kind_in(db: &Db) -> Result<Option<AccountKind>, Error> {
    let row = db.query_opt("SELECT kind::text AS kind FROM accounts WHERE id = tenancy.account_id()", params![]).await?;
    Ok(match row.and_then(|r| r.str("kind")).as_deref() {
        Some("agency") => Some(AccountKind::Agency),
        Some("single-business") => Some(AccountKind::SingleBusiness),
        _ => None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reach {
    pub names: Vec<String>,
    pub more: bool,
}

pub async fn reachable_names_in(db: &Db, limit: usize) -> Result<Reach, Error> {
    let rows = db
        .query(
            "SELECT name::text AS name FROM sub_accounts WHERE deleted_at IS NULL ORDER BY lower(name), id LIMIT $1::int",
            params![limit + 1],
        )
        .await?;
    Ok(Reach { names: rows.iter().take(limit).map(|r| r.string("name")).collect(), more: rows.len() > limit })
}

pub async fn user_reaches_in(db: &Db, user_id: &str, sub_account_id: &str) -> Result<bool, Error> {
    let row = db
        .query_opt(
            "SELECT EXISTS (SELECT 1 FROM users u WHERE u.id = $1::uuid AND u.deactivated_at IS NULL
              AND (u.reach = 'all' OR (u.reach = 'chosen' AND EXISTS (SELECT 1 FROM user_reach r WHERE r.user_id = u.id AND r.sub_account_id = $2::uuid))))::boolean AS reaches",
            params![user_id, sub_account_id],
        )
        .await?;
    Ok(row.and_then(|r| r.bool("reaches")) == Some(true))
}

pub async fn records_touched_in(db: &Db, ids: &[String]) -> Result<Vec<String>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = db.query("SELECT t::text AS id FROM permissions.records_touched($1::uuid[]) t", params![ids]).await?;
    Ok(rows.iter().map(|r| r.string("id")).collect())
}

pub async fn linked_custom_records_in(db: &Db, ids: &[String], named: &[String]) -> Result<Vec<String>, Error> {
    if ids.is_empty() || named.is_empty() {
        return Ok(Vec::new());
    }
    let rows = db
        .query("SELECT t::text AS id FROM permissions.linked_custom_records($1::uuid[], $2::uuid[]) t", params![ids, named])
        .await?;
    let mut out: Vec<String> = Vec::new();
    for id in rows.iter().map(|r| r.string("id")) {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

pub async fn find_role_in(db: &Db, role: &RoleRef) -> Result<Option<Role>, Error> {
    let id = match role {
        RoleRef::BuiltIn(built_in) => return Ok(BuiltInRole::parse(built_in).map(built_in_role)),
        RoleRef::RoleId(id) => id,
    };
    let row = db
        .query_opt(
            "SELECT id::uuid AS id, sub_account_id::uuid AS sub_account_id, name::text AS name, rights::text[] AS rights,
             only_assigned::boolean AS only_assigned, hidden_fields::text[] AS hidden_fields, version::text AS version,
             deleted_at::timestamptz AS deleted_at
           FROM roles WHERE id = $1::uuid",
            params![id.as_str()],
        )
        .await?;
    row.map(|r| to_role(role_row(&r))).transpose()
}

pub async fn permission_version_of(db: &Db, user_id: &str) -> Result<Option<i64>, Error> {
    let row = db
        .query_opt("SELECT permission_version FROM users WHERE id = $1::uuid AND deactivated_at IS NULL", params![user_id])
        .await?;
    Ok(row.map(|r| number(&r.string("permission_version"))))
}

pub fn acting_user_id(ctx: &TenantContext) -> Option<String> {
    acting_user_of(&ctx.principal).map(str::to_owned)
}

async fn manager_role(db: &Db, ctx: &TenantContext) -> Result<Role, Error> {
    let role = match acting_user_id(ctx) {
        Some(user_id) => role_of_user(db, ctx.sub_account_id.as_deref(), &user_id).await?,
        None => None,
    };
    role.ok_or_else(|| forbidden("Only a User with a Role here, or an agent acting for one, manages Roles."))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoleInput {
    pub name: String,
    pub rights: BTreeMap<String, Vec<String>>,
    pub only_assigned: Option<bool>,
    pub hidden_fields: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RolePatch {
    pub name: Option<String>,
    pub rights: Option<BTreeMap<String, Vec<String>>>,
    pub only_assigned: Option<bool>,
    pub hidden_fields: Option<Vec<String>>,
}

struct CleanRole {
    name: String,
    rights: Rights,
    only_assigned: bool,
    hidden_fields: Vec<String>,
}

impl<'a> From<&'a CleanRole> for RoleShape<'a> {
    fn from(role: &'a CleanRole) -> Self {
        Self { built_in: None, rights: Some(&role.rights), only_assigned: role.only_assigned, hidden_fields: &role.hidden_fields }
    }
}

fn clean(input: &RoleInput) -> Result<CleanRole, Error> {
    let name = js::trim(&input.name).to_owned();
    let length = js::len16(&name);
    if length == 0 || length > 80 {
        return Err(invalid("A Role needs a name of 1 to 80 characters.", Some("name")));
    }
    let lower = name.to_lowercase();
    if BUILT_IN_ROLES.iter().any(|b| b.name().to_lowercase() == lower) {
        return Err(invalid(format!("\"{name}\" is the name of a built-in Role. Choose another name."), Some("name")));
    }
    let rights = normalise_rights(input.rights.iter().map(|(k, v)| (k.as_str(), v.iter().map(String::as_str)))).map_err(|e| invalid(e.0, None))?;
    let hidden_fields = normalise_field_keys(input.hidden_fields.as_deref().unwrap_or_default()).map_err(|e| invalid(e.0, None))?;
    Ok(CleanRole { name, rights, only_assigned: input.only_assigned.unwrap_or(false), hidden_fields })
}

async fn refuse_name_clash(db: &Db, ctx: &TenantContext, name: &str, except: Option<&str>) -> Result<(), Error> {
    let row = db
        .query_opt(
            "SELECT name FROM roles
        WHERE deleted_at IS NULL AND lower(btrim(name)) = lower($1)
          AND (sub_account_id IS NULL OR sub_account_id = $2::uuid)
          AND id IS DISTINCT FROM $3::uuid
        LIMIT 1",
            params![name, ctx.sub_account_id.clone(), except],
        )
        .await?;
    match row {
        Some(row) => Err(invalid(format!("A Role named \"{}\" already exists. Choose another name.", row.string("name")), Some("name"))),
        None => Ok(()),
    }
}

fn refuse_wider(role: &CleanRole, manager: &Role) -> Result<(), Error> {
    match widening_reason(role, manager) {
        Some(reason) => Err(forbidden(format!("A Role cannot allow more than its maker may do: {reason}."))),
        None => Ok(()),
    }
}

fn refuse_wider_as_it_stands(role: &Role, manager: &Role) -> Result<(), Error> {
    match widening_reason(role, manager) {
        Some(reason) => Err(forbidden(format!("You cannot change a Role wider than yours: {reason}."))),
        None => Ok(()),
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn refused_as_forbidden(error: Error) -> Error {
    match &error {
        Error::Db(db) if db.code() == Some("42501") => forbidden(format!("{}.", capitalised(db.message()))),
        _ => error,
    }
}

fn saving(error: Error, name: &str) -> Error {
    let error = refused_as_forbidden(error);
    if error.pg_code() == Some("23505") {
        return invalid(format!("A Role named \"{name}\" already exists. Choose another name."), Some("name"));
    }
    error
}

async fn put_role(db: &Db, sql: &str, values: &[Param]) -> Result<Role, Error> {
    let rows = db.query(sql, values).await?;
    let row = rows.first().ok_or_else(|| Error::other("staff_role_put returned no row"))?;
    to_role(role_row(row))
}

fn put_sql() -> String {
    format!(
        "SELECT {COLUMNS} FROM staff_role_put($1::uuid, $2, ARRAY(SELECT jsonb_array_elements_text($3::jsonb)),
                                                $4, ARRAY(SELECT jsonb_array_elements_text($5::jsonb)), false)"
    )
}

pub async fn create_role(db: &Db, ctx: &TenantContext, input: &RoleInput) -> Result<Role, Error> {
    refuse_never_hidden(input.hidden_fields.as_deref())?;
    let role = clean(input)?;
    refuse_wider(&role, &manager_role(db, ctx).await?)?;
    refuse_name_clash(db, ctx, &role.name, None).await?;
    let values = [
        Param::from(new_id()),
        Param::from(role.name.as_str()),
        json_texts(&rights_to_rows(&role.rights)),
        Param::from(role.only_assigned),
        json_texts(&role.hidden_fields),
    ];
    put_role(db, &put_sql(), &values).await.map_err(|e| saving(e, &role.name))
}

async fn own_role(db: &Db, ctx: &TenantContext, role_id: &str, deleted: bool) -> Result<Role, Error> {
    let role = find_role(db, &RoleRef::RoleId(role_id.to_owned())).await?;
    let Some(role) = role.filter(|r| r.deleted == deleted) else { return Err(not_found()) };
    if role.sub_account_id != ctx.sub_account_id {
        if role.sub_account_id.is_none() {
            return Err(forbidden(format!("\"{}\" is an Account Role; change it in Account scope.", role.name)));
        }
        return Err(not_found());
    }
    Ok(role)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleChange {
    pub before: Role,
    pub after: Role,
}

pub async fn update_role(db: &Db, ctx: &TenantContext, role_id: &str, patch: &RolePatch) -> Result<RoleChange, Error> {
    let before = own_role(db, ctx, role_id, false).await?;
    refuse_never_hidden(patch.hidden_fields.as_deref())?;
    let next = clean(&RoleInput {
        name: patch.name.clone().unwrap_or_else(|| before.name.clone()),
        rights: patch.rights.clone().unwrap_or_else(|| before.rights.as_ref().map(rights_as_text).unwrap_or_default()),
        only_assigned: Some(patch.only_assigned.unwrap_or(before.only_assigned)),
        hidden_fields: Some(patch.hidden_fields.clone().unwrap_or_else(|| before.hidden_fields.clone())),
    })?;
    let manager = manager_role(db, ctx).await?;
    refuse_wider_as_it_stands(&before, &manager)?;
    refuse_wider(&next, &manager)?;
    if next.name.to_lowercase() != before.name.to_lowercase() {
        refuse_name_clash(db, ctx, &next.name, Some(role_id)).await?;
    }
    let values = [
        Param::from(role_id),
        Param::from(next.name.as_str()),
        json_texts(&rights_to_rows(&next.rights)),
        Param::from(next.only_assigned),
        json_texts(&next.hidden_fields),
    ];
    let after = put_role(db, &put_sql(), &values).await.map_err(|e| saving(e, &next.name))?;
    Ok(RoleChange { before, after })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleHolder {
    pub id: String,
    pub name: String,
}

pub async fn role_holders(db: &Db, role_id: &str) -> Result<Vec<RoleHolder>, Error> {
    let rows = db
        .query("SELECT id, name FROM users WHERE id IN (SELECT permissions.role_holders($1::uuid)) ORDER BY name, id", params![role_id])
        .await?;
    Ok(rows.iter().map(|r| RoleHolder { id: r.string("id"), name: r.string("name") }).collect())
}

pub async fn delete_role(db: &Db, ctx: &TenantContext, role_id: &str) -> Result<Role, Error> {
    let role = own_role(db, ctx, role_id, false).await?;
    refuse_wider_as_it_stands(&role, &manager_role(db, ctx).await?)?;
    let holders = role_holders(db, role_id).await?;
    if !holders.is_empty() {
        let names: Vec<&str> = holders.iter().map(|h| h.name.as_str()).collect();
        return Err(invalid(
            format!("\"{}\" is held by {}, so it cannot be deleted. Give them another Role first.", role.name, names.join(", ")),
            None,
        ));
    }
    put_role(db, &format!("SELECT {COLUMNS} FROM staff_role_put($1::uuid, NULL, NULL, NULL, NULL, true)"), params![role_id])
        .await
        .map_err(refused_as_forbidden)
}

pub async fn restore_role(db: &Db, ctx: &TenantContext, role_id: &str) -> Result<Role, Error> {
    let role = own_role(db, ctx, role_id, true).await?;
    let shape = CleanRole {
        name: role.name.clone(),
        rights: role.rights.clone().unwrap_or_default(),
        only_assigned: role.only_assigned,
        hidden_fields: role.hidden_fields.clone(),
    };
    refuse_wider(&shape, &manager_role(db, ctx).await?)?;
    refuse_name_clash(db, ctx, &role.name, Some(role_id)).await?;
    put_role(db, &format!("SELECT {COLUMNS} FROM staff_role_put($1::uuid, NULL, NULL, NULL, NULL, false)"), params![role_id])
        .await
        .map_err(|e| saving(e, &role.name))
}

async fn refuse_wider_target(db: &Db, ctx: &TenantContext, manager: &Role, user_id: &str) -> Result<(), Error> {
    let mut held = vec![role_of_user(db, ctx.sub_account_id.as_deref(), user_id).await?];
    if ctx.sub_account_id.is_some() {
        held.push(role_of_user(db, None, user_id).await?);
    }
    for role in held.iter().flatten() {
        if let Some(reason) = widening_reason(role, manager) {
            return Err(forbidden(format!("You cannot change the Role of someone whose Role is wider than yours: {reason}.")));
        }
    }
    Ok(())
}

async fn refuse_leaving_no_owner(db: &Db, ctx: &TenantContext, user_id: &str, next: Option<&Role>) -> Result<(), Error> {
    if ctx.sub_account_id.is_some() || next.is_some_and(|r| r.built_in == Some(BuiltInRole::Owner)) {
        return Ok(());
    }
    let row = db
        .query_opt(
            "SELECT EXISTS (SELECT 1 FROM account_user_roles WHERE user_id = $1::uuid AND built_in = 'owner') AS is_owner,
               (SELECT count(*) FROM account_user_roles r JOIN users u ON u.account_id = r.account_id AND u.id = r.user_id
                WHERE r.built_in = 'owner' AND r.user_id <> $2::uuid AND u.deactivated_at IS NULL) AS others",
            params![user_id, user_id],
        )
        .await?;
    if let Some(row) = row {
        if row.bool("is_owner") == Some(true) && number(&row.string("others")) == 0 {
            return Err(invalid("An Account always keeps at least one Owner. Make another User an Owner first.", Some("role")));
        }
    }
    Ok(())
}

pub async fn assign_role(db: &Db, ctx: &TenantContext, user_id: &str, role_ref: &RoleRef) -> Result<Role, Error> {
    let role = find_role(db, role_ref).await?;
    let Some(role) = role.filter(|r| !r.deleted && (r.sub_account_id.is_none() || r.sub_account_id == ctx.sub_account_id)) else {
        return Err(invalid("That Role does not exist here.", Some("role")));
    };
    let manager = manager_role(db, ctx).await?;
    if let Some(reason) = widening_reason(&role, &manager) {
        return Err(forbidden(format!("You cannot give a Role wider than your own: {reason}.")));
    }
    refuse_wider_target(db, ctx, &manager, user_id).await?;
    refuse_leaving_no_owner(db, ctx, user_id, Some(&role)).await?;
    let (built_in, role_id) = match role_ref {
        RoleRef::BuiltIn(b) => (Some(b.as_str()), None),
        RoleRef::RoleId(id) => (None, Some(id.as_str())),
    };
    let set = db
        .query(
            "SELECT staff_assignment_set($1::uuid, $2::uuid, $3, $4::uuid, false)",
            params![user_id, ctx.sub_account_id.clone(), built_in, role_id],
        )
        .await;
    match set.map_err(|e| refused_as_forbidden(e.into())) {
        Ok(_) => Ok(role),
        Err(error) if error.pg_code() == Some("23503") => Err(not_found()),
        Err(error) => Err(error),
    }
}

pub async fn unassign_role(db: &Db, ctx: &TenantContext, user_id: &str) -> Result<(), Error> {
    refuse_wider_target(db, ctx, &manager_role(db, ctx).await?, user_id).await?;
    refuse_leaving_no_owner(db, ctx, user_id, None).await?;
    db.query("SELECT staff_assignment_set($1::uuid, $2::uuid, NULL, NULL, true)", params![user_id, ctx.sub_account_id.clone()])
        .await
        .map_err(|e| refused_as_forbidden(e.into()))?;
    Ok(())
}

#[derive(Clone)]
pub struct RoleStore {
    database: Database,
}

pub fn create_role_store(database: Database) -> RoleStore {
    RoleStore { database }
}

impl RoleStore {
    async fn within<T, F, Fut>(&self, ctx: &TenantContext, work: F) -> Result<T, Error>
    where
        F: FnOnce(Db) -> Fut,
        Fut: Future<Output = Result<T, Error>>,
    {
        self.database.with_tenant(ctx, &TxOptions::default(), work).await
    }

    pub async fn list(&self, ctx: &TenantContext) -> Result<Vec<Role>, Error> {
        self.within(ctx, |db| async move { list_roles(&db, ctx).await }).await
    }

    pub async fn create(&self, ctx: &TenantContext, input: &RoleInput) -> Result<Role, Error> {
        self.within(ctx, |db| async move { create_role(&db, ctx, input).await }).await
    }

    pub async fn update(&self, ctx: &TenantContext, role_id: &str, patch: &RolePatch) -> Result<RoleChange, Error> {
        self.within(ctx, |db| async move { update_role(&db, ctx, role_id, patch).await }).await
    }

    pub async fn delete(&self, ctx: &TenantContext, role_id: &str) -> Result<Role, Error> {
        self.within(ctx, |db| async move { delete_role(&db, ctx, role_id).await }).await
    }

    pub async fn restore(&self, ctx: &TenantContext, role_id: &str) -> Result<Role, Error> {
        self.within(ctx, |db| async move { restore_role(&db, ctx, role_id).await }).await
    }

    pub async fn assign(&self, ctx: &TenantContext, user_id: &str, role: &RoleRef) -> Result<Role, Error> {
        self.within(ctx, |db| async move { assign_role(&db, ctx, user_id, role).await }).await
    }

    pub async fn unassign(&self, ctx: &TenantContext, user_id: &str) -> Result<(), Error> {
        self.within(ctx, |db| async move { unassign_role(&db, ctx, user_id).await }).await
    }

    pub async fn role_of(&self, ctx: &TenantContext, user_id: &str) -> Result<Option<Role>, Error> {
        self.within(ctx, |db| async move { role_of_user(&db, ctx.sub_account_id.as_deref(), user_id).await }).await
    }
}
