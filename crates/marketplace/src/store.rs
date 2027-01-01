// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, Place as ActivityPlace};
use madops_base::db::{Db, Row};
use madops_base::error::Error;
use madops_base::json::JsonObject;
use madops_base::params;
use madops_base::record::{Place, RecordUndoTarget, Restored, db_of, json_object, one};
use madops_base::tool::RoleAction;
use serde_json::{Value, json};

use crate::catalog::{ListingRow, Version};

pub const LISTING: &str = "marketplace-listing";
pub const BLOCK: &str = "marketplace-block";
pub const REVIEW: &str = "marketplace-review";
pub const DECISION: &str = "marketplace-decision";
const LISTING_COLUMNS: &str = "account_id, id, sub_account_id, live, pending, withdrawn, private_link_hash, version::text AS version";

pub async fn own_listing(ctx: &Ctx, id: &str) -> Result<Option<ListingRow>, Error> {
    let sql =
        format!("SELECT {LISTING_COLUMNS} FROM marketplace_listings WHERE account_id = tenancy.account_id() AND id = $1 AND deleted_at IS NULL FOR UPDATE");
    let row = one(db_of(ctx)?, &sql, params![id]).await?.map(ListingRow::read).transpose()?;
    Ok(row.filter(|r| ctx.tenant.sub_account_id.is_none() || r.sub_account_id == ctx.tenant.sub_account_id))
}

pub async fn writes_of(ctx: &Ctx, id: &str) -> Result<i64, Error> {
    let sql = "SELECT version::text AS version FROM marketplace_listings WHERE account_id = tenancy.account_id() AND id = $1";
    Ok(one(db_of(ctx)?, sql, params![id]).await?.and_then(|r| r.i64("version")).unwrap_or(0))
}

fn listing_line(row: &ListingRow) -> JsonObject {
    json_object(&json!({
        "subAccountId": row.sub_account_id, "live": row.live, "pending": row.pending,
        "withdrawn": row.withdrawn, "hasPrivateLink": row.private_link_hash.is_some(),
    }))
}

pub struct NextListing<'a> {
    pub id: &'a str,
    pub sub_account_id: Option<&'a str>,
    pub live: Option<&'a Version>,
    pub pending: Option<&'a Version>,
    pub withdrawn: bool,
    pub private_link_hash: Option<&'a str>,
}

pub async fn write_listing(ctx: &Ctx, before: Option<&ListingRow>, next: NextListing<'_>) -> Result<ListingRow, Error> {
    let db = db_of(ctx)?;
    let id = next.id;
    let live = json!(next.live);
    let pending = json!(next.pending);
    let row = if before.is_some() {
        one(
            db,
            &format!(
                "UPDATE marketplace_listings SET live = $2, pending = $3, withdrawn = $4, private_link_hash = $5, version = version + 1, updated_at = now()
             WHERE account_id = tenancy.account_id() AND id = $1 RETURNING {LISTING_COLUMNS}"
            ),
            params![id, live, pending, next.withdrawn, next.private_link_hash],
        )
        .await?
    } else {
        one(db, &format!(
            "INSERT INTO marketplace_listings (account_id, id, sub_account_id, live, pending, withdrawn, private_link_hash)
             VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6)
             ON CONFLICT (account_id, id) DO UPDATE SET sub_account_id = EXCLUDED.sub_account_id, live = EXCLUDED.live, pending = EXCLUDED.pending, withdrawn = EXCLUDED.withdrawn,
               private_link_hash = EXCLUDED.private_link_hash, deleted_at = NULL, version = marketplace_listings.version + 1, updated_at = now()
               WHERE marketplace_listings.deleted_at IS NOT NULL
             RETURNING {LISTING_COLUMNS}"
        ), params![id, next.sub_account_id, live, pending, next.withdrawn, next.private_link_hash]).await?
    };
    let written = ListingRow::read(row.ok_or_else(|| Error::other(format!("the listing {id} was not written")))?)?;
    ctx.activity.change(ChangeLine {
        sub_account: ActivityPlace::of(written.sub_account_id.clone()),
        ..ChangeLine::new(LISTING, id, before.map(listing_line), Some(listing_line(&written)), before.map(|r| r.version), written.version)
    });
    Ok(written)
}

pub async fn own_listing_ids(ctx: &Ctx) -> Result<Vec<String>, Error> {
    let rows = db_of(ctx)?.query(
        "SELECT id FROM marketplace_listings WHERE account_id = tenancy.account_id() AND deleted_at IS NULL AND ($1::uuid IS NULL OR sub_account_id = $1) ORDER BY created_at, id",
        params![ctx.tenant.sub_account_id.as_deref()],
    ).await?;
    Ok(rows.iter().map(|r| r.string("id")).collect())
}

pub async fn block_of(db: &Db, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let lock = if lock { "FOR UPDATE" } else { "" };
    one(db,
        &format!("SELECT developer_app_id, blocked, version::text AS version FROM marketplace_blocks WHERE account_id = tenancy.account_id() AND developer_app_id = $1 {lock}"),
        params![id],
    ).await
}

pub async fn blocked_of(db: &Db, ids: &[String]) -> Result<HashSet<String>, Error> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let rows = db
        .query(
            "SELECT developer_app_id FROM marketplace_blocks WHERE account_id = tenancy.account_id() AND blocked AND developer_app_id = ANY ($1::uuid[])",
            params![ids],
        )
        .await?;
    Ok(rows.iter().map(|r| r.string("developer_app_id")).collect())
}

pub async fn write_block(db: &Db, id: &str, blocked: bool) -> Result<i64, Error> {
    let row = one(
        db,
        "INSERT INTO marketplace_blocks (account_id, developer_app_id, blocked) VALUES (tenancy.account_id(), $1, $2)
         ON CONFLICT (account_id, developer_app_id) DO UPDATE SET blocked = EXCLUDED.blocked, version = marketplace_blocks.version + 1, updated_at = now()
         RETURNING version::text AS version",
        params![id, blocked],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(1))
}

const REVIEW_COLUMNS: &str = "id, sub_account_id, developer_app_id, user_id, stars, body, version::text AS version, created_at, updated_at";

pub async fn review_of(db: &Db, id: &str, user: &str) -> Result<Option<Row>, Error> {
    one(
        db,
        &format!(
            "SELECT {REVIEW_COLUMNS} FROM marketplace_reviews WHERE account_id = tenancy.account_id() AND developer_app_id = $1 AND user_id = $2 FOR UPDATE"
        ),
        params![id, user],
    )
    .await
}

pub fn review_line(row: &Row) -> JsonObject {
    json_object(&json!({
        "subAccountId": row.str("sub_account_id"), "developerAppId": row.string("developer_app_id"),
        "userId": row.string("user_id"), "stars": row.i64("stars"), "body": row.string("body"),
    }))
}

pub async fn write_review(db: &Db, id: &str, line: &Value) -> Result<Row, Error> {
    one(
        db,
        &format!(
            "INSERT INTO marketplace_reviews (account_id, id, sub_account_id, developer_app_id, user_id, stars, body)
         VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6)
         ON CONFLICT (account_id, id) DO UPDATE SET stars = EXCLUDED.stars, body = EXCLUDED.body, version = marketplace_reviews.version + 1, updated_at = now()
         RETURNING {REVIEW_COLUMNS}"
        ),
        params![id, &line["subAccountId"], &line["developerAppId"], &line["userId"], &line["stars"], &line["body"]],
    )
    .await?
    .ok_or_else(|| Error::other(format!("the review {id} was not written")))
}

pub enum Undo {
    Listing,
    Block,
    Review,
}

#[async_trait]
impl RecordUndoTarget for Undo {
    fn account(&self) -> Option<(String, RoleAction)> {
        let action = match self {
            Self::Listing => RoleAction::Publish,
            Self::Block => RoleAction::ManageSettings,
            Self::Review => RoleAction::Create,
        };
        Some(("apps".into(), action))
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let sql = match self {
            Self::Block => return Ok(block_of(db, id, true).await?.and_then(|r| r.i64("version"))),
            Self::Review => "SELECT version::text AS version FROM marketplace_reviews WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE",
            Self::Listing => {
                "SELECT version::text AS version FROM marketplace_listings WHERE account_id = tenancy.account_id() AND id = $1 AND deleted_at IS NULL FOR UPDATE"
            }
        };
        Ok(one(db, sql, params![id]).await?.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let row =
            match self {
                Self::Block if state.is_null() => one(
                    db,
                    "DELETE FROM marketplace_blocks WHERE account_id = tenancy.account_id() AND developer_app_id = $1 RETURNING (version + 1)::text AS version",
                    params![id],
                )
                .await?,
                Self::Block => {
                    let version = write_block(db, id, state["blocked"] == true).await?;
                    return Ok(Restored { version, ..Restored::default() });
                }
                Self::Review if state.is_null() => {
                    one(
                        db,
                        "DELETE FROM marketplace_reviews WHERE account_id = tenancy.account_id() AND id = $1 RETURNING (version + 1)::text AS version",
                        params![id],
                    )
                    .await?
                }
                Self::Review => Some(write_review(db, id, state).await?),
                Self::Listing if state.is_null() => {
                    one(
                        db,
                        "UPDATE marketplace_listings SET deleted_at = now(), version = version + 1, updated_at = now()
                 WHERE account_id = tenancy.account_id() AND id = $1 AND deleted_at IS NULL RETURNING version::text AS version",
                        params![id],
                    )
                    .await?
                }
                Self::Listing => {
                    one(
                        db,
                        "UPDATE marketplace_listings SET live = $2, pending = $3, withdrawn = $4, deleted_at = NULL, version = version + 1, updated_at = now()
                 WHERE account_id = tenancy.account_id() AND id = $1 RETURNING version::text AS version",
                        params![id, &state["live"], &state["pending"], &state["withdrawn"]],
                    )
                    .await?
                }
            };
        Ok(Restored { version: row.and_then(|r| r.i64("version")).unwrap_or(0), ..Restored::default() })
    }
}
