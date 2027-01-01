// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::record::state::lock_records;
use madops_base::record::util::EXAMPLE_ID;
use madops_base::record::{db_of, invalid, place_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::moving::{OTHER_SIDE, holders_of, move_messages, moved_event, other_side};
use crate::objects::{CONVERSATION, load_object};
use crate::schemas::id;
use crate::store::{MODULE, message_sight_sql, sees_contact, visible_conversation, visible_message};
use crate::util::{get, id_of, p, place_params, rows_of, s, text};

async fn move_on(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let word = |key: &str| input[key].as_str().unwrap_or_default().to_owned();
    let (id, to) = (word("id"), word("contactId"));
    let seen = visible_message(&ctx, db, &place, &id, false).await?;
    if !sees_contact(&ctx, db, &place, &to).await? {
        return Err(invalid("contactId", "There is no such Contact.").into());
    }
    lock_records(db, &place, &[s(&seen, "contact_id"), to.clone()]).await?;
    let from = visible_conversation(&ctx, db, &place, &s(&seen, "conversation_id"), true, false).await?;
    let message = visible_message(&ctx, db, &place, &id, true).await?;
    if s(&message, "conversation_id") != id_of(&from) {
        return Err(invalid("id", "This message was moved just now. Look where it is first.").into());
    }
    if s(&message, "contact_id") == to {
        return Ok(kept(&ctx, json!({ "conversationId": id_of(&from), "contactId": to, "messageIds": [], "emptied": false })));
    }
    if matches!(s(&message, "status").as_str(), "scheduled" | "queued") {
        return Err(invalid("id", "This message has not gone yet. Cancel it instead.").into());
    }
    let address = other_side(&message);
    let later = input["andLater"].as_bool().unwrap_or(false);
    let mut ids = vec![id.clone()];
    let mut handle = None;
    if later {
        let Some(address) = &address else {
            return Err(invalid("andLater", "This entry came from no address, so nothing later belongs to it. Move it alone.").into());
        };
        let mut params = place_params(&place);
        params.extend([p(id_of(&from)), p(get(&message, "at")), p(address.as_str()), p(id.as_str())]);
        let sight = message_sight_sql(&ctx, &place, &mut params).await?;
        let found = rows_of(
            db,
            &format!(
                "SELECT m.id FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND (m.at, m.id) > ($4::timestamptz, $6::uuid)
             AND {OTHER_SIDE} = lower($5) AND m.deleted_at IS NULL AND m.status NOT IN ('scheduled', 'queued') AND {sight} ORDER BY m.at, m.id"
            ),
            &params,
        )
        .await?;
        ids.extend(found.iter().map(id_of));
        let account = text(&message, "channel_account_id");
        let goes_there = holders_of(&ctx, db, &place, account.as_deref(), address).await? == [to.clone()];
        handle = account.filter(|_| !goes_there).map(|account| (account, address.clone()));
    }
    let into = move_messages(&ctx, db, &place, &from, &ids, &to, handle.as_ref().map(|(account, address)| (account.as_str(), address.as_str()))).await?;
    ctx.activity.event(moved_event(&ids, &from, &into));
    let emptied = !get(&load_object(db, &place, &CONVERSATION, &id_of(&from), false).await?.unwrap_or_default(), "deleted_at").is_null();
    Ok(json!({ "conversationId": id_of(&into), "contactId": to, "messageIds": ids, "emptied": emptied }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "conversations.messages.move",
        title: "Move a message to another person",
        description: "Puts a message, call or comment (id) with the Contact it really belongs to (contactId): into their conversation, with its files, and unread or waiting for a reply there if it was. andLater takes everything after it to and from the same number or address too, however much, but for mail you may not read and messages that have not gone yet, and what that address writes on this Channel from now on. A Ticket goes along when all of its messages do. Undo puts it all back. Two Contacts who are one person are merged with contacts.merge.apply instead.",
        input: z::object([("id", id()), ("contactId", id()), ("andLater", z::boolean().optional())]),
        output: z::object([("conversationId", id()), ("contactId", id()), ("messageIds", z::array(id())), ("emptied", z::boolean().describe("Nothing was left in the conversation they came from, so it is gone."))]),
        tables: vec!["messages", "message_attachments", "record_files", "conversations", "tickets", "channel_handles", "phone.objects", "email_messages"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID, "contactId": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "contactId": EXAMPLE_ID, "andLater": true })],
        handler: handler(move_on),
        ..Tool::default()
    })]
}
