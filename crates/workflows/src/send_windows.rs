// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Row};
use madops_base::error::Error;
use madops_base::json::js_cmp;
use madops_base::params;
use serde_json::{Value, json};

use crate::store::{Scope, opt_str};

#[derive(Clone, Debug, PartialEq)]
pub struct WindowRow {
    pub id: String,
    pub sub_account_id: Option<String>,
    pub purpose: String,
    pub opens: Option<String>,
    pub closes: Option<String>,
    pub cap_per_day: Option<i64>,
    pub locked: bool,
    pub version: i64,
    pub deleted_at: Option<String>,
}

impl WindowRow {
    pub fn from_row(row: &Row) -> Self {
        WindowRow {
            id: row.string("id"),
            sub_account_id: opt_str(row, "sub_account_id"),
            purpose: row.string("purpose"),
            opens: opt_str(row, "opens"),
            closes: opt_str(row, "closes"),
            cap_per_day: row.i64("cap_per_day"),
            locked: row.bool("locked").unwrap_or(false),
            version: row.i64("version").unwrap_or(0),
            deleted_at: opt_str(row, "deleted_at"),
        }
    }
}

pub async fn windows_of(db: &Db, scope: &Scope) -> Result<Vec<Value>, Error> {
    let rows: Vec<WindowRow> = db
        .query(
            "SELECT id, sub_account_id, purpose, opens, closes, cap_per_day, locked, version, deleted_at FROM workflow_send_windows WHERE account_id = $1 AND (sub_account_id IS NULL OR sub_account_id IS NOT DISTINCT FROM $2) AND deleted_at IS NULL",
            params![&scope.account_id, scope.sub_account_id.as_deref()],
        )
        .await?
        .iter()
        .map(WindowRow::from_row)
        .collect();
    let mut purposes: Vec<String> = vec!["marketing".to_owned()];
    for row in &rows {
        if !purposes.contains(&row.purpose) {
            purposes.push(row.purpose.clone());
        }
    }
    purposes.sort_by(|a, b| js_cmp(a, b));
    Ok(purposes
        .into_iter()
        .map(|purpose| {
            let account = rows.iter().find(|r| r.sub_account_id.is_none() && r.purpose == purpose);
            let own = scope.sub_account_id.as_ref().and_then(|sub| rows.iter().find(|r| r.sub_account_id.as_ref() == Some(sub) && r.purpose == purpose));
            let use_ = if account.is_some_and(|a| a.locked) { account } else { own.or(account) };
            let window = match use_ {
                Some(WindowRow { opens: Some(opens), closes: Some(closes), .. }) if !opens.is_empty() && !closes.is_empty() => json!({ "opens": opens, "closes": closes }),
                _ => Value::Null,
            };
            json!({
                "purpose": purpose,
                "window": window,
                "capPerDay": use_.and_then(|u| u.cap_per_day),
                "lockedByAccount": account.is_some_and(|a| a.locked),
            })
        })
        .collect())
}
