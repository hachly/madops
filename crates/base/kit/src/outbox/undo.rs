// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct UndoLine {
    pub sub_account_id: Option<String>,
    pub record_kind: String,
    pub record_id: String,
    pub version_after: f64,
    pub after: Option<Value>,
}

pub async fn unchanged_since(db: &Db, line: &UndoLine, version: Option<f64>, history_kinds: &[&str]) -> Result<bool, Error> {
    let Some(version) = version else { return Ok(line.after == Some(Value::Null)) };
    let left = line.version_after;
    if version == left {
        return Ok(true);
    }
    if version < left {
        return Ok(false);
    }
    let many = !history_kinds.is_empty();
    let kinds: Param = if many {
        let mut all = vec![line.record_kind.clone()];
        all.extend(history_kinds.iter().map(|k| (*k).to_owned()));
        Param::array(&all)
    } else {
        Param::from(line.record_kind.as_str())
    };
    let sql = format!(
        "SELECT l.entry_id::text, e.undo_of::text, l.version_after::text
       FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
      WHERE l.account_id = tenancy.account_id() AND {}
        AND {} AND l.record_id = $2 AND l.version_after > $3
      ORDER BY l.version_after, l.line",
        if line.sub_account_id.is_none() { "l.sub_account_id IS NULL" } else { "l.sub_account_id = $4" },
        if many { "l.record_kind = ANY($1::text[])" } else { "l.record_kind = $1" },
    );
    let left_text = madops_base_core::json::js_number(left);
    let mut params = vec![kinds, Param::from(line.record_id.as_str()), Param::Text(left_text)];
    if let Some(sub) = &line.sub_account_id {
        params.push(Param::from(sub.as_str()));
    }
    let rows = db.query(&sql, &params).await?;
    let mut open: Vec<String> = Vec::new();
    let mut last: Option<String> = None;
    for row in &rows {
        let entry = row.str("entry_id").unwrap_or_default();
        if last.as_deref() == Some(entry.as_str()) {
            continue;
        }
        last = Some(entry.clone());
        match row.str("undo_of") {
            Some(undo_of) if open.last() == Some(&undo_of) => {
                open.pop();
            }
            _ => open.push(entry),
        }
    }
    let final_version = rows.last().and_then(|r| r.str("version_after")).and_then(|v| v.parse::<f64>().ok());
    Ok(open.is_empty() && final_version == Some(version))
}
