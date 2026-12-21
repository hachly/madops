// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use async_trait::async_trait;
use indexmap::IndexSet;
use madops_base_core::db::{Db, Row};
use madops_base_core::error::Error;
use madops_base_core::json::JsonObject;
use madops_base_shared::js;
use madops_base_shared::money_text::written_micros;
use serde_json::{Map, Value};

use crate::csv::{csv_bytes, csv_cell, header_csv};
use crate::fields::{FieldDef, values_by_key};
use crate::filter::{FilterEnv, Selection, export_selection, linked_columns, typed_column};

#[async_trait]
pub trait ContactCounts: Send + Sync {
    async fn counts(&self, ids: &[String]) -> Result<HashMap<String, i64>, Error>;
}

pub struct ExportCsv<'a> {
    pub columns: Vec<String>,
    pub selection: Selection<'a>,
    pub standard: Vec<String>,
    pub dates: Vec<String>,
    pub names: Option<HashMap<String, HashMap<String, String>>>,
    pub contact_counts: Option<&'a dyn ContactCounts>,
    pub keep_ids: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportedCsv {
    pub csv: Vec<u8>,
    pub count: i64,
    pub ids: Vec<String>,
}

const TAGS: &str = "(SELECT string_agg(t.name, '; ' ORDER BY rt.tag_id) FROM record_tags rt
  JOIN tags t ON t.sub_account_id = rt.sub_account_id AND t.account_id = rt.account_id AND t.id = rt.tag_id AND t.deleted_at IS NULL
  WHERE rt.sub_account_id = r.sub_account_id AND rt.account_id = r.account_id AND rt.record_id = r.id)";
const FOLLOWERS: &str = "(SELECT string_agg(f.user_id::text, '; ' ORDER BY f.user_id) FROM record_followers f
  WHERE f.sub_account_id = r.sub_account_id AND f.account_id = r.account_id AND f.record_id = r.id)";

enum Read {
    Linked(String),
    Field(String),
    Contacts,
    Named { index: usize, names: HashMap<String, String> },
    Money { index: usize, currency: usize },
    Plain(usize),
}

struct Projection {
    columns: String,
    join: &'static str,
    reads: Vec<Read>,
    fields: Option<usize>,
    linked: Vec<String>,
    defs: Vec<FieldDef>,
}

fn number_of(value: &Value) -> i64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(0.0) as i64,
        Value::String(s) => js::number(s) as i64,
        Value::Bool(b) => i64::from(*b),
        _ => 0,
    }
}

fn projection(env: &FilterEnv, options: &ExportCsv<'_>) -> Result<Projection, Error> {
    let mut sql: Vec<String> = vec!["r.id".to_owned()];
    let slot = |sql: &mut Vec<String>, column: &str| -> usize {
        match sql.iter().position(|c| c == column) {
            Some(found) => found,
            None => {
                sql.push(column.to_owned());
                sql.len() - 1
            }
        }
    };
    let mut linked: IndexSet<String> = IndexSet::new();
    let standard: IndexSet<&str> = options.standard.iter().map(String::as_str).collect();
    let defs: Vec<FieldDef> = env.defs.iter().filter(|d| d.deleted_at.is_none()).cloned().collect();
    let mut reads = Vec::with_capacity(options.columns.len());
    for key in &options.columns {
        if key.starts_with("linked.") {
            linked.insert(key.clone());
            reads.push(Read::Linked(key.clone()));
            continue;
        }
        if !standard.contains(key.as_str()) {
            slot(&mut sql, "s.fields");
            reads.push(Read::Field(key.clone()));
            continue;
        }
        let expression = match key.as_str() {
            "autoCreated" => "tt.auto_created".to_owned(),
            "contactCount" => {
                reads.push(Read::Contacts);
                continue;
            }
            "ownerId" => "s.owner_id".to_owned(),
            "createdAt" => "r.created_at".to_owned(),
            "tags" => TAGS.to_owned(),
            "followerIds" => FOLLOWERS.to_owned(),
            "currency" => (if env.hidden.contains("value") { "NULL" } else { "tt.currency" }).to_owned(),
            _ => {
                let Some(column) = env.spec.columns.iter().find(|(name, _)| name == key).map(|(_, c)| c) else {
                    return Err(Error::other(format!("No export column for {}.{key}", env.kind)));
                };
                let typed = typed_column(column);
                if options.dates.contains(key) { format!("to_char({typed}, 'YYYY-MM-DD')") } else { typed }
            }
        };
        let index = slot(&mut sql, &expression);
        if let Some(names) = options.names.as_ref().and_then(|n| n.get(key)) {
            reads.push(Read::Named { index, names: names.clone() });
        } else if env.spec.money_columns.contains(key) {
            let currency = slot(&mut sql, "tt.currency");
            reads.push(Read::Money { index, currency });
        } else {
            reads.push(Read::Plain(index));
        }
    }
    let fields = sql.iter().position(|c| c == "s.fields");
    let state = fields.is_some() || sql.iter().any(|c| c == "s.owner_id");
    let join = if state { "LEFT JOIN record_state s ON s.sub_account_id = r.sub_account_id AND s.account_id = r.account_id AND s.record_id = r.id" } else { "" };
    Ok(Projection { columns: sql.join(", "), join, reads, fields, linked: linked.into_iter().collect(), defs })
}

impl Projection {
    fn cells(&self, env: &FilterEnv, row: &Row, other: Option<&Map<String, Value>>, contacts: i64) -> Vec<String> {
        let values: JsonObject = match self.fields {
            None => JsonObject::new(),
            Some(index) => {
                let stored = row.at(index);
                let stored = stored.as_object().cloned().unwrap_or_default();
                values_by_key(&self.defs, &stored, &env.hidden)
            }
        };
        self.reads
            .iter()
            .map(|read| match read {
                Read::Linked(key) => other
                    .and_then(|o| o.get(key))
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .map(|v| match v {
                                Value::Array(parts) => parts.iter().map(csv_cell).collect::<Vec<_>>().join(", "),
                                _ => csv_cell(v),
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .unwrap_or_default(),
                Read::Field(key) => csv_cell(values.get(key).unwrap_or(&Value::Null)),
                Read::Contacts => contacts.to_string(),
                Read::Named { index, names } => names.get(&csv_cell(&row.at(*index))).cloned().unwrap_or_default(),
                Read::Money { index, currency } => written_micros(number_of(&row.at(*index)), &csv_cell(&row.at(*currency))),
                Read::Plain(index) => csv_cell(&row.at(*index)),
            })
            .collect()
    }
}

pub async fn export_csv(db: &Db, env: &FilterEnv, options: ExportCsv<'_>) -> Result<ExportedCsv, Error> {
    let mut csv = header_csv(&options.columns).into_bytes();
    let mut ids = Vec::new();
    let selection = export_selection(db, env, options.selection.clone()).await?;
    let Some(table) = env.table.as_deref() else {
        return Err(Error::other(format!("No table for {}", env.kind)));
    };
    let Some((from, params)) = selection else { return Ok(ExportedCsv { csv, count: 0, ids }) };
    let projection = projection(env, &options)?;
    let size = if options.columns.is_empty() { 2048 } else { (16384 / options.columns.len()).min(2048) };
    db.execute(
        &format!(
            "DECLARE record_export NO SCROLL CURSOR FOR
       SELECT {} FROM ({from}) r
       JOIN {table} tt ON tt.sub_account_id = r.sub_account_id AND tt.account_id = r.account_id AND tt.id = r.id
       {} ORDER BY r.created_at DESC, r.id DESC",
            projection.columns, projection.join
        ),
        &params,
    )
    .await?;
    let fetch = format!("FETCH FORWARD {size} FROM record_export");
    let count_contacts = if options.columns.iter().any(|c| c == "contactCount") { options.contact_counts } else { None };
    let mut count = 0;
    let mut found = db.query(&fetch, &[]).await?;
    while !found.is_empty() {
        let row_ids: Vec<String> = found.iter().map(|row| csv_cell(&row.at(0))).collect();
        let other = if projection.linked.is_empty() { None } else { Some(linked_columns(db, env, &row_ids, &projection.linked).await?) };
        let counts = match count_contacts {
            Some(counter) => Some(counter.counts(&row_ids).await?),
            None => None,
        };
        let batch: Vec<Vec<String>> = found
            .iter()
            .zip(&row_ids)
            .map(|(row, id)| {
                if options.keep_ids {
                    ids.push(id.clone());
                }
                projection.cells(env, row, other.as_ref().and_then(|o| o.get(id)), counts.as_ref().and_then(|c| c.get(id)).copied().unwrap_or(0))
            })
            .collect();
        count += found.len() as i64;
        csv.extend(csv_bytes(&batch));
        found = if found.len() == size { db.query(&fetch, &[]).await? } else { Vec::new() };
    }
    db.execute("CLOSE record_export", &[]).await?;
    Ok(ExportedCsv { csv, count, ids })
}
