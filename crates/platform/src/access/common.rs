// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::kit::{AppReach, AppReachRefused, put_app_reach, revoke_app_reach, right_in_words};
use madops_base::record::{acting_user, db_of, forbidden, not_found, one, rows};
use madops_base::roles::{Rights, Role, missing_rights, normalise_rights};
use madops_base::shared::email::normalise_email;
use madops_base::tool::RoleAction;
use madops_base::z;
use serde_json::{Map, Value};

use crate::store::PlatformObject;
use crate::util::{capitalised, id, instant, js_trim, may, scope_schema};

pub const GRANT: &str = "grant";
pub const KEY: &str = "key";
pub const DEVELOPER_APP: &str = "developer-app";
pub const APP: &str = "app";

pub fn address_key(address: &str) -> String {
    normalise_email(address).unwrap_or_else(|| js_trim(address).to_owned())
}

pub fn addresses_of(held: &Value) -> Vec<String> {
    let values = |list: Option<&Value>| -> Vec<Value> {
        match list {
            Some(Value::Array(items)) => items.iter().map(|v| if v.is_object() { v.get("value").cloned().unwrap_or(Value::Null) } else { v.clone() }).collect(),
            _ => Vec::new(),
        }
    };
    let mut all = vec![held.get("email").cloned().unwrap_or(Value::Null), held.get("phone").cloned().unwrap_or(Value::Null)];
    all.extend(values(held.get("emails")));
    all.extend(values(held.get("phones")));
    all.iter().filter_map(Value::as_str).filter(|v| !js_trim(v).is_empty()).map(address_key).collect()
}

pub fn currency() -> z::Schema {
    z::string().regex("^[A-Z]{3}$", None)
}

pub fn money() -> z::Schema {
    z::object([("amountMicros", z::number().int()), ("currency", currency())])
}

pub fn action() -> z::Schema {
    z::enumeration(&["view", "create", "edit", "delete", "export", "send", "publish", "refund", "manage-settings"])
}

pub const ACTIONS: [&str; 9] = ["view", "create", "edit", "delete", "export", "send", "publish", "refund", "manage-settings"];

pub fn rights() -> z::Schema {
    z::record(z::string(), z::array(action()))
}

pub const SENSITIVE_KINDS: [&str; 5] = ["bulk-export", "bulk-send", "bulk-delete", "permanent", "keys-permissions-payments"];

pub fn sensitive_kind() -> z::Schema {
    z::enumeration(&SENSITIVE_KINDS)
}

pub fn key_schema() -> z::Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("kind", z::enumeration(&["master", "scoped"])),
        ("subAccountIds", z::array(id()).nullable()),
        ("rights", rights().nullable()),
        ("sensitive", z::array(sensitive_kind())),
        ("lastFour", z::string().length(4)),
        ("apiVersion", z::string()),
        ("expiresAt", instant().nullable()),
        ("createdBy", id()),
        ("status", z::enumeration(&["active", "expired", "revoked", "stopped"])),
        ("heldSince", instant().nullable().optional()),
    ])
}

pub fn developer_app_fields() -> Vec<(&'static str, z::Schema)> {
    vec![
        ("id", id()),
        ("clientId", z::string()),
        ("name", z::string()),
        ("redirectUris", z::array(z::string())),
        ("scopes", z::array(scope_schema())),
        ("webhookUrl", z::string().nullable()),
        ("uninstallUrl", z::string().nullable()),
        ("installsOn", z::enumeration(&["sub-account", "account", "both"])),
        ("listing", z::enumeration(&["private", "in-review", "listed", "unlisted"])),
    ]
}

pub fn developer_app_schema() -> z::Schema {
    z::object(developer_app_fields())
}

pub fn developer_app_placed() -> z::Schema {
    let mut fields = developer_app_fields();
    fields.push(("subAccountId", id().nullable()));
    z::object(fields)
}

pub fn app_schema() -> z::Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("kind", z::enumeration(&["key", "oauth", "marketplace", "automation"])),
        ("developerAppId", id().nullable()),
        ("subAccountIds", z::array(id()).nullable()),
        ("installedBy", id()),
        ("cappedByRoleId", id().nullable()),
        ("scopes", z::array(scope_schema())),
        ("status", z::enumeration(&["active", "needs-approval", "uninstalled"])),
    ])
}

pub fn subscription_schema() -> z::Schema {
    z::object([
        ("id", id()),
        ("appId", id()),
        ("events", z::array(z::string())),
        ("url", z::string()),
        ("version", z::string()),
        ("status", z::enumeration(&["active", "failing"])),
    ])
}

pub async fn reachable(ctx: &Ctx) -> Result<Vec<String>, Error> {
    let found = rows(db_of(ctx)?, "SELECT id FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])", &[]).await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

pub async fn user_reaches_whole_account(ctx: &Ctx) -> Result<bool, Error> {
    let Some(user) = acting_user(&ctx.tenant) else { return Ok(false) };
    Ok(one(db_of(ctx)?, "SELECT 1 FROM users WHERE account_id = tenancy.account_id() AND id = $1 AND reach = 'all'", &[user.into()]).await?.is_some())
}

pub async fn reach_of_new(ctx: &Ctx, named: Option<Vec<String>>) -> Result<Option<Vec<String>>, Error> {
    let reach = reachable(ctx).await?;
    if let Some(named) = named {
        if named.iter().any(|id| !reach.contains(id)) {
            return Err(not_found().into());
        }
        return Ok(Some(named));
    }
    if let Some(sub) = &ctx.tenant.sub_account_id {
        return Ok(Some(vec![sub.clone()]));
    }
    Ok(if user_reaches_whole_account(ctx).await? { None } else { Some(reach) })
}

fn reach_refused(found: Result<(), AppReachRefused>) -> Result<(), Error> {
    match found {
        Ok(()) => Ok(()),
        Err(AppReachRefused(message)) => Err(forbidden(capitalised(&message), None).into()),
    }
}

pub async fn hold_reach(ctx: &Ctx, app_id: &str, sub_account_ids: Option<&[String]>) -> Result<(), Error> {
    let reach = AppReach { app_id: app_id.to_owned(), sub_account_ids: sub_account_ids.map(<[String]>::to_vec) };
    reach_refused(put_app_reach(db_of(ctx)?, &reach).await?)
}

pub async fn revoke_reach(ctx: &Ctx, app_id: &str) -> Result<(), Error> {
    reach_refused(revoke_app_reach(db_of(ctx)?, app_id).await?)
}

pub fn rights_entries(rights: &Map<String, Value>) -> Vec<(String, Vec<String>)> {
    rights
        .iter()
        .map(|(module, actions)| (module.clone(), actions.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()))
        .collect()
}

pub fn normalised(rights: &Map<String, Value>) -> Result<Rights, Error> {
    normalise_rights(rights_entries(rights)).map_err(|error| Error::other(error.0))
}

pub fn refuse_beyond(role: Option<&Role>, rights: &Map<String, Value>, what: &str) -> Result<(), Error> {
    let Some(role) = role else { return Err(forbidden(format!("Only a User with a Role here may give {what}."), None).into()) };
    let missing = missing_rights(role, &normalised(rights)?);
    if !missing.is_empty() {
        let words: Vec<String> = missing.iter().map(|m| right_in_words(&m.module, m.action.as_str())).collect();
        return Err(forbidden(format!("You may not give {what} beyond your own Role: {}.", words.join(", ")), None).into());
    }
    Ok(())
}

pub fn capped_by(role: Option<&Role>, ctx: &Ctx) -> [(&'static str, Value); 3] {
    [
        ("cappedByRoleId", role.and_then(|r| r.id.clone()).map_or(Value::Null, Value::String)),
        ("cappedByBuiltIn", role.and_then(|r| r.built_in).map_or(Value::Null, |b| Value::String(b.as_str().to_owned()))),
        ("approvedIn", Value::String(ctx.tenant.account_id.clone())),
    ]
}

pub fn put_all(map: &mut Map<String, Value>, entries: impl IntoIterator<Item = (&'static str, Value)>) {
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
}

pub fn expired_at(data: &Value, now: i64) -> bool {
    data.get("status").and_then(Value::as_str) == Some("active")
        && data.get("expiresAt").is_some_and(|at| !at.is_null() && at.as_str().and_then(date_parse).is_some_and(|ms| ms <= now))
}

pub fn key_out(k: &PlatformObject, now: i64) -> Value {
    let data = &k.data;
    let get = |name: &str| data.get(name);
    let mut out = Map::new();
    out.insert("id".into(), Value::String(k.id.clone()));
    for name in ["name", "kind", "subAccountIds", "rights", "sensitive", "lastFour", "apiVersion", "expiresAt", "createdBy"] {
        if let Some(value) = get(name) {
            out.insert(name.into(), value.clone());
        }
    }
    if expired_at(data, now) {
        out.insert("status".into(), Value::String("expired".into()));
    } else if let Some(status) = get("status") {
        out.insert("status".into(), status.clone());
    }
    out.insert("heldSince".into(), get("heldSince").cloned().unwrap_or(Value::Null));
    Value::Object(out)
}

pub async fn is_admin_here(ctx: &Ctx) -> Result<bool, Error> {
    may(ctx, "users", RoleAction::ManageSettings).await
}

pub fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    value.and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

pub fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    items.into_iter().collect::<madops_base::indexmap::IndexSet<_>>().into_iter().collect()
}
