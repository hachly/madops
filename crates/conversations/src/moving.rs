// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::hooks::{EntriesMoved, follow_entries};
use madops_base::record::state::{RecordUndoTarget, Restored, UndoItem, find_records};
use madops_base::record::{Place, Put, db_of, invalid};
use serde_json::{Map, Value, json};

use crate::calls::contacts_with;
use crate::objects::{CONVERSATION, load_object, set_of, update_object};
use crate::store::{ConversationExtra, MAILBOX_MAIL, closed_on_a_question, conversation_for, live_conversation_of};
use crate::tools::channels::json_map;
use crate::util::{Row, arr, get, id_of, int, one_of, p, place_params, rows_of, s, str_of, strings, text, truthy};

pub const PLACED: &str = "message-place";
pub const JOINED: &str = "contact-messages";

pub fn other_side(message: &Row) -> Option<String> {
    let outbound = s(message, "direction") == "outbound";
    let address = if outbound { strings(get(message, "to_addresses")).into_iter().next() } else { text(message, "from_address") };
    address.filter(|a| !a.is_empty())
}

pub const OTHER_SIDE: &str = "lower(CASE WHEN m.direction = 'outbound' THEN m.to_addresses[1] ELSE m.from_address END)";

fn args(place: &Place, more: impl IntoIterator<Item = Param>) -> Vec<Param> {
    let mut out = place_params(place);
    out.extend(more);
    out
}

fn placed(messages: &[Row], listed: bool) -> Map<String, Value> {
    let first = &messages[0];
    let tickets: Map<String, Value> = messages.iter().filter(|m| !get(m, "ticket_id").is_null()).map(|m| (id_of(m), get(m, "ticket_id").clone())).collect();
    let mut out = json_map(json!({ "conversationId": get(first, "conversation_id"), "recordId": get(first, "contact_id") }));
    if !tickets.is_empty() {
        out.insert("ticketIds".into(), Value::Object(tickets));
    }
    if listed {
        out.insert("messageIds".into(), json!(messages.iter().map(id_of).collect::<Vec<_>>()));
    }
    out
}

async fn messages(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<Row>, Error> {
    rows_of(
        db,
        "SELECT id, conversation_id, contact_id, ticket_id, direction, from_address, to_addresses, channel, channel_account_id, version, jsonb_build_object('callId', call -> 'callId') AS call
       FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL ORDER BY at, id",
        &args(place, [arr(ids)]),
    )
    .await
}

async fn put(db: &Db, place: &Place, ids: &[String], from_contact: &str, into: &Row) -> Result<(), Error> {
    let (conversation, contact) = (id_of(into), s(into, "contact_id"));
    db.execute(
        "UPDATE messages SET conversation_id = $4, contact_id = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
        &args(place, [arr(ids), p(conversation.as_str()), p(contact.as_str())]),
    )
    .await?;
    db.execute(
        "UPDATE message_attachments SET conversation_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND message_id = ANY ($3::uuid[])",
        &args(place, [arr(ids), p(conversation.as_str())]),
    )
    .await?;
    db.execute(
        "UPDATE record_files f SET record_id = $4 FROM message_attachments a WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.message_id = ANY ($3::uuid[])
       AND f.sub_account_id = a.sub_account_id AND f.account_id = a.account_id AND f.id = a.file_id AND f.record_id = $5",
        &args(place, [arr(ids), p(contact.as_str()), p(from_contact)]),
    )
    .await?;
    Ok(())
}

async fn settle(ctx: &Ctx, db: &Db, place: &Place, ids: &[String], from: &Row, into: &Row) -> Result<(), Error> {
    let (from_id, into_id) = (id_of(from), id_of(into));
    let both = || args(place, [p(from_id.as_str()), p(into_id.as_str()), arr(ids)]);
    db.execute(
        "UPDATE tickets t SET conversation_id = $4, contact_id = c.contact_id FROM conversations c
      WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.conversation_id = $3 AND c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $4
        AND EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id = ANY ($5::uuid[]) AND m.ticket_id = t.id)
        AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.ticket_id = t.id)",
        &both(),
    )
    .await?;
    let unread = one_of(
        db,
        &format!(
            "SELECT count(*) FILTER (WHERE n.id = ANY ($5::uuid[])) AS n FROM (
         SELECT m.id FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND (m.conversation_id = $3 OR m.conversation_id = $4 AND m.id = ANY ($5::uuid[]))
            AND m.direction = 'inbound' AND m.deleted_at IS NULL AND NOT ({MAILBOX_MAIL}) ORDER BY m.at DESC, m.id DESC LIMIT {}) n",
            int(from, "unread_count").max(0)
        ),
        &both(),
    )
    .await?
    .map_or(0, |row| int(&row, "n"));
    for (id, more, opens) in [(&from_id, -unread, false), (&into_id, unread, unread > 0)] {
        db.execute(
            &format!(
                "UPDATE conversations c SET unread_count = greatest(0, c.unread_count + $4), suggested_reply = NULL, suggested_at = NULL, suggested_after = NULL,
          last_message_id = n.id, last_activity_at = coalesce(n.at, c.last_activity_at), channel = coalesce(n.channel, c.channel), channel_account_id = CASE WHEN n.id IS NULL THEN c.channel_account_id ELSE n.channel_account_id END,
          status = CASE WHEN $5 AND c.status IN ('closed', 'snoozed') THEN 'open' ELSE c.status END,
          snoozed_until = CASE WHEN $5 THEN NULL ELSE c.snoozed_until END,
          deleted_at = CASE WHEN EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.deleted_at IS NULL)
                              OR EXISTS (SELECT 1 FROM tickets t WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.conversation_id = $3) THEN NULL ELSE now() END
         FROM (SELECT 1) one
         LEFT JOIN (SELECT m.id, m.at, m.channel, m.channel_account_id FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3
                       AND m.direction <> 'internal' AND m.deleted_at IS NULL AND NOT ({MAILBOX_MAIL}) ORDER BY m.at DESC, m.id DESC LIMIT 1) n ON true
        WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $3"
            ),
            &args(place, [p(id.as_str()), Param::from(more), Param::from(opens)]),
        )
        .await?;
    }
    for closed in closed_on_a_question(db, place, ids, Some(&from_id)).await? {
        update_object(db, place, &CONVERSATION, &id_of(&closed), &set_of([("status", json!("open"))])).await?;
    }
    let moved = messages(db, place, ids).await?;
    let calls = moved.iter().filter_map(|m| get(m, "call").get("callId").and_then(Value::as_str).map(str::to_owned)).collect();
    follow_entries(ctx, place, &EntriesMoved { message_ids: ids.to_vec(), call_ids: calls, from_id: s(from, "contact_id"), to_id: s(into, "contact_id") }).await
}

async fn place_for(ctx: &Ctx, db: &Db, place: &Place, from: &Row, contact_id: &str, sample: &Row) -> Result<Row, Error> {
    let proved = truthy(from, "contact_verified");
    let extra = ConversationExtra {
        contact_verified: (!proved).then_some(false),
        chat_handle: if proved { None } else { other_side(sample) },
        post_id: text(from, "post_id"),
        ..ConversationExtra::default()
    };
    Ok(conversation_for(ctx, db, place, contact_id, &s(sample, "channel"), text(sample, "channel_account_id").as_deref(), &extra).await?.0)
}

pub async fn move_messages(ctx: &Ctx, db: &Db, place: &Place, from: &Row, ids: &[String], contact_id: &str, handle: Option<(&str, &str)>) -> Result<Row, Error> {
    let before = messages(db, place, ids).await?;
    let Some(newest) = before.last() else { return Err(Error::other("no message to move")) };
    let into = place_for(ctx, db, place, from, contact_id, newest).await?;
    put(db, place, ids, &s(from, "contact_id"), &into).await?;
    settle(ctx, db, place, ids, from, &into).await?;
    db.execute(
        "UPDATE messages m SET ticket_id = NULL WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id = ANY ($3::uuid[]) AND m.ticket_id IS NOT NULL
       AND NOT EXISTS (SELECT 1 FROM tickets t WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = m.ticket_id AND t.conversation_id = m.conversation_id)",
        &args(place, [arr(ids)]),
    )
    .await?;
    let after = messages(db, place, ids).await?;
    let (Some(first), false) = (before.first(), after.is_empty()) else { return Err(Error::other("the messages to move are gone")) };
    let (mut was, mut is) = (placed(&before, true), placed(&after, false));
    if let Some((account, address)) = handle {
        let (holder, typed) = teach(db, place, account, address, contact_id, Some(true)).await?.unwrap_or_else(|| (s(from, "contact_id"), false));
        was.insert("sender".into(), json!({ "contactId": holder, "typedKnown": typed }));
        is.insert("sender".into(), json!({ "contactId": contact_id, "typedKnown": true, "at": iso_ms(database_now(db).await?) }));
    }
    ctx.activity.change(ChangeLine::new(PLACED, id_of(first), Some(was), Some(is), Some(1), 1));
    Ok(into)
}

fn given_by_staff(except: &str) -> String {
    let chat = "@> jsonb_build_array(jsonb_build_object('channel_account_id', h.channel_account_id, 'handle', h.handle))";
    format!(
        "EXISTS (SELECT 1 FROM activity_log_lines l
         LEFT JOIN messages m ON l.record_kind = '{PLACED}' AND m.sub_account_id = l.sub_account_id AND m.account_id = l.account_id AND m.id = l.record_id
        WHERE l.account_id = h.account_id AND l.sub_account_id = h.sub_account_id AND l.record_kind IN ('{JOINED}', '{PLACED}') AND l.record_id <> ALL ({except}::uuid[])
          AND CASE WHEN l.record_kind = '{JOINED}' THEN l.after ->> 'typedKnown' = 'true' AND l.after ->> 'contactId' = h.contact_id::text AND l.after -> 'chats' {chat}
                     AND (l.after -> 'handles' {chat} OR NOT EXISTS (SELECT 1 FROM activity_log u WHERE u.account_id = l.account_id AND u.undo_of = l.entry_id))
                   ELSE l.after #>> '{{sender,typedKnown}}' = 'true' AND l.before #>> '{{sender,typedKnown}}' = 'false' AND l.after #>> '{{sender,contactId}}' = h.contact_id::text
                     AND m.channel_account_id = h.channel_account_id AND h.handle = CASE WHEN m.direction = 'outbound' THEN m.to_addresses[1] ELSE m.from_address END END)"
    )
}

async fn keep_marked(db: &Db, place: &Place, account_id: &str, handle: &str, except: &[String]) -> Result<(), Error> {
    let given = given_by_staff("$5");
    let sql = format!("UPDATE channel_handles h SET typed_known = true WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4 AND NOT verified AND NOT typed_known AND {given}");
    db.execute(&sql, &args(place, [p(account_id), p(handle), arr(except)])).await?;
    Ok(())
}

async fn teach(db: &Db, place: &Place, account_id: &str, handle: &str, contact_id: &str, typed_known: Option<bool>) -> Result<Option<(String, bool)>, Error> {
    let key = args(place, [p(account_id), p(handle)]);
    let given = given_by_staff("'{}'");
    let was = one_of(db, &format!("SELECT contact_id, typed_known AND NOT {given} AS typed_known FROM channel_handles h WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4 FOR UPDATE"), &key).await?;
    let mut set = key;
    set.extend([p(contact_id), Param::from(typed_known)]);
    db.execute(
        "INSERT INTO channel_handles (sub_account_id, account_id, channel_account_id, handle, contact_id) VALUES ($1, $2, $3, $4, $5)
     ON CONFLICT (sub_account_id, account_id, channel_account_id, handle) DO UPDATE SET contact_id = EXCLUDED.contact_id,
       typed_known = NOT channel_handles.verified AND coalesce($6::boolean, channel_handles.typed_known)",
        &set,
    )
    .await?;
    Ok(was.map(|row| (s(&row, "contact_id"), truthy(&row, "typed_known"))))
}

pub async fn handle_of(db: &Db, place: &Place, account_id: &str, address: &str) -> Result<Option<String>, Error> {
    let found = one_of(db, "SELECT contact_id FROM channel_handles WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4", &args(place, [p(account_id), p(address)])).await?;
    Ok(found.map(|row| s(&row, "contact_id")))
}

pub async fn holders_of(ctx: &Ctx, db: &Db, place: &Place, account_id: Option<&str>, address: &str) -> Result<Vec<String>, Error> {
    if let Some(account_id) = account_id {
        if let Some(contact_id) = handle_of(db, place, account_id, address).await? {
            return Ok(vec![contact_id]);
        }
    }
    let field = if address.contains('@') {
        "email"
    } else if address.starts_with('+') {
        "phone"
    } else {
        return Ok(Vec::new());
    };
    Ok(contacts_with(ctx, field, &madops_base::shared::js::to_lower(address)).await?.iter().map(|c| str_of(c.get("id").unwrap_or(&Value::Null))).collect())
}

pub struct PlacedUndo;

fn conversation_in(state: &Value) -> String {
    str_of(state.get("conversationId").unwrap_or(&Value::Null))
}

#[async_trait]
impl RecordUndoTarget for PlacedUndo {
    fn judges_itself(&self) -> bool {
        true
    }

    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one_of(db, "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &args(place, [p(id)])).await?;
        Ok(row.map(|_| 1))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let gone = || invalid("entryId", "These messages are deleted, so they stay where they are.");
        let now = messages(db, place, &strings(&state["messageIds"])).await?;
        let Some(holder) = now.first().map(|m| s(m, "contact_id")) else { return Err(gone().into()) };
        let mut into = load_object(db, place, &CONVERSATION, &conversation_in(state), true).await?.ok_or_else(gone)?;
        if !get(&into, "deleted_at").is_null() {
            into = live_conversation_of(db, place, &s(&into, "contact_id"), true).await?.unwrap_or(into);
        }
        let ids: Vec<String> = now.iter().map(id_of).collect();
        put(db, place, &ids, &holder, &into).await?;
        db.execute(
            "UPDATE messages m SET ticket_id = ($4::jsonb ->> m.id::text)::uuid WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id = ANY ($3::uuid[])",
            &args(place, [arr(&ids), p(state.get("ticketIds").map_or_else(|| "{}".to_owned(), Value::to_string))]),
        )
        .await?;
        let sender = |state: &Value| state.get("sender").map(|sender| str_of(&sender["contactId"]));
        let first = now.iter().find(|m| id_of(m) == id).unwrap_or(&now[0]);
        if let (Some(account), Some(handle), Some(to), Some(from)) = (text(first, "channel_account_id"), other_side(first), sender(state), was.and_then(sender)) {
            if handle_of(db, place, &account, &handle).await?.as_deref() == Some(&from) {
                teach(db, place, &account, &handle, &to, state["sender"]["typedKnown"].as_bool()).await?;
                keep_marked(db, place, &account, &handle, &[]).await?;
            }
        }
        let after = messages(db, place, &ids).await?;
        let both = |rows: &[Row], listed: bool, state: Option<&Value>| {
            let mut out = placed(rows, listed);
            if let Some(sender) = state.and_then(|state| state.get("sender")) {
                out.insert("sender".into(), sender.clone());
            }
            out
        };
        Ok(Restored { version: 1, also_changed: None, put: Some(Put { before: Some(both(&now, true, was)), after: Some(both(&after, false, Some(state))) }) })
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        for item in items {
            let Some(was) = &item.was else { continue };
            let ids = strings(&was["messageIds"]);
            let Some(back) = messages(db, place, &ids).await?.pop() else { continue };
            let back_to = s(&back, "contact_id");
            if find_records(db, place, std::slice::from_ref(&back_to), false).await?.get(&back_to).is_none_or(|contact| contact.deleted_at.is_some()) {
                return Err(invalid("entryId", "The Contact these messages would go back to is in the trash. Restore the Contact first.").into());
            }
            let (from, into) = (conversation_in(was), s(&back, "conversation_id"));
            if from != into {
                if let (Some(from), Some(into)) = (load_object(db, place, &CONVERSATION, &from, true).await?, load_object(db, place, &CONVERSATION, &into, true).await?) {
                    settle(ctx, db, place, &ids, &from, &into).await?;
                    ctx.activity.event(moved_event(&ids, &from, &into));
                }
            }
            if let (Some(holder), Some(since)) = (was["sender"]["contactId"].as_str(), was["sender"]["at"].as_str()) {
                sort_since(ctx, place, holder, &back_to, since).await?;
            }
        }
        Ok(())
    }
}

pub async fn hand_over_all(ctx: &Ctx, db: &Db, place: &Place, conversations: &[Row], merged_id: &str, kept_id: &str, now: &str) -> Result<Vec<Row>, Error> {
    let chats = rows_of(
        db,
        &format!("UPDATE channel_handles h SET typed_known = true WHERE sub_account_id = $1 AND account_id = $2 AND contact_id IN ($3, $4) AND NOT verified AND (NOT typed_known OR {}) RETURNING channel_account_id, handle", given_by_staff("'{}'")),
        &args(place, [p(merged_id), p(kept_id)]),
    )
    .await?;
    let handles = rows_of(
        db,
        "UPDATE channel_handles SET contact_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 RETURNING channel_account_id, handle",
        &args(place, [p(merged_id), p(kept_id)]),
    )
    .await?;
    let ids: Vec<String> = conversations.iter().map(id_of).collect();
    let after = give_conversations(db, place, &ids, merged_id, kept_id).await?;
    let state = |contact_id: &str| json_map(json!({ "contactId": contact_id, "conversationIds": ids, "handles": handles, "chats": chats, "typedKnown": contact_id == kept_id }));
    let mut is = state(kept_id);
    is.insert("at".into(), json!(now));
    ctx.activity.change(ChangeLine::new(JOINED, merged_id, Some(state(merged_id)), Some(is), Some(1), 1));
    Ok(after)
}

async fn give_conversations(db: &Db, place: &Place, ids: &[String], from: &str, to: &str) -> Result<Vec<Row>, Error> {
    let params = args(place, [arr(ids), p(from), p(to)]);
    let given = rows_of(db, "UPDATE conversations SET contact_id = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND contact_id = $4 RETURNING *", &params).await?;
    let params = args(place, [arr(&given.iter().map(id_of).collect::<Vec<_>>()), p(to)]);
    for table in ["messages", "tickets"] {
        db.execute(&format!("UPDATE {table} SET contact_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = ANY ($3::uuid[])"), &params).await?;
    }
    Ok(given)
}

pub struct JoinedUndo;

#[async_trait]
impl RecordUndoTarget for JoinedUndo {
    fn judges_itself(&self) -> bool {
        true
    }

    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(find_records(db, place, &[id.to_owned()], true).await?.get(id).map(|_| 1))
    }

    async fn restore(&self, db: &Db, place: &Place, _id: &str, state: &Value, was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let of = |value: &Value| str_of(value.get("contactId").unwrap_or(&Value::Null));
        let (to, from) = (of(state), was.map(of).unwrap_or_default());
        give_conversations(db, place, &strings(&state["conversationIds"]), &from, &to).await?;
        for chat in state["chats"].as_array().into_iter().flatten() {
            db.execute(
                "UPDATE channel_handles SET typed_known = $7 WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4 AND contact_id IN ($5, $6)",
                &args(place, [p(str_of(&chat["channel_account_id"])), p(str_of(&chat["handle"])), p(from.as_str()), p(to.as_str()), Param::from(state["typedKnown"] == true)]),
            )
            .await?;
        }
        for handle in state["handles"].as_array().into_iter().flatten() {
            db.execute(
                "UPDATE channel_handles SET contact_id = $6 WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND handle = $4 AND contact_id = $5",
                &args(place, [p(str_of(&handle["channel_account_id"])), p(str_of(&handle["handle"])), p(from.as_str()), p(to.as_str())]),
            )
            .await?;
        }
        Ok(Restored { version: 1, also_changed: None, put: None })
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let undone: Vec<String> = items.iter().map(|item| item.record_id.clone()).collect();
        for item in items {
            let Some(was) = &item.was else { continue };
            for chat in was["chats"].as_array().into_iter().flatten() {
                keep_marked(db_of(ctx)?, place, &str_of(&chat["channel_account_id"]), &str_of(&chat["handle"]), &undone).await?;
            }
            let (Some(kept), Some(since)) = (was["contactId"].as_str(), was["at"].as_str()) else { continue };
            for (holder, other) in [(kept, item.record_id.as_str()), (item.record_id.as_str(), kept)] {
                sort_since(ctx, place, holder, other, since).await?;
            }
        }
        Ok(())
    }
}

async fn sort_since(ctx: &Ctx, place: &Place, holder: &str, other: &str, since: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let Some(from) = live_conversation_of(db, place, holder, true).await? else { return Ok(()) };
    let came = rows_of(
        db,
        &format!(
            "SELECT m.id, m.direction, m.from_address, m.to_addresses, m.channel_account_id FROM messages m
          WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.created_at > $4 AND m.deleted_at IS NULL AND {OTHER_SIDE} IS NOT NULL ORDER BY m.at, m.id"
        ),
        &args(place, [p(id_of(&from)), p(since)]),
    )
    .await?;
    let mut by_address: BTreeMap<String, Vec<&Row>> = BTreeMap::new();
    for row in &came {
        by_address.entry(madops_base::shared::js::to_lower(&other_side(row).unwrap_or_default())).or_default().push(row);
    }
    let mut ids = Vec::new();
    for rows in by_address.values() {
        let Some(wrote) = rows.iter().find(|row| s(row, "direction") == "inbound") else { continue };
        let holders = holders_of(ctx, db, place, text(wrote, "channel_account_id").as_deref(), &other_side(wrote).unwrap_or_default()).await?;
        if holders.iter().any(|id| id == other) && !holders.iter().any(|id| id == holder) {
            ids.extend(rows.iter().map(|row| id_of(row)));
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let into = move_messages(ctx, db, place, &from, &ids, other, None).await?;
    ctx.activity.event(moved_event(&ids, &from, &into));
    Ok(())
}

pub fn moved_event(ids: &[String], from: &Row, into: &Row) -> madops_base::context::BusinessEventInput {
    madops_base::context::BusinessEventInput {
        record_kind: Some(CONVERSATION.kind.to_owned()),
        record_id: Some(id_of(into)),
        ..madops_base::context::BusinessEventInput::new(
            "conversations.messages.moved",
            json_map(json!({ "messageIds": ids, "fromConversationId": id_of(from), "conversationId": id_of(into), "fromContactId": s(from, "contact_id"), "contactId": s(into, "contact_id") })),
        )
    }
}
