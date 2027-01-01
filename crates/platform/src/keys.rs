// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::js::date_parse as js_date_parse;
use madops_base::record::{forbidden, invalid};
use madops_base::roles::{BuiltInRole, Rights};
use madops_base::tool::{ActionClass, Exposure, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::access::common::{KEY, capped_by, hold_reach, key_out, key_schema as key, normalised, reach_of_new, refuse_beyond, rights, sensitive_kind, strings, user_reaches_whole_account};
use crate::store::{NewObject, create};
use crate::util::{STAFF, UNDO_TOOL, hash, id, instant, not_copied, require_user, role_here, secret};

pub(crate) const API_VERSION: &str = "2026-11-01";

fn rights_json(rights: &Rights) -> Value {
    Value::Object(rights.iter().map(|(module, actions)| (module.clone(), Value::Array(actions.iter().map(|a| Value::String(a.as_str().to_owned())).collect()))).collect())
}

async fn key_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let maker = require_user(&ctx.tenant)?;
    let role = role_here(&ctx).await?;
    if let Some(at) = input.get("expiresAt").and_then(Value::as_str) {
        if js_date_parse(at).is_some_and(|ms| ms <= ctx.now()) {
            return Err(invalid("expiresAt", format!("{at} is in the past; choose a later date.")).into());
        }
    }
    let mut sub_account_ids: Option<Vec<String>> = None;
    let mut rights: Option<Rights> = None;
    let built_in = role.as_ref().and_then(|r| r.built_in);
    if input.get("kind").and_then(Value::as_str) == Some("master") {
        if built_in != Some(BuiltInRole::Owner) || !user_reaches_whole_account(&ctx).await? {
            return Err(forbidden("Only an Owner who reaches every Sub-account may create a master key.", None).into());
        }
    } else {
        let given = input.get("rights").and_then(Value::as_object);
        let Some(given) = given.filter(|r| !r.values().all(|a| a.as_array().is_some_and(Vec::is_empty))) else {
            return Err(invalid("rights", "A scoped key needs at least one right.").into());
        };
        refuse_beyond(role.as_ref(), given, "a key")?;
        sub_account_ids = reach_of_new(&ctx, strings(input.get("subAccountIds"))).await?;
        rights = Some(normalised(given)?);
    }
    let sensitive = strings(input.get("sensitive")).unwrap_or_default();
    if !sensitive.is_empty() && built_in != Some(BuiltInRole::Owner) && built_in != Some(BuiltInRole::Admin) {
        return Err(forbidden("Only an Owner or Admin may approve Sensitive actions for a key.", None).into());
    }
    let value = secret("psk");
    let mut unique: Vec<String> = Vec::new();
    for kind in sensitive {
        if !unique.contains(&kind) {
            unique.push(kind);
        }
    }
    let last_four = value[value.len() - 4..].to_owned();
    let mut data = Map::new();
    data.insert("name".into(), input.get("name").cloned().unwrap_or(Value::Null));
    data.insert("kind".into(), input.get("kind").cloned().unwrap_or(Value::Null));
    data.insert("subAccountIds".into(), sub_account_ids.as_ref().map_or(Value::Null, |ids| json!(ids)));
    data.insert("rights".into(), rights.as_ref().map_or(Value::Null, rights_json));
    data.insert("sensitive".into(), json!(unique));
    data.insert("lastFour".into(), Value::String(last_four));
    data.insert("secretHash".into(), Value::String(hash(&value)));
    data.insert("previousSecretHash".into(), Value::Null);
    data.insert("previousValidUntil".into(), Value::Null);
    data.insert("apiVersion".into(), input.get("apiVersion").cloned().unwrap_or_else(|| Value::String(API_VERSION.into())));
    data.insert("expiresAt".into(), input.get("expiresAt").cloned().unwrap_or(Value::Null));
    data.insert("createdBy".into(), Value::String(maker.clone()));
    data.insert("approvedBy".into(), Value::String(maker));
    for (name, value) in capped_by(role.as_ref(), &ctx) {
        data.insert(name.into(), value);
    }
    data.insert("status".into(), Value::String("active".into()));
    let made = create(
        &ctx,
        NewObject { kind: KEY, data: Value::Object(data), sub_account_id: if sub_account_ids.is_none() { Some(None) } else { None }, user_id: None, id: None },
    )
    .await?;
    hold_reach(&ctx, &made.id, sub_account_ids.as_deref()).await?;
    Ok(json!({ "id": made.id, "key": key_out(&made, ctx.now()), "secret": value }))
}

pub fn create_tool() -> Tool {
    Tool {
        name: "keys.create",
        title: "Create a key",
        description: "Creates a master key (the whole Account; Owners only) or a scoped key (chosen Sub-accounts and rights, never beyond your own). The secret is shown once. Keys belong to the Account and keep working when their maker leaves. An internal agent needs a person's approval.",
        input: z::object([
            ("name", z::string().trim().min(1)),
            ("kind", z::enumeration(&["master", "scoped"])),
            ("subAccountIds", z::array(id()).optional()),
            ("rights", rights().optional()),
            ("sensitive", z::array(sensitive_kind()).optional()),
            ("expiresAt", instant().optional()),
            ("apiVersion", z::string().optional()),
        ]),
        output: z::object([("id", id()), ("key", key()), ("secret", z::string().min(24))]),
        scope: ToolScope::Either,
        caps: BTreeMap::new(),
        spends: None,
        principals: STAFF.to_vec(),
        consent: false,
        exposure: Exposure::All,
        sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
        copy: not_copied(),
        shown_once: vec!["secret"],
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by(UNDO_TOOL),
        permission: Permission { module: "settings", action: RoleAction::ManageSettings },
        examples: vec![json!({ "name": "reporting script", "kind": "scoped", "rights": { "contacts": ["view"] } })],
        handler: handler(key_create),
        ..Tool::default()
    }
}
