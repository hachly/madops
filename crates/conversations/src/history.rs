// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::{is_uuid, new_id};
use madops_base::json::parse_instant_ms;
use madops_base::kit::{hide_secrets, hide_secrets_in};
use madops_base::record::attachments::{CreatedBy, OwnedFile, add_owned_file};
use madops_base::record::state::{find_records, hold_records};
use madops_base::record::util::EXAMPLE_ID;
use madops_base::record::{Place, contact_sight, db_of, invalid, not_found, place_of, record_tool};
use madops_base::seams::search::SourceIndex;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::deps::deps_of;
use crate::schemas::{channel_kind, id, instant, message};
use crate::store::{MODULE, message_sight_sql, messages_out, sees_contact};
use crate::tools::messages::name_others;
use crate::util::{Row, arr, get, id_of, one_of, p, place_params, pv, rows_of, s};
use crate::webhooks::extension_of;

pub const IMPORTED: &str = "imported-message";
pub const SOUND_OWNER: &str = "imported-call";

pub async fn seen_entry(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.push(p(id));
    let found = one_of(db, "SELECT * FROM conversation_history WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
    match found {
        Some(row) if sees_contact(ctx, db, place, &s(&row, "contact_id")).await? => Ok(Some(row)),
        _ => Ok(None),
    }
}

pub async fn has_entries(ctx: &Ctx, db: &Db, place: &Place, contact: &str) -> Result<bool, Error> {
    let mut params = place_params(place);
    params.push(p(contact));
    let found = one_of(db, "SELECT 1 FROM conversation_history WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 LIMIT 1", &params).await?;
    Ok(found.is_some() && sees_contact(ctx, db, place, contact).await?)
}

pub fn read_message() -> z::Schema {
    message().extend([
        ("conversationId", id().nullable()),
        ("imported", z::literal(json!(true)).optional().describe("An import brought it from another CRM: it is on the Contact, in no conversation.")),
    ])
}

pub fn mark(row: &Row, out: &mut Value) {
    if row.contains_key("import_id") {
        out["conversationId"] = Value::Null;
        out["imported"] = json!(true);
    }
}

pub async fn page(ctx: &Ctx, conversation_id: Option<&str>, contact_id: &str, cursor: Option<&str>, limit: i64) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    if !sees_contact(ctx, db, &place, contact_id).await? {
        return Err(not_found().into());
    }
    let after = match cursor {
        None => None,
        Some(cursor) => Some(cursor.split_once('_').filter(|(at, id)| parse_instant_ms(at).is_some() && is_uuid(id)).ok_or_else(|| invalid("cursor", "This cursor is not valid; ask for the first page again."))?),
    };
    let mut params = place_params(&place);
    params.extend([p(contact_id), p(conversation_id.map(str::to_owned)), p(limit + 1), p(after.map(|(at, _)| at.to_owned())), p(after.map(|(_, id)| id.to_owned()))]);
    let sight = message_sight_sql(ctx, &place, &mut params).await?;
    let keys = rows_of(
        db,
        &format!(
            "SELECT x.id, to_char(x.at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS at_key FROM (
               SELECT m.id, m.at FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $4::uuid AND m.deleted_at IS NULL AND {sight}
               UNION ALL
               SELECT h.id, h.at FROM conversation_history h WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.contact_id = $3) x
              WHERE $6::timestamptz IS NULL OR (x.at, x.id) < ($6::timestamptz, $7::uuid) ORDER BY x.at DESC, x.id DESC LIMIT $5"
        ),
        &params,
    )
    .await?;
    let shown = &keys[..keys.len().min(limit as usize)];
    let ids: Vec<String> = shown.iter().map(id_of).collect();
    let mut found = HashMap::new();
    for table in ["messages", "conversation_history"] {
        let mut params = place_params(&place);
        params.push(arr(&ids));
        for row in rows_of(db, &format!("SELECT * FROM {table} WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])"), &params).await? {
            found.insert(id_of(&row), row);
        }
    }
    let rows: Vec<Row> = ids.iter().filter_map(|id| found.remove(id)).collect();
    let mut messages = messages_out(db, &place, &rows, &contact_sight(ctx, &place).await?).await?;
    name_others(db, &place, contact_id, &rows, &mut messages).await?;
    for (row, out) in rows.iter().zip(&mut messages) {
        mark(row, out);
    }
    let last = shown.last().filter(|_| keys.len() > shown.len());
    Ok(json!({ "messages": messages, "cursor": last.map(|last| format!("{}_{}", s(last, "at_key"), id_of(last))) }))
}

const PROOFS: &str = "SELECT f.owner_id FROM owned_files f JOIN consent_entries n ON n.account_id = f.account_id AND lower(n.evidence ->> 'recordingFileId') = f.id::text
      WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.owner_kind = 'imported-call'";

pub async fn delete_entries(db: &Db, which: &str, params: &[Param]) -> Result<Vec<String>, Error> {
    db.query(&format!("SELECT h.id FROM conversation_history h WHERE h.sub_account_id = $1 AND h.account_id = $2 AND {which} ORDER BY h.id FOR UPDATE"), params).await?;
    let sql = format!(
        r"WITH gone AS (
            DELETE FROM conversation_history h WHERE h.sub_account_id = $1 AND h.account_id = $2 AND {which} AND h.id NOT IN ({PROOFS}) RETURNING h.id),
          files AS (
            UPDATE owned_files o SET name = 'erased', deleted_at = coalesce(o.deleted_at, now()), version = o.version + 1 FROM gone
             WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.owner_kind = '{SOUND_OWNER}' AND o.owner_id = gone.id RETURNING o.storage_key),
          sounds AS (
            UPDATE record_file_blobs b SET content = '\x'::bytea FROM files WHERE b.sub_account_id = $1 AND b.account_id = $2 AND b.storage_key = files.storage_key)
          SELECT id FROM gone"
    );
    Ok(rows_of(db, &sql, params).await?.iter().map(id_of).collect())
}

pub const LEFT_OF_ERASED: &str = "EXISTS (SELECT 1 FROM conversation_history h WHERE h.sub_account_id = e.sub_account_id AND h.account_id = e.account_id AND h.contact_id = e.contact_id
      AND (h.from_address IS NOT NULL OR h.to_addresses <> '{}' OR NOT EXISTS (
        SELECT 1 FROM owned_files f JOIN consent_entries n ON n.account_id = f.account_id AND lower(n.evidence ->> 'recordingFileId') = f.id::text
         WHERE f.sub_account_id = h.sub_account_id AND f.account_id = h.account_id AND f.owner_kind = 'imported-call' AND f.owner_id = h.id)))";

pub async fn erase_of(db: &Db, place: &[Param]) -> Result<Vec<String>, Error> {
    let gone = delete_entries(db, "h.contact_id = $3", place).await?;
    db.execute("UPDATE conversation_history SET from_address = NULL, to_addresses = '{}' WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3", place).await?;
    Ok(gone)
}

async fn add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact = [s(input.as_object().unwrap_or(&Row::new()), "contactId")];
    hold_records(db, &place, &contact).await?;
    if !find_records(db, &place, &contact, false).await?.get(&contact[0]).is_some_and(|c| c.kind == "contact" && c.deleted_at.is_none()) {
        return Err(not_found().into());
    }
    let id = new_id();
    let outbound = input["direction"] == "outbound";
    let call = input.get("call").filter(|call| call.is_object()).map(|call| {
        json!({
            "callId": id, "direction": input["direction"], "result": call["result"], "durationSeconds": call["durationSeconds"], "answeredBy": call["userId"], "recording": false, "recordingState": "none",
            "transcript": null, "transcriptNote": null, "outcome": null, "spam": false, "logged": false, "byAiAgent": false,
        })
    });
    let list = |key: &str| arr(&crate::util::strings(&input[key]));
    let made = rows_of(
        db,
        "INSERT INTO conversation_history (sub_account_id, account_id, id, contact_id, import_id, source, source_id, kind, direction, channel, from_address, to_addresses, cc, bcc, subject, body, html, status, call, at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20) ON CONFLICT (sub_account_id, account_id, source, source_id) DO NOTHING RETURNING id",
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(id.as_str()),
            p(contact[0].as_str()),
            pv(&input["importId"]),
            pv(&input["source"]),
            pv(&input["sourceId"]),
            pv(&input["kind"]),
            pv(&input["direction"]),
            if call.is_some() { p("call") } else { pv(&input["channel"]) },
            pv(&input["from"]),
            list("to"),
            list("cc"),
            list("bcc"),
            pv(&hide_secrets_in(&input["subject"])),
            p(hide_secrets(input["body"].as_str().unwrap_or_default())),
            pv(&hide_secrets_in(&input["html"])),
            p(if outbound { "sent" } else { "received" }),
            call.as_ref().map_or(Param::Null, Param::json),
            pv(&input["at"]),
        ],
    )
    .await?;
    if made.is_empty() {
        return Ok(kept(&ctx, json!({ "added": false })));
    }
    let state = json!({ "contactId": contact[0] }).as_object().cloned();
    ctx.activity.change(ChangeLine::new(IMPORTED, id, None, state, None, 1));
    Ok(json!({ "added": true }))
}

async fn add_recording(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let call = one_of(
        db,
        "UPDATE conversation_history h SET call = h.call || '{\"recording\": true, \"recordingState\": \"kept\"}'
          WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.source = $3 AND h.source_id = $4 AND h.call ->> 'recordingState' = 'none' RETURNING h.id",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), pv(&input["source"]), pv(&input["sourceId"])],
    )
    .await?;
    let Some(call) = call else { return Ok(kept(&ctx, json!({ "added": false }))) };
    let content_type = input["contentType"].as_str().unwrap_or("audio/mpeg");
    let ending = match extension_of(content_type).as_str() {
        "mpeg" => "mp3".to_owned(),
        "wave" | "vnd.wave" => "wav".to_owned(),
        other => other.to_owned(),
    };
    let content = madops_base::js::node_base64(input["contentBase64"].as_str().unwrap_or_default());
    let file = OwnedFile {
        owner_kind: SOUND_OWNER,
        owner_id: &id_of(&call),
        name: &format!("call-{}.{ending}", id_of(&call)),
        content_type,
        content: &content,
        created_by: CreatedBy { kind: PrincipalKind::Import.as_str().to_owned(), id: input["importId"].as_str().unwrap_or_default().to_owned() },
    };
    add_owned_file(db, &place, deps_of(&ctx)?.files()?.as_ref(), file).await?;
    let state = |recording: bool| json!({ "recording": recording }).as_object().cloned();
    ctx.activity.change(ChangeLine::new(IMPORTED, id_of(&call), state(false), state(true), Some(1), 2));
    Ok(json!({ "added": true }))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let mut params = place_params(&place_of(&ctx.tenant)?);
    params.push(pv(&input["importId"]));
    let silenced = format!(
        r#"WITH files AS (
            UPDATE owned_files o SET name = 'erased', deleted_at = now(), version = o.version + 1
             WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.owner_kind = '{SOUND_OWNER}' AND o.created_by_id = $3 AND o.deleted_at IS NULL AND o.owner_id NOT IN ({PROOFS}) RETURNING o.owner_id, o.storage_key),
          sounds AS (
            UPDATE record_file_blobs b SET content = '\x'::bytea FROM files WHERE b.sub_account_id = $1 AND b.account_id = $2 AND b.storage_key = files.storage_key)
          UPDATE conversation_history h SET call = h.call || '{{"recording": false, "recordingState": "none"}}' FROM files WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.id = files.owner_id RETURNING h.id"#
    );
    let silenced = rows_of(db, &silenced, &params).await?.len();
    let gone = delete_entries(db, "h.import_id = $3", &params).await?;
    if let Some(index) = deps_of(&ctx)?.search() {
        index.delete_documents(SourceIndex::Messages, &gone).await?;
    }
    let left = format!("SELECT count(*)::int AS n FROM conversation_history h WHERE h.sub_account_id = $1 AND h.account_id = $2 AND (h.import_id = $3::uuid OR EXISTS (
           SELECT 1 FROM owned_files o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.owner_kind = '{SOUND_OWNER}' AND o.owner_id = h.id AND o.created_by_id = $3::uuid::text AND o.deleted_at IS NULL))");
    let left = one_of(db, &left, &params).await?;
    let out = json!({ "removed": gone.len(), "recordings": silenced, "kept": left.map_or(json!(0), |row| get(&row, "n").clone()) });
    if gone.is_empty() && silenced == 0 {
        return Ok(kept(&ctx, out));
    }
    ctx.activity.event(BusinessEventInput::new("conversations.imported.removed", out.as_object().cloned().unwrap_or_default()));
    Ok(out)
}

pub fn tools() -> Vec<Tool> {
    let edits = Permission { module: MODULE, action: RoleAction::Edit };
    let from = || [("source", z::string().min(1.0).max(300.0)), ("sourceId", z::string().min(1.0).max(300.0))];
    let added = || z::object([("added", z::boolean())]);
    let addresses = || z::array(z::string()).optional();
    vec![
        record_tool(Tool {
            name: "conversations.imported.add",
            title: "Add a past message or call to a Contact",
            description: "For an Import only: keeps a message, call or voicemail that another CRM had of a Contact, with its own date, on the Contact. It makes, touches and reopens no conversation, tells nobody and starts nothing. The same source and sourceId again add nothing.",
            input: z::object([
                ("contactId", id()),
                ("importId", id()),
                ("kind", z::enumeration(&["message", "call", "voicemail"])),
                ("direction", z::enumeration(&["inbound", "outbound"])),
                ("channel", channel_kind().optional()),
                ("from", z::string().optional()),
                ("to", addresses()),
                ("cc", addresses()),
                ("bcc", addresses()),
                ("subject", z::string().optional()),
                ("body", z::string().optional()),
                ("html", z::string().optional()),
                ("call", z::object([("result", z::string().min(1.0).max(200.0)), ("durationSeconds", z::number().int().nonnegative().nullable()), ("userId", id().nullable())]).optional()),
                ("at", instant()),
            ])
            .extend(from()),
            output: added(),
            tables: vec!["conversation_history"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("imports.remove takes back what an Import brought."),
            permission: edits.clone(),
            principals: vec![PrincipalKind::Import],
            history: true,
            examples: vec![json!({ "contactId": EXAMPLE_ID, "importId": EXAMPLE_ID, "source": "old-crm:1", "sourceId": "m1", "kind": "message", "direction": "inbound", "channel": "sms", "body": "Is Friday free?", "at": "2026-01-02T10:00:00.000Z" })],
            handler: handler(add),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.imported.recording.add",
            title: "Add the recording of a past call",
            description: "For an Import only: keeps the recording of a call it brought with conversations.imported.add, for whoever sees that Contact's conversations. A call that has or had one keeps it as it is.",
            input: z::object([("importId", id()), ("contentType", z::string().min(1.0).max(200.0)), ("contentBase64", z::string().min(1.0))]).extend(from()),
            output: added(),
            tables: vec!["conversation_history", "owned_files", "record_file_blobs"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("imports.remove takes back what an Import brought."),
            permission: edits,
            principals: vec![PrincipalKind::Import],
            history: true,
            examples: vec![json!({ "importId": EXAMPLE_ID, "source": "old-crm:1", "sourceId": "c1", "contentType": "audio/mpeg", "contentBase64": "SUQz" })],
            handler: handler(add_recording),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.imported.remove",
            title: "Remove an Import's messages and calls",
            description: "For removing an Import: deletes the past messages and calls it brought, and the recordings it brought to those of another Import, for good. A call whose recording proves a consent stays, and is counted in kept.",
            input: z::object([("importId", id())]),
            output: z::object([("removed", z::number().int().nonnegative()), ("recordings", z::number().int().nonnegative()), ("kept", z::number().int().nonnegative())]),
            tables: vec!["conversation_history", "owned_files", "record_file_blobs"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The same import brings them again."),
            permission: Permission { module: MODULE, action: RoleAction::Delete },
            nested_in: Some(vec!["imports.remove"]),
            examples: vec![json!({ "importId": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
    ]
}
