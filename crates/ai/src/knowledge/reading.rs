// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::json::js_number;
use madops_base::params;
use madops_base::record::csv::to_csv;
use madops_base::record::{db_of, place_of, rows};
use madops_base::runtime::CallOptions;
use madops_base::shared::js::{to_lower, trim as js_trim};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use serde_json::{Value, json};

use crate::agents::store::ids_of;
use crate::refusals::js_slice;
use crate::shapes::js_to_fixed;
use crate::state::ai_of;

use super::store::{cut, list_of};

pub const KNOWLEDGE_SEARCH: &str = "knowledge-bases.search";
pub const PRODUCTS_LIST: &str = "payments.products.list";
pub const OBJECT_GET: &str = "custom-objects.get";
pub const RECORDS_LIST: &str = "custom-objects.records.list";
pub const LISTS_READ: &str = "knowledge-bases.lists.read";

pub const WHOLE: usize = 60_000;
pub const WHOLE_ON_A_CALL: usize = 16_000;
pub const FOUND: usize = 16_000;
const PASSAGE: usize = 900;
const MOST_ROWS: usize = 2_000;
const TITLES: usize = 4_000;
const UNREAD: &str = "This list could not be read just now. Say that you can't check it at the moment, never that there is nothing in it.";

#[derive(Clone, Debug)]
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

pub fn csv_of(columns: &[String], rows: &[Vec<String>]) -> String {
    let mut all: Vec<Vec<Value>> = vec![columns.iter().map(|c| json!(c)).collect()];
    all.extend(rows.iter().map(|r| r.iter().map(|c| json!(c)).collect()));
    to_csv(&all)
}

#[derive(Clone, Debug)]
enum Body {
    Words(String),
    Rows(Table),
    Unread,
}

#[derive(Clone, Debug)]
pub struct Part {
    pub base: String,
    source: Value,
    page: Value,
    title: String,
    body: Body,
}

impl Part {
    fn text(&self) -> String {
        match &self.body {
            Body::Words(text) => js_trim(text).to_owned(),
            Body::Rows(table) => js_trim(&csv_of(&table.columns, &table.rows)).to_owned(),
            Body::Unread => UNREAD.to_owned(),
        }
    }

    fn pieces(&self) -> Vec<String> {
        match &self.body {
            Body::Words(text) => cut(text, PASSAGE),
            Body::Rows(table) => table
                .rows
                .iter()
                .map(|r| table.columns.iter().zip(r).filter(|(_, cell)| !cell.is_empty()).map(|(c, cell)| format!("{c}: {cell}")).collect::<Vec<_>>().join("; "))
                .collect(),
            Body::Unread => Vec::new(),
        }
    }
}

pub async fn every_base(ctx: &Ctx) -> Result<Vec<String>, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = rows(db_of(ctx)?, "SELECT id FROM ai_knowledge_bases WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY lower(name), id", params![&place.sub_account_id, &place.account_id]).await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

pub async fn read(ctx: &Ctx, ids: &[String]) -> Result<Vec<Part>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db_of(ctx)?,
        "SELECT s.knowledge_base_id, s.id AS source_id, s.kind, s.body, g.id AS page_id, coalesce(nullif(g.title, ''), g.url, s.question, s.name) AS title, coalesce(g.text, s.answer, s.body) AS text, t.columns, t.rows
         FROM ai_knowledge_sources s
         JOIN ai_knowledge_bases b ON b.sub_account_id = s.sub_account_id AND b.account_id = s.account_id AND b.id = s.knowledge_base_id AND b.deleted_at IS NULL
         LEFT JOIN ai_knowledge_pages g ON g.sub_account_id = s.sub_account_id AND g.account_id = s.account_id AND g.source_id = s.id AND g.removed_at IS NULL AND NOT g.excluded
         LEFT JOIN ai_knowledge_tables t ON t.sub_account_id = s.sub_account_id AND t.account_id = s.account_id AND t.source_id = s.id
        WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.knowledge_base_id = ANY ($3::uuid[]) AND s.removed_at IS NULL
        ORDER BY array_position($3::uuid[], s.knowledge_base_id), s.updated_at, s.id, g.url",
        params![&place.sub_account_id, &place.account_id, Param::array(ids)],
    )
    .await?;
    let mut parts = Vec::new();
    for r in &found {
        let mut title = r.string("title");
        let body = if list_of(r).is_some() {
            match attached(ctx, &r.string("source_id")).await? {
                Some((table, more)) => {
                    if more {
                        title.push_str(&format!(" (the first {MOST_ROWS})"));
                    }
                    Body::Rows(table)
                }
                None => {
                    title.push_str(" (could not be read just now)");
                    Body::Unread
                }
            }
        } else if r.value("columns").is_array() {
            Body::Rows(Table { columns: ids_of(&r.value("columns")), rows: r.value("rows").as_array().into_iter().flatten().map(ids_of).collect() })
        } else {
            Body::Words(r.string("text"))
        };
        if !matches!(&body, Body::Words(text) if js_trim(text).is_empty()) {
            parts.push(Part { base: r.string("knowledge_base_id"), source: r.value("source_id"), page: r.value("page_id"), title, body });
        }
    }
    Ok(parts)
}

async fn attached(ctx: &Ctx, source_id: &str) -> Result<Option<(Table, bool)>, Error> {
    let tenant = TenantContext::new(&ctx.tenant.account_id, ctx.tenant.sub_account_id.clone(), Principal::new(PrincipalKind::System, "ai.knowledge"), 1);
    let mut call = CallOptions::new(tenant, Surface::Workflow);
    call.on_side = true;
    Ok(match ai_of(ctx)?.platform.runtime().run(LISTS_READ, json!({ "sourceId": source_id }), call).await {
        CallResult::Ok { data, .. } => Some((Table { columns: ids_of(&data["columns"]), rows: data["rows"].as_array().into_iter().flatten().map(ids_of).collect() }, data["more"] == true)),
        CallResult::Err(_) => None,
    })
}

pub async fn object_of(ctx: &Ctx, list: &Value) -> Result<Option<(Value, Vec<(String, String)>)>, Error> {
    let CallResult::Ok { data: object, .. } = ctx.tools().call(OBJECT_GET, json!({ "key": list["object"] })).await? else { return Ok(None) };
    let picked = ids_of(&list["fields"]);
    let fields: Vec<(String, String)> =
        object["fields"].as_array().into_iter().flatten().filter_map(|f| Some((f["key"].as_str()?.to_owned(), f["name"].as_str()?.to_owned()))).filter(|(key, _)| picked.contains(key)).collect();
    Ok((!fields.is_empty()).then(|| (object["id"].clone(), fields)))
}

pub async fn listed(ctx: &Ctx, list: &Value) -> Result<Option<(Table, bool)>, Error> {
    let products = list["kind"] == "products";
    let (object, fields) = if products {
        (Value::Null, Vec::new())
    } else {
        match object_of(ctx, list).await? {
            Some(found) => found,
            None => return Ok(None),
        }
    };
    let columns = if products { ["Product", "Price", "Options and stock", "Description"].map(str::to_owned).to_vec() } else { fields.iter().map(|(_, name)| name.clone()).collect() };
    let (tool, key, mut ask) = if products { (PRODUCTS_LIST, "products", json!({ "limit": 200 })) } else { (RECORDS_LIST, "records", json!({ "objectId": object, "limit": 200 })) };
    let mut rows: Vec<Vec<String>> = Vec::new();
    loop {
        let CallResult::Ok { data, .. } = ctx.tools().call(tool, ask.clone()).await? else { return Ok(None) };
        for row in data[key].as_array().into_iter().flatten() {
            rows.push(if products { product_row(row) } else { fields.iter().map(|(key, _)| cell(&row["fields"][key.as_str()])).collect() });
        }
        let more = data["cursor"].is_string();
        if !more || rows.len() >= MOST_ROWS {
            return Ok(Some((Table { columns, rows }, more)));
        }
        ask["cursor"] = data["cursor"].clone();
    }
}

fn product_row(p: &Value) -> Vec<String> {
    let prices: Vec<String> = p["prices"].as_array().into_iter().flatten().filter_map(price_words).collect();
    let variants: Vec<String> = p["variants"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| {
            let mut of: Vec<String> = v["options"].as_object().into_iter().flatten().filter_map(|(_, o)| o.as_str().map(str::to_owned)).collect();
            of.extend(money(&v["price"]));
            let left = v["stock"].as_f64().map(|left| match left {
                left if left > 0.0 => format!("{} left", js_number(left)),
                _ if p["allowBackorders"] == true => "out of stock, sent when it is back".to_owned(),
                _ => "sold out".to_owned(),
            });
            [Some(of.join(" ")), left].into_iter().flatten().filter(|words| !words.is_empty()).collect::<Vec<_>>().join(", ")
        })
        .filter(|words| !words.is_empty())
        .collect();
    vec![cell(&p["name"]), prices.join(" or "), variants.join("; "), cell(&p["description"])]
}

fn cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(n) => js_number(n.as_f64().unwrap_or(0.0)),
        Value::Bool(yes) => (if *yes { "yes" } else { "no" }).to_owned(),
        Value::Array(items) => items.iter().map(cell).filter(|c| !c.is_empty()).collect::<Vec<_>>().join(", "),
        Value::Object(_) => money(value).or_else(|| value["name"].as_str().map(str::to_owned)).unwrap_or_default(),
    }
}

pub fn money(value: &Value) -> Option<String> {
    let amount = value.get("amountMicros").and_then(Value::as_f64)?;
    let currency = value.get("currency").and_then(Value::as_str)?;
    Some(format!("{} {currency}", js_to_fixed(amount / 1_000_000.0, 2)))
}

fn price_words(price: &Value) -> Option<String> {
    if price["active"] == false || price["inStore"] == false {
        return None;
    }
    let amount = money(&price["amount"])?;
    let every = match price.get("recurring").filter(|r| r.is_object()) {
        None => String::new(),
        Some(r) => {
            let unit = r["interval"].as_str().unwrap_or("month");
            match r["every"].as_i64().unwrap_or(1) {
                1 => format!(" a {unit}"),
                n => format!(" every {n} {unit}s"),
            }
        }
    };
    Some(format!("{amount}{every}"))
}

#[derive(Clone, Debug)]
pub enum Known {
    Nothing,
    Whole(String),
    Titles(String),
}

pub async fn known(ctx: &Ctx, ids: &[String], limit: usize) -> Result<Known, Error> {
    let parts = read(ctx, ids).await?;
    let whole = parts.iter().map(|p| format!("## {}\n{}", p.title, p.text())).collect::<Vec<_>>().join("\n\n");
    Ok(if whole.is_empty() {
        Known::Nothing
    } else if whole.len() <= limit {
        Known::Whole(whole)
    } else {
        Known::Titles(titles(&parts))
    })
}

fn titles(parts: &[Part]) -> String {
    let all = parts.iter().map(|p| p.title.as_str()).collect::<Vec<_>>().join("; ");
    let listed = js_slice(&all, TITLES);
    if listed.len() < all.len() { format!("{listed}, and more") } else { listed }
}

fn plain(text: &str) -> String {
    to_lower(text).chars().filter(|c| c.is_alphanumeric()).collect()
}

fn holds(text: &str, words: &[String]) -> (Vec<f64>, String) {
    let lower = to_lower(text);
    let all: String = lower.chars().filter(|c| c.is_alphanumeric()).collect();
    let alone = |word: &str| lower.split(|c: char| !c.is_alphanumeric()).any(|w| w == word) || lower.split_whitespace().any(|w| w.chars().filter(|c| c.is_alphanumeric()).eq(word.chars()));
    let held = words.iter().map(|word| if !all.contains(word.as_str()) { 0.0 } else if alone(word) { 1.0 } else { 0.5 }).collect();
    (held, all)
}

fn passage(p: &Part, text: String) -> Value {
    json!({ "knowledgeBaseId": p.base, "sourceId": p.source, "pageId": p.page, "title": p.title, "text": text })
}

pub fn found(parts: &[Part], query: &str, most: usize, whole: usize) -> (Vec<Value>, bool) {
    let texts: Vec<String> = parts.iter().map(Part::text).collect();
    if parts.len() <= most && parts.iter().zip(&texts).map(|(p, text)| p.title.len() + text.len()).sum::<usize>() <= whole {
        return (parts.iter().zip(texts).map(|(p, text)| passage(p, text)).collect(), true);
    }
    let mut words: Vec<String> = query.split_whitespace().map(plain).filter(|w| !w.is_empty()).collect();
    words.sort();
    words.dedup();
    let pieces: Vec<(usize, String)> = parts.iter().enumerate().flat_map(|(n, p)| p.pieces().into_iter().map(move |text| (n, text))).collect();
    let titles: Vec<(Vec<f64>, String)> = parts.iter().map(|p| holds(&p.title, &words)).collect();
    let mut cuts = vec![0.0; parts.len()];
    for (n, _) in &pieces {
        cuts[*n] += 1.0;
    }
    let held: Vec<Vec<(usize, f64)>> = pieces
        .iter()
        .map(|(n, text)| {
            let short = 1.0 / (1.0 + 2.0 * text.chars().count() as f64 / PASSAGE as f64);
            let ((title, before), (text, after)) = (&titles[*n], holds(text, &words));
            let across = |word: &str| word.char_indices().skip(1).any(|(at, _)| before.ends_with(&word[..at]) && after.starts_with(&word[at..]));
            let worth = |(word, (title, text)): (&String, (&f64, f64))| match title.max(text) {
                0.0 => if across(word) { 0.5 } else { 0.0 },
                most => (most + title / cuts[*n] + text * short).min(2.0),
            };
            words.iter().zip(title.iter().zip(text)).map(worth).enumerate().filter(|(_, h)| *h > 0.0).collect()
        })
        .collect();
    let mut rare = vec![0.0; words.len()];
    for (w, _) in held.iter().flatten() {
        rare[*w] += 1.0;
    }
    for many in &mut rare {
        *many = (1.0 + pieces.len() as f64 / *many).ln();
    }
    let scores: Vec<f64> = held.iter().map(|held| held.iter().map(|(w, h)| rare[*w] * h).sum()).collect();
    let mut ranked: Vec<usize> = (0..pieces.len()).filter(|i| scores[*i] > 0.0).collect();
    ranked.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
    let (mut used, mut by_part): (usize, Vec<(usize, Vec<usize>)>) = (0, Vec::new());
    for i in ranked {
        let (n, text) = &pieces[i];
        let taken = by_part.iter().position(|(part, _)| part == n);
        if taken.is_none() && by_part.len() >= most {
            continue;
        }
        used += text.len() + if taken.is_none() { parts[*n].title.len() } else { 0 };
        if used > FOUND && !by_part.is_empty() {
            break;
        }
        match taken {
            Some(at) => by_part[at].1.push(i),
            None => by_part.push((*n, vec![i])),
        }
    }
    let passages = by_part.into_iter().map(|(n, mut held)| {
        held.sort_unstable();
        passage(&parts[n], held.iter().map(|i| pieces[*i].1.as_str()).collect::<Vec<_>>().join("\n"))
    });
    let unread = parts.iter().filter(|p| matches!(p.body, Body::Unread)).map(|p| passage(p, p.text()));
    (unread.chain(passages).take(most).collect(), false)
}
