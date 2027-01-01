// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, TakesAway, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use madops_base::context::kept;
use madops_base::db::Param;
use madops_base::record::{acting_user, db_of, forbidden, invalid, not_found, place_of};
use crate::files::{check_files, library_files};
use crate::items::{AiPlace, Item, NewItem, SaveOptions, create_item, find_item, list_items, same_value, save_item};
use crate::tools::assistant::skills_for;
use crate::shapes::unique;

const NO_ID: &str = "00000000-0000-0000-0000-000000000000";
const SHARED_ITEM_CALLS: [&str; 7] = ["shared-items.link", "shared-items.publish", "shared-items.push", "shared-items.pushes.step", "shared-items.follow", "shared-items.pushes.rollback", "shared-items.unlink"];

fn by_account(ctx: &Ctx) -> bool {
    ctx.via.iter().any(|name| SHARED_ITEM_CALLS.contains(&name.as_str()))
}

fn skill_out(s: &Item) -> Value {
    json!({
        "id": s.id,
        "name": s.name.clone().unwrap_or_default(),
        "instructions": s.data["instructions"],
        "fileIds": s.data["fileIds"],
        "scope": s.data["scope"],
        "ownerId": if s.data["scope"] == "mine" { json!(s.user_id) } else { Value::Null },
    })
}

async fn may_publish(ctx: &Ctx) -> Result<bool, Error> {
    ctx.services.may_do(crate::shapes::MODULE, RoleAction::ManageSettings).await
}

fn place_for(ctx: &Ctx) -> Result<AiPlace, Error> {
    Ok(AiPlace::from(&place_of(&ctx.tenant)?))
}

async fn named(ctx: &Ctx, owner: Option<&str>, name: &str, except: Option<&str>) -> Result<Option<Item>, Error> {
    let found = list_items(
        db_of(ctx)?,
        &place_for(ctx)?,
        "skill",
        "user_id IS NOT DISTINCT FROM $4::uuid AND lower(name) = lower($5) AND id <> $6",
        &[Param::from(owner), Param::from(name), Param::from(except.unwrap_or(NO_ID))],
    )
    .await?;
    Ok(found.into_iter().next())
}

async fn name_free(ctx: &Ctx, owner: Option<&str>, name: &str, except: Option<&str>) -> Result<(), Error> {
    if let Some(clash) = named(ctx, owner, name, except).await? {
        return Err(invalid("name", format!("There is already a skill called \"{}\".", clash.name.as_deref().unwrap_or(name))).into());
    }
    Ok(())
}

fn needs_instructions(text: Option<&str>) -> Result<(), Error> {
    if text.is_some_and(|t| crate::shapes::js_trim(t).is_empty()) {
        return Err(invalid("instructions", "A skill needs instructions: say what the AI should do when it uses it.").into());
    }
    Ok(())
}

async fn ai_skills_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let instructions = input["instructions"].as_str().unwrap_or_default();
    needs_instructions(Some(instructions))?;
    let account = by_account(&ctx);
    let scope = if account { "account" } else { input.get("scope").and_then(Value::as_str).unwrap_or("mine") };
    let user_id = acting_user(&ctx.tenant);
    if scope == "sub-account" && !may_publish(&ctx).await? {
        return Err(forbidden("Publishing a skill to the whole Sub-account needs manage-settings in AI.", None).into());
    }
    if scope == "mine" && user_id.is_none() {
        return Err(invalid("scope", "Only a User keeps skills of their own; publish it to the Sub-account instead.").into());
    }
    let owner = if scope == "mine" { user_id } else { None };
    let name = input["name"].as_str().unwrap_or_default();
    let there = named(&ctx, owner.as_deref(), name, None).await?;
    let file_ids = unique(input.get("fileIds"));
    let wanted = json!({ "instructions": instructions, "fileIds": file_ids, "scope": scope });
    if let Some(there) = there.as_ref().filter(|t| t.name.as_deref() == Some(name) && same_value(&wanted, &t.data)) {
        return Ok(kept(&ctx, skill_out(there)));
    }
    name_free(&ctx, owner.as_deref(), name, None).await?;
    if !account {
        check_files(&ctx, &file_ids, &Value::Null).await?;
    }
    let made = create_item(&ctx, NewItem { kind: "skill", user_id: owner, name: Some(name.to_owned()), data: wanted, ..NewItem::default() }, false).await?;
    Ok(skill_out(&made))
}

async fn visible(ctx: &Ctx, id: &str, lock: bool) -> Result<Item, Error> {
    let s = find_item(db_of(ctx)?, &place_for(ctx)?, "skill", id, lock, false).await?;
    match s {
        Some(s) if !(s.data["scope"] == "mine" && s.user_id != acting_user(&ctx.tenant)) => Ok(s),
        _ => Err(not_found().into()),
    }
}

async fn may_change(ctx: &Ctx, s: &Item, publishing: bool) -> Result<(), Error> {
    if by_account(ctx) {
        return Ok(());
    }
    if s.data["scope"] == "account" {
        return Err(forbidden("The Account set this skill; it changes it through its Shared item.", None).into());
    }
    if (s.data["scope"] == "sub-account" || publishing) && !may_publish(ctx).await? {
        return Err(forbidden("Publishing a skill, or changing a published one, needs manage-settings in AI.", None).into());
    }
    Ok(())
}

async fn ai_skills_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    needs_instructions(input.get("instructions").and_then(Value::as_str))?;
    let before = visible(&ctx, input["id"].as_str().unwrap_or_default(), true).await?;
    let before_scope = before.data["scope"].as_str().unwrap_or_default().to_owned();
    let scope = if by_account(&ctx) { before_scope.clone() } else { input.get("scope").and_then(Value::as_str).map_or(before_scope.clone(), str::to_owned) };
    may_change(&ctx, &before, scope == "sub-account" && before_scope == "mine").await?;
    if scope == "mine" && before_scope != "mine" {
        return Err(forbidden("A published skill stays published; delete it instead.", None).into());
    }
    let owner = if scope == "mine" { before.user_id.clone() } else { None };
    let name = input.get("name").and_then(Value::as_str).map(str::to_owned).or_else(|| before.name.clone()).unwrap_or_default();
    if madops_base::shared::js::to_lower(&name) != madops_base::shared::js::to_lower(before.name.as_deref().unwrap_or_default()) || owner != before.user_id {
        name_free(&ctx, owner.as_deref(), &name, Some(&before.id)).await?;
    }
    let mut data = madops_base::record::util::json_object(&before.data);
    data.insert("scope".into(), json!(scope));
    if let Some(instructions) = input.get("instructions") {
        data.insert("instructions".into(), instructions.clone());
    }
    if input.get("fileIds").is_some() {
        let file_ids = unique(input.get("fileIds"));
        if !by_account(&ctx) {
            check_files(&ctx, &file_ids, &before.data["fileIds"]).await?;
        }
        data.insert("fileIds".into(), json!(file_ids));
    }
    let saved = save_item(&ctx, &before, Value::Object(data), SaveOptions { name: Some(Some(name)), user_id: Some(owner), ..SaveOptions::default() }).await?;
    let out = skill_out(&saved);
    Ok(if saved == before { kept(&ctx, out) } else { out })
}

async fn ai_skills_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let before = visible(&ctx, input["id"].as_str().unwrap_or_default(), true).await?;
    may_change(&ctx, &before, false).await?;
    Ok(skill_out(&save_item(&ctx, &before, before.data.clone(), SaveOptions { deleted: Some(true), ..SaveOptions::default() }).await?))
}

async fn ai_skills_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user = acting_user(&ctx.tenant).unwrap_or_else(|| NO_ID.to_owned());
    Ok(json!({ "skills": skills_for(db_of(&ctx)?, &place_for(&ctx)?, &user).await?.iter().map(skill_out).collect::<Vec<_>>() }))
}

async fn ai_skills_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let skill = visible(&ctx, input["id"].as_str().unwrap_or_default(), false).await?;
    let ids: Vec<&str> = skill.data["fileIds"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let found = library_files(&ctx.tools(), &ids).await?;
    let mut out = skill_out(&skill);
    out["files"] = ids.iter().map(|id| json!({ "id": id, "name": found.iter().find(|f| f["id"] == *id).map(|f| &f["name"]) })).collect();
    Ok(out)
}

fn ai_skills_create_output_shape() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("name", z::string()),
        ("instructions", z::string()),
        ("fileIds", z::array(z::uuid())),
        ("scope", z::enumeration(&["mine", "sub-account", "account"])),
        ("ownerId", z::uuid().nullable()),
    ])
}

fn ai_skills_create_input() -> Schema {
    z::object([
        ("name", z::string().trim().min(1).max(200)),
        ("instructions", z::string().max(50000)),
        ("fileIds", z::array(z::uuid()).max(20).optional()),
        ("scope", z::enumeration(&["mine", "sub-account"]).optional()),
    ])
}

fn ai_skills_create_output() -> Schema {
    ai_skills_create_output_shape()
}

fn ai_skills_create_tool() -> Tool {
    Tool {
        name: "ai.skills.create",
        title: "Save a skill for AI",
        description: "Saves a named set of instructions, with optional files, that the assistant, Routines and workflow AI steps load when a task matches it, such as 'monthly client report'. scope 'mine' keeps it for you; 'sub-account' publishes it to everyone here, which needs manage-settings in AI. It never adds rights or skips a preview card or approval.",
        input: ai_skills_create_input(),
        output: ai_skills_create_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "link", reason: Some("A skill the Account sets is a Shared item; Snapshots do not carry skills yet.") },
        examples: vec![json!({ "name": "call notes", "instructions": "Lay out call notes as: Who, What was said, Next step.", "scope": "mine" })],
        handler: handler(ai_skills_create),
        ..Tool::default()
    }
}

fn ai_skills_update_input() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("name", z::string().trim().min(1).max(200).optional()),
        ("instructions", z::string().max(50000).optional()),
        ("fileIds", z::array(z::uuid()).max(20).optional()),
        ("scope", z::enumeration(&["mine", "sub-account"]).optional()),
    ])
}

fn ai_skills_update_output() -> Schema {
    ai_skills_create_output_shape()
}

fn ai_skills_update_tool() -> Tool {
    Tool {
        name: "ai.skills.update",
        title: "Change a skill",
        description: "Renames a skill or changes its instructions; scope 'sub-account' publishes your own skill to everyone here, which needs manage-settings in AI, as changing a published skill does.",
        input: ai_skills_update_input(),
        output: ai_skills_update_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "link", reason: Some("A skill the Account sets is a Shared item; Snapshots do not carry skills yet.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "scope": "sub-account" })],
        handler: handler(ai_skills_update),
        ..Tool::default()
    }
}

fn ai_skills_delete_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn ai_skills_delete_output() -> Schema {
    ai_skills_create_output_shape()
}

fn ai_skills_delete_tool() -> Tool {
    Tool {
        name: "ai.skills.delete",
        title: "Delete a skill",
        description: "Deletes one of your skills, or (with manage-settings in AI) one published to the Sub-account; undo puts it back. A skill the Account set goes when the Account unlinks it.",
        input: ai_skills_delete_input(),
        output: ai_skills_delete_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "link", reason: Some("A skill the Account sets is a Shared item; Snapshots do not carry skills yet.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(ai_skills_delete),
        ..Tool::default()
    }
}

fn ai_skills_list_input() -> Schema {
    z::object([])
}

fn ai_skills_list_output() -> Schema {
    z::object([("skills", z::array(ai_skills_create_output_shape()))])
}

fn ai_skills_list_tool() -> Tool {
    Tool {
        name: "ai.skills.list",
        title: "List skills",
        description: "The skills AI may load for you here: your own, those published to the Sub-account, and those the Account set.",
        input: ai_skills_list_input(),
        output: ai_skills_list_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        handler: handler(ai_skills_list),
        ..Tool::default()
    }
}

fn ai_skills_get_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn ai_skills_get_output() -> Schema {
    let file = z::object([("id", z::uuid()), ("name", z::string().nullable().describe("Null when it is deleted, or you may not open it."))]);
    ai_skills_create_output_shape().extend([("files", z::array(file))])
}

fn ai_skills_get_tool() -> Tool {
    Tool {
        name: "ai.skills.get",
        title: "Open a skill",
        description: "One skill you may use here, with its instructions and its files by name; ai.files.open opens one.",
        input: ai_skills_get_input(),
        output: ai_skills_get_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(ai_skills_get),
        ..Tool::default()
    }
}

pub fn skill_tools() -> Vec<Tool> {
    vec![ai_skills_create_tool(), ai_skills_update_tool(), ai_skills_delete_tool(), ai_skills_list_tool(), ai_skills_get_tool()]
}
