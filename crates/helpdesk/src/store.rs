// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use async_trait::async_trait;
use madops_base::attention::app_link;
use madops_base::context::Ctx;
use madops_base::db::{Db, Row, database_now};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{Place, RecordUndoTarget, Restored, changed, lock_key, not_found, one, rows, slug};
use madops_base::url::Url;
use madops_base::visibility::RecordVisibility;
use serde_json::{Value, json};

use crate::centre::Centre;
use crate::html::text_of;
use crate::search::ARTICLE_COLUMNS;

pub const ARTICLE: &str = "help-article";

async fn article_row(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let lock = if lock { " FOR UPDATE" } else { "" };
    let sql = format!(
        "SELECT {ARTICLE_COLUMNS} FROM help_articles a
                       WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3{lock}"
    );
    one(db, &sql, params![&place.sub_account_id, &place.account_id, id]).await
}

pub async fn live_article(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Row, Error> {
    let row = article_row(db, place, id, lock).await?;
    Ok(row.filter(|r| r.value("deleted_at").is_null()).ok_or_else(not_found)?)
}

pub fn article_url(row: &Row, centre: &Centre, base: Option<&str>) -> Result<Option<String>, Error> {
    if centre.public
        && row.value("deleted_at").is_null()
        && row.string("status") == "published"
        && let (Some(slug), Some(base)) = (row.str("slug"), base)
    {
        let origin = Url::parse(base).map_err(|_| Error::other("Invalid URL"))?.origin().ascii_serialization();
        return Ok(Some(app_link(&origin, &format!("/help/{}/{slug}", centre.slug))?));
    }
    Ok(None)
}

pub fn article_out(row: &Row, centre: &Centre, base: Option<&str>) -> Result<Value, Error> {
    Ok(json!({
        "id": row.value("id"),
        "title": row.value("title"),
        "body": row.value("body"),
        "category": row.value("category"),
        "status": row.value("status"),
        "slug": row.value("slug"),
        "url": article_url(row, centre, base)?,
        "publishedAt": row.value("published_at"),
        "updatedAt": row.value("updated_at"),
        "deletedAt": row.value("deleted_at"),
    }))
}

pub fn state_of(row: &Row) -> Value {
    json!({
        "title": row.value("title"),
        "body": row.value("body"),
        "category": row.value("category"),
        "status": row.value("status"),
        "slug": row.value("slug"),
        "publishedAt": row.value("published_at"),
        "deletedAt": row.value("deleted_at"),
    })
}

pub fn log_article(ctx: &Ctx, before: Option<&Row>, after: &Row) {
    let old = before.map(state_of);
    let previous = old.as_ref().zip(before.and_then(|row| row.i64("version")));
    changed(
        ctx,
        ARTICLE,
        &after.string("id"),
        previous,
        (&state_of(after), after.i64("version").unwrap_or_default()),
    );
}

pub async fn insert_article(db: &Db, place: &Place, id: &str, state: &Value) -> Result<Row, Error> {
    let sql = format!(
        "INSERT INTO help_articles AS a (sub_account_id, account_id, id, title, body, body_text, category, status, slug, published_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING {ARTICLE_COLUMNS}"
    );
    one(
        db,
        &sql,
        params![
            &place.sub_account_id,
            &place.account_id,
            id,
            &state["title"],
            &state["body"],
            text_of(state["body"].as_str().unwrap_or_default()),
            &state["category"],
            &state["status"],
            &state["slug"],
            &state["publishedAt"]
        ],
    )
    .await?
    .ok_or_else(|| Error::other("a new help article came back empty"))
}

pub async fn write_article(db: &Db, place: &Place, id: &str, state: &Value) -> Result<Row, Error> {
    let sql = format!(
        "UPDATE help_articles AS a SET title = $4, body = $5, body_text = $6, category = $7, status = $8, slug = $9, published_at = $10,
          deleted_at = $11, updated_at = now(), version = version + 1
         WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3 RETURNING {ARTICLE_COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        params![
            &place.sub_account_id,
            &place.account_id,
            id,
            &state["title"],
            &state["body"],
            text_of(state["body"].as_str().unwrap_or_default()),
            &state["category"],
            &state["status"],
            &state["slug"],
            &state["publishedAt"],
            &state["deletedAt"]
        ],
    )
    .await?;
    Ok(row.ok_or_else(not_found)?)
}

pub async fn free_slug(db: &Db, place: &Place, title: &str) -> Result<String, Error> {
    lock_key(db, &["helpdesk-slug", &place.sub_account_id]).await?;
    let slug = slug(title);
    let base = slug[..slug.len().min(80)].trim_matches('-');
    let base = if base.is_empty() { "article" } else { base };
    let taken: HashSet<_> = rows(
        db,
        "SELECT slug FROM help_articles WHERE sub_account_id = $1 AND account_id = $2 AND (slug = $3 OR slug LIKE $3 || '-%')",
        params![&place.sub_account_id, &place.account_id, base],
    )
    .await?
    .iter()
    .map(|row| row.string("slug"))
    .collect();
    let mut candidate = base.to_owned();
    let mut n = 2;
    while taken.contains(&candidate) {
        candidate = format!("{base}-{n}");
        n += 1;
    }
    Ok(candidate)
}

pub struct ArticleUndo;

#[async_trait]
impl RecordUndoTarget for ArticleUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(article_row(db, place, id, true).await?.and_then(|row| row.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _: Option<&Value>, _: Option<&Ctx>) -> Result<Restored, Error> {
        let current = article_row(db, place, id, true).await?.ok_or_else(not_found)?;
        let mut next = state_of(&current);
        if state.is_object() || state.is_array() {
            for key in ["title", "body", "status"] {
                if !state[key].is_null() {
                    next[key] = state[key].clone();
                }
            }
            for key in ["category", "slug", "publishedAt"] {
                if let Some(value) = state.get(key) {
                    next[key] = value.clone();
                }
            }
            next["deletedAt"] = state["deletedAt"].clone();
        } else if next["deletedAt"].is_null() {
            next["deletedAt"] = iso_ms(database_now(db).await?).into();
        }
        let row = write_article(db, place, id, &next).await?;
        Ok(Restored {
            version: row.i64("version").unwrap_or_default(),
            ..Restored::default()
        })
    }

    async fn describe(&self, db: &Db, place: &Place, id: &str, _: &RecordVisibility) -> Result<Option<String>, Error> {
        let Some(row) = article_row(db, place, id, false).await? else {
            return Ok(Some("it is gone".into()));
        };
        let trash = if row.value("deleted_at").is_null() { "" } else { ", in the trash" };
        Ok(Some(format!("it is now \"{}\", {}{trash}", row.string("title"), row.string("status"))))
    }
}
