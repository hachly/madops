// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::error::Error;
use madops_base::json::js_cmp;
use madops_base::record::{
    EXAMPLE_ID, FOLLOWERS_OUT, OWNER_OUT, RECORD_ID, RecordInfo, SaveOptions, StateChange, USER_ID, VisibleOptions, db_of, json_object, lock_owner_change, place_of, record_lines, record_tool,
    require_kind_right, require_staff, save_states, state_of, visible_record,
};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::types::Records;

fn notify(ctx: &Ctx, type_: &str, record: &RecordInfo, user_ids: &[String]) {
    for user_id in user_ids {
        let mut event = BusinessEventInput::new(type_, json_object(&json!({ "userId": user_id, "recordId": record.id, "kind": record.kind })));
        event.record_kind = Some(record.kind.clone());
        event.record_id = Some(record.id.clone());
        ctx.activity.event(event);
    }
}

pub fn owner_input() -> Schema {
    z::object([("recordId", RECORD_ID.clone()), ("ownerId", USER_ID.clone().nullable())])
}

pub fn followers_input() -> Schema {
    z::object([("recordId", RECORD_ID.clone()), ("userIds", z::array(USER_ID.clone()).min(1))])
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map_or_else(Vec::new, |items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

async fn set_owner(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record_id = input.get("recordId").and_then(Value::as_str).unwrap_or("").to_owned();
    let owner_id = input.get("ownerId").and_then(Value::as_str).map(str::to_owned);
    lock_owner_change(db, &place, std::slice::from_ref(&record_id)).await?;
    let record = visible_record(&ctx, &place, &record_id, VisibleOptions { lock: true, trash: false }).await?;
    require_kind_right(&ctx, &place, &record.kind, RoleAction::Edit, None, None).await?;
    if let Some(owner) = &owner_id {
        require_staff(db, &place, owner, "ownerId").await?;
    }
    if record.owner_id == owner_id {
        return Ok(kept(&ctx, json!({ "recordId": record.id, "ownerId": owner_id })));
    }
    let mut next = state_of(&record.shared());
    next.owner_id = owner_id.clone();
    let defs = Records::defs_of(db, &place);
    let lines = save_states(db, &place, &[StateChange { record: record.clone(), next }], &defs, SaveOptions::default()).await?;
    record_lines(&ctx, &lines, None);
    if let Some(owner) = &owner_id {
        notify(&ctx, "records.owner.assigned", &record, std::slice::from_ref(owner));
    }
    Ok(json!({ "recordId": record.id, "ownerId": owner_id }))
}

async fn followers(adding: bool, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record_id = input.get("recordId").and_then(Value::as_str).unwrap_or("").to_owned();
    let user_ids = strings(input.get("userIds"));
    let record = visible_record(&ctx, &place, &record_id, VisibleOptions { lock: true, trash: false }).await?;
    require_kind_right(&ctx, &place, &record.kind, RoleAction::Edit, None, None).await?;
    if adding {
        for (i, user_id) in user_ids.iter().enumerate() {
            require_staff(db, &place, user_id, &format!("userIds.{i}")).await?;
        }
    }
    let mut next = state_of(&record.shared());
    next.follower_ids = if adding {
        let mut all: Vec<String> = Vec::new();
        for id in next.follower_ids.iter().chain(user_ids.iter()) {
            if !all.contains(id) {
                all.push(id.clone());
            }
        }
        all.sort_by(|a, b| js_cmp(a, b));
        all
    } else {
        next.follower_ids.iter().filter(|id| !user_ids.contains(id)).cloned().collect()
    };
    let follower_ids = next.follower_ids.clone();
    let defs = Records::defs_of(db, &place);
    let lines = save_states(db, &place, &[StateChange { record: record.clone(), next }], &defs, SaveOptions::default()).await?;
    if lines.is_empty() {
        return Ok(kept(&ctx, json!({ "recordId": record.id, "followerIds": follower_ids })));
    }
    record_lines(&ctx, &lines, None);
    if adding {
        let added: Vec<String> = user_ids.iter().filter(|id| !record.follower_ids.contains(id)).cloned().collect();
        notify(&ctx, "records.follower.added", &record, &added);
    }
    Ok(json!({ "recordId": record.id, "followerIds": follower_ids }))
}

pub fn tools(_records: &Arc<Records>) -> Vec<Tool> {
    let owner = record_tool(Tool {
        name: "records.owner.set",
        title: "Set a Record's owner",
        asked_as: vec!["make the owner", "assign an owner", "change the owner", "assign a contact to", "owner of a contact"],
        description: "Use this to make a staff User (id from users.list) the owner of a Contact or other Record, or to clear the owner with ownerId null. The new owner gets a Notification. For an Opportunity, use opportunities.owner.set.",
        input: owner_input(),
        output: OWNER_OUT.clone(),
        tables: vec!["record_state", "record_followers"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        examples: vec![json!({ "recordId": EXAMPLE_ID, "ownerId": EXAMPLE_ID })],
        handler: handler(set_owner),
        ..Tool::default()
    });
    let follow = |adding: bool| {
        record_tool(Tool {
            name: if adding { "records.followers.add" } else { "records.followers.remove" },
            title: if adding { "Add followers" } else { "Remove followers" },
            description: if adding {
                "Adds staff Users who can work in the Sub-account as followers of a Record. Followers get the Notifications they chose for it. For an Opportunity, use opportunities.followers.add."
            } else {
                "Removes followers from a Record. For an Opportunity, use opportunities.followers.remove."
            },
            input: followers_input(),
            output: FOLLOWERS_OUT.clone(),
            tables: vec!["record_followers", "record_state"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "contacts", action: RoleAction::Edit },
            examples: vec![json!({ "recordId": EXAMPLE_ID, "userIds": [EXAMPLE_ID] })],
            handler: handler(move |input, ctx| followers(adding, input, ctx)),
            ..Tool::default()
        })
    };
    vec![owner, follow(true), follow(false)]
}
