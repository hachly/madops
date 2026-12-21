// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::record::state::Restored;
use madops_base::record::{Place, RecordUndoTarget, json_object, not_found, one, rows, text};
use serde_json::{Value, json};

use crate::util::{at, at_opt, big, iso_value, ms_of};

pub const POST_LINE: &str = "membership-post";

#[derive(Clone, Debug, PartialEq)]
pub struct PostRow {
    pub id: String,
    pub community_id: Option<String>,
    pub channel_id: Option<String>,
    pub lesson_id: Option<String>,
    pub parent_id: Option<String>,
    pub kind: String,
    pub author_kind: String,
    pub author_id: String,
    pub body: String,
    pub poll: Value,
    pub attachments: Value,
    pub mentions: Value,
    pub mature: bool,
    pub pinned: bool,
    pub comments_closed: bool,
    pub status: String,
    pub held_reason: Option<String>,
    pub hidden_neutral_at: Option<i64>,
    pub version: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

impl PostRow {
    pub fn from_row(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            community_id: row.str("community_id"),
            channel_id: row.str("channel_id"),
            lesson_id: row.str("lesson_id"),
            parent_id: row.str("parent_id"),
            kind: row.string("kind"),
            author_kind: row.string("author_kind"),
            author_id: row.string("author_id"),
            body: row.string("body"),
            poll: row.value("poll"),
            attachments: row.value("attachments"),
            mentions: row.value("mentions"),
            mature: row.bool("mature").unwrap_or(false),
            pinned: row.bool("pinned").unwrap_or(false),
            comments_closed: row.bool("comments_closed").unwrap_or(false),
            status: row.string("status"),
            held_reason: row.str("held_reason"),
            hidden_neutral_at: row.ms("hidden_neutral_at"),
            version: big(row, "version"),
            created_at: ms_of(row, "created_at"),
            updated_at: ms_of(row, "updated_at"),
            deleted_at: row.ms("deleted_at"),
        }
    }
}

pub const POST_COLUMNS: &str = "p.id, p.community_id, p.channel_id, p.lesson_id, p.parent_id, p.kind, p.author_kind, p.author_id, p.body, p.poll, p.attachments, p.mentions, p.mature, p.pinned, p.comments_closed, p.status, p.held_reason, p.hidden_neutral_at, p.version, p.created_at, p.updated_at, p.deleted_at";

pub async fn post_row(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<PostRow>, Error> {
    let sql = format!("SELECT {POST_COLUMNS} FROM membership_posts p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3 AND p.deleted_at IS NULL {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.map(|r| PostRow::from_row(&r)))
}

#[derive(Clone, Debug)]
pub struct NewPost {
    pub community_id: Option<String>,
    pub channel_id: Option<String>,
    pub lesson_id: Option<String>,
    pub parent_id: Option<String>,
    pub kind: String,
    pub author_kind: String,
    pub author_id: String,
    pub body: String,
    pub poll: Value,
    pub attachments: Value,
    pub mentions: Value,
    pub mature: bool,
    pub status: String,
    pub held_reason: Option<String>,
}

pub async fn insert_post(db: &Db, place: &Place, at_ms: i64, p: NewPost) -> Result<PostRow, Error> {
    let sql = format!(
        "INSERT INTO membership_posts AS p (sub_account_id, account_id, id, community_id, channel_id, lesson_id, parent_id, kind, author_kind, author_id, body, poll, attachments, mentions, mature, status, held_reason, created_at, updated_at)\n     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12::jsonb, $13::jsonb, $14::jsonb, $15, $16, $17, $18, $18) RETURNING {POST_COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(new_id()),
            Param::from(p.community_id),
            Param::from(p.channel_id),
            Param::from(p.lesson_id),
            Param::from(p.parent_id),
            text(&p.kind),
            text(&p.author_kind),
            text(&p.author_id),
            text(&p.body),
            if p.poll.is_null() { Param::Null } else { Param::json(&p.poll) },
            Param::json(&p.attachments),
            Param::json(&p.mentions),
            Param::from(p.mature),
            text(&p.status),
            Param::from(p.held_reason),
            at(at_ms),
        ],
    )
    .await?;
    row.map(|r| PostRow::from_row(&r)).ok_or_else(|| Error::other("a new post came back empty"))
}

#[derive(Clone, Debug, Default)]
pub struct PostPatch {
    pub body: Option<String>,
    pub pinned: Option<bool>,
    pub comments_closed: Option<bool>,
    pub mature: Option<bool>,
    pub status: Option<String>,
    pub held_reason: Option<Option<String>>,
    pub hidden_neutral_at: Option<Option<i64>>,
    pub deleted_at: Option<Option<i64>>,
}

pub async fn update_post(db: &Db, place: &Place, row: &PostRow, at_ms: i64, patch: PostPatch) -> Result<PostRow, Error> {
    let sql = format!(
        "UPDATE membership_posts p SET body = $4, pinned = $5, comments_closed = $6, mature = $7, status = $8, held_reason = $9, hidden_neutral_at = $10, deleted_at = $11, updated_at = $12, version = p.version + 1\n      WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3 RETURNING {POST_COLUMNS}"
    );
    let updated = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&row.id),
            text(patch.body.unwrap_or_else(|| row.body.clone())),
            Param::from(patch.pinned.unwrap_or(row.pinned)),
            Param::from(patch.comments_closed.unwrap_or(row.comments_closed)),
            Param::from(patch.mature.unwrap_or(row.mature)),
            text(patch.status.unwrap_or_else(|| row.status.clone())),
            Param::from(patch.held_reason.unwrap_or_else(|| row.held_reason.clone())),
            at_opt(patch.hidden_neutral_at.unwrap_or(row.hidden_neutral_at)),
            at_opt(patch.deleted_at.unwrap_or(row.deleted_at)),
            at(at_ms),
        ],
    )
    .await?;
    updated.map(|r| PostRow::from_row(&r)).ok_or_else(|| not_found().into())
}

fn post_state(p: &PostRow) -> Value {
    json!({
        "body": p.body,
        "pinned": p.pinned,
        "commentsClosed": p.comments_closed,
        "mature": p.mature,
        "status": p.status,
        "heldReason": p.held_reason,
        "hiddenNeutralAt": iso_value(p.hidden_neutral_at),
        "deletedAt": iso_value(p.deleted_at),
    })
}

pub fn log_post(ctx: &Ctx, before: Option<&PostRow>, after: &PostRow) {
    ctx.activity.change(ChangeLine::new(POST_LINE, after.id.clone(), before.map(|b| json_object(&post_state(b))), Some(json_object(&post_state(after))), before.map(|b| b.version), after.version));
}

pub struct PostUndo;

#[async_trait]
impl RecordUndoTarget for PostUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM membership_posts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
        Ok(row.map(|r| big(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, s: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let row = if s.is_null() {
            one(
                db,
                "UPDATE membership_posts SET deleted_at = coalesce(deleted_at, now()), updated_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
                &[text(&place.sub_account_id), text(&place.account_id), text(id)],
            )
            .await?
        } else {
            let field = |k: &str| Param::from(s.get(k).cloned().unwrap_or(Value::Null));
            one(
                db,
                "UPDATE membership_posts SET body = $4, pinned = $5, comments_closed = $6, mature = $7, status = $8, held_reason = $9, hidden_neutral_at = $10::timestamptz, deleted_at = $11::timestamptz, updated_at = now(), version = version + 1\n            WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
                &[
                    text(&place.sub_account_id),
                    text(&place.account_id),
                    text(id),
                    field("body"),
                    field("pinned"),
                    field("commentsClosed"),
                    field("mature"),
                    field("status"),
                    field("heldReason"),
                    field("hiddenNeutralAt"),
                    field("deletedAt"),
                ],
            )
            .await?
        };
        let row = row.ok_or_else(not_found)?;
        Ok(Restored { version: big(&row, "version"), ..Restored::default() })
    }
}

pub fn member_sees(p: &PostRow, contact_id: &str, blocked: &BTreeSet<String>, show_mature: bool) -> bool {
    let own = p.author_kind == "member" && p.author_id == contact_id;
    if !own && p.status != "visible" {
        return false;
    }
    if p.author_kind == "member" && blocked.contains(&p.author_id) {
        return false;
    }
    if p.mature && !show_mature && !own {
        return false;
    }
    true
}

pub async fn comments_of(db: &Db, place: &Place, parent_ids: &[String]) -> Result<Vec<PostRow>, Error> {
    if parent_ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!("SELECT {POST_COLUMNS} FROM membership_posts p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.parent_id = ANY ($3::uuid[]) AND p.deleted_at IS NULL ORDER BY p.created_at, p.id");
    Ok(rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), Param::array(parent_ids)]).await?.iter().map(PostRow::from_row).collect())
}
