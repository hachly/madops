// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, TakesAway, Tool, ToolScope, UndoRule, handler, WhenPaused};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use madops_base::context::{ChangeLine, kept};
use madops_base::db::Param;
use madops_base::record::{acting_user, db_of, forbidden, not_found, place_of};
use crate::items::{AiPlace, Item, NewItem, SaveOptions, create_item, find_item, list_items, save_item};
use crate::tools::assistant::{erased_here, memory_enabled, memory_of};
use crate::shapes::unique;

fn item_out(m: &Item) -> Value {
    json!({ "id": m.id, "text": m.data["text"], "recordIds": m.data["recordIds"], "routineId": m.data["routineId"], "createdAt": m.created_at })
}

fn me(ctx: &Ctx) -> Result<String, Error> {
    acting_user(&ctx.tenant).ok_or_else(|| forbidden("Memory belongs to a User.", None).into())
}

fn place_for(ctx: &Ctx) -> Result<AiPlace, Error> {
    Ok(AiPlace::from(&place_of(&ctx.tenant)?))
}

async fn own(ctx: &Ctx, id: &str, lock: bool) -> Result<Item, Error> {
    let m = find_item(db_of(ctx)?, &place_for(ctx)?, "memory", id, lock, false).await?;
    match m {
        Some(m) if m.user_id == acting_user(&ctx.tenant) => Ok(m),
        _ => Err(not_found().into()),
    }
}

async fn assistant_memory_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user_id = me(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_for(&ctx)?;
    let items = memory_of(&ctx, &user_id, input.get("routineId").and_then(Value::as_str)).await?;
    Ok(json!({ "items": items.iter().map(item_out).collect::<Vec<_>>(), "enabled": memory_enabled(db, &place, &user_id).await? }))
}

async fn assistant_memory_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(item_out(&own(&ctx, input["id"].as_str().unwrap_or_default(), false).await?))
}

async fn assistant_memory_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user_id = me(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_for(&ctx)?;
    let mut changed_any = false;
    let mut enabled = memory_enabled(db, &place, &user_id).await?;
    if let Some(asked) = input.get("enabled").and_then(Value::as_bool).filter(|asked| *asked != enabled) {
        let setting = list_items(db, &place, "memory-settings", "user_id = $4", &[Param::from(user_id.as_str())]).await?.into_iter().next();
        match setting {
            Some(setting) => {
                save_item(&ctx, &setting, json!({ "enabled": asked }), SaveOptions::default()).await?;
            }
            None => {
                create_item(&ctx, NewItem { kind: "memory-settings", user_id: Some(user_id.clone()), data: json!({ "enabled": asked }), ..NewItem::default() }, false).await?;
            }
        }
        enabled = asked;
        changed_any = true;
    }
    let mut item: Option<Item> = None;
    if let Some(id) = input.get("id").and_then(Value::as_str) {
        let before = own(&ctx, id, true).await?;
        let mut data = madops_base::record::util::json_object(&before.data);
        if let Some(text) = input.get("text") {
            data.insert("text".into(), text.clone());
        }
        if input.get("recordIds").is_some() {
            data.insert("recordIds".into(), json!(unique(input.get("recordIds"))));
        }
        let saved = save_item(&ctx, &before, Value::Object(data), SaveOptions::default()).await?;
        changed_any = changed_any || saved != before;
        item = Some(saved);
    } else if let Some(text) = input.get("text").and_then(Value::as_str) {
        item = Some(
            create_item(
                &ctx,
                NewItem { kind: "memory", user_id: Some(user_id.clone()), data: json!({ "text": text, "recordIds": unique(input.get("recordIds")), "routineId": null }), ..NewItem::default() },
                false,
            )
            .await?,
        );
        changed_any = true;
    }
    let note = item.as_ref().map(|_| "Kept to be read in later chats. Nothing is watched, sent or done because of it.");
    let out = json!({ "item": item.as_ref().map(item_out), "enabled": enabled, "note": note });
    Ok(if changed_any { out } else { kept(&ctx, out) })
}

async fn assistant_memory_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let before = own(&ctx, input["id"].as_str().unwrap_or_default(), true).await?;
    Ok(item_out(&save_item(&ctx, &before, before.data.clone(), SaveOptions { deleted: Some(true), ..SaveOptions::default() }).await?))
}

async fn assistant_memory_forget(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let record_id = input.get("recordId").and_then(Value::as_str);
    let Some(record_id) = record_id.filter(|_| input["recordKind"] == "contact") else {
        return Ok(kept(&ctx, json!({ "forgotten": 0 })));
    };
    if !erased_here(&ctx, "assistant.memory.forget", input["eventId"].as_str().unwrap_or_default(), record_id).await? {
        return Ok(kept(&ctx, json!({ "forgotten": 0 })));
    }
    let place = place_of(&ctx.tenant)?;
    let named = list_items(db_of(&ctx)?, &AiPlace::from(&place), "memory", "data->'recordIds' ? $4::text", &[Param::from(record_id)]).await?;
    if named.is_empty() {
        return Ok(kept(&ctx, json!({ "forgotten": 0 })));
    }
    db_of(&ctx)?
        .query(
            "DELETE FROM ai_items WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'memory' AND data->'recordIds' ? $3::text",
            madops_base::params![&place.sub_account_id, &place.account_id, record_id],
        )
        .await?;
    for m in &named {
        ctx.activity.change(ChangeLine::new(
            "ai.memory",
            m.id.clone(),
            Some(madops_base::record::util::json_object(&json!({ "forgotten": false }))),
            Some(madops_base::record::util::json_object(&json!({ "forgotten": true }))),
            Some(m.version),
            m.version + 1,
        ));
    }
    Ok(json!({ "forgotten": named.len() }))
}

fn items_item() -> Schema {
    z::object([("id", z::uuid()), ("text", z::string()), ("recordIds", z::array(z::uuid())), ("routineId", z::uuid().nullable()), ("createdAt", z::string())])
}

fn assistant_memory_list_input() -> Schema {
    z::object([("routineId", z::uuid().optional())])
}

fn assistant_memory_list_output() -> Schema {
    z::object([("items", z::array(items_item())), ("enabled", z::boolean())])
}

fn assistant_memory_list_tool() -> Tool {
    Tool {
        name: "assistant.memory.list",
        title: "See what the assistant remembers",
        description: "What your assistant remembers for you in this Sub-account (or one of your Routines), and whether memory is on.",
        input: assistant_memory_list_input(),
        output: assistant_memory_list_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        includes: vec!["contacts.erasures.get"],
        handler: handler(assistant_memory_list),
        ..Tool::default()
    }
}

fn assistant_memory_get_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn assistant_memory_get_output() -> Schema {
    items_item()
}

fn assistant_memory_get_tool() -> Tool {
    Tool {
        name: "assistant.memory.get",
        title: "Open a memory item",
        description: "One fact your assistant remembers for you.",
        input: assistant_memory_get_input(),
        output: assistant_memory_get_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(assistant_memory_get),
        ..Tool::default()
    }
}

fn assistant_memory_update_input() -> Schema {
    z::object([("id", z::uuid().optional()), ("text", z::string().trim().min(1).max(2000).optional()), ("recordIds", z::array(z::uuid()).max(50).optional()), ("enabled", z::boolean().optional())])
}

fn assistant_memory_update_output() -> Schema {
    z::object([("item", items_item().nullable()), ("enabled", z::boolean()), ("note", z::string().nullable())])
}

fn assistant_memory_update_tool() -> Tool {
    Tool {
        name: "assistant.memory.update",
        title: "Remember something, or change what is remembered",
        description: "Adds a fact for your assistant to remember (text without an id: what the assistant calls when you ask it to remember something, linked to the Records it names), edits one (id and text), or turns memory on or off (enabled). A remembered fact is only read in later chats: nothing is watched, sent or done because of it, so what should happen by itself, such as a text when an appointment is cancelled, is a Workflow (workflows.create). Memory is yours alone, in this Sub-account.",
        input: assistant_memory_update_input(),
        output: assistant_memory_update_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "text": "Sam wants reports as tables." }), json!({ "enabled": false })],
        handler: handler(assistant_memory_update),
        ..Tool::default()
    }
}

fn assistant_memory_delete_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn assistant_memory_delete_output() -> Schema {
    items_item()
}

fn assistant_memory_delete_tool() -> Tool {
    Tool {
        name: "assistant.memory.delete",
        title: "Forget a memory item",
        description: "Deletes one fact your assistant remembers; undo puts it back.",
        input: assistant_memory_delete_input(),
        output: assistant_memory_delete_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(assistant_memory_delete),
        ..Tool::default()
    }
}

fn assistant_memory_forget_input() -> Schema {
    event_job_input()
}

fn assistant_memory_forget_output() -> Schema {
    z::object([("forgotten", z::int())])
}

fn assistant_memory_forget_tool() -> Tool {
    Tool {
        name: "assistant.memory.forget",
        title: "Forget what was remembered about an erased Contact",
        description: "The platform's own job: once a Contact is erased, every memory item of any User or Routine here that names it is deleted for good.",
        input: assistant_memory_forget_input(),
        output: assistant_memory_forget_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An erased Contact's memory stays forgotten."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "contacts.erased", "recordKind": "contact", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        platform_calls: vec!["contacts.erasures.get"],
        on_events: vec!["contacts.erased"],
        when_paused: Some(WhenPaused::Hold),
        handler: handler(assistant_memory_forget),
        ..Tool::default()
    }
}

pub fn memory_tools() -> Vec<Tool> {
    vec![assistant_memory_list_tool(), assistant_memory_get_tool(), assistant_memory_update_tool(), assistant_memory_delete_tool(), assistant_memory_forget_tool()]
}
