// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{Place, not_found, one, rows};
use madops_base::shared::js::trim as js_trim;
use serde_json::{Map, Value, json};

use crate::refusals::js_len;
use crate::state::ai_of;

pub const SOURCE_KIND: &str = "ai-knowledge-source";
pub const BASE_KIND: &str = "ai-knowledge-base";
pub const PAGE_KIND: &str = "ai-knowledge-page";
pub const TABLE_KIND: &str = "ai-knowledge-table";
pub const SITE_REFRESH: [&str; 4] = ["daily", "weekly", "monthly", "never"];

fn version_of(row: &Row) -> i64 {
    row.string("version").parse().unwrap_or(0)
}

fn iso_of(row: &Row, column: &str) -> Option<String> {
    row.ms(column).map(iso_ms)
}

pub fn list_of(row: &Row) -> Option<Value> {
    serde_json::from_str(&row.string("body")).ok().filter(|_| row.string("kind") == "table")
}

pub struct BaseRow {
    pub id: String,
    pub name: String,
    pub version: i64,
    pub created_at: String,
    pub deleted_at: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SourceRow {
    pub id: String,
    pub knowledge_base_id: String,
    pub kind: String,
    pub name: String,
    pub question: Option<String>,
    pub answer: Option<String>,
    pub file_name: Option<String>,
    pub content_type: Option<String>,
    pub body: String,
    pub site: Value,
    pub status: String,
    pub status_detail: Option<String>,
    pub version: i64,
    pub updated_at: String,
    pub removed_at: Option<String>,
}

impl SourceRow {
    pub fn of(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            knowledge_base_id: row.string("knowledge_base_id"),
            kind: list_of(row).and_then(|list| list["kind"].as_str().map(str::to_owned)).unwrap_or_else(|| row.string("kind")),
            name: row.string("name"),
            question: row.str("question"),
            answer: row.str("answer"),
            file_name: row.str("file_name"),
            content_type: row.str("content_type"),
            body: row.string("body"),
            site: row.value("site"),
            status: row.string("status"),
            status_detail: row.str("status_detail"),
            version: version_of(row),
            updated_at: iso_of(row, "updated_at").unwrap_or_default(),
            removed_at: iso_of(row, "removed_at"),
        }
    }

    pub fn has_site(&self) -> bool {
        !self.site.is_null()
    }
}

#[derive(Clone, Debug)]
pub struct PageRow {
    pub id: String,
    pub source_id: String,
    pub url: String,
    pub title: String,
    pub text: String,
    pub hash: String,
    pub excluded: bool,
    pub edited: bool,
    pub fetched_at: String,
    pub removed_at: Option<String>,
    pub version: i64,
}

impl PageRow {
    pub fn of(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            source_id: row.string("source_id"),
            url: row.string("url"),
            title: row.string("title"),
            text: row.string("text"),
            hash: row.string("hash"),
            excluded: row.bool("excluded").unwrap_or(false),
            edited: row.bool("edited").unwrap_or(false),
            fetched_at: iso_of(row, "fetched_at").unwrap_or_default(),
            removed_at: iso_of(row, "removed_at"),
            version: version_of(row),
        }
    }
}

pub async fn load_base(db: &Db, place: &Place, id: &str, lock: bool) -> Result<BaseRow, Error> {
    let base = load_base_anywhere(db, place, id, lock).await?;
    if base.deleted_at.is_some() {
        return Err(not_found().into());
    }
    Ok(base)
}

pub async fn load_base_anywhere(db: &Db, place: &Place, id: &str, lock: bool) -> Result<BaseRow, Error> {
    let row = one(
        db,
        &format!("SELECT id, name, version::text, created_at, deleted_at FROM ai_knowledge_bases WHERE sub_account_id = $1 AND account_id = $2 AND id = $3{}", if lock { " FOR UPDATE" } else { "" }),
        params![&place.sub_account_id, &place.account_id, id],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    Ok(BaseRow { id: row.string("id"), name: row.string("name"), version: version_of(&row), created_at: iso_of(&row, "created_at").unwrap_or_default(), deleted_at: iso_of(&row, "deleted_at") })
}

pub async fn sources_of(db: &Db, place: &Place, base_id: &str) -> Result<Vec<SourceRow>, Error> {
    let found = rows(
        db,
        "SELECT *, version::text FROM ai_knowledge_sources WHERE sub_account_id = $1 AND account_id = $2 AND knowledge_base_id = $3 AND removed_at IS NULL ORDER BY updated_at, id",
        params![&place.sub_account_id, &place.account_id, base_id],
    )
    .await?;
    Ok(found.iter().map(SourceRow::of).collect())
}

pub async fn load_source(db: &Db, place: &Place, id: &str, lock: bool) -> Result<SourceRow, Error> {
    let row = one(
        db,
        &format!(
            "SELECT s.*, s.version::text FROM ai_knowledge_sources s JOIN ai_knowledge_bases b ON b.sub_account_id = s.sub_account_id AND b.account_id = s.account_id AND b.id = s.knowledge_base_id
      WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.id = $3 AND s.removed_at IS NULL AND b.deleted_at IS NULL{}",
            if lock { " FOR UPDATE OF s" } else { "" }
        ),
        params![&place.sub_account_id, &place.account_id, id],
    )
    .await?;
    row.as_ref().map(SourceRow::of).ok_or_else(|| not_found().into())
}

pub fn source_out(row: &SourceRow, pages: i64, table_id: Option<String>) -> Value {
    let site = if row.has_site() {
        json!({
            "url": row.site["url"],
            "pageLimit": row.site["pageLimit"],
            "refresh": row.site["refresh"],
            "lastCrawledAt": row.site["lastCrawledAt"],
            "lastError": row.site["lastError"],
            "pages": pages,
        })
    } else {
        Value::Null
    };
    json!({
        "id": row.id,
        "kind": row.kind,
        "name": row.name,
        "question": row.question,
        "answer": row.answer,
        "fileName": row.file_name,
        "contentType": row.content_type,
        "site": site,
        "status": row.status,
        "statusDetail": row.status_detail,
        "tableId": table_id,
        "updatedAt": row.updated_at,
    })
}

pub async fn base_out(db: &Db, place: &Place, base: &BaseRow) -> Result<Value, Error> {
    let sources = sources_of(db, place, &base.id).await?;
    let ids: Vec<String> = sources.iter().map(|s| s.id.clone()).collect();
    let page_counts = rows(
        db,
        "SELECT source_id, count(*)::int AS n FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND source_id = ANY ($3::uuid[]) AND removed_at IS NULL GROUP BY source_id",
        params![&place.sub_account_id, &place.account_id, Param::array(&ids)],
    )
    .await?;
    let table_ids: Vec<String> = sources.iter().filter(|s| s.kind == "table").map(|s| s.id.clone()).collect();
    let tables = rows(db, "SELECT source_id, id FROM ai_knowledge_tables WHERE sub_account_id = $1 AND account_id = $2 AND source_id = ANY ($3::uuid[])", params![&place.sub_account_id, &place.account_id, Param::array(&table_ids)]).await?;
    let used_by = users_of(db, place, &base.id, false).await?;
    let out: Vec<Value> = sources
        .iter()
        .map(|s| {
            let pages = page_counts.iter().find(|p| p.string("source_id") == s.id).and_then(|p| p.i64("n")).unwrap_or(0);
            let table = tables.iter().find(|t| t.string("source_id") == s.id).map(|t| t.string("id"));
            source_out(s, pages, table)
        })
        .collect();
    Ok(json!({
        "id": base.id,
        "name": base.name,
        "sources": out,
        "usedBy": used_by,
        "createdAt": base.created_at,
        "deletedAt": base.deleted_at,
    }))
}

pub async fn users_of(db: &Db, place: &Place, base_id: &str, live_only: bool) -> Result<Vec<Value>, Error> {
    let found = rows(
        db,
        "SELECT a.id, a.name, a.status FROM ai_agents a
       LEFT JOIN ai_agent_versions v ON v.sub_account_id = a.sub_account_id AND v.account_id = a.account_id AND v.agent_id = a.id AND v.version = a.live_version
      WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.deleted_at IS NULL
        AND (coalesce(v.definition->'knowledgeBaseIds', '[]'::jsonb) ? $3::text OR (NOT $4 AND a.draft->'knowledgeBaseIds' ? $3::text))
        AND (NOT $4 OR a.live_version IS NOT NULL)
      ORDER BY a.created_at",
        params![&place.sub_account_id, &place.account_id, base_id, live_only],
    )
    .await?;
    Ok(found.iter().map(|r| json!({ "id": r.value("id"), "name": r.value("name"), "status": r.value("status") })).collect())
}

fn js_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{0b}' | '\u{0c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

fn split_pieces(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        let after_stop = i > 0 && matches!(chars[i - 1], '.' | '!' | '?');
        if after_stop && js_space(chars[i]) {
            let mut end = i;
            while end < chars.len() && js_space(chars[end]) {
                end += 1;
            }
            out.push(chars[start..i].iter().collect());
            start = end;
            i = end;
            continue;
        }
        if chars[i] == '\n' && chars.get(i + 1) == Some(&'\n') {
            let mut end = i;
            while end < chars.len() && chars[end] == '\n' {
                end += 1;
            }
            out.push(chars[start..i].iter().collect());
            start = end;
            i = end;
            continue;
        }
        i += 1;
    }
    out.push(chars[start..].iter().collect());
    out
}

fn utf16_chunks(text: &str, size: usize) -> Vec<String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    units.chunks(size).map(String::from_utf16_lossy).collect()
}

fn collapse_blanks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = false;
    for c in text.chars() {
        if c == ' ' || c == '\t' {
            if !blank {
                out.push(' ');
            }
            blank = true;
        } else {
            out.push(c);
            blank = false;
        }
    }
    out
}

pub fn cut(text: &str, size: usize) -> Vec<String> {
    let collapsed = collapse_blanks(&text.replace('\r', ""));
    let clean = js_trim(&collapsed);
    if clean.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut current = String::new();
    for piece in split_pieces(clean) {
        if js_len(&current) + js_len(&piece) + 1 > size && !current.is_empty() {
            out.push(js_trim(&current).to_owned());
            current = String::new();
        }
        if js_len(&piece) > size {
            out.extend(utf16_chunks(&piece, size));
            continue;
        }
        current = if current.is_empty() { piece } else { format!("{current} {piece}") };
    }
    if !js_trim(&current).is_empty() {
        out.push(js_trim(&current).to_owned());
    }
    out
}

pub const KNOWLEDGE_FEATURES: [&str; 2] = ["live-agents", "drafting"];

pub(super) async fn knowledge_feature(ctx: &Ctx, asked: Option<&str>) -> Result<String, Error> {
    if let Some(feature) = asked {
        return Ok(feature.to_owned());
    }
    let ai = ai_of(ctx)?;
    for feature in KNOWLEDGE_FEATURES {
        if ai.gateway.require_feature(ctx, feature).await.is_ok() {
            return Ok(feature.to_owned());
        }
    }
    Ok(KNOWLEDGE_FEATURES[0].to_owned())
}

fn snap(r: &SourceRow) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("knowledgeBaseId".into(), json!(r.knowledge_base_id));
    out.insert("kind".into(), json!(r.kind));
    out.insert("name".into(), json!(r.name));
    out.insert("question".into(), json!(r.question));
    out.insert("answer".into(), json!(r.answer));
    out.insert("fileName".into(), json!(r.file_name));
    out.insert("removed".into(), json!(r.removed_at.is_some()));
    if r.has_site() {
        out.insert("refresh".into(), r.site["refresh"].clone());
    }
    out
}

pub fn source_line(ctx: &Ctx, before: Option<&SourceRow>, after: &SourceRow) {
    let (mut was, mut now) = (before.map(snap), snap(after));
    if let (Some(before), Some(was)) = (before.filter(|b| b.body != after.body), &mut was) {
        was.insert("text".into(), json!(before.body));
        now.insert("text".into(), json!(after.body));
    }
    ctx.activity.change(ChangeLine::new(SOURCE_KIND, &after.id, was, Some(now), before.map(|b| b.version), after.version));
}
