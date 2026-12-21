// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param, database_now};
use madops_base::error::Error;
use madops_base::json::{iso_ms, same_value};
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, acting_user, changed, db_of, row_snapshot, table_relation};
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value};

use crate::util::{Row, arr, id_of, ms_of, one_of, rows_of, str_of, version};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnType {
    Value,
    Json,
    Time,
    Uuids,
    Texts,
}

#[derive(Clone, Copy, Debug)]
pub struct Column {
    pub key: &'static str,
    pub column: &'static str,
    pub kind: ColumnType,
    pub read_only: bool,
}

#[derive(Debug)]
pub struct ObjectSpec {
    pub kind: &'static str,
    pub table: &'static str,
    pub columns: &'static [Column],
}

impl ObjectSpec {
    pub fn column(&self, key: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.key == key)
    }
}

const fn col(key: &'static str, column: &'static str) -> Column {
    Column {
        key,
        column,
        kind: ColumnType::Value,
        read_only: false,
    }
}

const fn typed(key: &'static str, column: &'static str, kind: ColumnType) -> Column {
    Column {
        key,
        column,
        kind,
        read_only: false,
    }
}

const fn fixed(key: &'static str, column: &'static str) -> Column {
    Column {
        key,
        column,
        kind: ColumnType::Value,
        read_only: true,
    }
}

const fn fixed_typed(key: &'static str, column: &'static str, kind: ColumnType) -> Column {
    Column {
        key,
        column,
        kind,
        read_only: true,
    }
}

use ColumnType::{Json, Texts, Time, Uuids};

pub static CONVERSATION: ObjectSpec = ObjectSpec {
    kind: "conversation",
    table: "conversations",
    columns: &[
        col("contactId", "contact_id"),
        fixed("recordId", "contact_id"),
        col("status", "status"),
        col("statusBeforeSpam", "status_before_spam"),
        typed("snoozedUntil", "snoozed_until", Time),
        col("starred", "starred"),
        col("unreadCount", "unread_count"),
        col("assigneeId", "assignee_id"),
        col("suggestedReply", "suggested_reply"),
        fixed("postId", "post_id"),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static CONVERSATION_SUMMARY: ObjectSpec = ObjectSpec {
    kind: "conversation",
    table: "conversations",
    columns: &[
        col("lastMessageId", "last_message_id"),
        typed("lastActivityAt", "last_activity_at", Time),
        col("channel", "channel"),
        col("channelAccountId", "channel_account_id"),
        typed("awaitingReplySince", "awaiting_reply_since", Time),
    ],
};

pub static MESSAGE: ObjectSpec = ObjectSpec {
    kind: "message",
    table: "messages",
    columns: &[
        fixed("conversationId", "conversation_id"),
        fixed("contactId", "contact_id"),
        fixed("recordId", "contact_id"),
        fixed("channel", "channel"),
        fixed("direction", "direction"),
        col("status", "status"),
        col("statusDetail", "status_detail"),
        typed("statusHistory", "status_history", Json),
        typed("socialComment", "social_comment", Json),
        typed("call", "call", Json),
        col("ticketId", "ticket_id"),
        typed("reactions", "reactions", Json),
        typed("edits", "edits", Json),
        typed("editedAt", "edited_at", Time),
        typed("unsentAt", "unsent_at", Time),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static COMMENT: ObjectSpec = ObjectSpec {
    kind: "comment",
    table: "messages",
    columns: &[
        fixed("conversationId", "conversation_id"),
        fixed("recordId", "contact_id"),
        fixed("authorId", "author_id"),
        col("body", "body"),
        typed("mentionIds", "mention_ids", Uuids),
        typed("unreachedMentionIds", "unreached_mention_ids", Uuids),
        typed("editedAt", "edited_at", Time),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static ATTACHMENT: ObjectSpec = ObjectSpec {
    kind: "attachment",
    table: "message_attachments",
    columns: &[
        fixed("conversationId", "conversation_id"),
        fixed("fileName", "file_name"),
        fixed("contentType", "content_type"),
        fixed("sizeBytes", "size_bytes"),
        col("blocked", "blocked"),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static DRAFT: ObjectSpec = ObjectSpec {
    kind: "draft",
    table: "conversation_drafts",
    columns: &[
        fixed("conversationId", "conversation_id"),
        fixed("userId", "user_id"),
        col("body", "body"),
        typed("savedAt", "saved_at", Time),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub async fn drafts_seen(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<Vec<String>, Error> {
    let Some(user) = acting_user(&ctx.tenant) else {
        return Ok(Vec::new());
    };
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mine = rows_of(
        db_of(ctx)?,
        "SELECT id FROM conversation_drafts WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND user_id = $4",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), arr(ids), Param::from(user)],
    )
    .await?;
    Ok(mine.iter().map(id_of).collect())
}

pub static TYPING: ObjectSpec = ObjectSpec {
    kind: "typing",
    table: "conversation_typing",
    columns: &[
        fixed("conversationId", "conversation_id"),
        typed("until", "until", Time),
    ],
};

pub static VIEW: ObjectSpec = ObjectSpec {
    kind: "conversation-view",
    table: "conversation_views",
    columns: &[
        fixed("ownerId", "owner_id"),
        col("name", "name"),
        typed("filter", "filter", Json),
        typed("sharedWith", "shared_with", Json),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static SNIPPET: ObjectSpec = ObjectSpec {
    kind: "snippet",
    table: "conversation_snippets",
    columns: &[
        col("name", "name"),
        col("body", "body"),
        col("subject", "subject"),
        col("folder", "folder"),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static MANUAL_ACTION: ObjectSpec = ObjectSpec {
    kind: "manual-action",
    table: "conversation_manual_actions",
    columns: &[
        fixed("contactId", "contact_id"),
        fixed("kind", "kind"),
        col("message", "message"),
        col("assigneeId", "assignee_id"),
        fixed("workflowId", "workflow_id"),
        fixed("enrollmentId", "enrollment_id"),
        col("status", "status"),
        col("doneBy", "done_by"),
        typed("doneAt", "done_at", Time),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static TEAM_CHAT: ObjectSpec = ObjectSpec {
    kind: "team-chat",
    table: "team_chats",
    columns: &[
        col("memberIds", "member_ids"),
        col("name", "name"),
        fixed("createdBy", "created_by"),
        typed("lastMessageAt", "last_message_at", Time),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static TEAM_CHAT_MESSAGE: ObjectSpec = ObjectSpec {
    kind: "team-chat-message",
    table: "team_chat_messages",
    columns: &[
        fixed("chatId", "chat_id"),
        fixed("authorId", "author_id"),
        col("body", "body"),
        fixed("fileIds", "file_ids"),
        fixed_typed("at", "at", Time),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static SLA_POLICY: ObjectSpec = ObjectSpec {
    kind: "sla-policy",
    table: "sla_policies",
    columns: &[
        col(
            "conversationResponseMinutes",
            "conversation_response_minutes",
        ),
        typed("tickets", "tickets", Json),
        typed("hours", "hours", Json),
        col("warnMinutes", "warn_minutes"),
        col(
            "conversationDueSoonMinutes",
            "conversation_due_soon_minutes",
        ),
        typed(
            "conversationChannelMinutes",
            "conversation_channel_minutes",
            Json,
        ),
        col("countAutomation", "count_automation"),
        col("countAi", "count_ai"),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static CHANNEL_ACCOUNT: ObjectSpec = ObjectSpec {
    kind: "channel-account",
    table: "channel_accounts",
    columns: &[
        fixed("channel", "channel"),
        typed("abilities", "abilities", Texts),
        col("name", "name"),
        col("address", "address"),
        col("status", "status"),
        col("statusReason", "status_reason"),
        typed("quality", "quality", Json),
        typed("standing", "standing", Json),
        typed("widget", "widget", Json),
        typed("disconnectedAt", "disconnected_at", Time),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static CHANNEL_PROVIDER: ObjectSpec = ObjectSpec {
    kind: "channel-provider",
    table: "channel_providers",
    columns: &[
        col("name", "name"),
        col("webhookUrl", "webhook_url"),
        typed("abilities", "abilities", Texts),
        fixed("channelAccountId", "channel_account_id"),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static TEMPLATE: ObjectSpec = ObjectSpec {
    kind: "whatsapp-template",
    table: "whatsapp_templates",
    columns: &[
        fixed("channelAccountId", "channel_account_id"),
        fixed("name", "name"),
        col("status", "status"),
        col("rejectionReason", "rejection_reason"),
        col("categoryChanged", "category_changed"),
        typed("header", "header", Json),
        col("body", "body"),
        typed("variables", "variables", Json),
        typed("buttons", "buttons", Json),
        typed("cards", "cards", Json),
        typed("deletedAt", "deleted_at", Time),
    ],
};

pub static OBJECT_SPECS: [&ObjectSpec; 15] = [
    &CONVERSATION,
    &MESSAGE,
    &COMMENT,
    &ATTACHMENT,
    &DRAFT,
    &TYPING,
    &VIEW,
    &SNIPPET,
    &MANUAL_ACTION,
    &TEAM_CHAT,
    &TEAM_CHAT_MESSAGE,
    &SLA_POLICY,
    &CHANNEL_ACCOUNT,
    &CHANNEL_PROVIDER,
    &TEMPLATE,
];

fn to_json(value: &Value, kind: ColumnType) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    if kind == ColumnType::Time {
        return match ms_of(&Value::String(str_of(value))) {
            Some(at) => Value::String(iso_ms(at)),
            None => value.clone(),
        };
    }
    value.clone()
}

pub fn snapshot_of(spec: &ObjectSpec, row: &Row) -> Value {
    let mut out = Map::new();
    for c in spec.columns {
        out.insert(
            c.key.to_owned(),
            to_json(row.get(c.column).unwrap_or(&Value::Null), c.kind),
        );
    }
    Value::Object(row_snapshot(&table_relation(spec.table), &out))
}

fn place_params(place: &Place, id: &str) -> Vec<Param> {
    vec![
        Param::from(place.sub_account_id.as_str()),
        Param::from(place.account_id.as_str()),
        Param::from(id),
    ]
}

pub async fn load_object(
    db: &Db,
    place: &Place,
    spec: &ObjectSpec,
    id: &str,
    lock: bool,
) -> Result<Option<Row>, Error> {
    let sql = format!(
        "SELECT * FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}",
        spec.table,
        if lock { "FOR UPDATE" } else { "" }
    );
    one_of(db, &sql, &place_params(place, id)).await
}

fn column_type(spec: &ObjectSpec, column: &str) -> ColumnType {
    spec.columns
        .iter()
        .find(|c| c.column == column)
        .map_or(ColumnType::Value, |c| c.kind)
}

pub fn set_param(kind: ColumnType, value: &Value) -> Param {
    match (kind, value) {
        (_, Value::Null) => Param::Null,
        (ColumnType::Json, v) => Param::json(v),
        (_, v) => Param::from_value(v),
    }
}

pub async fn update_object(
    db: &Db,
    place: &Place,
    spec: &ObjectSpec,
    id: &str,
    set: &Map<String, Value>,
) -> Result<Row, Error> {
    let mut params = place_params(place, id);
    let mut assignments = Vec::new();
    for (i, (column, value)) in set.iter().enumerate() {
        let kind = column_type(spec, column);
        let cast = match kind {
            ColumnType::Json => "::jsonb",
            ColumnType::Time => "::timestamptz",
            ColumnType::Uuids => "::uuid[]",
            ColumnType::Texts => "::text[]",
            ColumnType::Value => "",
        };
        assignments.push(format!("{column} = ${}{cast}", i + 4));
        params.push(set_param(kind, value));
    }
    assignments.push("version = version + 1".to_owned());
    let sql = format!(
        "UPDATE {} SET {} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
        spec.table,
        assignments.join(", ")
    );
    one_of(db, &sql, &params)
        .await?
        .ok_or_else(|| Error::other(format!("{} {id} is gone", spec.kind)))
}

pub fn log_object(ctx: &Ctx, spec: &ObjectSpec, before: Option<&Row>, after: &Row) {
    let before_value = before.map(|b| (snapshot_of(spec, b), version(b)));
    let after_value = snapshot_of(spec, after);
    changed(
        ctx,
        spec.kind,
        &id_of(after),
        before_value.as_ref().map(|(v, n)| (v, *n)),
        (&after_value, version(after)),
    );
}

pub async fn change_object(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    spec: &ObjectSpec,
    before: &Row,
    set: &Map<String, Value>,
) -> Result<Row, Error> {
    let after = update_object(db, place, spec, &id_of(before), set).await?;
    log_object(ctx, spec, Some(before), &after);
    Ok(after)
}

pub fn set_of(pairs: impl IntoIterator<Item = (&'static str, Value)>) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

pub struct ObjectUndo {
    pub spec: &'static ObjectSpec,
}

pub async fn restore_object(
    spec: &ObjectSpec,
    db: &Db,
    place: &Place,
    id: &str,
    state: &Value,
    was: Option<&Value>,
) -> Result<Restored, Error> {
    let Value::Object(snapshot) = state else {
        let deleted = spec.column("deletedAt");
        let Some(deleted) = deleted.filter(|d| !d.read_only) else {
            return Err(Error::other(format!(
                "a {} line that made the object cannot be undone",
                spec.kind
            )));
        };
        let now = iso_ms(database_now(db).await?);
        let row = update_object(
            db,
            place,
            spec,
            id,
            &set_of([(deleted.column, Value::String(now))]),
        )
        .await?;
        return Ok(Restored {
            version: version(&row),
            also_changed: None,
            put: None,
        });
    };
    let opposite = match was {
        Some(Value::Object(map)) => Some(map),
        _ => None,
    };
    let mut set = Map::new();
    for c in spec.columns {
        if c.read_only || !snapshot.contains_key(c.key) {
            continue;
        }
        let value = snapshot.get(c.key).cloned().unwrap_or(Value::Null);
        if let Some(opposite) = opposite {
            if let Some(other) = opposite.get(c.key) {
                if same_value(&value, other) {
                    continue;
                }
            }
        }
        set.insert(c.column.to_owned(), value);
    }
    let row = update_object(db, place, spec, id, &set).await?;
    Ok(Restored {
        version: version(&row),
        also_changed: None,
        put: None,
    })
}

pub async fn describe_object(
    spec: &ObjectSpec,
    db: &Db,
    place: &Place,
    id: &str,
) -> Result<Option<String>, Error> {
    let Some(row) = load_object(db, place, spec, id, false).await? else {
        return Ok(Some("it is gone".to_owned()));
    };
    let pick = |key: &str| row.get(key).filter(|v| !v.is_null());
    let name = pick("name")
        .or_else(|| pick("body"))
        .or_else(|| pick("status"));
    Ok(Some(match name {
        Some(Value::String(name)) => format!(
            "it is now \"{}\"",
            madops_base::shared::js::slice(name, 0, Some(80))
        ),
        _ => "it was changed".to_owned(),
    }))
}

#[async_trait]
impl RecordUndoTarget for ObjectUndo {
    async fn lock_version(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
    ) -> Result<Option<i64>, Error> {
        Ok(load_object(db, place, self.spec, record_id, true)
            .await?
            .map(|row| version(&row)))
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        state: &Value,
        was: Option<&Value>,
        _ctx: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        restore_object(self.spec, db, place, record_id, state, was).await
    }

    async fn describe(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        _visibility: &RecordVisibility,
    ) -> Result<Option<String>, Error> {
        describe_object(self.spec, db, place, record_id).await
    }
}
