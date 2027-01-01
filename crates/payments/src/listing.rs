// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use base64::Engine;
use madops_base::context::Ctx;
use madops_base::error::{Error, ToolError};
use madops_base::identity::crypto::sha256_hex;
use madops_base::json::iso_ms;
use madops_base::record::cursor::input_key;
use madops_base::record::schemas::{SORT, json_param, list_param};
use madops_base::record::{LoadFields, Place, account_zone, contact_sight, hidden_keys, load_fields, place_zone, standard_values};
use madops_base::shared::wall_clock::{add_days, start_of_day};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::common::{db_of, invalid, place_of};
use crate::schemas::{id, local_date, page_input};
use crate::tools::sales::check_range;

pub fn list_input() -> Schema {
    page_input().extend([
        ("from", local_date().optional().describe("The first day of the range in the business's time zone, as YYYY-MM-DD.")),
        ("to", local_date().optional().describe("The last day of the range in the business's time zone, as YYYY-MM-DD.")),
        ("query", z::string().trim().max(100).optional().describe("Words to find, in any case.")),
        ("sort", list_param(json_param(SORT.clone())).optional().describe("One or more { field, direction }; newest first when left out.")),
    ])
}

pub type Read = Arc<dyn Fn(&Value) -> Value + Send + Sync>;

pub fn read(f: impl Fn(&Value) -> Value + Send + Sync + 'static) -> Read {
    Arc::new(f)
}

fn compare(a: &Value, b: &Value) -> f64 {
    if let (Value::Number(x), Value::Number(y)) = (a, b) {
        return x.as_f64().unwrap_or(f64::NAN) - y.as_f64().unwrap_or(f64::NAN);
    }
    match madops_base::collate::numeric_base_compare(&crate::util::js_string(a), &crate::util::js_string(b)) {
        Ordering::Less => -1.0,
        Ordering::Equal => 0.0,
        Ordering::Greater => 1.0,
    }
}

#[derive(Clone)]
pub struct SortOrder {
    by: Vec<(Read, f64)>,
}

impl SortOrder {
    fn key(&self, row: &Value) -> Vec<Value> {
        self.by.iter().map(|(read, _)| read(row)).collect()
    }

    fn order(&self, x: &[Value], y: &[Value]) -> f64 {
        for (i, (_, sign)) in self.by.iter().enumerate() {
            let a = x.get(i).unwrap_or(&Value::Null);
            let b = y.get(i).unwrap_or(&Value::Null);
            if a.is_null() || b.is_null() {
                if a == b {
                    continue;
                }
                return if a.is_null() { 1.0 } else { -1.0 };
            }
            let c = compare(a, b);
            if c != 0.0 {
                return c * sign;
            }
        }
        0.0
    }
}

fn as_ordering(n: f64) -> Ordering {
    if n < 0.0 {
        Ordering::Less
    } else if n > 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

pub struct Sorted {
    pub rows: Vec<Value>,
    pub order: Option<SortOrder>,
}

pub fn sorted(all: Vec<Value>, sort: Option<&Value>, fields: &[(&str, Read)]) -> Result<Sorted, ToolError> {
    let given: &[Value] = sort.and_then(Value::as_array).map_or(&[], Vec::as_slice);
    if given.is_empty() {
        return Ok(Sorted { rows: all, order: None });
    }
    let mut by = Vec::with_capacity(given.len());
    for (i, s) in given.iter().enumerate() {
        let field = crate::util::st(s, "field");
        let Some((_, read)) = fields.iter().find(|(name, _)| *name == field) else {
            let names: Vec<&str> = fields.iter().map(|(n, _)| *n).collect();
            return Err(invalid(format!("sort.{i}.field"), format!("This list sorts by {}.", names.join(", "))));
        };
        by.push((read.clone(), if crate::util::st(s, "direction") == "desc" { -1.0 } else { 1.0 }));
    }
    let order = SortOrder { by };
    let mut keyed: Vec<(Vec<Value>, Value)> = all.into_iter().map(|row| (order.key(&row), row)).collect();
    keyed.sort_by(|x, y| as_ordering(order.order(&x.0, &y.0)));
    Ok(Sorted { rows: keyed.into_iter().map(|(_, row)| row).collect(), order: Some(order) })
}

#[derive(Clone, Debug)]
struct After {
    k: String,
    a: String,
    m: f64,
    v: Option<Vec<Value>>,
}

impl After {
    fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("k".into(), json!(self.k));
        out.insert("a".into(), json!(self.a));
        out.insert("m".into(), if self.m.fract() == 0.0 && self.m.abs() < 9.007_199_254_740_992e15 { json!(self.m as i64) } else { json!(self.m) });
        if let Some(v) = &self.v {
            out.insert("v".into(), Value::Array(v.clone()));
        }
        Value::Object(out)
    }
}

fn is_sort_key(v: &Value) -> bool {
    v.as_array().is_some_and(|items| items.iter().all(|x| x.is_null() || x.is_string() || x.is_number() || x.is_boolean()))
}

fn read_after(raw: &str, key: &str) -> Result<After, ToolError> {
    let bytes = madops_base::js::node_base64(raw);
    if let Ok(Value::Object(cursor)) = serde_json::from_str::<Value>(&String::from_utf8_lossy(&bytes)) {
        let v = cursor.get("v");
        if cursor.get("k").and_then(Value::as_str) == Some(key) && v.is_none_or(is_sort_key) {
            if let (Some(a), Some(m)) = (cursor.get("a").and_then(Value::as_str), cursor.get("m").and_then(Value::as_f64)) {
                if m.is_finite() {
                    return Ok(After { k: key.to_owned(), a: a.to_owned(), m, v: v.and_then(Value::as_array).cloned() });
                }
            }
        }
    }
    Err(invalid("cursor", "This cursor is not valid for this list: it came from another list, filter or sort. Ask for the first page again."))
}

pub enum Newest {
    First,
    After { at: i64, id: String },
    Nothing,
}

pub fn newest_after(input: &Value, list: &str) -> Result<Newest, ToolError> {
    let Some(cursor) = input.get("cursor").and_then(Value::as_str) else { return Ok(Newest::First) };
    let after = read_after(cursor, &input_key(list, input))?;
    let m = after.m;
    let valid_time = m >= 0.0 && m.fract() == 0.0 && m <= 8.64e15;
    let year_ok = valid_time && chrono::DateTime::from_timestamp_millis(m as i64).is_some_and(|d| chrono::Datelike::year(&d) <= 9999);
    let id_ok = after.a == after.a.to_lowercase() && id().parse(&json!(after.a)).is_ok();
    if !valid_time || !year_ok || !id_ok {
        return Ok(Newest::Nothing);
    }
    Ok(Newest::After { at: m as i64, id: after.a })
}

pub struct Paged {
    pub rows: Vec<Value>,
    pub cursor: Option<String>,
}

fn made_at(at: &Value) -> f64 {
    let ms = match at {
        Value::String(t) => madops_base::js::date_parse(t).map_or(f64::NAN, |m| m as f64),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        _ => f64::NAN,
    };
    if ms.is_finite() { ms } else { 0.0 }
}

pub fn page_of(all: &[Value], input: &Value, list: &str, made: impl Fn(&Value) -> Value, oldest_first: bool, sorted_by: Option<&SortOrder>) -> Result<Paged, ToolError> {
    let limit = input.get("limit").and_then(Value::as_f64).map_or(50, |l| l as usize);
    let key = input_key(list, input);
    let sign = if oldest_first { 1.0 } else { -1.0 };
    let named = |id: String| if list == "payments.checkouts" { sha256_hex(&id) } else { id };
    let place = |row: &Value| After { k: key.clone(), a: named(crate::util::st(row, "id")), m: made_at(&made(row)), v: sorted_by.map(|s| s.key(row)) };
    let order = |x: &After, y: &After| -> f64 {
        let by_sort = match (sorted_by, &x.v, &y.v) {
            (Some(s), Some(xv), Some(yv)) => s.order(xv, yv),
            _ => 0.0,
        };
        if by_sort != 0.0 {
            return by_sort;
        }
        if x.m != y.m {
            return (x.m - y.m) * sign;
        }
        match x.a.cmp(&y.a) {
            Ordering::Equal => 0.0,
            Ordering::Less => -sign,
            Ordering::Greater => sign,
        }
    };
    let mut placed: Vec<(&Value, After)> = all.iter().map(|row| (row, place(row))).collect();
    placed.sort_by(|x, y| as_ordering(order(&x.1, &y.1)));
    if let Some(cursor) = input.get("cursor").and_then(Value::as_str) {
        let after = read_after(cursor, &key)?;
        placed.retain(|p| order(&p.1, &after) > 0.0);
    }
    let more = placed.len() > limit;
    placed.truncate(limit);
    let cursor = match placed.last() {
        Some((_, at)) if more => Some(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(madops_base::json::stringify(&at.to_json()))),
        _ => None,
    };
    Ok(Paged { rows: placed.into_iter().map(|(row, _)| row.clone()).collect(), cursor })
}

pub async fn moments_of(ctx: &Ctx, input: &Value) -> Result<(Option<String>, Option<String>), Error> {
    let (from, to) = (crate::util::s(input, "from"), crate::util::s(input, "to"));
    check_range(from.as_deref(), to.as_deref())?;
    if from.is_none() && to.is_none() {
        return Ok((None, None));
    }
    let zone = match &ctx.tenant.sub_account_id {
        Some(_) => place_zone(db_of(ctx)?, &place_of(ctx)?).await?,
        None => account_zone(db_of(ctx)?, &ctx.tenant.account_id).await?,
    };
    Ok((from.map(|day| iso_ms(start_of_day(&day, &zone))), to.map(|day| iso_ms(start_of_day(&add_days(&day, 1), &zone)))))
}

pub fn in_range(at: Option<&str>, from: Option<&str>, before: Option<&str>) -> bool {
    from.is_none_or(|f| at.is_some_and(|at| at >= f)) && before.is_none_or(|b| at.is_some_and(|at| at < b))
}

pub fn holds_words(query: Option<&str>, texts: &[Option<&str>]) -> bool {
    let Some(query) = query.filter(|q| !q.is_empty()) else { return true };
    let q = query.to_lowercase();
    texts.iter().any(|t| t.is_some_and(|t| t.to_lowercase().contains(&q)))
}

pub struct ContactWords {
    values: Option<HashMap<String, String>>,
}

impl ContactWords {
    pub fn of(&self, id: Option<&str>) -> Option<String> {
        self.values.as_ref()?.get(id?).cloned()
    }
}

pub async fn contact_words(ctx: &Ctx, place: &Place, ids: &[Option<String>], query: Option<&str>) -> Result<ContactWords, Error> {
    if query.is_none_or(str::is_empty) {
        return Ok(ContactWords { values: None });
    }
    let db = db_of(ctx)?;
    let hidden = hidden_keys(&load_fields(db, place, Some("contact"), LoadFields::default()).await?, &contact_sight(ctx, place).await?);
    let keys: Vec<String> = ["firstName", "lastName", "email"].iter().filter(|k| !hidden.contains(**k)).map(|k| (*k).to_owned()).collect();
    let wanted = crate::util::unique(ids.iter().flatten().cloned());
    if keys.is_empty() || wanted.is_empty() {
        return Ok(ContactWords { values: None });
    }
    let values = standard_values(db, place, "contact", &wanted, &keys, false).await?;
    let text = |v: &Map<String, Value>, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let mut out = HashMap::new();
    for (id, v) in &values {
        let name: Vec<String> = [text(v, "firstName"), text(v, "lastName")].into_iter().filter(|p| !p.is_empty()).collect();
        let words = format!("{} {}", name.join(" "), text(v, "email"));
        out.insert(id.clone(), madops_base::shared::js::trim(&words).to_owned());
    }
    Ok(ContactWords { values: Some(out) })
}
