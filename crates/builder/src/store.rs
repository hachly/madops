// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::clock::SharedClock;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{Place, RecordUndoTarget, Restored, changed, invalid, not_found, one, rows};
use serde_json::{Value, json};

pub const PROJECT_KIND: &str = "builder-project";

const SELECT: &str = "SELECT p.id, p.name, p.kind, p.styles, p.pages, p.draft_version, p.starter, p.live, p.site_key, p.version::text AS row_version,
    p.created_at, p.updated_at, p.deleted_at, v.saved_by_kind, v.saved_by_id, v.on_behalf_of, v.saved_at
  FROM builder_projects p
  JOIN builder_versions v ON v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id AND v.version = p.draft_version";

pub async fn load(db: &Db, place: &Place, id: &str, lock: bool, trash: bool) -> Result<Option<Row>, Error> {
    let params = params![&place.sub_account_id, &place.account_id, id];
    if lock {
        db.query("SELECT 1 FROM builder_projects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params).await?;
    }
    let filter = if trash { "" } else { " AND p.deleted_at IS NULL" };
    one(db, &format!("{SELECT} WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3{filter}"), params).await
}

pub async fn require(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Row, Error> {
    load(db, place, id, lock, false).await?.ok_or_else(|| not_found().into())
}

pub async fn list(db: &Db, place: &Place, kind: Option<&str>, limit: i64, offset: i64) -> Result<Vec<Row>, Error> {
    rows(
        db,
        &format!(
            "{SELECT} WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.deleted_at IS NULL AND ($3::text IS NULL OR p.kind = $3)
     ORDER BY p.updated_at DESC, p.id DESC LIMIT $4 OFFSET $5"
        ),
        params![&place.sub_account_id, &place.account_id, kind, limit + 1, offset],
    )
    .await
}

pub fn state(row: &Row) -> Value {
    json!({
        "name": row.string("name"), "kind": row.string("kind"), "styles": row.value("styles"), "pages": row.value("pages"),
        "draftVersion": row.value("draft_version"), "starter": row.value("starter"), "live": row.value("live"),
        "savedBy": {"kind": row.string("saved_by_kind"), "id": row.string("saved_by_id"), "onBehalfOf": row.value("on_behalf_of"), "at": row.value("saved_at")},
        "deletedAt": row.value("deleted_at"),
    })
}

pub fn project_out(ctx: &Ctx, row: &Row) -> Result<Value, Error> {
    let mut live = row.value("live");
    if !live.is_null() {
        let domain = ctx.services.seams().get::<crate::SitesDomain>()?;
        let url = format!("https://{}.{}/", row.string("site_key"), domain.0);
        live = json!({"version": live["version"], "url": url, "publishedAt": live["publishedAt"]});
    }
    let tokens = row.value("styles")["tokens"].as_object().cloned().unwrap_or_default();
    Ok(json!({
        "id": row.string("id"), "name": row.string("name"), "kind": row.string("kind"), "styles": {"tokens": tokens},
        "pages": row.value("pages"), "version": row.value("draft_version"), "starter": row.value("starter"),
        "live": live, "createdAt": row.value("created_at"), "updatedAt": row.value("updated_at"),
    }))
}

pub async fn versions(db: &Db, place: &Place, row: &Row) -> Result<Vec<Row>, Error> {
    rows(
        db,
        "SELECT version, name, styles, pages, saved_by_kind, saved_by_id, on_behalf_of, saved_at FROM builder_versions
        WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND version <= $4 ORDER BY version DESC",
        params![&place.sub_account_id, &place.account_id, row.string("id"), row.value("draft_version")],
    )
    .await
}

pub async fn version(db: &Db, place: &Place, row: &Row, requested: i64) -> Result<Row, Error> {
    let draft = row.i64("draft_version").unwrap_or_default();
    if requested <= draft
        && let Some(saved) = one(
            db,
            "SELECT version, name, styles, pages, saved_by_kind, saved_by_id, on_behalf_of, saved_at FROM builder_versions
         WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND version = $4",
            params![&place.sub_account_id, &place.account_id, row.string("id"), requested],
        )
        .await?
    {
        return Ok(saved);
    }
    Err(invalid("version", format!("This project has no version {requested}; its versions go from 1 to {draft}.")).into())
}

async fn write_version(db: &Db, place: &Place, id: &str, state: &Value) -> Result<(), Error> {
    let by = &state["savedBy"];
    db.query("INSERT INTO builder_versions (sub_account_id, account_id, project_id, version, name, styles, pages, saved_by_kind, saved_by_id, on_behalf_of, saved_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
     ON CONFLICT (sub_account_id, account_id, project_id, version) DO UPDATE
       SET name = EXCLUDED.name, styles = EXCLUDED.styles, pages = EXCLUDED.pages, saved_by_kind = EXCLUDED.saved_by_kind,
           saved_by_id = EXCLUDED.saved_by_id, on_behalf_of = EXCLUDED.on_behalf_of, saved_at = EXCLUDED.saved_at
       WHERE builder_versions.* IS DISTINCT FROM EXCLUDED.*",
     params![&place.sub_account_id, &place.account_id, id, &state["draftVersion"], &state["name"], Param::json(&state["styles"]), Param::json(&state["pages"]),
             &by["kind"], &by["id"], &by["onBehalfOf"], &by["at"]]).await?;
    Ok(())
}

pub async fn insert(db: &Db, place: &Place, id: &str, state: &Value, now: &str) -> Result<(), Error> {
    db.query("INSERT INTO builder_projects (sub_account_id, account_id, id, name, kind, styles, pages, draft_version, starter, live, site_key, created_at, updated_at)
      VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $12)",
      params![&place.sub_account_id, &place.account_id, id, &state["name"], &state["kind"], Param::json(&state["styles"]), Param::json(&state["pages"]),
              &state["draftVersion"], &state["starter"], &state["live"], id.replace('-', ""), now]).await?;
    write_version(db, place, id, state).await
}

fn vanished(id: &str) -> Error {
    Error::other(format!("builder project {id} vanished during the call"))
}

async fn save(db: &Db, place: &Place, id: &str, state: &Value, now: &str) -> Result<i64, Error> {
    let version = one(
        db,
        "UPDATE builder_projects SET name = $4, styles = $5, pages = $6, draft_version = $7, starter = $8, live = $9, deleted_at = $10,
       updated_at = greatest($11::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        params![
            &place.sub_account_id,
            &place.account_id,
            id,
            &state["name"],
            Param::json(&state["styles"]),
            Param::json(&state["pages"]),
            &state["draftVersion"],
            &state["starter"],
            &state["live"],
            &state["deletedAt"],
            now
        ],
    )
    .await?
    .and_then(|row| row.i64("version"))
    .ok_or_else(|| vanished(id))?;
    write_version(db, place, id, state).await?;
    Ok(version)
}

pub async fn change(ctx: &Ctx, db: &Db, place: &Place, row: &Row, next: &Value, now: &str) -> Result<Value, Error> {
    let id = row.string("id");
    let version = save(db, place, &id, next, now).await?;
    changed(ctx, PROJECT_KIND, &id, Some((&state(row), row.i64("row_version").unwrap_or_default())), (next, version));
    let fresh = load(db, place, &id, false, true).await?.ok_or_else(|| vanished(&id))?;
    project_out(ctx, &fresh)
}

pub struct Undo(pub SharedClock);

#[async_trait]
impl RecordUndoTarget for Undo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(load(db, place, id, true, true).await?.and_then(|r| r.i64("row_version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, prior: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let row = load(db, place, id, true, true).await?.ok_or_else(|| Error::other(format!("builder project {id} is gone")))?;
        let now = iso_ms(self.0.now());
        let deleted;
        let next = if prior.is_null() {
            let mut next = state(&row);
            next["live"] = Value::Null;
            if next["deletedAt"].is_null() {
                next["deletedAt"] = json!(now);
            }
            deleted = next;
            &deleted
        } else {
            prior
        };
        Ok(Restored { version: save(db, place, id, next, &now).await?, ..Restored::default() })
    }
}
