// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::record::{Place, rows, text};
use madops_base::shared::js;
use regex::Regex;

pub const ARTICLE_COLUMNS: &str =
    "a.id, a.title, a.body, a.body_text, a.category, a.status, a.slug, a.published_at, a.updated_at, a.deleted_at, a.version";
pub const SUMMARY_COLUMNS: &str = "a.id, a.title, a.category, a.status, a.slug, a.published_at, a.deleted_at, a.excerpt";
pub const LIVE: &str = "a.sub_account_id = $1 AND a.account_id = $2 AND a.deleted_at IS NULL AND a.status = 'published'";

pub fn excerpt(row: &Row) -> String {
    let excerpt = row.string("excerpt");
    if js::len16(&excerpt) <= 200 {
        excerpt
    } else {
        format!("{}…", js::trim_end(&js::slice(&excerpt, 0, Some(199))))
    }
}

pub fn search_sql(query: &str, params: &mut Vec<Param>) -> Option<(String, String)> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+").unwrap());
    let words: Vec<_> = WORD.find_iter(&js::to_lower(query)).map(|m| format!("{}:*", m.as_str())).collect();
    if words.is_empty() {
        return None;
    }
    params.push(text(words.join(" & ")));
    let q = format!("to_tsquery('english', ${})", params.len());
    let escaped = js::trim(query).replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    params.push(text(format!("%{escaped}%")));
    let like = format!("${}", params.len());
    Some((
        format!("(a.search @@ {q} OR a.title ILIKE {like})"),
        format!("(ts_rank(a.search, {q}) + CASE WHEN a.title ILIKE {like} THEN 1 ELSE 0 END)"),
    ))
}

pub async fn published_matches(db: &Db, place: &Place, query: &str, limit: i64) -> Result<Option<Vec<Row>>, Error> {
    let mut params = vec![text(&place.sub_account_id), text(&place.account_id)];
    let Some((filter, rank)) = search_sql(query, &mut params) else {
        return Ok(None);
    };
    let sql = format!(
        "SELECT {SUMMARY_COLUMNS} FROM help_articles a WHERE {LIVE} AND {filter}
                       ORDER BY {rank} DESC, a.published_at DESC, a.id LIMIT {limit}"
    );
    Ok(Some(rows(db, &sql, &params).await?))
}
