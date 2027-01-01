// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Row, database_now};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::event_jobs::event_job_input;
use madops_base::front::pdf::pdf_text;
use madops_base::ids::new_id;
use madops_base::js::node_base64;
use madops_base::json::{iso_ms, js_number, stringify};
use madops_base::params;
use madops_base::record::csv::parse_csv;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, db_of, forbidden, invalid, not_found, list_param, one, place_of, rows};
use madops_base::seams::code_runtime::Network;
use madops_base::seams::engine::{self, ScheduledEventInput, cancel_events, schedule_event, take_due};
use madops_base::shared::html_text::{HtmlTextOptions, html_to_text};
use madops_base::shared::js::{to_lower, trim as js_trim};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, CostEstimate, GuidePrice, Permission, RoleAction, Spends, Tool, ToolNeed, ToolScope, UndoRule, WhenPaused, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::agents::tools::parse_int_prefix;
use crate::knowledge::crawl::{CRAWLER, CrawlOutcome, CrawledPage, SiteUrl, crawl_site, site_url};
use crate::files::{is_office, read_as};
use crate::knowledge::reading::{FOUND, LISTS_READ, OBJECT_GET, PRODUCTS_LIST, RECORDS_LIST, Table, csv_of, every_base, found, listed, object_of, read};
use crate::knowledge::scans::{MOST_SCANNED, Scanned, read_scans, say_reading_cost};
use crate::knowledge::store::{
    BASE_KIND, PAGE_KIND, PageRow, SITE_REFRESH, SOURCE_KIND, SourceRow, TABLE_KIND, base_out, load_base, load_base_anywhere, load_source, source_line, source_out, sources_of, users_of,
};
use crate::ports::ModelFile;
use crate::refusals::js_len;
use crate::state::ai_of;
use madops_base::json::object_of as obj;

const MB: usize = 1024 * 1024;
const DOCUMENT_LIMIT: usize = 20 * MB;
const REFRESH_TOOL: &str = "knowledge-bases.crawl.refresh";
const DAY: i64 = 86_400_000;
const READABLE: &str = "PDF, Word, Excel, PowerPoint, picture, plain text, Markdown, HTML or CSV";
const SCANNED_BELOW: usize = 50;
const COPIED: &str = "definition.sources";
const SOURCE_KINDS: [&str; 7] = ["document", "text", "qa", "site", "table", "products", "records"];

fn refresh_key(source_id: &str) -> String {
    format!("kb-refresh:{source_id}")
}

fn crawl_attention(source_id: &str) -> String {
    format!("kb-crawl:{source_id}")
}

fn list_attention(source_id: &str) -> String {
    format!("kb-list:{source_id}")
}

fn period_of(refresh: &str) -> Option<i64> {
    match refresh {
        "daily" => Some(DAY),
        "weekly" => Some(7 * DAY),
        "monthly" => Some(30 * DAY),
        _ => None,
    }
}

fn text_of(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn document_text(source: &Value, path: &str) -> Result<(Vec<String>, Option<Scanned>), Error> {
    let content_type = text_of(source, "contentType");
    let file_name = text_of(source, "fileName");
    let kind = to_lower(js_trim(content_type.split(';').next().unwrap_or_default()));
    let bytes = node_base64(source["contentBase64"].as_str().unwrap_or_default());
    if bytes.len() > DOCUMENT_LIMIT {
        return Err(invalid(path, &format!("{file_name} is over the 20 MB a knowledge base reads.")).into());
    }
    let scan = |pages| Some(Scanned { path: path.to_owned(), file: ModelFile { name: Some(file_name.clone()), content_type: kind.clone(), content_base64: text_of(source, "contentBase64") }, pages });
    if kind == "application/pdf" {
        let Ok(text) = pdf_text(&bytes) else { return Ok((Vec::new(), scan(None))) };
        let pages: Vec<String> = text.split("\n\n").map(str::to_owned).collect();
        let scanned: Vec<usize> = (1..=pages.len()).filter(|n| js_len(&pages[n - 1]) < SCANNED_BELOW).collect();
        if scanned.len() > MOST_SCANNED {
            return Err(invalid(path, &format!("{file_name} has {} scanned pages, and a knowledge base reads {MOST_SCANNED} from one file. Split it and add the parts.", scanned.len())).into());
        }
        let scan = if scanned.is_empty() { None } else { scan(Some(scanned)) };
        return Ok((pages, scan));
    }
    if kind.starts_with("image/") && kind != "image/svg+xml" {
        return Ok((Vec::new(), scan(Some(vec![1]))));
    }
    if let Some(office) = read_as(&file_name, &kind).filter(|kind| is_office(kind)) {
        let file = ModelFile { name: Some(file_name), content_type: office, content_base64: text_of(source, "contentBase64") };
        return Ok((Vec::new(), Some(Scanned { path: path.to_owned(), file, pages: None })));
    }
    if kind == "text/html" {
        return html_to_text(&String::from_utf8_lossy(&bytes), &HtmlTextOptions::default()).map(|text| (vec![text], None)).map_err(|error| Error::other(error.0));
    }
    if kind.starts_with("text/") || kind == "application/json" || kind == "application/csv" {
        return Ok((vec![String::from_utf8_lossy(&bytes).into_owned()], None));
    }
    let named = if kind.is_empty() { "that type of".to_owned() } else { kind };
    Err(invalid(&format!("{path}.contentType"), &format!("A knowledge base cannot read {named} files ({file_name}); add a {READABLE} file.")).into())
}

#[derive(Clone, Debug)]
struct NewSource {
    id: String,
    kind: String,
    name: String,
    question: Option<String>,
    answer: Option<String>,
    file_name: Option<String>,
    content_type: Option<String>,
    body: String,
    site: Value,
    status: String,
    status_detail: Option<String>,
}

impl NewSource {
    fn plain(kind: &str, name: String, body: String) -> Self {
        Self { id: new_id(), kind: kind.into(), name, question: None, answer: None, file_name: None, content_type: None, body, site: Value::Null, status: "ready".into(), status_detail: None }
    }
}

#[allow(clippy::too_many_arguments)]
fn same_source(kind: &str, name: &str, question: Option<&str>, answer: Option<&str>, file_name: Option<&str>, content_type: Option<&str>, body: &str) -> String {
    stringify(&json!([kind, name, question, answer, file_name, content_type, body]))
}

fn same_new(r: &NewSource) -> String {
    same_source(&r.kind, &r.name, r.question.as_deref(), r.answer.as_deref(), r.file_name.as_deref(), r.content_type.as_deref(), &r.body)
}

fn same_row(r: &SourceRow) -> String {
    same_source(&r.kind, &r.name, r.question.as_deref(), r.answer.as_deref(), r.file_name.as_deref(), r.content_type.as_deref(), &r.body)
}

async fn documents(ctx: &Ctx, sources: &[Value], at: &str) -> Result<HashMap<usize, String>, Error> {
    let mut texts: HashMap<usize, Vec<String>> = HashMap::new();
    let (mut scanned, mut scans) = (Vec::new(), Vec::new());
    for (n, s) in sources.iter().enumerate().filter(|(_, s)| s["kind"] == "document") {
        let (pages, scan) = document_text(s, &format!("{at}.{n}"))?;
        texts.insert(n, pages);
        if let Some(scan) = scan {
            scanned.push(n);
            scans.push(scan);
        }
    }
    say_reading_cost(ctx, &scans).await?;
    for (n, read) in scanned.into_iter().zip(read_scans(ctx, scans).await?) {
        let pages = texts.entry(n).or_default();
        for (page, text) in read.into_iter().filter(|(_, text)| !text.is_empty()) {
            pages.resize(pages.len().max(page), String::new());
            pages[page - 1] = text;
        }
    }
    let mut out = HashMap::new();
    for (n, pages) in texts {
        let text = pages.join("\n\n");
        if js_trim(&text).is_empty() {
            return Err(invalid(&format!("{at}.{n}"), &format!("There is nothing to read in {}, so it was not added.", text_of(&sources[n], "fileName"))).into());
        }
        out.insert(n, text);
    }
    Ok(out)
}

async fn read_sources(ctx: &Ctx, sources: &[Value], at: &str) -> Result<Vec<NewSource>, Error> {
    let mut documents = documents(ctx, sources, at).await?;
    let mut read = Vec::new();
    for (n, s) in sources.iter().enumerate() {
        read.push(match s["kind"].as_str().unwrap_or_default() {
            "document" => {
                let file_name = text_of(s, "fileName");
                NewSource { file_name: Some(file_name.clone()), content_type: Some(text_of(s, "contentType")), ..NewSource::plain("document", file_name, documents.remove(&n).unwrap_or_default()) }
            }
            "text" => NewSource::plain("text", text_of(s, "name"), text_of(s, "text")),
            kind @ ("products" | "records") => {
                let (name, list) = picked_list(ctx, s, at == COPIED).await?;
                NewSource::plain(kind, name, stringify(&list))
            }
            _ => {
                let question = text_of(s, "question");
                NewSource { question: Some(question.clone()), answer: Some(text_of(s, "answer")), ..NewSource::plain("qa", question, String::new()) }
            }
        });
    }
    Ok(read)
}

async fn picked_list(ctx: &Ctx, source: &Value, copied: bool) -> Result<(String, Value), Error> {
    if ctx.visibility.only_assigned {
        return Err(forbidden("Your Role sees only the Records assigned to you, and AI agents would answer from all of them. Ask someone who sees them all to add this.", None).into());
    }
    let own = |tool: &'static str, input: Value| async move { ctx.tools().call_with(tool, input, NestedCallOptions { as_own_action: true, ..NestedCallOptions::default() }).await?.into_result().map_err(Error::from) };
    if source["kind"] == "products" {
        own(PRODUCTS_LIST, json!({ "limit": 1 })).await?;
        return Ok(("Products".to_owned(), json!({ "kind": "products" })));
    }
    let object = match own(OBJECT_GET, json!({ "key": source["object"] })).await {
        Err(Error::Tool(error)) if copied && error.code == ErrorCode::NotFound => return Ok((text_of(source, "object"), source.clone())),
        object => object?,
    };
    let all: Vec<&str> = object["fields"].as_array().into_iter().flatten().filter_map(|f| f["key"].as_str()).collect();
    let fields = match source.get("fields") {
        Some(picked) => strings(picked),
        None => all.iter().map(|key| (*key).to_owned()).collect(),
    };
    if let Some(unknown) = fields.iter().find(|key| !all.contains(&key.as_str())) {
        return Err(invalid("fields", &format!("{} has no field {unknown}.", text_of(&object, "plural"))).into());
    }
    if let Some(hidden) = object["fields"].as_array().into_iter().flatten().find(|f| f["key"].as_str().is_some_and(|key| ctx.visibility.hidden_fields.iter().any(|h| h == key) && fields.iter().any(|picked| picked == key))) {
        return Err(forbidden(&format!("Your Role hides {}, so AI agents can't get it from you: leave it out.", text_of(hidden, "name")), None).into());
    }
    own(RECORDS_LIST, json!({ "objectId": object["id"], "limit": 1, "columns": fields })).await?;
    Ok((text_of(&object, "plural"), json!({ "kind": "records", "object": source["object"], "fields": fields })))
}

fn typed_source(s: &SourceRow) -> Option<Value> {
    match s.kind.as_str() {
        "text" => Some(json!({ "kind": "text", "name": s.name, "text": s.body })),
        "qa" => Some(json!({ "kind": "qa", "question": s.question, "answer": s.answer })),
        _ => None,
    }
}

fn content_out(s: &SourceRow) -> Value {
    json!({
        "id": s.id,
        "knowledgeBaseId": s.knowledge_base_id,
        "kind": s.kind,
        "name": s.name,
        "question": s.question,
        "answer": s.answer,
        "text": if matches!(s.kind.as_str(), "text" | "document") { json!(s.body) } else { Value::Null },
        "updatedAt": s.updated_at,
    })
}

async fn insert_read(ctx: &Ctx, db: &Db, place: &Place, base_id: &str, read: &[NewSource]) -> Result<usize, Error> {
    let found = rows(db, "SELECT *, version::text FROM ai_knowledge_sources WHERE sub_account_id = $1 AND account_id = $2 AND knowledge_base_id = $3 AND removed_at IS NULL", params![&place.sub_account_id, &place.account_id, base_id]).await?;
    let mut held: HashSet<String> = found.iter().map(|r| same_row(&SourceRow::of(r))).collect();
    let mut added = 0;
    for r in read {
        if !held.insert(same_new(r)) {
            continue;
        }
        source_line(ctx, None, &insert_source(db, place, base_id, r, ctx.now()).await?);
        added += 1;
    }
    Ok(added)
}

async fn insert_source(db: &Db, place: &Place, base_id: &str, r: &NewSource, now: i64) -> Result<SourceRow, Error> {
    let row = one(
        db,
        "INSERT INTO ai_knowledge_sources (sub_account_id, account_id, id, knowledge_base_id, kind, name, question, answer, file_name, content_type, body, site, status, status_detail, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12::jsonb, $13, $14, to_timestamp($15 / 1000.0)) RETURNING *, version::text",
        params![
            &place.sub_account_id,
            &place.account_id,
            &r.id,
            base_id,
            if matches!(r.kind.as_str(), "products" | "records") { "table" } else { &r.kind },
            &r.name,
            r.question.clone(),
            r.answer.clone(),
            r.file_name.clone(),
            r.content_type.clone(),
            &r.body,
            if r.site.is_null() { None } else { Some(stringify(&r.site)) },
            &r.status,
            r.status_detail.clone(),
            now
        ],
    )
    .await?;
    row.as_ref().map(SourceRow::of).ok_or_else(|| Error::other("a knowledge source came back empty"))
}

async fn remove_sources(ctx: &Ctx, db: &Db, place: &Place, base_id: &str, source_ids: &[String]) -> Result<bool, Error> {
    let mut changed = false;
    let mut unique: Vec<&String> = Vec::new();
    for id in source_ids {
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    for source_id in unique {
        let before = one(db, "SELECT *, version::text FROM ai_knowledge_sources WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND knowledge_base_id = $4 FOR UPDATE", params![&place.sub_account_id, &place.account_id, source_id, base_id]).await?;
        let Some(before) = before.as_ref().map(SourceRow::of) else { continue };
        if before.removed_at.is_some() {
            continue;
        }
        let after = one(
            db,
            "UPDATE ai_knowledge_sources SET removed_at = to_timestamp($4 / 1000.0), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, version::text",
            params![&place.sub_account_id, &place.account_id, source_id, ctx.now()],
        )
        .await?;
        if let Some(after) = after.as_ref().map(SourceRow::of) {
            source_line(ctx, Some(&before), &after);
        }
        if before.kind == "site" {
            cancel_events(db, &refresh_key(source_id)).await?;
        }
        gone_from_attention(ctx, std::slice::from_ref(&before));
        changed = true;
    }
    Ok(changed)
}

fn gone_from_attention(ctx: &Ctx, sources: &[SourceRow]) {
    let keys: Vec<String> = sources
        .iter()
        .filter_map(|s| match s.kind.as_str() {
            "site" => Some(crawl_attention(&s.id)),
            "records" => Some(list_attention(&s.id)),
            _ => None,
        })
        .collect();
    if !keys.is_empty() {
        ctx.activity.event(BusinessEventInput::new("knowledge-bases.sources.removed", obj(json!({ "attentionResolved": keys }))));
    }
}

fn table_of(csv: &str, at: &str) -> Result<Table, Error> {
    let parsed = parse_csv(csv.as_bytes(), false);
    let Some(parsed) = parsed.filter(|p| !p.is_empty()) else { return Err(invalid(at, "That is not a CSV file.").into()) };
    let mut all = parsed.into_iter();
    let header = all.next().unwrap_or_default();
    let body: Vec<Vec<String>> = all.collect();
    let columns: Vec<String> = header.iter().map(|c| js_trim(c).to_owned()).collect();
    if columns.is_empty() || columns.iter().any(String::is_empty) {
        return Err(invalid(at, "The first row must name every column.").into());
    }
    if let Some(bad) = body.iter().position(|r| r.len() != columns.len()) {
        let row = &body[bad];
        return Err(invalid(
            at,
            &format!(
                "Row {} (line {}: {}) has {} column{}; the header has {}. Nothing was imported.",
                bad + 1,
                bad + 2,
                row.join(", "),
                row.len(),
                if row.len() == 1 { "" } else { "s" },
                columns.len()
            ),
        )
        .into());
    }
    Ok(Table { columns, rows: body })
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().map(|v| v.as_str().unwrap_or_default().to_owned()).collect()
}

struct TableRow {
    id: String,
    knowledge_base_id: String,
    name: String,
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
    version: i64,
    updated_at: String,
}

impl TableRow {
    fn of(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            knowledge_base_id: row.string("knowledge_base_id"),
            name: row.string("name"),
            columns: strings(&row.value("columns")),
            rows: row.value("rows").as_array().into_iter().flatten().map(strings).collect(),
            version: row.string("version").parse().unwrap_or(0),
            updated_at: row.ms("updated_at").map(iso_ms).unwrap_or_default(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn import_table(ctx: &Ctx, db: &Db, place: &Place, base_id: &str, name: &str, csv: &str, at: &str) -> Result<TableRow, Error> {
    let Table { columns, rows: body } = table_of(csv, at)?;
    let now = ctx.now();
    let new = NewSource { content_type: Some("text/csv".into()), ..NewSource::plain("table", name.to_owned(), String::new()) };
    let source = insert_source(db, place, base_id, &new, now).await?;
    source_line(ctx, None, &source);
    let table = one(
        db,
        "INSERT INTO ai_knowledge_tables (sub_account_id, account_id, id, knowledge_base_id, source_id, name, columns, rows, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8::jsonb, to_timestamp($9 / 1000.0)) RETURNING *, version::text",
        params![&place.sub_account_id, &place.account_id, new_id(), base_id, &source.id, name, stringify(&json!(columns)), stringify(&json!(body)), now],
    )
    .await?;
    let Some(table) = table.as_ref().map(TableRow::of) else { return Err(Error::other("a table came back empty")) };
    ctx.activity.change(ChangeLine::new(TABLE_KIND, &table.id, None, Some(obj(json!({ "name": table.name, "columns": columns, "rows": body }))), None, 1));
    Ok(table)
}

fn base_line(ctx: &Ctx, before: Option<(&str, bool, i64)>, after: (&str, &str, bool, i64)) {
    let (id, name, deleted, version) = after;
    ctx.activity.change(ChangeLine::new(
        BASE_KIND,
        id,
        before.map(|(name, deleted, _)| obj(json!({ "name": name, "deleted": deleted }))),
        Some(obj(json!({ "name": name, "deleted": deleted }))),
        before.map(|(_, _, version)| version),
        version,
    ));
}

fn with_crawl(site: &Value, at: i64, error: Option<&str>) -> Value {
    let mut out = site.clone();
    match error {
        None => {
            out["lastCrawledAt"] = json!(iso_ms(at));
            out["lastError"] = Value::Null;
        }
        Some(error) => out["lastError"] = json!(error),
    }
    out
}

fn page_hash(title: &str, text: &str) -> String {
    Sha256::digest(format!("{title}\n{text}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

async fn place_pages(ctx: &Ctx, db: &Db, place: &Place, source: &SourceRow, crawled: &[CrawledPage], skipped: &HashSet<String>) -> Result<(), Error> {
    let now = ctx.now();
    let existing: Vec<PageRow> = rows(db, "SELECT *, version::text FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3", params![&place.sub_account_id, &place.account_id, &source.id]).await?.iter().map(PageRow::of).collect();
    let mut by_url: HashMap<String, PageRow> = HashMap::new();
    for page in &existing {
        by_url.insert(page.url.clone(), page.clone());
    }
    let mut seen: HashSet<String> = HashSet::new();
    for page in crawled {
        seen.insert(page.url.clone());
        let hash = page_hash(&page.title, &page.text);
        let old = by_url.get(&page.url);
        if old.is_some_and(|o| o.removed_at.is_none() && o.hash == hash) {
            continue;
        }
        if old.is_some_and(|o| o.edited && o.hash == hash) {
            continue;
        }
        let id = old.map_or_else(new_id, |o| o.id.clone());
        db.query(
            "INSERT INTO ai_knowledge_pages (sub_account_id, account_id, id, source_id, url, title, text, hash, fetched_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, to_timestamp($9 / 1000.0))
       ON CONFLICT (sub_account_id, account_id, id) DO UPDATE SET title = EXCLUDED.title, text = EXCLUDED.text, hash = EXCLUDED.hash, fetched_at = EXCLUDED.fetched_at, removed_at = NULL, edited = false, version = ai_knowledge_pages.version + 1",
            params![&place.sub_account_id, &place.account_id, &id, &source.id, &page.url, &page.title, &page.text, &hash, now],
        )
        .await?;
    }
    for old in &existing {
        if seen.contains(&old.url) || skipped.contains(&old.url) || old.removed_at.is_some() {
            continue;
        }
        db.query("UPDATE ai_knowledge_pages SET removed_at = to_timestamp($4 / 1000.0), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &old.id, now]).await?;
    }
    Ok(())
}

async fn schedule_refresh(db: &Db, source: &SourceRow, site: &Value, now: i64) -> Result<(), Error> {
    let Some(period) = period_of(site["refresh"].as_str().unwrap_or_default()) else {
        cancel_events(db, &refresh_key(&source.id)).await?;
        return Ok(());
    };
    let mut data = Map::new();
    data.insert("sourceId".into(), json!(source.id));
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some("knowledge-source".into()),
            record_id: Some(source.id.clone()),
            data: Some(data),
            now: Some(now),
            tool: Some(REFRESH_TOOL.into()),
            ..ScheduledEventInput::new(refresh_key(&source.id), "knowledge-bases.refresh", now + period)
        },
    )
    .await?;
    Ok(())
}

async fn refresh_again(db: &Db, place: &Place, base_id: &str, now: i64) -> Result<(), Error> {
    for source in sources_of(db, place, base_id).await?.iter().filter(|s| s.has_site()) {
        schedule_refresh(db, source, &source.site, now).await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn save_site(db: &Db, place: &Place, source: &SourceRow, site: &Value, status: &str, detail: Option<&str>, now: i64) -> Result<SourceRow, Error> {
    let row = one(
        db,
        "UPDATE ai_knowledge_sources SET site = $4::jsonb, status = $5, status_detail = $6, updated_at = to_timestamp($7 / 1000.0), version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, version::text",
        params![&place.sub_account_id, &place.account_id, &source.id, stringify(site), status, detail, now],
    )
    .await?;
    row.as_ref().map(SourceRow::of).ok_or_else(|| not_found().into())
}

async fn excluded_urls(db: &Db, place: &Place, source_id: &str) -> Result<HashSet<String>, Error> {
    let found = rows(db, "SELECT url FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3 AND excluded", params![&place.sub_account_id, &place.account_id, source_id]).await?;
    Ok(found.iter().map(|r| r.string("url")).collect())
}

fn page_out(p: &PageRow) -> Value {
    json!({ "id": p.id, "sourceId": p.source_id, "url": p.url, "title": p.title, "text": p.text, "excluded": p.excluded, "edited": p.edited, "fetchedAt": p.fetched_at })
}

fn table_out(t: &TableRow) -> Value {
    json!({ "id": t.id, "knowledgeBaseId": t.knowledge_base_id, "name": t.name, "columns": t.columns, "rows": t.rows, "updatedAt": t.updated_at })
}

async fn load_table(db: &Db, place: &Place, id: &str, lock: bool) -> Result<TableRow, Error> {
    let row = one(
        db,
        &format!(
            "SELECT t.*, t.version::text FROM ai_knowledge_tables t
       JOIN ai_knowledge_sources s ON s.sub_account_id = t.sub_account_id AND s.account_id = t.account_id AND s.id = t.source_id AND s.removed_at IS NULL
       JOIN ai_knowledge_bases b ON b.sub_account_id = t.sub_account_id AND b.account_id = t.account_id AND b.id = t.knowledge_base_id AND b.deleted_at IS NULL
      WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = $3{}",
            if lock { " FOR UPDATE OF t" } else { "" }
        ),
        params![&place.sub_account_id, &place.account_id, id],
    )
    .await?;
    row.as_ref().map(TableRow::of).ok_or_else(|| not_found().into())
}

fn sources_in(input: &Value) -> Vec<Value> {
    input["sources"].as_array().cloned().unwrap_or_default()
}

fn offset_of(input: &Value) -> i64 {
    input["cursor"].as_str().map_or(0, |c| parse_int_prefix(c).max(0))
}

fn reading_cost(_input: &Value, _price: Option<&GuidePrice>) -> CostEstimate {
    CostEstimate { amount_micros: 0, currency: "USD".to_owned(), description: "AI reading, by what is added".to_owned() }
}

async fn knowledge_bases_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = new_id();
    let name = text_of(&input, "name");
    let read = read_sources(&ctx, &sources_in(&input), "sources").await?;
    db.query("INSERT INTO ai_knowledge_bases (sub_account_id, account_id, id, name, created_at) VALUES ($1, $2, $3, $4, to_timestamp($5 / 1000.0))", params![&place.sub_account_id, &place.account_id, &id, &name, ctx.now()]).await?;
    base_line(&ctx, None, (&id, &name, false, 1));
    insert_read(&ctx, db, &place, &id, &read).await?;
    base_out(db, &place, &load_base(db, &place, &id, false).await?).await
}

const LIST_GONE: &str = "The custom object or the fields picked are not here, so answers can't use it.";

async fn knowledge_bases_lists_read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let source = load_source(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["sourceId"].as_str().unwrap_or_default(), false).await?;
    if !matches!(source.kind.as_str(), "products" | "records") {
        return Err(not_found().into());
    }
    let Some((table, more)) = listed(&ctx, &serde_json::from_str(&source.body)?).await? else { return Err(not_found().into()) };
    Ok(json!({ "columns": table.columns, "rows": table.rows, "more": more }))
}

async fn knowledge_bases_lists_check(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db_of(&ctx)?,
        "SELECT s.*, s.version::text, b.name AS base_name FROM ai_knowledge_sources s JOIN ai_knowledge_bases b ON b.sub_account_id = s.sub_account_id AND b.account_id = s.account_id AND b.id = s.knowledge_base_id AND b.deleted_at IS NULL
      WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.kind = 'table' AND s.removed_at IS NULL ORDER BY s.id",
        params![&place.sub_account_id, &place.account_id],
    )
    .await?;
    let (mut lists, mut unread) = (0, 0);
    for (row, source) in found.iter().map(|r| (r, SourceRow::of(r))).filter(|(_, s)| s.kind == "records") {
        lists += 1;
        let key = list_attention(&source.id);
        if object_of(&ctx, &serde_json::from_str(&source.body)?).await?.is_some() {
            ctx.activity.event(BusinessEventInput::new("knowledge-bases.list.back", obj(json!({ "sourceId": source.id, "attentionResolved": key }))));
            continue;
        }
        unread += 1;
        let data = json!({
            "sourceId": source.id,
            "attention": {
                "key": key,
                "kind": "knowledge-base",
                "title": format!("{} can't be read for '{}'", source.name, row.string("base_name")),
                "detail": "Its custom object was deleted, so AI agents can't answer from it. Restore the custom object, or remove it from the knowledge base.",
                "about": { "kind": "knowledge-base", "id": source.knowledge_base_id },
                "fix": knowledge_fix(&ctx, &source),
                "right": { "module": "ai", "action": "manage-settings" },
            },
        });
        ctx.activity.event(BusinessEventInput::new("knowledge-bases.list.unread", obj(data)));
    }
    let out = json!({ "lists": lists, "unread": unread });
    Ok(if lists == 0 { kept(&ctx, out) } else { out })
}

fn knowledge_fix(ctx: &Ctx, source: &SourceRow) -> Value {
    json!({ "label": "Open the knowledge base", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("ai-agents/knowledge/{}", source.knowledge_base_id)) })
}

async fn knowledge_bases_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let base = load_base(db, &place, input["id"].as_str().unwrap_or_default(), false).await?;
    let mut out = base_out(db, &place, &base).await?;
    for source in sources_of(db, &place, &base.id).await?.iter().filter(|s| s.kind == "records") {
        let list: Value = serde_json::from_str(&source.body).unwrap_or_default();
        if object_of(&ctx, &list).await?.is_some() {
            continue;
        }
        for shown in out["sources"].as_array_mut().into_iter().flatten().filter(|shown| shown["id"] == source.id.as_str()) {
            shown["status"] = json!("failed");
            shown["statusDetail"] = json!(LIST_GONE);
        }
    }
    Ok(out)
}

async fn knowledge_bases_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let limit = input["limit"].as_f64().map_or(50, |l| l as i64);
    let offset = offset_of(&input);
    let found = rows(
        db,
        "SELECT id FROM ai_knowledge_bases WHERE sub_account_id = $1 AND account_id = $2 AND (deleted_at IS NOT NULL) = $5 AND ($6::text IS NULL OR strpos(lower(name), lower($6)) > 0) ORDER BY lower(name), id LIMIT $3 OFFSET $4",
        params![&place.sub_account_id, &place.account_id, limit + 1, offset, input["trash"] == true, input["query"].as_str()],
    )
    .await?;
    let mut out = Vec::new();
    for r in found.iter().take(limit as usize) {
        out.push(base_out(db, &place, &load_base_anywhere(db, &place, &r.string("id"), false).await?).await?);
    }
    let cursor = if found.len() as i64 > limit { json!((offset + limit).to_string()) } else { Value::Null };
    Ok(json!({ "knowledgeBases": out, "cursor": cursor }))
}

async fn knowledge_bases_sources_add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input["id"].as_str().unwrap_or_default();
    load_base(db, &place, id, false).await?;
    let read = read_sources(&ctx, &sources_in(&input), "sources").await?;
    let base = load_base(db, &place, id, true).await?;
    let added = insert_read(&ctx, db, &place, &base.id, &read).await?;
    let out = base_out(db, &place, &base).await?;
    Ok(if added > 0 { out } else { kept(&ctx, out) })
}

async fn knowledge_bases_sources_remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let base = load_base(db, &place, input["id"].as_str().unwrap_or_default(), true).await?;
    let changed = remove_sources(&ctx, db, &place, &base.id, &strings(&input["sourceIds"])).await?;
    let out = base_out(db, &place, &base).await?;
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn knowledge_bases_sources_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(content_out(&load_source(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["sourceId"].as_str().unwrap_or_default(), false).await?))
}

async fn knowledge_bases_sources_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let source = load_source(db, &place, input["sourceId"].as_str().unwrap_or_default(), true).await?;
    let Some(mut next) = typed_source(&source) else { return Err(invalid("sourceId", "Only a text or a question and its answer can be changed.").into()) };
    for field in ["name", "text", "question", "answer"] {
        let Some(value) = input.get(field) else { continue };
        if next.get(field).is_none() {
            return Err(invalid(field, if source.kind == "qa" { "A question and its answer takes question and answer." } else { "A text takes name and text." }).into());
        }
        next[field] = value.clone();
    }
    let Some(new) = read_sources(&ctx, &[next], "source").await?.into_iter().next() else { return Err(not_found().into()) };
    if same_new(&new) == same_row(&source) {
        return Ok(kept(&ctx, content_out(&source)));
    }
    let saved = one(
        db,
        "UPDATE ai_knowledge_sources SET name = $4, question = $5, answer = $6, body = $7, updated_at = to_timestamp($8 / 1000.0), version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, version::text",
        params![&place.sub_account_id, &place.account_id, &source.id, &new.name, new.question, new.answer, &new.body, ctx.now()],
    )
    .await?;
    let Some(saved) = saved.as_ref().map(SourceRow::of) else { return Err(not_found().into()) };
    source_line(&ctx, Some(&source), &saved);
    Ok(content_out(&saved))
}

async fn knowledge_bases_search(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut ids = strings(&input["ids"]);
    for id in &ids {
        load_base(db, &place, id, false).await?;
    }
    if ids.is_empty() {
        ids = every_base(&ctx).await?;
    }
    let limit = input["limit"].as_f64().map_or(usize::MAX, |l| l as usize);
    let most = input["whole"].as_u64().map_or(FOUND, |bytes| bytes as usize);
    let (passages, whole) = found(&read(&ctx, &ids).await?, input["query"].as_str().unwrap_or_default(), limit, most);
    Ok(json!({ "passages": passages, "whole": whole }))
}

async fn knowledge_bases_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let base = load_base(db, &place, input["id"].as_str().unwrap_or_default(), true).await?;
    let users = users_of(db, &place, &base.id, true).await?;
    if !users.is_empty() {
        let names: Vec<&str> = users.iter().map(|u| u["name"].as_str().unwrap_or_default()).collect();
        let one = users.len() == 1;
        return Err(invalid(
            "id",
            &format!(
                "{} {} published and answer{} from '{}'; remove it from {} first.",
                names.join(", "),
                if one { "is" } else { "are" },
                if one { "s" } else { "" },
                base.name,
                if one { "that agent" } else { "them" }
            ),
        )
        .into());
    }
    let version = base.version + 1;
    db.query("UPDATE ai_knowledge_bases SET deleted_at = to_timestamp($4 / 1000.0), version = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &base.id, ctx.now(), version]).await?;
    base_line(&ctx, Some((&base.name, false, base.version)), (&base.id, &base.name, true, version));
    gone_from_attention(&ctx, &sources_of(db, &place, &base.id).await?);
    let mut out = base_out(db, &place, &base).await?;
    out["deletedAt"] = json!(iso_ms(ctx.now()));
    Ok(out)
}

async fn knowledge_bases_restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let base = load_base_anywhere(db, &place, input["id"].as_str().unwrap_or_default(), true).await?;
    if base.deleted_at.is_none() {
        return Err(invalid("id", &format!("{} is not in the trash.", base.name)).into());
    }
    let version = base.version + 1;
    db.query("UPDATE ai_knowledge_bases SET deleted_at = NULL, version = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &base.id, version]).await?;
    refresh_again(db, &place, &base.id, ctx.now()).await?;
    base_line(&ctx, Some((&base.name, true, base.version)), (&base.id, &base.name, false, version));
    base_out(db, &place, &load_base(db, &place, &base.id, false).await?).await
}

async fn knowledge_bases_export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let base = load_base(db, &place, input["id"].as_str().unwrap_or_default(), false).await?;
    let mut sources: Vec<Value> = Vec::new();
    let mut tables: Vec<Value> = Vec::new();
    for s in sources_of(db, &place, &base.id).await? {
        if let (true, Some(question), Some(answer)) = (s.kind == "qa", &s.question, &s.answer) {
            sources.push(json!({ "kind": "qa", "question": question, "answer": answer }));
        } else if (s.kind == "text" || s.kind == "document") && !js_trim(&s.body).is_empty() {
            sources.push(json!({ "kind": "text", "name": s.name, "text": s.body }));
        } else if s.kind == "site" {
            let pages = rows(
                db,
                "SELECT *, version::text FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3 AND removed_at IS NULL AND NOT excluded ORDER BY url",
                params![&place.sub_account_id, &place.account_id, &s.id],
            )
            .await?;
            for p in pages.iter().map(PageRow::of) {
                if !js_trim(&p.text).is_empty() {
                    sources.push(json!({ "kind": "text", "name": p.url, "text": p.text }));
                }
            }
        } else if s.kind == "products" || s.kind == "records" {
            sources.push(serde_json::from_str(&s.body)?);
        } else if s.kind == "table" {
            let t = one(db, "SELECT *, version::text FROM ai_knowledge_tables WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3", params![&place.sub_account_id, &place.account_id, &s.id]).await?;
            if let Some(t) = t.as_ref().map(TableRow::of) {
                tables.push(json!({ "name": t.name, "csv": csv_of(&t.columns, &t.rows) }));
            }
        }
    }
    Ok(json!({ "id": base.id, "name": base.name, "sources": sources, "tables": tables }))
}

async fn knowledge_bases_copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let name = text_of(&input, "name");
    let read = read_sources(&ctx, &input["definition"]["sources"].as_array().cloned().unwrap_or_default(), COPIED).await?;
    let mut wanted: Vec<(String, String, Table)> = Vec::new();
    for (i, t) in input["definition"]["tables"].as_array().into_iter().flatten().enumerate() {
        let csv = text_of(t, "csv");
        let table = table_of(&csv, &format!("definition.tables.{i}.csv"))?;
        wanted.push((text_of(t, "name"), csv, table));
    }
    let mut names: HashSet<&str> = HashSet::new();
    for (i, (table_name, _, _)) in wanted.iter().enumerate() {
        if names.contains(table_name.as_str()) {
            return Err(invalid(&format!("definition.tables.{i}.name"), &format!("Two tables are named \"{table_name}\"; give each its own name.")).into());
        }
        names.insert(table_name);
    }
    let base_id: String;
    let mut kept_tables: HashSet<String> = HashSet::new();
    match input.get("into").and_then(Value::as_str) {
        None => {
            base_id = new_id();
            db.query("INSERT INTO ai_knowledge_bases (sub_account_id, account_id, id, name, created_at) VALUES ($1, $2, $3, $4, to_timestamp($5 / 1000.0))", params![&place.sub_account_id, &place.account_id, &base_id, &name, ctx.now()]).await?;
            base_line(&ctx, None, (&base_id, &name, false, 1));
        }
        Some(into) => {
            let base = load_base(db, &place, into, true).await?;
            base_id = base.id.clone();
            if base.name != name {
                let version = base.version + 1;
                db.query("UPDATE ai_knowledge_bases SET name = $4, version = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &base.id, &name, version]).await?;
                base_line(&ctx, Some((&base.name, false, base.version)), (&base.id, &name, false, version));
            }
            let keys: HashSet<String> = read.iter().map(same_new).collect();
            let mut drop: Vec<String> = Vec::new();
            for s in sources_of(db, &place, &base.id).await? {
                if s.kind != "table" {
                    if !keys.contains(&same_row(&s)) {
                        drop.push(s.id.clone());
                    }
                    continue;
                }
                let t = one(db, "SELECT *, version::text FROM ai_knowledge_tables WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3", params![&place.sub_account_id, &place.account_id, &s.id]).await?;
                let t = t.as_ref().map(TableRow::of);
                let w = wanted.iter().find(|(table_name, _, _)| *table_name == s.name);
                match (t, w) {
                    (Some(t), Some((_, _, w))) if !kept_tables.contains(&s.name) && csv_of(&t.columns, &t.rows) == csv_of(&w.columns, &w.rows) => {
                        kept_tables.insert(s.name.clone());
                    }
                    _ => drop.push(s.id.clone()),
                }
            }
            if !drop.is_empty() {
                remove_sources(&ctx, db, &place, &base.id, &drop).await?;
            }
        }
    }
    insert_read(&ctx, db, &place, &base_id, &read).await?;
    for (i, (table_name, csv, _)) in wanted.iter().enumerate() {
        if !kept_tables.contains(table_name) {
            import_table(&ctx, db, &place, &base_id, table_name, csv, &format!("definition.tables.{i}.csv")).await?;
        }
    }
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    base_out(db, &place, &load_base(db, &place, &base_id, false).await?).await
}

async fn crawled(ctx: &Ctx, network: Arc<dyn Network>, home: &SiteUrl, limit: usize, skip: HashSet<String>) -> Result<CrawlOutcome, Error> {
    let home = home.clone();
    let found = ctx
        .services
        .outside(
            Box::new(move |_tools| Box::pin(async move { Ok(crawl_site(&network, &home, limit, &skip).await?.to_value()) })),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) }),
        )
        .await?;
    Ok(CrawlOutcome::of(&found))
}

async fn knowledge_bases_crawl_start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(network) = ai_of(&ctx)?.network() else { return Err(ToolError::new(ErrorCode::Internal, "This server cannot reach websites.").into()) };
    let url = text_of(&input, "url");
    let Some(home) = site_url(&url) else { return Err(invalid("url", &format!("{url} is not a web address.")).into()) };
    let place = place_of(&ctx.tenant)?;
    let id = text_of(&input, "id");
    load_base(db_of(&ctx)?, &place, &id, false).await?;
    let limit = input["pageLimit"].as_f64().map_or(50, |l| l as i64);
    let pages = match crawled(&ctx, network, &home, limit.max(0) as usize, HashSet::new()).await? {
        CrawlOutcome::Pages(pages) => pages,
        CrawlOutcome::Failed { reason, refused_by_rules: true } => return Err(invalid("url", &format!("The site does not allow it: {reason}. Nothing was added.")).into()),
        CrawlOutcome::Failed { reason, .. } => return Err(invalid("url", &format!("The site could not be read: {reason}. Nothing was added.")).into()),
    };
    let db = db_of(&ctx)?;
    let base = load_base(db, &place, &id, true).await?;
    let now = ctx.now();
    let refresh = input["refresh"].as_str().unwrap_or("weekly");
    let site = json!({ "url": home.href, "pageLimit": limit, "refresh": refresh, "lastCrawledAt": iso_ms(now), "lastError": null });
    let new = NewSource { site: site.clone(), ..NewSource::plain("site", home.hostname.clone(), String::new()) };
    let source = insert_source(db, &place, &base.id, &new, now).await?;
    source_line(&ctx, None, &source);
    place_pages(&ctx, db, &place, &source, &pages, &HashSet::new()).await?;
    schedule_refresh(db, &source, &site, now).await?;
    Ok(json!({ "knowledgeBase": base_out(db, &place, &base).await?, "sourceId": source.id }))
}

async fn knowledge_bases_crawl_schedule(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let source = load_source(db, &place, input["sourceId"].as_str().unwrap_or_default(), true).await?;
    if !source.has_site() {
        return Err(invalid("sourceId", "Only a website refreshes.").into());
    }
    let refresh = input["refresh"].clone();
    if source.site["refresh"] == refresh {
        return Ok(kept(&ctx, source_out(&source, 0, None)));
    }
    let mut site = source.site.clone();
    site["refresh"] = refresh;
    let saved = save_site(db, &place, &source, &site, &source.status, source.status_detail.as_deref(), ctx.now()).await?;
    source_line(&ctx, Some(&source), &saved);
    schedule_refresh(db, &saved, &site, ctx.now()).await?;
    Ok(source_out(&saved, 0, None))
}

async fn knowledge_bases_crawl_refresh(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let network = ai_of(&ctx)?.network();
    let source_id = input["data"]["sourceId"].as_str().map(str::to_owned);
    let nothing = json!({ "pages": 0, "error": null });
    if !take_due(db_of(&ctx)?, input["eventId"].as_str().unwrap_or_default()).await? {
        return Ok(kept(&ctx, nothing));
    }
    let (Some(source_id), Some(network)) = (source_id, network) else { return Ok(kept(&ctx, nothing)) };
    let place = place_of(&ctx.tenant)?;
    let first = one(db_of(&ctx)?, "SELECT s.*, s.version::text FROM ai_knowledge_sources s JOIN ai_knowledge_bases b ON b.sub_account_id = s.sub_account_id AND b.account_id = s.account_id AND b.id = s.knowledge_base_id WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.id = $3 AND s.removed_at IS NULL AND b.deleted_at IS NULL", params![&place.sub_account_id, &place.account_id, &source_id]).await?;
    let Some(first) = first.as_ref().map(SourceRow::of).filter(|f| f.has_site() && f.site["refresh"] != "never") else { return Ok(kept(&ctx, nothing)) };
    let skip = excluded_urls(db_of(&ctx)?, &place, &source_id).await?;
    let Some(home) = site_url(first.site["url"].as_str().unwrap_or_default()) else { return Ok(kept(&ctx, nothing)) };
    let limit = first.site["pageLimit"].as_f64().map_or(0, |l| l as i64);
    schedule_refresh(db_of(&ctx)?, &first, &first.site, ctx.now()).await?;
    let outcome = crawled(&ctx, network, &home, limit.max(0) as usize, skip.clone()).await?;
    let db = db_of(&ctx)?;
    let Some(source) = load_source(db, &place, &source_id, true).await.ok().filter(SourceRow::has_site) else { return Ok(kept(&ctx, nothing)) };
    let now = ctx.now();
    let base = one(db, "SELECT name FROM ai_knowledge_bases WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &source.knowledge_base_id]).await?;
    let key = crawl_attention(&source.id);
    let pages = match outcome {
        CrawlOutcome::Pages(pages) => pages,
        CrawlOutcome::Failed { reason, .. } => {
            save_site(db, &place, &source, &with_crawl(&source.site, now, Some(&reason)), &source.status, Some(&format!("The last refresh failed: {reason}")), now).await?;
            let base_name = base.as_ref().map_or_else(|| "a knowledge base".to_owned(), |b| b.string("name"));
            let data = json!({
                "sourceId": source.id,
                "attention": {
                    "key": key,
                    "kind": "knowledge-base",
                    "title": format!("{} could not be refreshed for '{base_name}'", home.hostname),
                    "detail": format!("Reading {} failed: {reason}. Let our crawler ({CRAWLER}) read the site, or remove it from the knowledge base.", home.hostname),
                    "about": { "kind": "knowledge-base", "id": source.knowledge_base_id },
                    "fix": knowledge_fix(&ctx, &source),
                    "right": { "module": "ai", "action": "manage-settings" },
                },
            });
            ctx.activity.event(BusinessEventInput::new("knowledge-bases.refresh.failed", obj(data)));
            return Ok(json!({ "pages": 0, "error": reason }));
        }
    };
    place_pages(&ctx, db, &place, &source, &pages, &skip).await?;
    save_site(db, &place, &source, &with_crawl(&source.site, now, None), "ready", None, now).await?;
    ctx.activity.event(BusinessEventInput::new("knowledge-bases.refreshed", obj(json!({ "sourceId": source.id, "pages": pages.len(), "attentionResolved": key }))));
    Ok(json!({ "pages": pages.len(), "error": null }))
}

async fn knowledge_bases_pages_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let source_id = text_of(&input, "sourceId");
    load_source(db, &place, &source_id, false).await?;
    let limit = input["limit"].as_f64().map_or(50, |l| l as i64);
    let offset = offset_of(&input);
    let found = rows(
        db,
        "SELECT *, version::text FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND source_id = $3 AND removed_at IS NULL ORDER BY url LIMIT $4 OFFSET $5",
        params![&place.sub_account_id, &place.account_id, &source_id, limit + 1, offset],
    )
    .await?;
    let pages: Vec<Value> = found.iter().take(limit as usize).map(|r| page_out(&PageRow::of(r))).collect();
    let cursor = if found.len() as i64 > limit { json!((offset + limit).to_string()) } else { Value::Null };
    Ok(json!({ "pages": pages, "cursor": cursor }))
}

async fn knowledge_bases_pages_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let page = one(db, "SELECT *, version::text FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND removed_at IS NULL FOR UPDATE", params![&place.sub_account_id, &place.account_id, input["id"].as_str().unwrap_or_default()]).await?;
    let Some(page) = page.as_ref().map(PageRow::of) else { return Err(not_found().into()) };
    load_source(db, &place, &page.source_id, false).await?;
    let excluded = input["excluded"].as_bool().unwrap_or(page.excluded);
    let text = input["text"].as_str().map_or_else(|| page.text.clone(), str::to_owned);
    if excluded == page.excluded && text == page.text {
        return Ok(kept(&ctx, page_out(&page)));
    }
    let after = one(
        db,
        "UPDATE ai_knowledge_pages SET excluded = $4, text = $5, edited = edited OR $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, version::text",
        params![&place.sub_account_id, &place.account_id, &page.id, excluded, &text, text != page.text],
    )
    .await?;
    let Some(after) = after.as_ref().map(PageRow::of) else { return Err(not_found().into()) };
    ctx.activity.change(ChangeLine::new(
        PAGE_KIND,
        &page.id,
        Some(obj(json!({ "excluded": page.excluded, "text": page.text, "edited": page.edited }))),
        Some(obj(json!({ "excluded": excluded, "text": text, "edited": after.edited }))),
        Some(page.version),
        after.version,
    ));
    Ok(page_out(&after))
}

async fn knowledge_bases_tables_import(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let base = load_base(db, &place, input["id"].as_str().unwrap_or_default(), true).await?;
    Ok(table_out(&import_table(&ctx, db, &place, &base.id, &text_of(&input, "name"), &text_of(&input, "csv"), "csv").await?))
}

async fn knowledge_bases_tables_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let table = load_table(db, &place, input["id"].as_str().unwrap_or_default(), true).await?;
    let mut next = table.rows.clone();
    for (n, cell) in input["cells"].as_array().into_iter().flatten().enumerate() {
        let column = text_of(cell, "column");
        let col = table.columns.iter().position(|c| *c == column);
        let row_at = cell["row"].as_f64().filter(|r| *r >= 0.0 && r.fract() == 0.0).map(|r| r as usize);
        let (Some(col), Some(row)) = (col, row_at.and_then(|r| next.get_mut(r))) else {
            let said = if col.is_none() { format!("The table has no column {column}.") } else { format!("The table has no row {}.", js_number(cell["row"].as_f64().unwrap_or(0.0))) };
            return Err(invalid(&format!("cells.{n}"), &said).into());
        };
        let value = text_of(cell, "value");
        if col < row.len() {
            row[col] = value;
        } else {
            row.resize(col, String::new());
            row.push(value);
        }
    }
    if stringify(&json!(next)) == stringify(&json!(table.rows)) {
        return Ok(kept(&ctx, table_out(&table)));
    }
    let saved = one(
        db,
        "UPDATE ai_knowledge_tables SET rows = $4::jsonb, updated_at = to_timestamp($5 / 1000.0), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, version::text",
        params![&place.sub_account_id, &place.account_id, &table.id, stringify(&json!(next)), ctx.now()],
    )
    .await?;
    let Some(saved) = saved.as_ref().map(TableRow::of) else { return Err(not_found().into()) };
    ctx.activity.change(ChangeLine::new(
        TABLE_KIND,
        &table.id,
        Some(obj(json!({ "name": table.name, "columns": table.columns, "rows": table.rows }))),
        Some(obj(json!({ "name": table.name, "columns": table.columns, "rows": next }))),
        Some(table.version),
        saved.version,
    ));
    Ok(table_out(&saved))
}

async fn knowledge_bases_tables_export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let table = load_table(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["id"].as_str().unwrap_or_default(), false).await?;
    Ok(json!({ "fileName": format!("{}.csv", table.name), "contentType": "text/csv", "csv": csv_of(&table.columns, &table.rows) }))
}

async fn version_in(db: &Db, sql: &str, place: &Place, id: &str) -> Result<Option<i64>, Error> {
    let row = one(db, sql, params![&place.sub_account_id, &place.account_id, id]).await?;
    Ok(row.map(|r| r.string("version").parse().unwrap_or(0)))
}

fn restored(row: Option<&Row>) -> Restored {
    Restored { version: row.map_or(1, |r| r.string("version").parse().unwrap_or(0)), ..Restored::default() }
}

struct SourceUndo;

#[async_trait]
impl RecordUndoTarget for SourceUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        version_in(db, "SELECT version::text FROM ai_knowledge_sources WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", place, id).await
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let removed = state.is_null() || state["removed"] == true;
        let refresh = state["refresh"].as_str().filter(|r| SITE_REFRESH.contains(r)).map(str::to_owned);
        let row = one(
            db,
            "UPDATE ai_knowledge_sources SET removed_at = CASE WHEN $4 THEN coalesce(removed_at, now()) ELSE NULL END,
                  site = CASE WHEN site IS NOT NULL AND $5::text IS NOT NULL THEN jsonb_set(site, '{refresh}', to_jsonb($5::text)) ELSE site END,
                  name = coalesce($6, name), question = coalesce($7, question), answer = coalesce($8, answer), body = coalesce($9, body), version = version + 1
            WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *, version::text",
            params![&place.sub_account_id, &place.account_id, id, removed, refresh.clone(), state["name"].as_str(), state["question"].as_str(), state["answer"].as_str(), state["text"].as_str()],
        )
        .await?;
        if let Some(source) = row.as_ref().map(SourceRow::of) {
            if source.has_site() && refresh.is_some() && !removed {
                schedule_refresh(db, &source, &source.site, database_now(db).await?).await?;
            }
            if removed {
                cancel_events(db, &refresh_key(id)).await?;
            }
        }
        Ok(restored(row.as_ref()))
    }
}

struct BaseUndo;

#[async_trait]
impl RecordUndoTarget for BaseUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        version_in(db, "SELECT version::text FROM ai_knowledge_bases WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", place, id).await
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let deleted = state.is_null() || state["deleted"] == true;
        let name = state["name"].as_str().map(str::to_owned);
        let row = one(
            db,
            "UPDATE ai_knowledge_bases SET deleted_at = CASE WHEN $4 THEN coalesce(deleted_at, now()) ELSE NULL END, name = coalesce($5, name), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text",
            params![&place.sub_account_id, &place.account_id, id, deleted, name],
        )
        .await?;
        if !deleted && was.is_some_and(|w| w["deleted"] == true) {
            refresh_again(db, place, id, database_now(db).await?).await?;
        }
        Ok(restored(row.as_ref()))
    }
}

struct PageUndo;

#[async_trait]
impl RecordUndoTarget for PageUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        version_in(db, "SELECT version::text FROM ai_knowledge_pages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", place, id).await
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let row = one(
            db,
            "UPDATE ai_knowledge_pages SET excluded = coalesce($4, excluded), text = coalesce($5, text), edited = coalesce($6, edited), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text",
            params![&place.sub_account_id, &place.account_id, id, state["excluded"].as_bool(), state["text"].as_str(), state["edited"].as_bool()],
        )
        .await?;
        Ok(restored(row.as_ref()))
    }
}

struct TableUndo;

#[async_trait]
impl RecordUndoTarget for TableUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        version_in(db, "SELECT version::text FROM ai_knowledge_tables WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", place, id).await
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let back = state.get("rows").filter(|r| !r.is_null()).map(stringify);
        let row = one(
            db,
            "UPDATE ai_knowledge_tables SET rows = coalesce($4::jsonb, rows), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text",
            params![&place.sub_account_id, &place.account_id, id, back],
        )
        .await?;
        Ok(restored(row.as_ref()))
    }
}

pub fn knowledge_undo_targets() -> Vec<(String, Arc<dyn RecordUndoTarget>)> {
    vec![
        (SOURCE_KIND.to_owned(), Arc::new(SourceUndo) as Arc<dyn RecordUndoTarget>),
        (BASE_KIND.to_owned(), Arc::new(BaseUndo) as Arc<dyn RecordUndoTarget>),
        (PAGE_KIND.to_owned(), Arc::new(PageUndo) as Arc<dyn RecordUndoTarget>),
        (TABLE_KIND.to_owned(), Arc::new(TableUndo) as Arc<dyn RecordUndoTarget>),
    ]
}

fn sources_item() -> Schema {
    z::union(vec![
        z::object([("kind", z::literal(json!("document"))), ("fileName", z::string().min(1).max(300)), ("contentType", z::string().min(1).max(200)), ("contentBase64", z::string().min(1))]),
        z::object([("kind", z::literal(json!("text"))), ("name", z::string().min(1).max(300)), ("text", z::string().min(1).max(2000000))]),
        z::object([("kind", z::literal(json!("qa"))), ("question", z::string().min(1).max(2000)), ("answer", z::string().min(1).max(20000))]),
        z::object([("kind", z::literal(json!("products")))]),
        z::object([("kind", z::literal(json!("records"))), ("object", z::string().min(1).max(100).describe("The custom object's key.")), ("fields", z::array(z::string()).min(1).max(200).optional().describe("The keys of the fields to read; all of them when left out."))]),
    ])
}

fn site() -> Schema {
    z::object([
        ("url", z::string()),
        ("pageLimit", z::int()),
        ("refresh", z::enumeration(&["daily", "weekly", "monthly", "never"])),
        ("lastCrawledAt", z::bounded_instant().nullable()),
        ("lastError", z::string().nullable()),
        ("pages", z::int()),
    ])
}

fn sources_item_2() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("kind", z::enumeration(&SOURCE_KINDS)),
        ("name", z::string()),
        ("question", z::string().nullable()),
        ("answer", z::string().nullable()),
        ("fileName", z::string().nullable()),
        ("contentType", z::string().nullable()),
        ("site", site().nullable()),
        ("status", z::enumeration(&["processing", "ready", "failed"])),
        ("statusDetail", z::string().nullable()),
        ("tableId", z::uuid().nullable()),
        ("updatedAt", z::bounded_instant()),
    ])
}

fn sources() -> Schema {
    z::array(sources_item_2())
}

fn used_by_item() -> Schema {
    z::object([("id", z::uuid()), ("name", z::string()), ("status", z::string())])
}

fn used_by() -> Schema {
    z::array(used_by_item())
}

fn knowledge_bases_create_output_shape() -> Schema {
    z::object([("id", z::uuid()), ("name", z::string()), ("sources", sources()), ("usedBy", used_by()), ("createdAt", z::bounded_instant()), ("deletedAt", z::bounded_instant().nullable())])
}

fn pages_item() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("sourceId", z::uuid()),
        ("url", z::string()),
        ("title", z::string()),
        ("text", z::string()),
        ("excluded", z::boolean()),
        ("edited", z::boolean()),
        ("fetchedAt", z::bounded_instant()),
    ])
}

fn knowledge_bases_tables_import_output_shape() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("knowledgeBaseId", z::uuid()),
        ("name", z::string()),
        ("columns", z::array(z::string())),
        ("rows", z::array(z::array(z::string()))),
        ("updatedAt", z::bounded_instant()),
    ])
}

fn knowledge_bases_create_input() -> Schema {
    z::object([("name", z::string().trim().min(1).max(200)), ("sources", z::array(sources_item()).max(50).optional())])
}

fn knowledge_bases_create_output() -> Schema {
    knowledge_bases_create_output_shape()
}

fn knowledge_bases_create_tool() -> Tool {
    Tool {
        name: "knowledge-bases.create",
        title: "Create a knowledge base",
        description: "Makes a knowledge base, optionally with its first documents (PDF, picture, text, Markdown, HTML, CSV), rich text and question-and-answer pairs. AI agents, the assistant and the helpdesk answer from it; one can serve several agents.",
        input: knowledge_bases_create_input(),
        output: knowledge_bases_create_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_bases", "ai_knowledge_sources"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        spends: Some(Spends { estimate: Arc::new(reading_cost), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "ai", action: RoleAction::Create },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "name": "FAQ", "sources": [{ "kind": "qa", "question": "Do you work Sundays?", "answer": "No" }] })],
        includes: vec!["ai.gateway.call"],
        handler: handler(knowledge_bases_create),
        ..Tool::default()
    }
}

fn knowledge_bases_get_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn knowledge_bases_get_output() -> Schema {
    knowledge_bases_create_output_shape()
}

fn knowledge_bases_get_tool() -> Tool {
    Tool {
        name: "knowledge-bases.get",
        title: "Read a knowledge base",
        description: "A knowledge base with its sources (documents, text, pairs, websites with their last crawl, tables with the id their table tools take) and the agents that answer from it.",
        input: knowledge_bases_get_input(),
        output: knowledge_bases_get_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec![OBJECT_GET],
        handler: handler(knowledge_bases_get),
        ..Tool::default()
    }
}

fn knowledge_bases_list_input() -> Schema {
    z::object([
        ("cursor", z::string().max(100).optional()),
        ("limit", z::coerce_number().int().gte(1).lte(200).optional()),
        ("query", z::string().trim().max(200).optional()),
        ("trash", z::union(vec![z::boolean(), z::enumeration(&["true", "false"]).transform(|v| Value::Bool(v == "true"))]).optional()),
    ])
}

fn knowledge_bases_list_output() -> Schema {
    z::object([("knowledgeBases", z::array(knowledge_bases_create_output_shape())), ("cursor", z::string().nullable())])
}

fn knowledge_bases_list_tool() -> Tool {
    Tool {
        name: "knowledge-bases.list",
        title: "List knowledge bases",
        description: "The Sub-account's knowledge bases, by name; query finds words in the name; trash: true lists the deleted ones instead.",
        input: knowledge_bases_list_input(),
        output: knowledge_bases_list_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        handler: handler(knowledge_bases_list),
        ..Tool::default()
    }
}

fn knowledge_bases_sources_add_input() -> Schema {
    z::object([("id", z::uuid()), ("sources", z::array(sources_item()).min(1).max(50))])
}

fn knowledge_bases_sources_add_output() -> Schema {
    knowledge_bases_create_output_shape()
}

fn knowledge_bases_sources_add_tool() -> Tool {
    Tool {
        name: "knowledge-bases.sources.add",
        title: "Add to a knowledge base",
        description: "Adds documents (PDF, Word, Excel, PowerPoint, picture, plain text, Markdown, HTML or CSV), rich text or question-and-answer pairs to a knowledge base. products adds the catalogue and records a custom object, such as services with their prices: they are read where they live at every answer, so they are never out of date; prefer them to copying a list in. Answers use what is added at once. AI reads scanned pages and pictures, charged to the Wallet as AI. A file that cannot be read, or holds nothing to read, is refused and nothing is added; one it holds already, as it is, is left as it is.",
        input: knowledge_bases_sources_add_input(),
        output: knowledge_bases_sources_add_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_sources"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        spends: Some(Spends { estimate: Arc::new(reading_cost), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "sources": [{ "kind": "qa", "question": "Do you clean ovens?", "answer": "Yes" }] })],
        includes: vec!["ai.gateway.call"],
        handler: handler(knowledge_bases_sources_add),
        ..Tool::default()
    }
}

fn knowledge_bases_sources_remove_input() -> Schema {
    z::object([("id", z::uuid()), ("sourceIds", z::array(z::uuid()).min(1).max(200))])
}

fn knowledge_bases_sources_remove_output() -> Schema {
    knowledge_bases_create_output_shape()
}

fn knowledge_bases_sources_remove_tool() -> Tool {
    Tool {
        name: "knowledge-bases.sources.remove",
        title: "Remove from a knowledge base",
        description: "Removes sources (documents, text, pairs, websites, tables) from a knowledge base; answers stop using them at once. A source not in it is left as it is. Undo puts them back.",
        input: knowledge_bases_sources_remove_input(),
        output: knowledge_bases_sources_remove_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_sources"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "sourceIds": ["0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"] })],
        handler: handler(knowledge_bases_sources_remove),
        ..Tool::default()
    }
}

fn source_content() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("knowledgeBaseId", z::uuid()),
        ("kind", z::enumeration(&SOURCE_KINDS)),
        ("name", z::string()),
        ("question", z::string().nullable()),
        ("answer", z::string().nullable()),
        ("text", z::string().nullable()),
        ("updatedAt", z::bounded_instant()),
    ])
}

fn knowledge_bases_sources_get_tool() -> Tool {
    Tool {
        name: "knowledge-bases.sources.get",
        title: "Read a knowledge base's source",
        description: "One source of a knowledge base with its content: a text's or a document's words (text), or a question and its answer. A website's pages are in knowledge-bases.pages.list and a table's rows in knowledge-bases.tables.export.",
        input: z::object([("sourceId", z::uuid())]),
        output: source_content(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "sourceId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(knowledge_bases_sources_get),
        ..Tool::default()
    }
}

fn knowledge_bases_sources_update_input() -> Schema {
    z::object([
        ("sourceId", z::uuid()),
        ("name", z::string().min(1).max(300).optional()),
        ("text", z::string().min(1).max(2000000).optional()),
        ("question", z::string().min(1).max(2000).optional()),
        ("answer", z::string().min(1).max(20000).optional()),
    ])
}

fn knowledge_bases_sources_update_tool() -> Tool {
    Tool {
        name: "knowledge-bases.sources.update",
        title: "Change a text or question in a knowledge base",
        description: "Changes a text's name or words (name, text), or a question or its answer (question, answer), in a knowledge base; fields left out stay as they are. Answers use the new words at once. Undo puts them back.",
        input: knowledge_bases_sources_update_input(),
        output: source_content(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_sources"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        spends: Some(Spends { estimate: Arc::new(reading_cost), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "sourceId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "answer": "Yes, 10 to 14" })],
        handler: handler(knowledge_bases_sources_update),
        ..Tool::default()
    }
}

fn knowledge_bases_search_input() -> Schema {
    z::object([
        ("ids", list_param(z::uuid()).describe("The knowledge bases to look in; all of them when left out.").optional()),
        ("query", z::string().min(1).max(2000)),
        ("limit", z::coerce_number().int().gte(1).lte(50).optional()),
        ("whole", z::internal_field(z::int().gte(0).describe("Everything they hold when it comes to at most this many bytes."), &["ai.text.draft", "ai.replies.ground"]).optional()),
    ])
}

fn knowledge_bases_search_output() -> Schema {
    z::object([("whole", z::boolean().describe("These passages are everything the knowledge bases hold.")), (
        "passages",
        z::array(z::object([("knowledgeBaseId", z::uuid()), ("sourceId", z::uuid()), ("pageId", z::uuid().nullable()), ("title", z::string()), ("text", z::string())])),
    )])
}

fn knowledge_bases_search_tool() -> Tool {
    Tool {
        name: "knowledge-bases.search",
        title: "Find what a knowledge base says",
        description: "Finds the parts of what the business has written down that hold your words: its services, prices, hours and policies. Name the words it would use, with other names for the same thing and in the languages it writes in, separated by spaces; a part of a word or a code finds it too. When that finds nothing of use, search again with other words.",
        input: knowledge_bases_search_input(),
        output: knowledge_bases_search_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![
            PrincipalKind::User,
            PrincipalKind::ConnectedAssistant,
            PrincipalKind::InAppAssistant,
            PrincipalKind::LiveAiAgent,
            PrincipalKind::Routine,
            PrincipalKind::WorkflowAiStep,
            PrincipalKind::Workflow,
            PrincipalKind::App,
        ],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A knowledge base's working state, not setup.") },
        examples: vec![json!({ "ids": ["0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"], "query": "sunday saturday weekend open hours" })],
        handler: handler(knowledge_bases_search),
        ..Tool::default()
    }
}

fn knowledge_bases_lists_read_tool() -> Tool {
    Tool {
        name: LISTS_READ,
        title: "Read a list a knowledge base holds",
        description: "The platform's own read for whoever answers from a knowledge base: the products, or the picked fields of a custom object's Records, that one of its sources names, as they are now. Only while the source is in the knowledge base.",
        input: z::object([("sourceId", z::uuid())]),
        output: z::object([("columns", z::array(z::string())), ("rows", z::array(z::array(z::string()))), ("more", z::boolean())]),
        scope: ToolScope::SubAccount,
        action_class: ActionClass::Read,
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A knowledge base's working state, not setup.") },
        examples: vec![json!({ "sourceId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        platform_calls: vec![OBJECT_GET, PRODUCTS_LIST, RECORDS_LIST],
        handler: handler(knowledge_bases_lists_read),
        ..Tool::default()
    }
}

fn knowledge_bases_lists_check_tool() -> Tool {
    Tool {
        name: "knowledge-bases.lists.check",
        title: "Say when a knowledge base's list cannot be read",
        description: "For the platform's event relay only: when the custom object a knowledge base reads is deleted, Needs attention says which list AI agents cannot answer from; once it is back the item goes.",
        input: event_job_input(),
        output: z::object([("lists", z::int()), ("unread", z::int())]),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_sources"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A knowledge base's working state, not setup.") },
        examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "custom-objects.deleted", "recordKind": null, "recordId": null })],
        platform_calls: vec![OBJECT_GET],
        on_events: vec!["custom-objects.deleted", "custom-objects.restored"],
        when_paused: Some(WhenPaused::Hold),
        handler: handler(knowledge_bases_lists_check),
        ..Tool::default()
    }
}

fn knowledge_bases_delete_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn knowledge_bases_delete_output() -> Schema {
    knowledge_bases_create_output_shape()
}

fn knowledge_bases_delete_tool() -> Tool {
    Tool {
        name: "knowledge-bases.delete",
        title: "Delete a knowledge base",
        description: "Deletes a knowledge base. Refused, naming the agent, while a published AI agent answers from it: take it off the agent first.",
        input: knowledge_bases_delete_input(),
        output: knowledge_bases_delete_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_bases"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::Delete },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(knowledge_bases_delete),
        ..Tool::default()
    }
}

fn knowledge_bases_restore_tool() -> Tool {
    Tool {
        name: "knowledge-bases.restore",
        title: "Restore a knowledge base",
        description: "Brings a deleted knowledge base back from the trash with its sources; its websites are refreshed on schedule again.",
        input: knowledge_bases_delete_input(),
        output: knowledge_bases_delete_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_bases"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::Delete },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(knowledge_bases_restore),
        ..Tool::default()
    }
}

fn knowledge_bases_export_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn knowledge_bases_export_output() -> Schema {
    z::object([("id", z::uuid()), ("name", z::string()), ("sources", z::array(sources_item())), ("tables", z::array(z::object([("name", z::string()), ("csv", z::string())])))])
}

fn knowledge_bases_export_tool() -> Tool {
    Tool {
        name: "knowledge-bases.export",
        title: "Read a knowledge base whole",
        description: "A knowledge base's content as sources it could be made from again: its pairs, its text and documents as text, a website's pages as text, and its tables as CSV. A Snapshot or a Shared item carries an agent's knowledge bases this way.",
        input: knowledge_bases_export_input(),
        output: knowledge_bases_export_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(knowledge_bases_export),
        ..Tool::default()
    }
}

fn knowledge_bases_copy_input() -> Schema {
    z::object([
        ("name", z::string().trim().min(1).max(200)),
        (
            "definition",
            z::object([
                ("sources", z::array(sources_item()).max(5000).default(json!([]))),
                ("tables", z::array(z::object([("name", z::string().trim().min(1).max(200)), ("csv", z::string().min(1).max(5000000))])).max(200).default(json!([]))),
            ]),
        ),
        ("into", z::uuid().optional().describe("A knowledge base of this Sub-account to change to match the definition, instead of making one.")),
    ])
}

fn knowledge_bases_copy_output() -> Schema {
    knowledge_bases_create_output_shape()
}

fn knowledge_bases_copy_tool() -> Tool {
    Tool {
        name: "knowledge-bases.copy",
        title: "Make a knowledge base from a definition",
        description: "Makes a knowledge base from a definition as knowledge-bases.export answers one (its pairs, text and tables), as a Snapshot or a Shared item places one in a Sub-account; with into, changes that knowledge base to match it instead, keeping its id and the agents answering from it: sources it holds as they are stay (nothing is read again), the ones the definition no longer holds are taken out, a table whose CSV changed is imported again, and the rest are added. With into it needs the right to change settings in AI, as knowledge-bases.sources.add and .sources.remove do. A website's crawled pages arrive as text, so nothing is crawled again. Undo takes it all back.",
        input: knowledge_bases_copy_input(),
        output: knowledge_bases_copy_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_bases", "ai_knowledge_sources", "ai_knowledge_tables"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        spends: Some(Spends { estimate: Arc::new(reading_cost), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "ai", action: RoleAction::Create },
        needs: vec![ToolNeed { action: RoleAction::ManageSettings, module: None, for_: "changing a knowledge base's sources (into)", when: Some(Arc::new(|input: &Value| input.get("into").is_some())) }],
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![
            json!({ "name": "FAQ", "definition": { "sources": [{ "kind": "qa", "question": "Do you work Sundays?", "answer": "No" }], "tables": [{ "name": "Prices", "csv": "Service,Price\nDeep clean,120\n" }] } }),
            json!({ "name": "FAQ", "definition": { "sources": [{ "kind": "text", "name": "Opening hours", "text": "Monday to Friday, 9 to 5." }] }, "into": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }),
        ],
        includes: vec!["ai.gateway.call"],
        handler: handler(knowledge_bases_copy),
        ..Tool::default()
    }
}

fn knowledge_bases_crawl_start_input() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("url", z::string().min(1).max(2000)),
        ("pageLimit", z::int().gte(1).lte(5000).optional()),
        ("refresh", z::enumeration(&["daily", "weekly", "monthly", "never"]).optional()),
    ])
}

fn knowledge_bases_crawl_start_output() -> Schema {
    z::object([("knowledgeBase", knowledge_bases_create_output_shape()), ("sourceId", z::uuid())])
}

fn knowledge_bases_crawl_start_tool() -> Tool {
    Tool {
        name: "knowledge-bases.crawl.start",
        title: "Add a website to a knowledge base",
        description: "Reads a website into a knowledge base: pages on that site only, up to the page limit (50 unless given), honouring the site's rules for crawlers, then refreshes them daily, weekly (the default), monthly or never. A site whose rules refuse crawlers adds nothing.",
        input: knowledge_bases_crawl_start_input(),
        output: knowledge_bases_crawl_start_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_sources", "ai_knowledge_pages"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "url": "https://www.cleaning.example/", "refresh": "weekly" })],
        handler: handler(knowledge_bases_crawl_start),
        ..Tool::default()
    }
}

fn knowledge_bases_crawl_schedule_input() -> Schema {
    z::object([("sourceId", z::uuid()), ("refresh", z::enumeration(&["daily", "weekly", "monthly", "never"]))])
}

fn knowledge_bases_crawl_schedule_output() -> Schema {
    sources_item_2()
}

fn knowledge_bases_crawl_schedule_tool() -> Tool {
    Tool {
        name: "knowledge-bases.crawl.schedule",
        title: "Set how often a website refreshes",
        description: "Sets how often a knowledge base's website is read again: daily, weekly, monthly or never.",
        input: knowledge_bases_crawl_schedule_input(),
        output: knowledge_bases_crawl_schedule_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_sources"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "sourceId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "refresh": "daily" })],
        handler: handler(knowledge_bases_crawl_schedule),
        ..Tool::default()
    }
}

fn knowledge_bases_crawl_refresh_input() -> Schema {
    engine::due_event()
}

fn knowledge_bases_crawl_refresh_output() -> Schema {
    z::object([("pages", z::int()), ("error", z::string().nullable())])
}

fn knowledge_bases_crawl_refresh_tool() -> Tool {
    Tool {
        name: "knowledge-bases.crawl.refresh",
        title: "Refresh a knowledge base's website",
        description: "For the platform's timers only: reads a website source again, replacing changed pages, dropping removed ones and skipping excluded ones. When the site cannot be read, answers keep the last good copy and Needs attention names the site and why.",
        input: knowledge_bases_crawl_refresh_input(),
        output: knowledge_bases_crawl_refresh_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_sources", "ai_knowledge_pages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Undo the changes it made through their own Activity log entries."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A knowledge base's working state, not setup.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "knowledge-bases.refresh", "recordKind": "knowledge-source", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "data": { "sourceId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }, "activityId": null, "occurredAt": "2027-01-04T09:00:00.000Z" }),
        ],
        handler: handler(knowledge_bases_crawl_refresh),
        ..Tool::default()
    }
}

fn knowledge_bases_pages_list_input() -> Schema {
    z::object([("sourceId", z::uuid()), ("cursor", z::string().max(100).optional()), ("limit", z::coerce_number().int().gte(1).lte(200).optional())])
}

fn knowledge_bases_pages_list_output() -> Schema {
    z::object([("pages", z::array(pages_item())), ("cursor", z::string().nullable())])
}

fn knowledge_bases_pages_list_tool() -> Tool {
    Tool {
        name: "knowledge-bases.pages.list",
        title: "List a website's pages",
        description: "The pages a knowledge base's website source holds, with their text as read, whether each is excluded from answers and whether it was edited by hand.",
        input: knowledge_bases_pages_list_input(),
        output: knowledge_bases_pages_list_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "sourceId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(knowledge_bases_pages_list),
        ..Tool::default()
    }
}

fn knowledge_bases_pages_update_input() -> Schema {
    z::object([("id", z::uuid()), ("excluded", z::boolean().optional()), ("text", z::string().max(200000).optional())])
}

fn knowledge_bases_pages_update_output() -> Schema {
    pages_item()
}

fn knowledge_bases_pages_update_tool() -> Tool {
    Tool {
        name: "knowledge-bases.pages.update",
        title: "Exclude or edit a website's page",
        description: "Excludes a crawled page from answers (later refreshes skip it) or brings it back, or edits its text by hand (a refresh keeps the edit until the page itself changes).",
        input: knowledge_bases_pages_update_input(),
        output: knowledge_bases_pages_update_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_pages"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "excluded": true })],
        handler: handler(knowledge_bases_pages_update),
        ..Tool::default()
    }
}

fn knowledge_bases_tables_import_input() -> Schema {
    z::object([("id", z::uuid()), ("name", z::string().trim().min(1).max(200)), ("csv", z::string().min(1).max(5000000))])
}

fn knowledge_bases_tables_import_output() -> Schema {
    knowledge_bases_tables_import_output_shape()
}

fn knowledge_bases_tables_import_tool() -> Tool {
    Tool {
        name: "knowledge-bases.tables.import",
        title: "Import a table into a knowledge base",
        description: "Imports a table from CSV (its first row the column names), such as a price list or opening hours per branch, so agents look up exact rows. A row with a different number of columns refuses the import, naming the first such row.",
        input: knowledge_bases_tables_import_input(),
        output: knowledge_bases_tables_import_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_sources", "ai_knowledge_tables"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "name": "Prices", "csv": "Service,Price\nDeep clean,120\n" })],
        handler: handler(knowledge_bases_tables_import),
        ..Tool::default()
    }
}

fn knowledge_bases_tables_update_input() -> Schema {
    z::object([("id", z::uuid()), ("cells", z::array(z::object([("row", z::int().gte(0)), ("column", z::string()), ("value", z::string().max(10000))])).min(1).max(1000))])
}

fn knowledge_bases_tables_update_output() -> Schema {
    knowledge_bases_tables_import_output_shape()
}

fn knowledge_bases_tables_update_tool() -> Tool {
    Tool {
        name: "knowledge-bases.tables.update",
        title: "Edit a table in a knowledge base",
        description: "Sets cells of a knowledge base table in place, by row (0 is the first row under the header) and column name; answers use the new values at once.",
        input: knowledge_bases_tables_update_input(),
        output: knowledge_bases_tables_update_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_knowledge_tables"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "ai", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "copy", shared_items: "link", reason: None },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "cells": [{ "row": 0, "column": "Price", "value": "130" }] })],
        handler: handler(knowledge_bases_tables_update),
        ..Tool::default()
    }
}

fn knowledge_bases_tables_export_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn knowledge_bases_tables_export_output() -> Schema {
    z::object([("fileName", z::string()), ("contentType", z::literal(json!("text/csv"))), ("csv", z::string())])
}

fn knowledge_bases_tables_export_tool() -> Tool {
    Tool {
        name: "knowledge-bases.tables.export",
        title: "Download a knowledge base table",
        description: "A knowledge base table as CSV, its column names first, as it stands now with any edits.",
        input: knowledge_bases_tables_export_input(),
        output: knowledge_bases_tables_export_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "ai", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(knowledge_bases_tables_export),
        ..Tool::default()
    }
}

pub fn knowledge_tools() -> Vec<Tool> {
    vec![
        knowledge_bases_create_tool(),
        knowledge_bases_get_tool(),
        knowledge_bases_list_tool(),
        knowledge_bases_sources_add_tool(),
        knowledge_bases_sources_remove_tool(),
        knowledge_bases_sources_get_tool(),
        knowledge_bases_sources_update_tool(),
        knowledge_bases_search_tool(),
        knowledge_bases_lists_read_tool(),
        knowledge_bases_lists_check_tool(),
        knowledge_bases_delete_tool(),
        knowledge_bases_restore_tool(),
        knowledge_bases_export_tool(),
        knowledge_bases_copy_tool(),
        knowledge_bases_crawl_start_tool(),
        knowledge_bases_crawl_schedule_tool(),
        knowledge_bases_crawl_refresh_tool(),
        knowledge_bases_pages_list_tool(),
        knowledge_bases_pages_update_tool(),
        knowledge_bases_tables_import_tool(),
        knowledge_bases_tables_update_tool(),
        knowledge_bases_tables_export_tool(),
    ]
}
