// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::tenant::{Principal, PrincipalKind};
use serde_json::{Value, json};

use crate::definition::{same_work, steps_of, triggers_of};
use crate::store::{WorkflowRow, last_changes, opt_str, parse_definition_value, readable, version_of};

const PAUSE_MS: i64 = 30 * 60_000;
const KEPT: &str = "kept_at > now() - interval '30 days'";
const COLUMNS: &str = "id, definition, edited_at, edited_by_kind, edited_by_id, on_behalf_of";

pub struct Point {
    pub id: String,
    pub definition: Value,
    edited_at: String,
    edited_by: Value,
    on_behalf_of: Option<String>,
}

impl Point {
    fn from_row(row: &Row) -> Self {
        Point {
            id: row.string("id"),
            definition: row.value("definition"),
            edited_at: row.string("edited_at"),
            edited_by: json!({ "kind": row.string("edited_by_kind"), "id": row.string("edited_by_id") }),
            on_behalf_of: opt_str(row, "on_behalf_of"),
        }
    }

    pub fn summary(&self) -> Value {
        json!({ "id": self.id, "editedAt": self.edited_at, "editedBy": self.edited_by, "onBehalfOf": self.on_behalf_of })
    }
}

fn is(editor: &Value, who: &Principal) -> bool {
    editor["kind"] == who.kind.as_str() && editor["id"] == who.id.as_str()
}

fn recent(editor: &Value, at: i64) -> bool {
    editor["at"].as_i64().is_some_and(|then| at - then < PAUSE_MS)
}

fn goes_on(editors: &[Value], who: &Principal, at: i64) -> bool {
    let Some(last) = editors.first().filter(|last| recent(last, at)) else { return false };
    let people = who.kind == PrincipalKind::User && last["kind"] == PrincipalKind::User.as_str();
    is(last, who) || (people && editors.iter().any(|e| is(e, who) && recent(e, at)))
}

pub fn edited(editors: &[Value], who: &Principal, at: i64) -> Vec<Value> {
    let mut now = vec![json!({ "kind": who.kind.as_str(), "id": who.id, "onBehalfOf": who.on_behalf_of, "at": at })];
    now.extend(editors.iter().filter(|e| !is(e, who) && recent(e, at)).cloned());
    now
}

pub async fn before_change(ctx: &Ctx, db: &Db, row: &WorkflowRow, replaces: bool) -> Result<(), Error> {
    if !replaces && goes_on(&row.draft_by, &ctx.tenant.principal, ctx.now()) {
        return Ok(());
    }
    let Some(draft) = readable(parse_definition_value(&row.draft))? else { return Ok(()) };
    if steps_of(&draft).is_empty() && triggers_of(&draft).is_empty() {
        return Ok(());
    }
    let live = match row.live_version {
        Some(number) => version_of(db, &row.account_id, &row.id, number).await?.map(|v| v.definition),
        None => None,
    };
    let sql = format!("SELECT definition FROM workflow_draft_points WHERE account_id = $1 AND workflow_id = $2 AND {KEPT} ORDER BY kept_at DESC, id DESC LIMIT 1");
    let latest = db.query(&sql, params![&row.account_id, &row.id]).await?.first().map(|r| r.value("definition"));
    for kept in live.iter().chain(&latest) {
        if readable(parse_definition_value(kept))?.is_some_and(|kept| same_work(&kept, &draft)) {
            return Ok(());
        }
    }
    let (at, kind, id, on_behalf_of) = match row.draft_by.first() {
        Some(last) => {
            let text = |key: &str| last[key].as_str().map(str::to_owned);
            (iso_ms(last["at"].as_i64().unwrap_or_else(|| ctx.now())), text("kind").unwrap_or_default(), text("id").unwrap_or_default(), text("onBehalfOf"))
        }
        None => match last_changes(db, &row.scope(), std::slice::from_ref(&row.id)).await?.remove(&row.id) {
            Some(last) => (last.at, last.by_kind, last.by_id, last.on_behalf_of),
            None => (row.created_at.clone(), PrincipalKind::System.as_str().to_owned(), "unknown".to_owned(), None),
        },
    };
    db.query(
        "INSERT INTO workflow_draft_points (account_id, sub_account_id, workflow_id, id, definition, edited_at, edited_by_kind, edited_by_id, on_behalf_of)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        &[
            Param::from(&row.account_id),
            Param::from(row.sub_account_id.clone()),
            Param::from(&row.id),
            Param::from(madops_base::ids::new_id()),
            Param::json(&draft),
            Param::from(at),
            Param::from(kind),
            Param::from(id),
            Param::from(on_behalf_of),
        ],
    )
    .await?;
    Ok(())
}

pub async fn points_of(db: &Db, row: &WorkflowRow) -> Result<Vec<Point>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM workflow_draft_points WHERE account_id = $1 AND workflow_id = $2 AND {KEPT} ORDER BY kept_at DESC, id DESC");
    Ok(db.query(&sql, params![&row.account_id, &row.id]).await?.iter().map(Point::from_row).collect())
}

pub async fn point_of(db: &Db, row: &WorkflowRow, id: &str) -> Result<Option<Point>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM workflow_draft_points WHERE account_id = $1 AND workflow_id = $2 AND id = $3 AND {KEPT}");
    Ok(db.query(&sql, params![&row.account_id, &row.id, id]).await?.first().map(Point::from_row))
}
