// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use madops_base::context::kept;
use madops_base::db::Param;
use madops_base::record::{acting_user, db_of, forbidden, invalid, not_found, place_of};
use madops_base::record::access::user_in_sub_account;
use crate::items::{AiPlace, Item, NewItem, SaveOptions, create_item, find_item, list_items, same_value, save_item};
use crate::tools::assistant::project_for;

const NO_ID: &str = "00000000-0000-0000-0000-000000000000";

fn project_out(p: &Item, sub_account_id: Option<&str>) -> Value {
    json!({
        "id": p.id,
        "name": p.name.clone().unwrap_or_default(),
        "instructions": p.data["instructions"],
        "fileIds": p.data["fileIds"],
        "ownerId": p.user_id.clone().unwrap_or_default(),
        "sharedWith": p.data["sharedWith"],
        "subAccountId": sub_account_id,
    })
}

fn me(ctx: &Ctx) -> Result<String, Error> {
    acting_user(&ctx.tenant).ok_or_else(|| forbidden("Projects belong to a User.", None).into())
}

fn place_for(ctx: &Ctx) -> Result<AiPlace, Error> {
    Ok(AiPlace::from(&place_of(&ctx.tenant)?))
}

fn sub_of(ctx: &Ctx) -> Result<Option<String>, Error> {
    Ok(Some(place_of(&ctx.tenant)?.sub_account_id))
}

fn unique(values: Option<&Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for v in values.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        if !out.iter().any(|x| x == v) {
            out.push(v.to_owned());
        }
    }
    out
}

async fn named(ctx: &Ctx, user_id: &str, name: &str, except: Option<&str>) -> Result<Option<Item>, Error> {
    let found = list_items(
        db_of(ctx)?,
        &place_for(ctx)?,
        "project",
        "user_id = $4 AND lower(name) = lower($5) AND id <> $6",
        &[Param::from(user_id), Param::from(name), Param::from(except.unwrap_or(NO_ID))],
    )
    .await?;
    Ok(found.into_iter().next())
}

async fn name_free(ctx: &Ctx, user_id: &str, name: &str, except: Option<&str>) -> Result<(), Error> {
    if let Some(clash) = named(ctx, user_id, name, except).await? {
        return Err(invalid("name", format!("You already have a project called \"{}\".", clash.name.as_deref().unwrap_or(name))).into());
    }
    Ok(())
}

async fn own(ctx: &Ctx, id: &str) -> Result<Item, Error> {
    let p = find_item(db_of(ctx)?, &place_for(ctx)?, "project", id, true, false).await?;
    match p {
        Some(p) if p.user_id.as_deref() == Some(me(ctx)?.as_str()) => Ok(p),
        _ => Err(not_found().into()),
    }
}

async fn assistant_projects_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user_id = me(&ctx)?;
    let name = input["name"].as_str().unwrap_or_default();
    let there = named(&ctx, &user_id, name, None).await?;
    let instructions = input.get("instructions").and_then(Value::as_str).unwrap_or_default();
    let file_ids = unique(input.get("fileIds"));
    let wanted = json!({ "instructions": instructions, "fileIds": file_ids });
    if let Some(there) = there.as_ref().filter(|t| t.name.as_deref() == Some(name)) {
        if same_value(&wanted, &json!({ "instructions": there.data["instructions"], "fileIds": there.data["fileIds"] })) {
            return Ok(kept(&ctx, project_out(there, sub_of(&ctx)?.as_deref())));
        }
    }
    name_free(&ctx, &user_id, name, None).await?;
    let made = create_item(
        &ctx,
        NewItem {
            kind: "project",
            user_id: Some(user_id),
            name: Some(name.to_owned()),
            data: json!({ "instructions": instructions, "fileIds": file_ids, "sharedWith": [] }),
            ..NewItem::default()
        },
        false,
    )
    .await?;
    Ok(project_out(&made, sub_of(&ctx)?.as_deref()))
}

async fn assistant_projects_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let before = own(&ctx, input["id"].as_str().unwrap_or_default()).await?;
    let name = input.get("name").and_then(Value::as_str).map(str::to_owned).or_else(|| before.name.clone());
    if let Some(asked) = input.get("name").and_then(Value::as_str) {
        if madops_base::shared::js::to_lower(asked) != madops_base::shared::js::to_lower(before.name.as_deref().unwrap_or_default()) {
            name_free(&ctx, before.user_id.as_deref().unwrap_or_default(), asked, Some(&before.id)).await?;
        }
    }
    let mut data = madops_base::record::util::json_object(&before.data);
    if let Some(instructions) = input.get("instructions") {
        data.insert("instructions".into(), instructions.clone());
    }
    if input.get("fileIds").is_some() {
        data.insert("fileIds".into(), json!(unique(input.get("fileIds"))));
    }
    let saved = save_item(&ctx, &before, Value::Object(data), SaveOptions { name: Some(name), ..SaveOptions::default() }).await?;
    let out = project_out(&saved, sub_of(&ctx)?.as_deref());
    Ok(if saved == before { kept(&ctx, out) } else { out })
}

async fn assistant_projects_share(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let before = own(&ctx, input["id"].as_str().unwrap_or_default()).await?;
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    for (i, user_id) in input["userIds"].as_array().into_iter().flatten().enumerate() {
        if !user_in_sub_account(db, &place, user_id.as_str().unwrap_or_default()).await?.ok {
            return Err(invalid(format!("userIds.{i}"), "That is not a User of this Sub-account.").into());
        }
    }
    let mut shared_with: Vec<String> = unique(input.get("userIds")).into_iter().filter(|u| Some(u.as_str()) != before.user_id.as_deref()).collect();
    shared_with.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    let saved = if same_value(&json!(shared_with), &before.data["sharedWith"]) {
        before.clone()
    } else {
        let mut data = madops_base::record::util::json_object(&before.data);
        data.insert("sharedWith".into(), json!(shared_with));
        save_item(&ctx, &before, Value::Object(data), SaveOptions::default()).await?
    };
    let out = project_out(&saved, sub_of(&ctx)?.as_deref());
    Ok(if saved == before { kept(&ctx, out) } else { out })
}

async fn assistant_projects_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user_id = acting_user(&ctx.tenant).unwrap_or_default();
    let found = list_items(db_of(&ctx)?, &place_for(&ctx)?, "project", "user_id = $4 OR data->'sharedWith' ? $4::text", &[Param::from(user_id.as_str())]).await?;
    let sub = sub_of(&ctx)?;
    Ok(json!({ "projects": found.iter().map(|p| project_out(p, sub.as_deref())).collect::<Vec<_>>() }))
}

async fn assistant_projects_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let p = project_for(db_of(&ctx)?, &place_for(&ctx)?, input["id"].as_str().unwrap_or_default(), &acting_user(&ctx.tenant).unwrap_or_default()).await?;
    let Some(p) = p else { return Err(not_found().into()) };
    Ok(project_out(&p, sub_of(&ctx)?.as_deref()))
}

fn assistant_projects_create_output_shape() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("name", z::string()),
        ("instructions", z::string()),
        ("fileIds", z::array(z::uuid())),
        ("ownerId", z::uuid()),
        ("sharedWith", z::array(z::uuid())),
        ("subAccountId", z::uuid()),
    ])
}

fn assistant_projects_create_input() -> Schema {
    z::object([("name", z::string().trim().min(1).max(200)), ("instructions", z::string().max(20000).optional()), ("fileIds", z::array(z::uuid()).max(50).optional())])
}

fn assistant_projects_create_output() -> Schema {
    assistant_projects_create_output_shape()
}

fn assistant_projects_create_tool() -> Tool {
    Tool {
        name: "assistant.projects.create",
        title: "Create an assistant project",
        description: "A project for your assistant chats in this Sub-account: instructions and reference files every chat in it follows. It is private to you until you share it.",
        input: assistant_projects_create_input(),
        output: assistant_projects_create_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "name": "Spring launch", "instructions": "Write in a friendly tone." })],
        handler: handler(assistant_projects_create),
        ..Tool::default()
    }
}

fn assistant_projects_update_input() -> Schema {
    z::object([("id", z::uuid()), ("name", z::string().trim().min(1).max(200).optional()), ("instructions", z::string().max(20000).optional()), ("fileIds", z::array(z::uuid()).max(50).optional())])
}

fn assistant_projects_update_output() -> Schema {
    assistant_projects_create_output_shape()
}

fn assistant_projects_update_tool() -> Tool {
    Tool {
        name: "assistant.projects.update",
        title: "Change an assistant project",
        description: "Renames one of your projects, or changes its instructions or reference files; every chat in it follows them from its next message.",
        input: assistant_projects_update_input(),
        output: assistant_projects_update_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "instructions": "Write in a friendly tone." })],
        handler: handler(assistant_projects_update),
        ..Tool::default()
    }
}

fn assistant_projects_share_input() -> Schema {
    z::object([("id", z::uuid()), ("userIds", z::array(z::uuid()).max(200))])
}

fn assistant_projects_share_output() -> Schema {
    assistant_projects_create_output_shape()
}

fn assistant_projects_share_tool() -> Tool {
    Tool {
        name: "assistant.projects.share",
        title: "Share an assistant project",
        description: "Shares one of your projects with chosen Users of this Sub-account (an empty list makes it private again). They see its instructions and files and start their own chats in it; it never shares your rights or your chats.",
        input: assistant_projects_share_input(),
        output: assistant_projects_share_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "userIds": ["0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"] })],
        handler: handler(assistant_projects_share),
        ..Tool::default()
    }
}

fn assistant_projects_list_input() -> Schema {
    z::object([])
}

fn assistant_projects_list_output() -> Schema {
    z::object([("projects", z::array(assistant_projects_create_output_shape()))])
}

fn assistant_projects_list_tool() -> Tool {
    Tool {
        name: "assistant.projects.list",
        title: "List your assistant projects",
        description: "Your projects in this Sub-account, and those shared with you.",
        input: assistant_projects_list_input(),
        output: assistant_projects_list_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        handler: handler(assistant_projects_list),
        ..Tool::default()
    }
}

fn assistant_projects_get_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn assistant_projects_get_output() -> Schema {
    assistant_projects_create_output_shape()
}

fn assistant_projects_get_tool() -> Tool {
    Tool {
        name: "assistant.projects.get",
        title: "Open an assistant project",
        description: "One of your projects, or one shared with you, with its instructions and files.",
        input: assistant_projects_get_input(),
        output: assistant_projects_get_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(assistant_projects_get),
        ..Tool::default()
    }
}

pub fn project_tools() -> Vec<Tool> {
    vec![assistant_projects_create_tool(), assistant_projects_update_tool(), assistant_projects_share_tool(), assistant_projects_list_tool(), assistant_projects_get_tool()]
}
