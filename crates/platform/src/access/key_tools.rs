// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::{db_of, forbidden, invalid, not_found, rows};
use madops_base::roles::{BuiltInRole, Rights, Role, RoleShape, built_in_role, find_role, widening_reason};
use madops_base::roles::RoleRef;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{KEY, key_out, key_schema, revoke_reach, strings, user_reaches_whole_account};
use crate::store::{IN_LIVE_PLACE, PlatformObject, find_here, list, save};
use crate::util::{EXAMPLE_ID, defaults, hash, id, instant, omit, platform_tool, require_user, role_here, secret};

fn permissions() -> Option<Sensitivity> {
    Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments))
}

async fn live_key(ctx: &Ctx, input: &Value) -> Result<PlatformObject, Error> {
    let id = input.get("id").and_then(Value::as_str).unwrap_or_default();
    find_here(ctx, KEY, id, true, false).await?.ok_or_else(|| not_found().into())
}

async fn role_of_id(ctx: &Ctx, role_id: &str) -> Result<Option<Role>, Error> {
    find_role(db_of(ctx)?, &RoleRef::RoleId(role_id.to_owned())).await
}

async fn refuse_wider_sight(ctx: &Ctx, key: &Value) -> Result<(), Error> {
    let cap = match key.get("cappedByRoleId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
        Some(role_id) => role_of_id(ctx, role_id).await?,
        None => None,
    };
    let no_rights = Rights::new();
    let hidden: Vec<String> = cap.as_ref().map(|c| c.hidden_fields.clone()).unwrap_or_default();
    let sees = RoleShape { built_in: None, rights: Some(&no_rights), only_assigned: cap.as_ref().is_some_and(|c| c.only_assigned), hidden_fields: &hidden };
    let subs = match strings(key.get("subAccountIds")) {
        Some(ids) => Param::array(&ids),
        None => Param::Null,
    };
    let theirs = rows(
        db_of(ctx)?,
        "SELECT built_in, role_id::text AS role_id FROM sub_account_user_roles WHERE account_id = tenancy.account_id() AND user_id = $1 AND ($2::uuid[] IS NULL OR sub_account_id = ANY ($2::uuid[]))",
        &[Param::from(require_user(&ctx.tenant)?), subs],
    )
    .await?;
    let mut held: Vec<Option<Role>> = vec![role_here(ctx).await?];
    for row in theirs {
        let role = match (row.str("built_in"), row.str("role_id")) {
            (Some(built_in), _) => BuiltInRole::parse(&built_in).map(built_in_role),
            (None, Some(role_id)) => role_of_id(ctx, &role_id).await?,
            (None, None) => None,
        };
        held.push(role);
    }
    for role in &held {
        let reason = match role {
            None => Some("you hold no Role here".to_owned()),
            Some(role) => widening_reason(sees, role),
        };
        if let Some(reason) = reason {
            return Err(forbidden(format!("You cannot rotate this key, as it sees more than your Role does: {reason}."), None).into());
        }
    }
    Ok(())
}

async fn key_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let keys = list(db_of(&ctx)?, KEY, IN_LIVE_PLACE, &[]).await?;
    let out: Vec<Value> = keys.iter().enumerate().map(|(n, k)| key_out(k, i64::try_from(n).unwrap_or(i64::MAX))).collect();
    Ok(json!({ "keys": out }))
}

async fn key_revoke(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let k = live_key(&ctx, &input).await?;
    if k.text("status") == Some("revoked") {
        return Ok(kept(&ctx, key_out(&k, ctx.now())));
    }
    revoke_reach(&ctx, &k.id).await?;
    let mut data = k.data_map();
    data.insert("status".into(), json!("revoked"));
    let saved = save(&ctx, &k, Value::Object(data)).await?;
    let mut event = Map::new();
    event.insert("keyId".into(), json!(k.id));
    ctx.activity.event(BusinessEventInput::new("keys.revoked", event));
    Ok(key_out(&saved, ctx.now()))
}

async fn key_confirm(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let k = live_key(&ctx, &input).await?;
    if k.get("heldSince").is_none() || k.text("status") != Some("active") {
        return Ok(kept(&ctx, key_out(&k, ctx.now())));
    }
    if k.text("kind") == Some("master") {
        let role = role_here(&ctx).await?;
        if role.and_then(|r| r.built_in) != Some(BuiltInRole::Owner) || !user_reaches_whole_account(&ctx).await? {
            return Err(forbidden("Only an Owner who reaches every Sub-account may confirm a master key.", None).into());
        }
    }
    let saved = save(&ctx, &k, omit(&k.data, &["heldSince"])).await?;
    Ok(key_out(&saved, ctx.now()))
}

async fn key_rotate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let k = live_key(&ctx, &input).await?;
    if k.text("status") == Some("revoked") {
        return Err(invalid("id", "This key is revoked; make a new key instead.").into());
    }
    refuse_wider_sight(&ctx, &k.data).await?;
    let value = secret("psk");
    let until = iso_ms(ctx.now() + 86_400_000);
    let last_four: String = value.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    let mut next = Map::new();
    next.insert("lastFour".into(), json!(last_four));
    next.insert("secretHash".into(), json!(hash(&value)));
    if let Some(previous) = k.get("secretHash") {
        next.insert("previousSecretHash".into(), previous.clone());
    }
    next.insert("previousValidUntil".into(), json!(until));
    let mut data = k.data_map();
    for (key, item) in &next {
        data.insert(key.clone(), item.clone());
    }
    let saved = save(&ctx, &k, Value::Object(data)).await?;
    let mut event = Map::new();
    event.insert("keyId".into(), json!(k.id));
    for (key, item) in next {
        event.insert(key, item);
    }
    ctx.activity.event(BusinessEventInput::new("keys.rotated", event));
    Ok(json!({ "key": key_out(&saved, ctx.now()), "secret": value, "oldSecretValidUntil": until }))
}

fn id_input() -> z::Schema {
    z::object([("id", id())])
}

pub fn tools() -> Vec<Tool> {
    vec![
        platform_tool(Tool {
            name: "keys.list",
            title: "List keys",
            description: "Lists the keys here with their reach, rights, last four characters and status. Secrets are never shown again.",
            input: z::object(Vec::<(&str, z::Schema)>::new()),
            output: z::object([("keys", z::array(key_schema()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            examples: vec![json!({})],
            handler: handler(key_list),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "keys.revoke",
            ends_access: Some(("journaled", "keys.revoked")),
            title: "Revoke a key",
            description: "Revokes a key at once: its next request is refused. This cannot be undone; make a new key instead.",
            input: id_input(),
            output: key_schema(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            sensitive: permissions(),
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(key_revoke),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "keys.confirm",
            title: "Confirm a key after a restore",
            description: "Lets a key work again after a restore paused it: we restored your data after an outage and could not prove every revocation was kept, so keys made before it wait until someone who manages keys confirms each (a master key, an Owner who reaches every Sub-account). Revoke it instead if it should not work.",
            input: id_input(),
            output: key_schema(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            sensitive: permissions(),
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(key_confirm),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "keys.rotate",
            ends_access: Some(("journaled", "keys.rotated")),
            title: "Rotate a key",
            description: "Gives a key a new secret, shown once. The old secret keeps working for 24 hours so scripts can switch.",
            input: id_input(),
            output: z::object([("key", key_schema()), ("secret", z::string().min(24)), ("oldSecretValidUntil", instant())]),
            shown_once: vec!["secret"],
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            sensitive: permissions(),
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(key_rotate),
            ..defaults()
        }),
    ]
}
