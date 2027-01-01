// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::identity::crypto::{random_b64url, sha256_hex};
use madops_base::json::JsonObject;
use madops_base::permission::RoleRef;
use madops_base::record::{acting_user, db_of, forbidden, one};
use madops_base::roles::{BuiltInRole, Role, allows, built_in_role, find_role, role_of_user};
use madops_base::tenant::{PrincipalKind, TenantContext, plan_signup};
use madops_base::tool::{ActionClass, CopyRule, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule};
use madops_base::z;
use serde_json::{Map, Value};

pub const STAFF: [PrincipalKind; 6] =
    [PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App];
pub const PEOPLE: [PrincipalKind; 1] = [PrincipalKind::User];

pub const UNDO_TOOL: &str = "activity-log.undo";
pub const EXAMPLE_ID: &str = "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b";
pub const PASSWORD_RESET: &str = "password-reset";
pub const INVITATION_LINK: &str = "invitation";
pub const COPIED_LINK: &str = "invitation-copied";

const UNSET_UNDO: &str = "\u{0}unset";

pub fn not_copied() -> CopyRule {
    CopyRule::not_applicable("Access, trust and account data, not setup.")
}

pub fn setup_copied() -> CopyRule {
    CopyRule { snapshots: "copy", shared_items: "link", reason: None }
}

pub fn id() -> z::Schema {
    z::uuid()
}

pub fn scope_schema() -> z::Schema {
    z::string().regex("^[a-z][a-z0-9-]{0,62}\\.[a-z-]+$", None)
}

pub fn instant() -> z::Schema {
    z::bounded_offset_instant()
}

pub fn defaults() -> Tool {
    Tool { scope: ToolScope::Either, principals: STAFF.to_vec(), copy: not_copied(), undo: UndoRule::none(UNSET_UNDO), ..Tool::default() }
}

pub fn platform_tool(mut tool: Tool) -> Tool {
    if matches!(tool.undo, UndoRule::None { none, .. } if none == UNSET_UNDO) {
        tool.undo = match tool.action_class {
            ActionClass::Reversible => UndoRule::by(UNDO_TOOL),
            ActionClass::Read => UndoRule::none("Reads change nothing."),
            ActionClass::Irreversible => UndoRule::none("It acts at once and cannot be taken back."),
            ActionClass::Compensatable => UndoRule::none("Correct it with a new action."),
        };
    }
    tool
}

struct Here(Platform);

pub fn keep_platform(platform: &Platform) {
    platform.seams.put(Arc::new(Here(platform.clone())));
}

pub fn platform_of(ctx: &Ctx) -> Result<Platform, Error> {
    ctx.services.seams().find::<Here>().map(|here| here.0.clone()).ok_or_else(|| Error::other("The platform module is not composed here."))
}

pub async fn migrator(platform: &Platform) -> Result<Db, Error> {
    Ok(Db::each_query(&platform.database.migrator))
}

pub fn uuid_shaped(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 36 && b.iter().enumerate().all(|(i, c)| if [8, 13, 18, 23].contains(&i) { *c == b'-' } else { c.is_ascii_hexdigit() })
}

pub fn value_uuid_shaped(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|text| uuid_shaped(text))
}

pub fn require_user(tenant: &TenantContext) -> Result<String, ToolError> {
    acting_user(tenant).ok_or_else(|| forbidden("Only a User, or an agent acting for one, does this.", None))
}

pub async fn request_host(ctx: &Ctx) -> Result<Option<String>, Error> {
    let found = one(db_of(ctx)?, "SELECT current_setting('mados.request_host', true) AS host", &[]).await?;
    Ok(found.and_then(|r| r.str("host")).filter(|h| !h.is_empty()))
}

pub async fn role_here(ctx: &Ctx) -> Result<Option<Role>, Error> {
    role_of(ctx, acting_user(&ctx.tenant).as_deref()).await
}

pub async fn role_of(ctx: &Ctx, user_id: Option<&str>) -> Result<Option<Role>, Error> {
    let db = db_of(ctx)?;
    match user_id {
        None if ctx.tenant.sub_account_id.is_some() && plan_signup(&ctx.tenant.principal).is_some() => Ok(Some(built_in_role(BuiltInRole::Owner))),
        None => {
            let Some(held) = one(db, "SELECT built_in, role_id::text AS role_id FROM tenancy.caller_role()", &[]).await? else { return Ok(None) };
            if let Some(built_in) = held.str("built_in") {
                return Ok(BuiltInRole::parse(&built_in).map(built_in_role));
            }
            match held.str("role_id") {
                Some(role_id) => find_role(db, &RoleRef::RoleId(role_id)).await,
                None => Ok(None),
            }
        }
        Some(user) => role_of_user(db, ctx.tenant.sub_account_id.as_deref(), user).await,
    }
}

pub async fn may(ctx: &Ctx, module: &str, action: RoleAction) -> Result<bool, Error> {
    Ok(role_here(ctx).await?.is_some_and(|role| allows(&role, module, action)))
}

pub async fn require_owner(ctx: &Ctx) -> Result<Role, Error> {
    match role_here(ctx).await? {
        Some(role) if role.built_in == Some(BuiltInRole::Owner) => Ok(role),
        _ => Err(forbidden("Only an Owner may do this.", None).into()),
    }
}

pub fn secret(prefix: &str) -> String {
    format!("{prefix}_{}", random_b64url(32))
}

pub async fn db_now(ctx: &Ctx) -> Result<i64, Error> {
    let found = one(db_of(ctx)?, "SELECT (extract(epoch FROM now()) * 1000)::bigint::text AS ms", &[]).await?;
    Ok(found.and_then(|r| r.str("ms")).and_then(|ms| ms.parse().ok()).unwrap_or(i64::MIN))
}

pub fn hash(text: &str) -> String {
    sha256_hex(text)
}

pub fn derived_id(parts: &[&str]) -> String {
    madops_base::record::derived_id(parts)
}

pub fn is_https(url: &str) -> bool {
    madops_base::front::start::whatwg_url(url).is_some_and(|u| u.protocol == "https:")
}

pub fn same(a: &Value, b: &Value) -> bool {
    madops_base::json::same_value(a, b)
}

pub fn omit(value: &Value, keys: &[&str]) -> Value {
    match value {
        Value::Object(map) => Value::Object(map.iter().filter(|(k, _)| !keys.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()),
        other => other.clone(),
    }
}

pub fn capitalised(message: &str) -> String {
    let mut chars = message.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => ".".to_owned(),
    }
}

pub fn js_trim(text: &str) -> &str {
    madops_base::front::log::js_trim(text)
}

pub(crate) fn bridged(platform: &Platform) -> bool {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        return true;
    }
    let _ = platform;
    false
}

pub(crate) fn with(data: &Value, entries: Vec<(&str, Value)>) -> Value {
    let mut map = match data {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    Value::Object(map)
}

pub(crate) fn event(ctx: &Ctx, kind: &str, data: Value) {
    let data = match data {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    };
    ctx.activity.event(BusinessEventInput::new(kind, data));
}

pub(crate) fn permissions() -> Option<Sensitivity> {
    Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments))
}

pub(crate) fn text_of(input: &Value, key: &str) -> String {
    input.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}
