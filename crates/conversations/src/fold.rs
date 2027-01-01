// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::json::{iso_ms, same_value};
use madops_base::record::{Place, changed};
use serde_json::{Map, Value, json};

use crate::objects::{CONVERSATION, CONVERSATION_SUMMARY, load_object, set_of, snapshot_of, update_object};
use crate::store::follow_contact;
use crate::tools::channels::json_map;
use crate::util::{Row, arr, get, id_of, iso_at, ms, num, one_of, p, rows_of, s, strings, str_of, truthy, version};

pub const FOLDED: &str = "folded";

const MOVED: [(&str, &str, &str); 4] = [
    ("messages", "messageIds", ""),
    ("message_attachments", "attachmentIds", ""),
    ("tickets", "ticketIds", ""),
    (
        "conversation_drafts",
        "draftIds",
        " AND NOT EXISTS (SELECT 1 FROM conversation_drafts x WHERE x.sub_account_id = t.sub_account_id AND x.account_id = t.account_id AND x.conversation_id = $4 AND x.user_id = t.user_id)",
    ),
];

pub fn foldable(row: &Row) -> bool {
    get(row, "post_id").is_null() && get(row, "deleted_at").is_null() && truthy(row, "contact_verified")
}

fn wide(row: &Row) -> Value {
    let mut out = json_map(snapshot_of(&CONVERSATION, row));
    out.extend(json_map(snapshot_of(&CONVERSATION_SUMMARY, row)));
    Value::Object(out)
}

async fn move_rows(db: &Db, place: &Place, from: &str, to: &str, only: Option<&Value>) -> Result<Map<String, Value>, Error> {
    let mut moved = Map::new();
    for (table, key, guard) in MOVED {
        let ids = only.map(|o| strings(o.get(key).unwrap_or(&Value::Null)));
        let sql = format!(
            "UPDATE {table} t SET conversation_id = $4 WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.conversation_id = $3
               AND ($5::uuid[] IS NULL OR t.id = ANY ($5::uuid[])){guard} RETURNING t.id"
        );
        let params = [p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(from), p(to), ids.as_deref().map_or(p(None::<String>), arr)];
        let rows = rows_of(db, &sql, &params).await?;
        moved.insert(key.to_owned(), json!(rows.iter().map(id_of).collect::<Vec<_>>()));
    }
    Ok(moved)
}

pub async fn fold_into(ctx: &Ctx, db: &Db, place: &Place, from: &Row, into: &Row, now: i64) -> Result<Row, Error> {
    let (from_id, into_id) = (id_of(from), id_of(into));
    let sql = "WITH gone AS (DELETE FROM conversation_drafts x USING conversation_drafts t WHERE x.sub_account_id = $1 AND x.account_id = $2 AND x.conversation_id = $4 AND x.deleted_at IS NOT NULL
                 AND t.sub_account_id = $1 AND t.account_id = $2 AND t.conversation_id = $3 AND t.user_id = x.user_id AND t.deleted_at IS NULL RETURNING t.id, x.ended)
               UPDATE conversation_drafts t SET ended = (gone.ended || t.ended)[1:50] FROM gone WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = gone.id";
    db.query(sql, &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(from_id.as_str()), p(into_id.as_str())]).await?;
    let mut moved = move_rows(db, place, &from_id, &into_id, None).await?;
    let messages = moved.get("messageIds").and_then(Value::as_array).map_or(0, Vec::len);
    let newer = if ms(from, "last_activity_at").unwrap_or(0) > ms(into, "last_activity_at").unwrap_or(0) { from } else { into };
    let mut set = set_of([
        ("unread_count", json!(num(into, "unread_count") as i64 + num(from, "unread_count") as i64)),
        ("starred", json!(get(into, "starred") == &Value::Bool(true) || get(from, "starred") == &Value::Bool(true))),
        ("last_message_id", get(newer, "last_message_id").clone()),
        ("last_activity_at", iso_at(newer, "last_activity_at").map_or(Value::Null, Value::String)),
        ("channel", get(newer, "channel").clone()),
        ("channel_account_id", get(newer, "channel_account_id").clone()),
    ]);
    if s(from, "status") == "open" && matches!(s(into, "status").as_str(), "closed" | "snoozed") {
        set.insert("status".into(), json!("open"));
        set.insert("snoozed_until".into(), Value::Null);
    }
    if get(into, "assignee_id").is_null() {
        set.insert("assignee_id".into(), get(from, "assignee_id").clone());
    }
    let gone = update_object(db, place, &CONVERSATION, &from_id, &set_of([("unread_count", json!(0)), ("deleted_at", json!(iso_ms(now)))])).await?;
    moved.insert("into".into(), json!(into_id));
    let mut after = json_map(wide(&gone));
    after.insert(FOLDED.into(), Value::Object(moved));
    changed(ctx, CONVERSATION.kind, &from_id, Some((&wide(from), version(from))), (&Value::Object(after), version(&gone)));
    let kept = update_object(db, place, &CONVERSATION, &into_id, &set).await?;
    changed(ctx, CONVERSATION.kind, &into_id, Some((&wide(into), version(into))), (&wide(&kept), version(&kept)));
    follow_contact(db, place, &kept).await?;
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(CONVERSATION.kind.to_owned()),
        record_id: Some(from_id.clone()),
        ..BusinessEventInput::new("conversations.merged", json_map(json!({ "conversationId": into_id, "mergedId": from_id, "messages": messages })))
    });
    Ok(kept)
}

pub async fn hand_over(ctx: &Ctx, db: &Db, place: &Place, row: &Row, contact_id: &str) -> Result<Row, Error> {
    let after = update_object(db, place, &CONVERSATION, &id_of(row), &set_of([("contact_id", json!(contact_id))])).await?;
    changed(ctx, CONVERSATION.kind, &id_of(row), Some((&wide(row), version(row))), (&wide(&after), version(&after)));
    follow_contact(db, place, &after).await?;
    Ok(after)
}

pub async fn restore_summary(db: &Db, place: &Place, id: &str, state: &Value, was: Option<&Value>) -> Result<Option<i64>, Error> {
    let mut set = Map::new();
    for c in CONVERSATION_SUMMARY.columns {
        let Some(value) = state.get(c.key) else { continue };
        if was.and_then(|w| w.get(c.key)).is_some_and(|w| same_value(value, w)) {
            continue;
        }
        set.insert(c.column.to_owned(), value.clone());
    }
    if set.is_empty() {
        return Ok(None);
    }
    Ok(Some(version(&update_object(db, place, &CONVERSATION_SUMMARY, id, &set).await?)))
}

pub async fn restore_fold(db: &Db, place: &Place, id: &str, state: &Value, was: Option<&Value>) -> Result<Vec<ChangeLine>, Error> {
    let (folded, back) = match (state.get(FOLDED), was.and_then(|w| w.get(FOLDED))) {
        (None, Some(folded)) => (folded, true),
        (Some(folded), None) => (folded, false),
        _ => return Ok(Vec::new()),
    };
    let into = str_of(folded.get("into").unwrap_or(&Value::Null));
    let (from, to) = if back { (into.as_str(), id) } else { (id, into.as_str()) };
    let moved = move_rows(db, place, from, to, Some(folded)).await?;
    let mut lines = Vec::new();
    if let Some(left) = load_object(db, place, &CONVERSATION, from, true).await? {
        if strings(moved.get("messageIds").unwrap_or(&Value::Null)).contains(&s(&left, "last_message_id")) {
            let newest = one_of(
                db,
                "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND deleted_at IS NULL ORDER BY at DESC, id DESC LIMIT 1",
                &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(from)],
            )
            .await?;
            let after = update_object(db, place, &CONVERSATION, from, &set_of([("last_message_id", newest.map_or(Value::Null, |n| json!(id_of(&n))))])).await?;
            lines.push(ChangeLine::new(CONVERSATION.kind, from, Some(json_map(wide(&left))), Some(json_map(wide(&after))), Some(version(&left)), version(&after)));
        }
    }
    for side in [from, to] {
        if let Some(row) = load_object(db, place, &CONVERSATION, side, false).await? {
            follow_contact(db, place, &row).await?;
        }
    }
    Ok(lines)
}
