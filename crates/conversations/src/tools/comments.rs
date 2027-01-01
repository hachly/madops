// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, database_now};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::access::{is_admin, require_staff, user_sees_record};
use madops_base::record::state::find_records;
use madops_base::record::util::{EXAMPLE_ID, acting_user, forbidden, iso, iso_of};
use madops_base::record::{Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::shared::js::trim;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, UndoBy, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::objects::{COMMENT, CONVERSATION, change_object, log_object, update_object};
use crate::schemas::{comment, id};
use crate::store::{MODULE, NewMessage, any_conversation_of, insert_message, message_row, sees_contact, visible_conversation};
use crate::tools::channels::json_map;
use crate::util::{Row, get, id_of, s, str_of, strings, unique};

fn comment_out(row: &Row) -> Result<Value, Error> {
    Ok(json!({
        "id": id_of(row),
        "conversationId": s(row, "conversation_id"),
        "body": s(row, "body"),
        "authorId": s(row, "author_id"),
        "internal": true,
        "mentionIds": strings(get(row, "mention_ids")),
        "unreachedMentionIds": strings(get(row, "unreached_mention_ids")),
        "createdAt": iso_of(get(row, "created_at"), "created_at")?,
        "editedAt": iso(get(row, "edited_at")),
        "deletedAt": iso(get(row, "deleted_at")),
    }))
}

fn empty_body(body: &str) -> bool {
    trim(body).is_empty()
}

async fn add_comment(ctx: &Ctx, conversation_id: &str, body: &str, mention_ids: &[String]) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    if empty_body(body) {
        return Err(invalid("body", "The comment is empty: write something.").into());
    }
    let user = acting_user(&ctx.tenant);
    let author = match &user {
        Some(user) => Some(("user".to_owned(), user.clone())),
        None if matches!(ctx.tenant.principal.kind, PrincipalKind::Workflow | PrincipalKind::LiveAiAgent) => Some((ctx.tenant.principal.kind.as_str().to_owned(), ctx.tenant.principal.id.clone())),
        None => None,
    };
    let Some(author) = author else {
        return Err(forbidden("Comments are written by a User, an agent acting for one, or a workflow.", None).into());
    };
    let conversation = visible_conversation(ctx, db, &place, conversation_id, false, false).await?;
    let contact_id = s(&conversation, "contact_id");
    let found = find_records(db, &place, std::slice::from_ref(&contact_id), false).await?;
    let contact = found.get(&contact_id);
    let mentions = unique(mention_ids.iter().cloned());
    let mut unreached: Vec<String> = Vec::new();
    for (i, user_id) in mentions.iter().enumerate() {
        require_staff(db, &place, user_id, &format!("mentionIds.{i}")).await?;
        let sees = match contact {
            None => false,
            Some(contact) => user_sees_record(db, &place, user_id, contact.owner_id.as_deref(), &contact.follower_ids).await?,
        };
        if !sees {
            unreached.push(user_id.clone());
        }
    }
    let row = insert_message(
        db,
        &place,
        &NewMessage {
            conversation_id: id_of(&conversation),
            contact_id,
            kind: "comment".to_owned(),
            direction: "internal".to_owned(),
            channel: s(&conversation, "channel"),
            channel_account_id: None,
            from: None,
            to: Vec::new(),
            body: body.to_owned(),
            status: "received".to_owned(),
            author: Some(author),
            mention_ids: mentions.clone(),
            unreached_mention_ids: unreached.clone(),
            ..NewMessage::default()
        },
        ctx.now(),
    )
    .await?
    .ok_or_else(|| Error::other("a new comment came back empty"))?;
    log_object(ctx, &COMMENT, None, &row);
    let reached: Vec<&String> = mentions.iter().filter(|id| !unreached.contains(id) && user.as_ref() != Some(*id)).collect();
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(CONVERSATION.kind.to_owned()),
        record_id: Some(id_of(&conversation)),
        ..BusinessEventInput::new(
            "conversations.comment.added",
            json_map(json!({ "commentId": id_of(&row), "conversationId": id_of(&conversation), "mentionIds": mentions, "notify": reached })),
        )
    });
    comment_out(&row)
}

fn mentions_of(input: &Value) -> Vec<String> {
    strings(input.get("mentionIds").unwrap_or(&Value::Null))
}

fn text_of(input: &Value, key: &str) -> String {
    input.get(key).map(str_of).unwrap_or_default()
}

async fn add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    add_comment(&ctx, &text_of(&input, "conversationId"), &text_of(&input, "body"), &mentions_of(&input)).await
}

async fn add_for_contact(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let body = text_of(&input, "body");
    if empty_body(&body) {
        return Err(invalid("body", "The comment is empty: write something.").into());
    }
    let contact_id = text_of(&input, "contactId");
    if !sees_contact(&ctx, db, &place, &contact_id).await? {
        return Err(not_found().into());
    }
    let Some(newest) = any_conversation_of(db, &place, &contact_id, false, true).await? else {
        return Ok(kept(&ctx, json!({ "comment": null })));
    };
    Ok(json!({ "comment": add_comment(&ctx, &id_of(&newest), &body, &mentions_of(&input)).await? }))
}

async fn own(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Row, Error> {
    let row = message_row(db, place, id, true).await?;
    let Some(row) = row.filter(|r| s(r, "kind") == "comment" && get(r, "deleted_at").is_null()) else {
        return Err(not_found().into());
    };
    if !sees_contact(ctx, db, place, &s(&row, "contact_id")).await? {
        return Err(not_found().into());
    }
    visible_conversation(ctx, db, place, &s(&row, "conversation_id"), false, false).await?;
    Ok(row)
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = own(&ctx, db, &place, &text_of(&input, "id")).await?;
    if crate::util::text(&row, "author_id") != acting_user(&ctx.tenant) {
        return Err(forbidden("Only the comment's author may edit it.", None).into());
    }
    let body = text_of(&input, "body");
    if empty_body(&body) {
        return Err(invalid("body", "The comment is empty: write something, or delete the comment.").into());
    }
    if get(&row, "body").as_str() == Some(body.as_str()) {
        return Ok(kept(&ctx, comment_out(&row)?));
    }
    let mut set = Map::new();
    set.insert("body".into(), json!(body));
    set.insert("edited_at".into(), json!(iso_ms(ctx.now())));
    let after = change_object(&ctx, db, &place, &COMMENT, &row, &set).await?;
    comment_out(&after)
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = own(&ctx, db, &place, &text_of(&input, "id")).await?;
    if crate::util::text(&row, "author_id") != acting_user(&ctx.tenant) && !is_admin(&ctx, &place, Some(MODULE)).await? {
        return Err(forbidden("Only the comment's author, or an Admin, may delete it.", None).into());
    }
    let mut set = Map::new();
    set.insert("deleted_at".into(), json!(iso_ms(database_now(db).await?)));
    let after = update_object(db, &place, &COMMENT, &id_of(&row), &set).await?;
    log_object(&ctx, &COMMENT, Some(&row), &after);
    comment_out(&after)
}

fn edits() -> Permission {
    Permission { module: MODULE, action: RoleAction::Edit }
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "conversations.comments.add",
            title: "Comment on a conversation",
            description: "Adds an internal comment to a conversation. It is never sent to the Contact and does not count as a reply. Mentioned Users get a Notification, unless they cannot see the conversation: those come back in unreachedMentionIds. A workflow's comment is written as the workflow.",
            input: z::object([("conversationId", id()), ("body", z::string().max(10_000.0)), ("mentionIds", z::array(id()).max(50.0).default(json!([])))]),
            output: comment(),
            tables: vec!["messages"],
            action_class: ActionClass::Reversible,
            undo_by: UndoBy::Doer,
            permission: edits(),
            examples: vec![json!({ "conversationId": EXAMPLE_ID, "body": "Can you call her back?" })],
            handler: handler(add),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.comments.contact.add",
            title: "Comment on a Contact's conversation",
            description: "Adds an internal comment to a Contact's newest conversation (never one of their comments on a post), as a workflow's step does for its enrolled Contact, written as the workflow. It is never sent to the Contact. A Contact with no conversation yet gets no comment: comment is null.",
            input: z::object([("contactId", id()), ("body", z::string().max(10_000.0)), ("mentionIds", z::array(id()).max(50.0).default(json!([])))]),
            output: z::object([("comment", comment().nullable())]),
            tables: vec!["messages"],
            action_class: ActionClass::Reversible,
            undo_by: UndoBy::Doer,
            permission: edits(),
            examples: vec![json!({ "contactId": EXAMPLE_ID, "body": "She asked about whitening: call her back." })],
            handler: handler(add_for_contact),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.comments.update",
            title: "Edit a comment",
            description: "Changes the text of your own comment. It shows as edited, and the Activity log keeps the earlier text.",
            input: z::object([("id", id()), ("body", z::string().max(10_000.0))]),
            output: comment(),
            tables: vec!["messages"],
            action_class: ActionClass::Reversible,
            undo_by: UndoBy::Doer,
            permission: edits(),
            examples: vec![json!({ "id": EXAMPLE_ID, "body": "Called her: all sorted." })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.comments.delete",
            title: "Delete a comment",
            description: "Deletes a comment. Its author may delete it, and so may an Admin. Undo brings it back in its place.",
            input: z::object([("id", id())]),
            output: comment(),
            tables: vec!["messages"],
            action_class: ActionClass::Reversible,
            undo_by: UndoBy::Doer,
            takes_away: TakesAway::Yes,
            permission: edits(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
    ]
}
