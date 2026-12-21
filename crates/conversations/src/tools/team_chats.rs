// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::node_base64;
use madops_base::json::iso_ms;
use madops_base::record::access::{holds_owner_role, is_admin, user_in_sub_account};
use madops_base::record::attachments::{CreatedBy, OwnedFile, add_owned_file};
use madops_base::record::util::{EXAMPLE_ID, acting_user, forbidden, lock_key};
use madops_base::record::{Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::shared::js::slice;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::deps::deps_of;
use crate::objects::{TEAM_CHAT, TEAM_CHAT_MESSAGE, change_object, log_object};
use crate::providers::signature_scan;
use crate::schemas::{id, instant};
use crate::store::MODULE;
use crate::tools::channels::json_map;
use crate::util::{Row, arr, get, id_of, iso_at, num, one_of, p, rows_of, s, str_of, strings, text, unique};

pub const TEAM_CHAT_FILE_OWNER: &str = "team-chat";
const MAX_FILE_BYTES: usize = 25 * 1024 * 1024;

fn team_chat() -> z::Schema {
    z::object([
        ("id", id()),
        ("memberIds", z::array(id())),
        ("name", z::string().nullable()),
        ("lastMessage", z::object([("authorId", id()), ("body", z::string()), ("at", instant())]).nullable()),
        ("unreadCount", z::number().int().nonnegative()),
        ("createdAt", instant()),
    ])
}

fn chat_file() -> z::Schema {
    z::object([("id", id()), ("name", z::string()), ("contentType", z::string()), ("sizeBytes", z::number().int().nonnegative())])
}

fn chat_message() -> z::Schema {
    z::object([("id", id()), ("chatId", id()), ("authorId", id()), ("body", z::string()), ("files", z::array(chat_file())), ("at", instant())])
}

fn place_ids(place: &Place) -> [madops_base::db::Param; 2] {
    [p(place.sub_account_id.as_str()), p(place.account_id.as_str())]
}

pub async fn in_team_chat(ctx: &Ctx, place: &Place, chat_id: &str) -> Result<bool, Error> {
    let Some(user) = acting_user(&ctx.tenant) else { return Ok(false) };
    let [sub, account] = place_ids(place);
    Ok(one_of(
        db_of(ctx)?,
        "SELECT 1 FROM team_chats WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL AND $4 = ANY (member_ids)",
        &[sub, account, p(chat_id), p(user)],
    )
    .await?
    .is_some())
}

async fn admin_or_owner(ctx: &Ctx, place: &Place) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    Ok(is_admin(ctx, place, Some(MODULE)).await? || holds_owner_role(db, &ctx.tenant, None).await? || holds_owner_role(db, &ctx.tenant, Some(&place.sub_account_id)).await?)
}

pub async fn may_undo_team_chat_message(ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
    let [sub, account] = place_ids(place);
    let row = one_of(db_of(ctx)?, "SELECT author_id, chat_id FROM team_chat_messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[sub, account, p(id)]).await?;
    let Some(row) = row else { return Err(not_found().into()) };
    if text(&row, "author_id") == acting_user(&ctx.tenant) {
        return Ok(());
    }
    if admin_or_owner(ctx, place).await? {
        return Ok(());
    }
    if !in_team_chat(ctx, place, &s(&row, "chat_id")).await? {
        return Err(not_found().into());
    }
    Err(forbidden("Only who wrote a chat message, an Admin or an Owner may undo it.", None).into())
}

pub async fn after_undo_team_chat(ctx: &Ctx, place: &Place, items: &[(String, Value)]) -> Result<(), Error> {
    let user = acting_user(&ctx.tenant);
    for (record_id, was) in items {
        let state = match was.get("value") {
            Some(value) if !value.is_null() => value,
            _ => was,
        };
        let Some(before) = state.get("memberIds").and_then(Value::as_array) else { continue };
        if state.get("deletedAt").is_some_and(|d| !d.is_null()) {
            continue;
        }
        let [sub, account] = place_ids(place);
        let now = one_of(db_of(ctx)?, "SELECT member_ids, created_by, deleted_at FROM team_chats WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[sub, account, p(record_id.as_str())]).await?;
        let left: Vec<String> = match &now {
            Some(now) if get(now, "deleted_at").is_null() => strings(get(now, "member_ids")),
            _ => Vec::new(),
        };
        let starter = now.as_ref().and_then(|n| text(n, "created_by")).or_else(|| state.get("createdBy").and_then(Value::as_str).map(str::to_owned));
        let out: Vec<String> = before.iter().map(str_of).filter(|id| Some(id) != user.as_ref() && !left.contains(id)).collect();
        if out.is_empty() || starter == user || admin_or_owner(ctx, place).await? {
            continue;
        }
        return Err(forbidden("Only who started the chat, an Admin or an Owner takes others out of it, so this undo is theirs to make.", None).into());
    }
    Ok(())
}

pub async fn may_undo_team_chat(ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
    if in_team_chat(ctx, place, id).await? {
        return Ok(());
    }
    if !admin_or_owner(ctx, place).await? {
        return Err(not_found().into());
    }
    Ok(())
}

async fn files_of(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<Value>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let [sub, account] = place_ids(place);
    let found = rows_of(
        db,
        "SELECT id, name, content_type, size FROM owned_files WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL",
        &[sub, account, arr(ids)],
    )
    .await?;
    Ok(ids
        .iter()
        .filter_map(|id| found.iter().find(|f| id_of(f) == *id))
        .map(|f| json!({ "id": id_of(f), "name": s(f, "name"), "contentType": s(f, "content_type"), "sizeBytes": z::number_value(num(f, "size")) }))
        .collect())
}

fn iso(row: &Row, column: &str) -> String {
    iso_at(row, column).unwrap_or_else(|| iso_ms(0))
}

async fn messages_out(db: &Db, place: &Place, list: &[Row]) -> Result<Vec<Value>, Error> {
    let all: Vec<String> = list.iter().flat_map(|m| strings(get(m, "file_ids"))).collect();
    let files = files_of(db, place, &all).await?;
    Ok(list
        .iter()
        .map(|m| {
            let own: Vec<Value> = strings(get(m, "file_ids"))
                .iter()
                .flat_map(|id| files.iter().filter(|f| f.get("id").and_then(Value::as_str) == Some(id.as_str())).cloned().collect::<Vec<_>>())
                .collect();
            json!({ "id": id_of(m), "chatId": s(m, "chat_id"), "authorId": s(m, "author_id"), "body": s(m, "body"), "files": own, "at": iso(m, "at") })
        })
        .collect())
}

async fn require_teammates(db: &Db, place: &Place, ids: &[String], field: &str) -> Result<(), Error> {
    for (i, id) in ids.iter().enumerate() {
        if !user_in_sub_account(db, place, id).await?.ok {
            return Err(invalid(&format!("{field}.{i}"), "that User cannot work in this Sub-account.").into());
        }
    }
    Ok(())
}

fn me(ctx: &Ctx) -> Result<String, Error> {
    acting_user(&ctx.tenant).ok_or_else(|| forbidden("Internal chat is between Users: sign in as one, or act for one.", None).into())
}

async fn member_chat(db: &Db, place: &Place, chat_id: &str, user: &str, lock: bool) -> Result<Row, Error> {
    let [sub, account] = place_ids(place);
    let row = one_of(
        db,
        &format!(
            "SELECT * FROM team_chats WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL AND $4 = ANY (member_ids){}",
            if lock { " FOR UPDATE" } else { "" }
        ),
        &[sub, account, p(chat_id), p(user)],
    )
    .await?;
    row.ok_or_else(|| not_found().into())
}

async fn chats_out(db: &Db, place: &Place, user: &str, list: &[Row]) -> Result<Vec<Value>, Error> {
    if list.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = list.iter().map(id_of).collect();
    let [sub, account] = place_ids(place);
    let mut last: HashMap<String, Row> = HashMap::new();
    for m in rows_of(
        db,
        "SELECT DISTINCT ON (chat_id) * FROM team_chat_messages WHERE sub_account_id = $1 AND account_id = $2 AND chat_id = ANY ($3::uuid[]) AND deleted_at IS NULL ORDER BY chat_id, at DESC, id DESC",
        &[sub, account, arr(&ids)],
    )
    .await?
    {
        last.insert(s(&m, "chat_id"), m);
    }
    let [sub, account] = place_ids(place);
    let mut unread: HashMap<String, f64> = HashMap::new();
    for u in rows_of(
        db,
        "SELECT m.chat_id, count(*)::text AS n FROM team_chat_messages m
       LEFT JOIN team_chat_reads r ON r.sub_account_id = m.sub_account_id AND r.account_id = m.account_id AND r.chat_id = m.chat_id AND r.user_id = $4
      WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.chat_id = ANY ($3::uuid[]) AND m.deleted_at IS NULL AND m.author_id <> $4 AND (r.read_at IS NULL OR m.at > r.read_at)
      GROUP BY m.chat_id",
        &[sub, account, arr(&ids), p(user)],
    )
    .await?
    {
        unread.insert(s(&u, "chat_id"), num(&u, "n"));
    }
    Ok(list
        .iter()
        .map(|c| {
            let last_message = last.get(&id_of(c)).map_or(Value::Null, |m| json!({ "authorId": s(m, "author_id"), "body": s(m, "body"), "at": iso(m, "at") }));
            json!({
                "id": id_of(c),
                "memberIds": get(c, "member_ids"),
                "name": get(c, "name"),
                "lastMessage": last_message,
                "unreadCount": z::number_value(unread.get(&id_of(c)).copied().unwrap_or(0.0)),
                "createdAt": iso(c, "created_at"),
            })
        })
        .collect())
}

async fn chat_out(db: &Db, place: &Place, user: &str, chat: &Row) -> Result<Value, Error> {
    chats_out(db, place, user, std::slice::from_ref(chat)).await?.into_iter().next().ok_or_else(|| Error::other("a chat read back empty"))
}

pub async fn team_chats_seen(ctx: &Ctx, place: &Place, ids: &[String], messages: bool) -> Result<HashSet<String>, Error> {
    let Some(user) = acting_user(&ctx.tenant).filter(|_| !ids.is_empty()) else { return Ok(HashSet::new()) };
    let [sub, account] = place_ids(place);
    let found = rows_of(
        db_of(ctx)?,
        if messages {
            "SELECT m.id FROM team_chat_messages m JOIN team_chats c ON c.sub_account_id = m.sub_account_id AND c.account_id = m.account_id AND c.id = m.chat_id
          WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id = ANY ($3::uuid[]) AND $4 = ANY (c.member_ids)"
        } else {
            "SELECT id FROM team_chats WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND $4 = ANY (member_ids)"
        },
        &[sub, account, arr(ids), p(user)],
    )
    .await?;
    Ok(found.iter().map(id_of).collect())
}

fn ids_in(input: &Value, key: &str) -> Vec<String> {
    strings(input.get(key).unwrap_or(&Value::Null))
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user = me(&ctx)?;
    let user_ids = ids_in(&input, "userIds");
    let mut members = unique(std::iter::once(user.clone()).chain(user_ids.iter().cloned()));
    members.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    if members.len() < 2 {
        return Err(invalid("userIds", "Name at least one teammate besides yourself.").into());
    }
    require_teammates(db, &place, &user_ids, "userIds").await?;
    let name = input.get("name").and_then(Value::as_str).map(str::to_owned);
    let joined = members.join(",");
    lock_key(db, &["conversations.team-chats.start", &place.sub_account_id, &joined, name.as_deref().unwrap_or("")]).await?;
    let [sub, account] = place_ids(&place);
    let existing = one_of(
        db,
        "SELECT * FROM team_chats WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND member_ids @> $3::uuid[] AND member_ids <@ $3::uuid[] AND name IS NOT DISTINCT FROM $4::text ORDER BY created_at LIMIT 1",
        &[sub, account, arr(&members), p(name.clone())],
    )
    .await?;
    if let Some(existing) = existing {
        return Ok(kept(&ctx, chat_out(db, &place, &user, &existing).await?));
    }
    let [sub, account] = place_ids(&place);
    let row = one_of(
        db,
        "INSERT INTO team_chats (sub_account_id, account_id, id, member_ids, name, created_by, created_at) VALUES ($1, $2, $3, $4::uuid[], $5, $6, $7) RETURNING *",
        &[sub, account, p(new_id()), arr(&members), p(name), p(user.as_str()), p(iso_ms(deps.now()))],
    )
    .await?
    .ok_or_else(|| Error::other("a new chat came back empty"))?;
    log_object(&ctx, &TEAM_CHAT, None, &row);
    chat_out(db, &place, &user, &row).await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user = me(&ctx)?;
    let [sub, account] = place_ids(&place);
    let found = rows_of(
        db,
        "SELECT * FROM team_chats WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND $3 = ANY (member_ids) ORDER BY coalesce(last_message_at, created_at) DESC, id DESC LIMIT 200",
        &[sub, account, p(user.as_str())],
    )
    .await?;
    let chats = chats_out(db, &place, &user, &found).await?;
    let unread_of = |c: &Value| c.get("unreadCount").map_or(0.0, crate::util::num_of);
    let total: f64 = chats.iter().map(unread_of).sum();
    let shown: Vec<Value> = if input.get("unread") == Some(&Value::Bool(true)) { chats.into_iter().filter(|c| unread_of(c) > 0.0).collect() } else { chats };
    Ok(json!({ "chats": shown, "unreadTotal": z::number_value(total) }))
}

async fn get_chat(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user = me(&ctx)?;
    let chat = member_chat(db, &place, &input.get("id").map(str_of).unwrap_or_default(), &user, false).await?;
    chat_out(db, &place, &user, &chat).await
}

async fn messages(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user = me(&ctx)?;
    let chat = member_chat(db, &place, &input.get("chatId").map(str_of).unwrap_or_default(), &user, false).await?;
    let [sub, account] = place_ids(&place);
    let found = rows_of(
        db,
        "SELECT * FROM (SELECT * FROM team_chat_messages WHERE sub_account_id = $1 AND account_id = $2 AND chat_id = $3 AND deleted_at IS NULL ORDER BY at DESC, id DESC LIMIT 200) x ORDER BY at, id",
        &[sub, account, p(id_of(&chat))],
    )
    .await?;
    let read = iso_ms(deps.now());
    let (kept_sub, kept_account, kept_chat, kept_user) = (place.sub_account_id.clone(), place.account_id.clone(), id_of(&chat), user.clone());
    ctx.keep(Box::new(move |kept_db: Db| {
        Box::pin(async move {
            kept_db
                .execute(
                    "INSERT INTO team_chat_reads (sub_account_id, account_id, chat_id, user_id, read_at) VALUES ($1, $2, $3, $4, $5)
           ON CONFLICT (sub_account_id, account_id, chat_id, user_id) DO UPDATE SET read_at = greatest(team_chat_reads.read_at, EXCLUDED.read_at)",
                    &[p(kept_sub.as_str()), p(kept_account.as_str()), p(kept_chat.as_str()), p(kept_user.as_str()), p(read.as_str())],
                )
                .await?;
            Ok(())
        })
    }));
    let mut out = chat_out(db, &place, &user, &chat).await?;
    if let Some(o) = out.as_object_mut() {
        o.insert("unreadCount".into(), json!(0));
    }
    Ok(json!({ "chat": out, "messages": messages_out(db, &place, &found).await? }))
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user = me(&ctx)?;
    let chat = member_chat(db, &place, &input.get("chatId").map(str_of).unwrap_or_default(), &user, true).await?;
    let asked = ids_in(&input, "fileIds");
    let file_ids = unique(asked.iter().cloned());
    let body = input.get("body").map(str_of).unwrap_or_default();
    if body.is_empty() && file_ids.is_empty() {
        return Err(invalid("body", "Write something, or add a file.").into());
    }
    if !file_ids.is_empty() {
        let [sub, account] = place_ids(&place);
        let mine = rows_of(
            db,
            &format!(
                "SELECT f.id FROM owned_files f WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = ANY ($3::uuid[]) AND f.deleted_at IS NULL
              AND f.owner_kind = '{TEAM_CHAT_FILE_OWNER}' AND f.owner_id = $4 AND f.created_by_id = $5
              AND NOT EXISTS (SELECT 1 FROM team_chat_messages m WHERE m.sub_account_id = f.sub_account_id AND m.account_id = f.account_id AND f.id = ANY (m.file_ids))"
            ),
            &[sub, account, arr(&file_ids), p(id_of(&chat)), p(user.as_str())],
        )
        .await?;
        for (i, id) in asked.iter().enumerate() {
            if !mine.iter().any(|f| id_of(f) == *id) {
                return Err(invalid(&format!("fileIds.{i}"), "Upload that file to this chat first (conversations.team-chats.files.upload); each file goes in one message.").into());
            }
        }
    }
    let at = iso_ms(deps.now());
    let [sub, account] = place_ids(&place);
    let row = one_of(
        db,
        "INSERT INTO team_chat_messages (sub_account_id, account_id, id, chat_id, author_id, body, file_ids, at) VALUES ($1, $2, $3, $4, $5, $6, $7::uuid[], $8) RETURNING *",
        &[sub, account, p(new_id()), p(id_of(&chat)), p(user.as_str()), p(body.as_str()), arr(&file_ids), p(at.as_str())],
    )
    .await?
    .ok_or_else(|| Error::other("a new chat message came back empty"))?;
    log_object(&ctx, &TEAM_CHAT_MESSAGE, None, &row);
    let mut set = Map::new();
    set.insert("last_message_at".into(), json!(at));
    change_object(&ctx, db, &place, &TEAM_CHAT, &chat, &set).await?;
    let others: Vec<String> = strings(get(&chat, "member_ids")).into_iter().filter(|id| *id != user).collect();
    let said = if body.is_empty() { format!("Sent {}", if file_ids.len() == 1 { "a file".to_owned() } else { format!("{} files", file_ids.len()) }) } else { body.clone() };
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(TEAM_CHAT.kind.to_owned()),
        record_id: Some(id_of(&chat)),
        ..BusinessEventInput::new(
            "conversations.team-chat.message",
            json_map(json!({
                "chatId": id_of(&chat),
                "messageId": id_of(&row),
                "notify": { "userIds": others, "kind": "message.new", "title": "New message from a teammate", "body": slice(&said, 0, Some(200)), "recordId": id_of(&chat), "recordKind": TEAM_CHAT.kind },
            })),
        )
    });
    messages_out(db, &place, std::slice::from_ref(&row)).await?.into_iter().next().ok_or_else(|| Error::other("a chat message read back empty"))
}

async fn upload(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user = me(&ctx)?;
    let chat = member_chat(db, &place, &input.get("chatId").map(str_of).unwrap_or_default(), &user, false).await?;
    let content = node_base64(&input.get("contentBase64").map(str_of).unwrap_or_default());
    if content.is_empty() {
        return Err(invalid("contentBase64", "The file is empty.").into());
    }
    if content.len() > MAX_FILE_BYTES {
        return Err(invalid("contentBase64", "The file is over 25 MB, the most a chat takes.").into());
    }
    let file_name = input.get("fileName").map(str_of).unwrap_or_default();
    let content_type = input.get("contentType").map(str_of).unwrap_or_default();
    if signature_scan(&content, &file_name) == "infected" {
        return Err(invalid("contentBase64", format!("{file_name} was flagged by the scan, so it cannot be shared.")).into());
    }
    let chat_id = id_of(&chat);
    let file = add_owned_file(
        db,
        &place,
        deps.files()?.as_ref(),
        OwnedFile {
            owner_kind: TEAM_CHAT_FILE_OWNER,
            owner_id: &chat_id,
            name: &file_name,
            content_type: &content_type,
            content: &content,
            created_by: CreatedBy { kind: "user".to_owned(), id: user.clone() },
        },
    )
    .await?;
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(TEAM_CHAT.kind.to_owned()),
        record_id: Some(chat_id.clone()),
        ..BusinessEventInput::new("conversations.team-chat.file-uploaded", json_map(json!({ "chatId": chat_id, "fileId": file.id })))
    });
    Ok(json!({ "id": file.id, "name": slice(&file_name, 0, Some(255)), "contentType": content_type, "sizeBytes": content.len() }))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user = me(&ctx)?;
    let chat = member_chat(db, &place, &input.get("chatId").map(str_of).unwrap_or_default(), &user, true).await?;
    let was = strings(get(&chat, "member_ids"));
    let asked_add = ids_in(&input, "addUserIds");
    for (i, id) in asked_add.iter().enumerate() {
        if !was.contains(id) && !user_in_sub_account(db, &place, id).await?.ok {
            return Err(invalid(&format!("addUserIds.{i}"), "that User cannot work in this Sub-account.").into());
        }
    }
    let add = unique(asked_add.into_iter().filter(|id| !was.contains(id)));
    let remove: Vec<String> = ids_in(&input, "removeUserIds").into_iter().filter(|id| was.contains(id)).collect();
    if remove.contains(&user) {
        return Err(invalid("removeUserIds", "To go yourself, leave the chat (conversations.team-chats.leave).").into());
    }
    if !remove.is_empty() && text(&chat, "created_by").as_deref() != Some(user.as_str()) && !admin_or_owner(&ctx, &place).await? {
        return Err(forbidden("Only who started the chat, an Admin or an Owner takes others out of it.", None).into());
    }
    let mut members = unique(was.iter().filter(|id| !remove.contains(id)).cloned().chain(add.iter().cloned()));
    members.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    if members.len() > 50 {
        return Err(invalid("addUserIds", "A chat holds at most 50 people.").into());
    }
    let mut set = Map::new();
    if let Some(name) = input.get("name") {
        if name != get(&chat, "name") {
            set.insert("name".into(), name.clone());
        }
    }
    let mut sorted_was = was.clone();
    sorted_was.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    if members.join(",") != sorted_was.join(",") {
        set.insert("member_ids".into(), json!(members));
    }
    let changed = !set.is_empty();
    let after = if changed { change_object(&ctx, db, &place, &TEAM_CHAT, &chat, &set).await? } else { chat.clone() };
    let out = chat_out(db, &place, &user, &after).await?;
    if !changed {
        return Ok(kept(&ctx, out));
    }
    if !add.is_empty() {
        let name = s(&after, "name");
        ctx.activity.event(BusinessEventInput {
            record_kind: Some(TEAM_CHAT.kind.to_owned()),
            record_id: Some(id_of(&chat)),
            ..BusinessEventInput::new(
                "conversations.team-chat.members-added",
                json_map(json!({
                    "chatId": id_of(&chat),
                    "userIds": add,
                    "notify": { "userIds": add, "kind": "message.new", "title": "You were added to a team chat", "body": name, "recordId": id_of(&chat), "recordKind": TEAM_CHAT.kind },
                })),
            )
        });
    }
    Ok(out)
}

async fn leave(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user = me(&ctx)?;
    let chat = member_chat(db, &place, &input.get("chatId").map(str_of).unwrap_or_default(), &user, true).await?;
    let rest: Vec<String> = strings(get(&chat, "member_ids")).into_iter().filter(|id| *id != user).collect();
    let mut set = Map::new();
    if rest.is_empty() {
        set.insert("deleted_at".into(), json!(iso_ms(deps.now())));
    } else {
        set.insert("member_ids".into(), json!(rest));
    }
    change_object(&ctx, db, &place, &TEAM_CHAT, &chat, &set).await?;
    Ok(json!({ "id": id_of(&chat), "left": true }))
}

fn views() -> Permission {
    Permission { module: MODULE, action: RoleAction::View }
}

#[allow(clippy::too_many_lines)]
pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "conversations.team-chats.start",
            title: "Start an internal chat",
            description: "Use this to chat with teammates (userIds: the Users besides you, from users.list): it opens the chat you already have with exactly those people, or starts one, optionally named. Only its members read it.",
            input: z::object([("userIds", z::array(id()).min(1.0).max(49.0)), ("name", z::string().trim().min(1.0).max(200.0).optional())]),
            output: team_chat(),
            tables: vec!["team_chats"],
            action_class: ActionClass::Reversible,
            permission: views(),
            examples: vec![json!({ "userIds": [EXAMPLE_ID] })],
            handler: handler(start),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.team-chats.list",
            title: "List internal chats",
            description: "Use this to see your internal chats with teammates, the latest first, each with its last message and how many you have not read (unread: only those).",
            input: z::object([("unread", z::query_boolean().optional())]),
            output: z::object([("chats", z::array(team_chat())), ("unreadTotal", z::number().int().nonnegative())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: views(),
            examples: vec![json!({})],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.team-chats.get",
            title: "Get an internal chat",
            description: "Use this to see one of your internal chats (id from conversations.team-chats.list): its members, name, last message and unread count, without marking it read.",
            input: z::object([("id", id())]),
            output: team_chat(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: views(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get_chat),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.team-chats.messages.list",
            title: "Read an internal chat",
            description: "Use this to read one of your internal chats (id from conversations.team-chats.list), oldest first, the latest 200 messages; it marks the chat read for you.",
            input: z::object([("chatId", id())]),
            output: z::object([("chat", team_chat()), ("messages", z::array(chat_message()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: views(),
            examples: vec![json!({ "chatId": EXAMPLE_ID })],
            handler: handler(messages),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.team-chats.send",
            title: "Write in an internal chat",
            description: "Use this to write to teammates in one of your internal chats, with up to 5 files (fileIds from conversations.team-chats.files.upload); each other member is told in a Notification. Undo takes the message back.",
            input: z::object([("chatId", id()), ("body", z::string().trim().max(10_000.0).default(json!(""))), ("fileIds", z::array(id()).max(5.0).optional())]),
            output: chat_message(),
            tables: vec!["team_chats", "team_chat_messages"],
            action_class: ActionClass::Reversible,
            permission: views(),
            examples: vec![json!({ "chatId": EXAMPLE_ID, "body": "Can you take the 3pm call?" })],
            handler: handler(send),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.team-chats.files.upload",
            title: "Upload a file to an internal chat",
            description: "Use this to add a file (up to 25 MB) to one of your internal chats, then send it in a message with conversations.team-chats.send (fileIds). It is scanned first; a flagged file is refused. Only the chat's members open it.",
            input: z::object([("chatId", id()), ("fileName", z::string().trim().min(1.0).max(255.0)), ("contentType", z::string().min(1.0).max(200.0)), ("contentBase64", z::string().min(1.0))]),
            output: chat_file(),
            tables: vec!["owned_files", "record_file_blobs"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A file waits in the chat until you send it; only its members open it."),
            permission: views(),
            examples: vec![json!({ "chatId": EXAMPLE_ID, "fileName": "schedule.pdf", "contentType": "application/pdf", "contentBase64": "JVBERi0=" })],
            handler: handler(upload),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.team-chats.update",
            title: "Change an internal chat",
            description: "Use this to rename one of your internal chats (chatId from conversations.team-chats.list; name; null takes the name off), add teammates (addUserIds, from users.list) or take members out (removeUserIds: only the chat's starter, an Admin or an Owner takes others out; to go yourself, use conversations.team-chats.leave). Undo puts it back.",
            input: z::object([
                ("chatId", id()),
                ("name", z::string().trim().min(1.0).max(200.0).nullable().optional()),
                ("addUserIds", z::array(id()).max(49.0).optional()),
                ("removeUserIds", z::array(id()).max(49.0).optional()),
            ]),
            output: team_chat(),
            tables: vec!["team_chats"],
            action_class: ActionClass::Reversible,
            permission: views(),
            examples: vec![json!({ "chatId": EXAMPLE_ID, "name": "Front desk" }), json!({ "chatId": EXAMPLE_ID, "addUserIds": [EXAMPLE_ID] })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.team-chats.leave",
            title: "Leave an internal chat",
            description: "Use this to leave one of your internal chats: you stop reading it and hear no more of it; the others keep it. To come back, a member adds you again (conversations.team-chats.update).",
            input: z::object([("chatId", id())]),
            output: z::object([("id", id()), ("left", z::literal(json!(true)))]),
            tables: vec!["team_chats"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Once you leave, the chat is no longer yours to change: a member adds you back."),
            permission: views(),
            examples: vec![json!({ "chatId": EXAMPLE_ID })],
            handler: handler(leave),
            ..Tool::default()
        }),
    ]
}
