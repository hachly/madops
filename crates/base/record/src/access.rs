// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashSet};

use indexmap::IndexMap;
use madops_base_core::context::{CheckFor, CheckedFor, Ctx};
use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::permission::Rights;
use madops_base_core::tenant::{PrincipalKind, TenantContext};
use madops_base_core::tool::RoleAction;
use madops_base_core::visibility::RecordVisibility;
use madops_base_core::words::{lacks_right, right_in_words};
use madops_base_roles::{Assignment, BuiltInRole, Role, allows, built_in_role, can_see_record, visibility_of};
use serde_json::Value;

use crate::kinds::resolve_kind;
use crate::util::{Place, acting_user, db_of, forbidden, invalid, not_found, one, rows, text};

pub struct UserAccess {
    pub role: Role,
    pub visibility: RecordVisibility,
}

impl UserAccess {
    pub fn may(&self, module: &str, action: RoleAction) -> bool {
        allows(&self.role, module, action)
    }
}

pub async fn user_access(db: &Db, place: &Place, user_id: &str) -> Result<Option<UserAccess>, Error> {
    if !user_in_sub_account(db, place, user_id).await?.ok {
        return Ok(None);
    }
    let standing = one(db, "SELECT tenancy.sub_account_live($2::uuid, $1::uuid) AS live", &[text(&place.sub_account_id), text(&place.account_id)]).await?;
    if standing.and_then(|r| r.bool("live")) != Some(true) {
        return Ok(None);
    }
    let Some(role) = role_of(db, place, user_id).await? else { return Ok(None) };
    let seen = visibility_of(&role, Some(user_id.to_owned()));
    let visibility = RecordVisibility {
        viewer_id: Some(user_id.to_owned()),
        only_assigned: seen.only_assigned,
        hidden_fields: seen.hidden_fields.clone(),
        modules_off: None,
        record_ids: None,
        sub_accounts: None,
    };
    Ok(Some(UserAccess { role, visibility }))
}

pub async fn role_of(db: &Db, place: &Place, user_id: &str) -> Result<Option<Role>, Error> {
    let row = one(
        db,
        "SELECT a.built_in, r.rights, r.only_assigned, r.hidden_fields, r.deleted_at
       FROM sub_account_user_roles a LEFT JOIN roles r ON r.account_id = a.account_id AND r.id = a.role_id
       WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.user_id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(user_id)],
    )
    .await?;
    let row = match row {
        Some(row) => Some(row),
        None => account_role_row(db, &place.account_id, user_id).await?,
    };
    Ok(role_from(row.as_ref()))
}

async fn account_role_row(db: &Db, account_id: &str, user_id: &str) -> Result<Option<Row>, Error> {
    one(
        db,
        "SELECT a.built_in, r.rights, r.only_assigned, r.hidden_fields, r.deleted_at
     FROM account_user_roles a LEFT JOIN roles r ON r.account_id = a.account_id AND r.id = a.role_id
     WHERE a.account_id = $1 AND a.user_id = $2",
        &[text(account_id), text(user_id)],
    )
    .await
}

pub async fn account_role_allows(db: &Db, tenant: &TenantContext, module: &str, action: RoleAction) -> Result<bool, Error> {
    let Some(user_id) = acting_user(tenant) else { return Ok(false) };
    let role = role_from(account_role_row(db, &tenant.account_id, &user_id).await?.as_ref());
    Ok(role.is_some_and(|role| allows(&role, module, action)))
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn role_from(row: Option<&Row>) -> Option<Role> {
    let row = row?;
    if let Some(built_in) = row.str("built_in").and_then(|b| BuiltInRole::parse(&b)) {
        return Some(built_in_role(built_in));
    }
    let entries = strings(&row.value("rights"))?;
    if !row.value("deleted_at").is_null() {
        return None;
    }
    let mut rights = Rights::new();
    for entry in entries {
        let (module, action) = match entry.rfind(':') {
            Some(at) => (entry[..at].to_owned(), entry[at + 1..].to_owned()),
            None => (entry[..entry.len().saturating_sub(1)].to_owned(), entry.clone()),
        };
        let list = rights.entry(module).or_default();
        if let Some(action) = RoleAction::parse(&action) {
            list.push(action);
        }
    }
    Some(Role {
        id: None,
        built_in: None,
        name: String::new(),
        sub_account_id: None,
        rights: Some(rights),
        only_assigned: row.bool("only_assigned").unwrap_or(false),
        hidden_fields: strings(&row.value("hidden_fields")).unwrap_or_default(),
        version: 1,
        deleted: false,
    })
}

pub async fn may_do(ctx: &Ctx, place: &Place, module: &str, action: RoleAction) -> Result<bool, Error> {
    if ctx.tenant.sub_account_id.as_deref() == Some(place.sub_account_id.as_str()) {
        return ctx.services.may_do(module, action).await;
    }
    if ctx.tenant.principal.kind == PrincipalKind::App {
        let checked = ctx
            .services
            .check_for(CheckFor { permission: Some((module.to_owned(), action)), sub_account_id: Some(Some(place.sub_account_id.clone())), ..Default::default() })
            .await?;
        return Ok(matches!(checked, CheckedFor::Allow(_)));
    }
    role_allows(db_of(ctx)?, place, &ctx.tenant, module, action).await
}

pub async fn may_do_all(ctx: &Ctx, place: &Place, rights: &[(String, RoleAction)]) -> Result<Vec<bool>, Error> {
    if rights.is_empty() {
        return Ok(Vec::new());
    }
    let same = ctx.tenant.sub_account_id.as_deref() == Some(place.sub_account_id.as_str());
    if same {
        return ctx.services.may_do_all(rights).await;
    }
    if ctx.tenant.principal.kind == PrincipalKind::User {
        let role = match acting_user(&ctx.tenant) {
            None => None,
            Some(user) => role_of(db_of(ctx)?, place, &user).await?,
        };
        return Ok(rights.iter().map(|(module, action)| role.as_ref().is_some_and(|role| allows(role, module, *action))).collect());
    }
    let mut out = Vec::new();
    for (module, action) in rights {
        out.push(may_do(ctx, place, module, *action).await?);
    }
    Ok(out)
}

pub async fn may_do_in(ctx: &Ctx, places: &[Place], module: &str, action: RoleAction) -> Result<BTreeSet<String>, Error> {
    let mut out = BTreeSet::new();
    let mut others: Vec<Place> = Vec::new();
    for place in places {
        if ctx.tenant.sub_account_id.as_deref() == Some(place.sub_account_id.as_str()) || ctx.tenant.principal.kind == PrincipalKind::App {
            if may_do(ctx, place, module, action).await? {
                out.insert(place.sub_account_id.clone());
            }
        } else {
            others.push(place.clone());
        }
    }
    out.extend(roles_allow_in(db_of(ctx)?, &others, &ctx.tenant, module, action).await?);
    Ok(out)
}

fn is_workflow(tenant: &TenantContext) -> bool {
    matches!(tenant.principal.kind, PrincipalKind::Workflow | PrincipalKind::WorkflowAiStep)
}

fn workflow_id(tenant: &TenantContext) -> String {
    tenant.principal.id.split('/').next().unwrap_or("").to_owned()
}

pub async fn roles_allow_in(db: &Db, places: &[Place], tenant: &TenantContext, module: &str, action: RoleAction) -> Result<BTreeSet<String>, Error> {
    let mut out = BTreeSet::new();
    if places.is_empty() {
        return Ok(out);
    }
    if is_workflow(tenant) {
        let (role, _) = workflow_role(db, &tenant.account_id, &workflow_id(tenant)).await?;
        if role.is_some_and(|role| allows(&role, module, action)) {
            out.extend(places.iter().map(|p| p.sub_account_id.clone()));
        }
        return Ok(out);
    }
    let Some(user_id) = acting_user(tenant) else { return Ok(out) };
    let mut by_account: IndexMap<String, Vec<Place>> = IndexMap::new();
    for place in places {
        by_account.entry(place.account_id.clone()).or_default().push(place.clone());
    }
    for (account_id, list) in by_account {
        let ids: Vec<String> = list.iter().map(|p| p.sub_account_id.clone()).collect();
        let own = rows(
            db,
            "SELECT a.sub_account_id, a.built_in, r.rights, r.only_assigned, r.hidden_fields, r.deleted_at
       FROM sub_account_user_roles a LEFT JOIN roles r ON r.account_id = a.account_id AND r.id = a.role_id
       WHERE a.sub_account_id = ANY ($1::uuid[]) AND a.account_id = $2 AND a.user_id = $3",
            &[Param::array(&ids), text(&account_id), text(&user_id)],
        )
        .await?;
        let found: IndexMap<String, Option<Role>> = own.iter().map(|row| (row.string("sub_account_id"), role_from(Some(row)))).collect();
        let distinct: HashSet<&String> = ids.iter().collect();
        let account_role = if found.len() < distinct.len() { role_from(account_role_row(db, &account_id, &user_id).await?.as_ref()) } else { None };
        for place in &list {
            let role = match found.get(&place.sub_account_id) {
                Some(role) => role.as_ref(),
                None => account_role.as_ref(),
            };
            if role.is_some_and(|role| allows(role, module, action)) {
                out.insert(place.sub_account_id.clone());
            }
        }
    }
    Ok(out)
}

pub async fn role_allows(db: &Db, place: &Place, tenant: &TenantContext, module: &str, action: RoleAction) -> Result<bool, Error> {
    if is_workflow(tenant) {
        let (role, _) = workflow_role(db, &tenant.account_id, &workflow_id(tenant)).await?;
        return Ok(role.is_some_and(|role| allows(&role, module, action)));
    }
    let Some(user_id) = acting_user(tenant) else { return Ok(false) };
    Ok(role_of(db, place, &user_id).await?.is_some_and(|role| allows(&role, module, action)))
}

async fn workflow_role(db: &Db, account_id: &str, workflow_id: &str) -> Result<(Option<Role>, Option<String>), Error> {
    let found = one(
        db,
        "SELECT publisher_role, publisher_user_id FROM engine.workflow_version WHERE account_id = $1 AND workflow_id = $2 ORDER BY version DESC LIMIT 1",
        &[text(account_id), text(workflow_id)],
    )
    .await?;
    let reference = found.as_ref().map(|r| r.value("publisher_role")).filter(|v| crate::helpers::truthy(v));
    let publisher = found.as_ref().and_then(|r| r.str("publisher_user_id"));
    let Some(reference) = reference else { return Ok((None, publisher)) };
    if let Some(built_in) = reference.get("builtIn").and_then(Value::as_str).and_then(BuiltInRole::parse) {
        return Ok((Some(built_in_role(built_in)), publisher));
    }
    let Some(role_id) = reference.get("roleId").and_then(Value::as_str) else { return Ok((None, publisher)) };
    let row = one(db, "SELECT NULL::text AS built_in, rights, only_assigned, hidden_fields, deleted_at FROM roles WHERE account_id = $1 AND id = $2", &[text(account_id), text(role_id)]).await?;
    Ok((role_from(row.as_ref()), publisher))
}

pub async fn holds_owner_role(db: &Db, tenant: &TenantContext, sub_account_id: Option<&str>) -> Result<bool, Error> {
    let Some(user_id) = acting_user(tenant) else { return Ok(false) };
    let row = match sub_account_id {
        None => one(db, "SELECT 1 FROM account_user_roles WHERE account_id = $1 AND user_id = $2 AND built_in = 'owner'", &[text(&tenant.account_id), text(&user_id)]).await?,
        Some(sub) => {
            one(
                db,
                "SELECT 1 FROM sub_account_user_roles WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3 AND built_in = 'owner'",
                &[text(sub), text(&tenant.account_id), text(&user_id)],
            )
            .await?
        }
    };
    Ok(row.is_some())
}

pub async fn require_kind_right(ctx: &Ctx, place: &Place, kind: &str, action: RoleAction, own_module: Option<&str>, own_action: Option<RoleAction>) -> Result<(), Error> {
    let own_module = own_module.unwrap_or("contacts");
    let own_action = own_action.unwrap_or(action);
    let module = resolve_kind(db_of(ctx)?, place, kind).await?.module.clone();
    if module == own_module && action == own_action {
        return Ok(());
    }
    if !may_do(ctx, place, &module, action).await? {
        return Err(forbidden(format!("Your Role does not allow you to {}.", right_in_words(&module, action.as_str())), None).into());
    }
    Ok(())
}

pub async fn require_right(ctx: &Ctx, place: &Place, module: &str, action: RoleAction, what: &str) -> Result<(), Error> {
    let may = if ctx.tenant.sub_account_id.as_deref() == Some(place.sub_account_id.as_str()) {
        ctx.services.may_take(module, action).await?
    } else {
        may_do(ctx, place, module, action).await?
    };
    if !may {
        return Err(forbidden(lacks_right(module, action.as_str(), what), None).into());
    }
    ctx.activity.needed(module, action, Some(place.sub_account_id.clone()));
    Ok(())
}

pub async fn is_admin(ctx: &Ctx, place: &Place, module: Option<&str>) -> Result<bool, Error> {
    may_do(ctx, place, module.unwrap_or("contacts"), RoleAction::ManageSettings).await
}

pub struct UserInSubAccount {
    pub ok: bool,
    pub name: String,
}

pub async fn user_in_sub_account(db: &Db, place: &Place, user_id: &str) -> Result<UserInSubAccount, Error> {
    let row = one(
        db,
        "SELECT u.name, u.reach, u.deactivated_at,
            EXISTS (SELECT 1 FROM user_reach r WHERE r.sub_account_id = $1 AND r.account_id = u.account_id AND r.user_id = u.id) AS reaches
     FROM users u WHERE u.account_id = $2 AND u.id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(user_id)],
    )
    .await?;
    let Some(row) = row else { return Ok(UserInSubAccount { ok: false, name: "that User".into() }) };
    let reach = row.string("reach");
    let ok = row.value("deactivated_at").is_null() && (reach == "all" || (reach == "chosen" && row.bool("reaches") == Some(true)));
    Ok(UserInSubAccount { ok, name: row.string("name") })
}

pub async fn users_by_email(db: &Db, place: &Place, emails: &[String]) -> Result<IndexMap<String, String>, Error> {
    let mut wanted: Vec<String> = Vec::new();
    for email in emails {
        let e = madops_base_shared::js::to_lower(madops_base_shared::js::trim(email));
        if !e.is_empty() && !wanted.contains(&e) {
            wanted.push(e);
        }
    }
    let mut out = IndexMap::new();
    if wanted.is_empty() {
        return Ok(out);
    }
    let found = rows(
        db,
        "SELECT u.id, lower(u.email) AS email FROM users u
      WHERE u.account_id = $2 AND u.deactivated_at IS NULL AND lower(u.email) = ANY ($3::text[])
        AND (u.reach = 'all' OR (u.reach = 'chosen' AND EXISTS (SELECT 1 FROM user_reach r WHERE r.sub_account_id = $1 AND r.account_id = u.account_id AND r.user_id = u.id)))
      ORDER BY u.id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&wanted)],
    )
    .await?;
    for row in found {
        let email = row.string("email");
        if !out.contains_key(&email) {
            out.insert(email, row.string("id"));
        }
    }
    Ok(out)
}

pub async fn require_staff(db: &Db, place: &Place, user_id: &str, path: &str) -> Result<String, Error> {
    let user = user_in_sub_account(db, place, user_id).await?;
    if !user.ok {
        return Err(invalid(path, format!("{} cannot work in this Sub-account.", user.name)).into());
    }
    Ok(user.name)
}

pub async fn user_sees_record(db: &Db, place: &Place, user_id: &str, owner_id: Option<&str>, follower_ids: &[String]) -> Result<bool, Error> {
    let Some(role) = role_of(db, place, user_id).await? else { return Ok(false) };
    if !role.only_assigned {
        return Ok(true);
    }
    Ok(owner_id == Some(user_id) || follower_ids.iter().any(|f| f == user_id))
}

pub type SeesRecord = Box<dyn Fn(Option<&str>, &[String]) -> bool + Send + Sync>;

pub async fn workflow_sees(db: &Db, account_id: &str, workflow_id: &str) -> Result<SeesRecord, Error> {
    let (role, publisher) = workflow_role(db, account_id, workflow_id).await?;
    let Some(role) = role else { return Ok(Box::new(|_, _| true)) };
    let visibility = visibility_of(&role, publisher);
    Ok(Box::new(move |owner_id, follower_ids| {
        can_see_record(&visibility, &Assignment { owner_ids: owner_id.map(|o| vec![o.to_owned()]).unwrap_or_default(), follower_ids: follower_ids.to_vec() })
    }))
}

pub fn owner_of(tenant: &TenantContext) -> Result<String, Error> {
    acting_user(tenant).ok_or_else(|| forbidden("Only a User, or an agent acting for one, keeps smart lists.", None).into())
}

pub fn default_owner(ctx: &Ctx) -> Option<String> {
    if ctx.visibility.only_assigned { ctx.visibility.viewer_id.clone() } else { None }
}

pub async fn require_own_brand(ctx: &Ctx, brand_id: &Value) -> Result<(), Error> {
    let (Some(sub), Value::String(brand)) = (&ctx.tenant.sub_account_id, brand_id) else { return Ok(()) };
    let own = one(db_of(ctx)?, "SELECT brand_id FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = $1", &[text(sub)]).await?;
    if own.and_then(|r| r.str("brand_id")).as_deref() != Some(brand.as_str()) {
        return Err(not_found().into());
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallReach {
    pub whole: bool,
    ids: HashSet<String>,
}

impl CallReach {
    pub fn has(&self, sub_account_id: &str) -> bool {
        self.whole || self.ids.contains(sub_account_id)
    }
}

pub async fn call_reach(db: &Db) -> Result<CallReach, Error> {
    let whole = one(db, "SELECT tenancy.whole_account() AS whole", &[]).await?.and_then(|r| r.bool("whole")) == Some(true);
    if whole {
        return Ok(CallReach { whole, ids: HashSet::new() });
    }
    let ids = one(db, "SELECT tenancy.sub_account_ids()::text[] AS ids", &[]).await?.and_then(|r| strings(&r.value("ids"))).unwrap_or_default();
    Ok(CallReach { whole, ids: ids.into_iter().collect() })
}

pub async fn call_reach_of(ctx: &Ctx) -> Result<CallReach, Error> {
    call_reach(db_of(ctx)?).await
}
