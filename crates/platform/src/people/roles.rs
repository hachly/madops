// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::ids::is_uuid;
use madops_base::permission::RoleRef;
use madops_base::record::{db_of, invalid, is_record_kind, not_found, rows};
use madops_base::roles::{BUILT_IN_ROLES, Role, RoleInput, RolePatch, create_role, delete_role, find_role, held_by, list_roles, role_holders, update_role};
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{built_in_id, log_role, rights_schema, role_out, role_out_schema, role_state, role_version};
use crate::util::{EXAMPLE_ID, defaults, id, platform_tool, same, setup_copied};
use crate::access::common::strings;
use crate::util::permissions;
use crate::util::text_of;

fn name_schema() -> z::Schema {
    z::string().trim().min(1)
}

fn refuse_built_in(id: &str, what: &str) -> Result<(), Error> {
    if let Some(built_in) = BUILT_IN_ROLES.iter().find(|b| built_in_id(b.as_str()) == id) {
        return Err(invalid("id", format!("{} is a built-in Role; built-in Roles cannot be {what}.", built_in.name())).into());
    }
    Ok(())
}

fn module_like(module: &str) -> bool {
    let bytes = module.as_bytes();
    !bytes.is_empty() && bytes.len() <= 63 && bytes[0].is_ascii_lowercase() && bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn refuse_unknown_modules(rights: &Map<String, Value>) -> Result<(), Error> {
    for module in rights.keys() {
        if !module_like(module) {
            return Err(invalid(format!("rights.{module}"), format!("\"{module}\" is not a module.")).into());
        }
    }
    Ok(())
}

fn rights_given(rights: &Map<String, Value>) -> BTreeMap<String, Vec<String>> {
    rights.iter().map(|(module, actions)| (module.clone(), actions.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default())).collect()
}

fn hidden_fields_schema() -> z::Schema {
    z::array(z::string()).optional().describe("Each field's key: a custom field's as custom-fields.list names it, a built-in field's as its Records do (email).")
}

async fn hidden_keys_given(input: &Value, ctx: &Ctx) -> Result<Option<Vec<String>>, Error> {
    let Some(mut given) = strings(input.get("hiddenFields")) else { return Ok(None) };
    let bare = |entry: &str| entry.split_once('.').filter(|(kind, _)| is_record_kind(kind)).map_or(entry, |(_, key)| key).to_owned();
    let ids: Vec<String> = given.iter().map(|entry| bare(entry)).filter(|id| is_uuid(id)).collect();
    let sql = "SELECT id::text AS id, key FROM field_definitions WHERE account_id = tenancy.account_id() AND (id = ANY ($1::uuid[]) OR key = ANY ($2::text[]))";
    let fields = rows(db_of(ctx)?, sql, &[Param::array(&ids), Param::array(&given)]).await?;
    for entry in given.iter_mut().filter(|entry| !fields.iter().any(|field| field.string("key") == **entry)) {
        let key = bare(entry);
        *entry = match fields.iter().find(|field| field.string("id") == key) {
            Some(field) => field.string("key"),
            None if is_uuid(&key) => return Err(invalid("hiddenFields", format!("No field has the id {key}: give the field's key, as custom-fields.list names it.")).into()),
            None => key,
        };
    }
    Ok(Some(given))
}

async fn role_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let rights = input.get("rights").and_then(Value::as_object).cloned().unwrap_or_default();
    refuse_unknown_modules(&rights)?;
    let hidden_fields = hidden_keys_given(&input, &ctx).await?;
    let db = db_of(&ctx)?;
    let role = create_role(
        db,
        &ctx.tenant,
        &RoleInput {
            name: text_of(&input, "name"),
            rights: rights_given(&rights),
            only_assigned: input.get("onlyAssigned").and_then(Value::as_bool),
            hidden_fields,
        },
    )
    .await?;
    let version = role_version(db, role.id.as_deref().unwrap_or_default()).await?;
    log_role(&ctx, None, None, &role, version);
    role_out(&ctx, &role)
}

pub fn create_tool() -> Tool {
    platform_tool(Tool {
        name: "roles.create",
        title: "Create a custom Role",
        description: "Creates a custom Role here with rights per module, \"assigned to me only\" and hidden fields. The module orders lets someone pack and send orders without seeing payments: view and edit. It never allows more than you may do yourself. Roles are permissions, so an internal agent needs a person\u{2019}s approval.",
        input: z::object([("name", name_schema()), ("rights", rights_schema()), ("onlyAssigned", z::boolean().optional()), ("hiddenFields", hidden_fields_schema())]),
        output: role_out_schema(),
        tables: vec!["roles"],
        action_class: ActionClass::Reversible,
        sensitive: permissions(),
        copy: setup_copied(),
        permission: Permission { module: "roles", action: RoleAction::ManageSettings },
        examples: vec![json!({ "name": "Front desk", "rights": { "contacts": ["view", "create"] } })],
        handler: handler(role_create),
        ..defaults()
    })
}

async fn role_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = text_of(&input, "id");
    refuse_built_in(&id, "changed")?;
    let rights = input.get("rights").and_then(Value::as_object).cloned();
    if let Some(rights) = &rights {
        refuse_unknown_modules(rights)?;
    }
    let db = db_of(&ctx)?;
    let version = role_version(db, &id).await?;
    let patch = RolePatch {
        name: input.get("name").and_then(Value::as_str).map(str::to_owned),
        rights: rights.as_ref().map(rights_given),
        only_assigned: input.get("onlyAssigned").and_then(Value::as_bool),
        hidden_fields: hidden_keys_given(&input, &ctx).await?,
    };
    let change = update_role(db, &ctx.tenant, &id, &patch).await?;
    let probe = |role: &Role| {
        let mut state = role_state(role, ctx.now());
        state.insert("deletedAt".into(), Value::Null);
        Value::Object(state)
    };
    if same(&probe(&change.before), &probe(&change.after)) {
        return Ok(kept(&ctx, role_out(&ctx, &change.after)?));
    }
    let version_after = role_version(db, &id).await?;
    log_role(&ctx, Some(&change.before), Some(version), &change.after, version_after);
    role_out(&ctx, &change.after)
}

pub fn update_tool() -> Tool {
    platform_tool(Tool {
        name: "roles.update",
        title: "Change a custom Role",
        description: "Changes a custom Role's name, rights, \"assigned to me only\" or hidden fields. Its Users' next requests use the new rights. Built-in Roles cannot be changed.",
        input: z::object([
            ("id", id()),
            ("name", name_schema().optional()),
            ("rights", rights_schema().optional()),
            ("onlyAssigned", z::boolean().optional()),
            ("hiddenFields", hidden_fields_schema()),
        ]),
        output: role_out_schema(),
        tables: vec!["roles"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::none("Change the Role back instead."),
        sensitive: permissions(),
        copy: setup_copied(),
        permission: Permission { module: "roles", action: RoleAction::ManageSettings },
        examples: vec![json!({ "id": EXAMPLE_ID, "rights": { "contacts": ["view"] } })],
        handler: handler(role_update),
        ..defaults()
    })
}

async fn role_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = text_of(&input, "id");
    refuse_built_in(&id, "deleted")?;
    let db = db_of(&ctx)?;
    let before = find_role(db, &RoleRef::RoleId(id.clone())).await?;
    let Some(before) = before.filter(|b| !b.deleted && (b.sub_account_id.is_none() || b.sub_account_id == ctx.tenant.sub_account_id)) else {
        return Err(not_found().into());
    };
    let holders = role_holders(db, &id).await?;
    if !holders.is_empty() {
        return Err(invalid("id", held_by(&before, &holders)).into());
    }
    let version = role_version(db, &id).await?;
    let after = delete_role(db, &ctx.tenant, &id).await?;
    let version_after = role_version(db, &id).await?;
    log_role(&ctx, Some(&before), Some(version), &after, version_after);
    role_out(&ctx, &after)
}

pub fn delete_tool() -> Tool {
    platform_tool(Tool {
        name: "roles.delete",
        title: "Delete a custom Role",
        description: "Deletes a custom Role nobody holds; the error names whoever still has it. Built-in Roles cannot be deleted. Undo brings it back.",
        input: z::object([("id", id())]),
        output: role_out_schema(),
        tables: vec!["roles"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        sensitive: permissions(),
        copy: setup_copied(),
        permission: Permission { module: "roles", action: RoleAction::ManageSettings },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(role_delete),
        ..defaults()
    })
}

async fn role_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let roles = list_roles(db_of(&ctx)?, &ctx.tenant).await?;
    Ok(json!({ "roles": roles.iter().map(|role| role_out(&ctx, role)).collect::<Result<Vec<_>, _>>()? }))
}

pub fn list_tool() -> Tool {
    platform_tool(Tool {
        name: "roles.list",
        title: "List Roles",
        description: "Lists the built-in Roles and the custom Roles usable here, with what each allows.",
        input: z::object([]),
        output: z::object([("roles", z::array(role_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "roles", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(role_list),
        ..defaults()
    })
}
