// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use madops_base::db::{Db, DbError, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::js::date_parse;
use madops_base::json::{canonical_json, iso_ms, js_number, stringify};
use madops_base::kit::{module_in_words, right_in_words, sees_nothing};
use madops_base::context::Ctx;
use madops_base::record::{
    AggregateGroup, AggregateOptions, DatedBy, FieldDef, FilterEnv, FilterEnvOptions, KINDS, KindSpec, LoadFields, Place, QueryOptions, Reader as Sight, Where,
    account_zone, aggregate_across, aggregate_records, check_fields, check_operators, field_is_gone, figure_key_where, filter_env, filter_fields, forbidden, hidden_keys, hooks_of,
    invalid, is_figure, is_linked_field, live_count, live_counts, load_fields, names_shown, not_found, own, place_currency, place_zone, query_records, record_names, record_values,
    resolve_kind, rows, saved_filter_env, sight_of, text, trashed_among, unseen_objects,
};
use madops_base::seams::declared::reporting::{FactRecord, FactSource, FormulaOp, FormulaSource, Measure, MetricSource, MetricUnit, OrderedMetricDefinition, RecordSource};
use madops_base::shared::money::{as_number, micros_of, totals_by_currency};
use madops_base::shared::money_text::written_micros;
use madops_base::shared::wall_clock::{DatesWithin, date_of, dates_within, weekday_of};
use madops_base::visibility::RecordVisibility;
use madops_base::z::number_value;
use serde_json::{Map, Value, json};

use crate::ads::{Opportunities, Sales, WON_ON, attribute_sales, own_source};
use crate::common::{Memo, Paths, Reader};
use crate::names::name_rows;
use crate::period::{Interval, Span, bucket_of, buckets, iso_span, previous_of, resolve_period};
use crate::registry::{BOOKING_FACTS, Registry, TAKES_PLACE, def as define};
use crate::rollups::{Counted, ROLLUP_MIN, RollupWant, TOTAL_DIM, dim_of, read_rollups, rollup_state};
use crate::touches::{ContactSql, LATEST_SOURCES_SQL, PLACE_TOUCH_SOURCES_SQL, latest_touch_source_sql};
use crate::words::say;

pub const DEFAULT_CURRENCY: &str = "USD";
const MICROS: f64 = 1_000_000.0;
pub const CLIENT_BREAKDOWN: &str = "clientId";
pub const WEEKDAY_BREAKDOWN: &str = "weekday";

pub enum Failure {
    Broken(Vec<String>),
    Error(Error),
}

impl Failure {
    pub fn broken_message(language: &str, fields: &[String]) -> String {
        let named: Vec<String> = fields.iter().map(|f| format!("\"{f}\"")).collect();
        let words = if fields.len() == 1 { "It uses {fields}, which was deleted." } else { "It uses {fields}, which were deleted." };
        say(language, words, &[("fields", &named.join(", "))])
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

impl From<ToolError> for Failure {
    fn from(error: ToolError) -> Self {
        Self::Error(error.into())
    }
}

impl From<DbError> for Failure {
    fn from(error: DbError) -> Self {
        Self::Error(error.into())
    }
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Error(error) => error,
            Failure::Broken(fields) => invalid("metric", Failure::broken_message("en", &fields)).into(),
        }
    }
}

pub type Out<T> = Result<T, Failure>;

#[derive(Clone, Debug, Default)]
pub struct Ask {
    pub metric: String,
    pub period: Value,
    pub time_zone: Option<String>,
    pub compare: Option<String>,
    pub breakdowns: Option<Vec<String>>,
    pub filter: Option<Value>,
    pub interval: Option<Interval>,
    pub date_by: Option<String>,
    pub model: Option<String>,
    pub saved: bool,
    pub places: Vec<Place>,
}

impl Ask {
    fn key(&self) -> String {
        let mut out = Map::new();
        out.insert("metric".into(), json!(self.metric));
        out.insert("period".into(), self.period.clone());
        if let Some(z) = &self.time_zone {
            out.insert("timeZone".into(), json!(z));
        }
        if let Some(c) = &self.compare {
            out.insert("compare".into(), json!(c));
        }
        if let Some(b) = &self.breakdowns {
            out.insert("breakdowns".into(), json!(b));
        }
        if let Some(f) = &self.filter {
            out.insert("filter".into(), f.clone());
        }
        if let Some(i) = self.interval {
            out.insert("interval".into(), json!(format!("{i:?}")));
        }
        if let Some(d) = &self.date_by {
            out.insert("dateBy".into(), json!(d));
        }
        if let Some(m) = &self.model {
            out.insert("model".into(), json!(m));
        }
        out.insert("saved".into(), json!(self.saved));
        out.insert("places".into(), Value::Array(self.places.iter().map(|p| json!([p.account_id, p.sub_account_id])).collect()));
        canonical_json(&Value::Object(out))
    }
}

pub fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => js_number(n.as_f64().unwrap_or(0.0)),
        Value::Bool(b) => b.to_string(),
        other => stringify(other),
    }
}

pub fn string_of(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Array(items) => items.iter().map(|i| if i.is_null() { String::new() } else { string_of(i) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
        other => text_of(other),
    }
}

fn values_of(v: &Value) -> Vec<&Value> {
    match v {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    }
}

fn js_round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

fn round(n: f64) -> f64 {
    js_round(n * 1e6) / 1e6
}

fn js_to_number(v: Option<&Value>) -> f64 {
    match v {
        None | Some(Value::Null) => 0.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => madops_base::shared::js::number(s),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Array(a)) if a.is_empty() => 0.0,
        Some(Value::Array(a)) if a.len() == 1 => js_to_number(a.first()),
        Some(_) => f64::NAN,
    }
}

pub fn unit_name(unit: MetricUnit) -> &'static str {
    match unit {
        MetricUnit::Count => "count",
        MetricUnit::Money => "money",
        MetricUnit::Seconds => "seconds",
        MetricUnit::Ratio => "ratio",
    }
}

fn op_of(text: &str) -> FormulaOp {
    match text {
        "sum" => FormulaOp::Sum,
        "difference" => FormulaOp::Difference,
        "product" => FormulaOp::Product,
        _ => FormulaOp::Ratio,
    }
}

fn kind_spec(kind: &str) -> Option<&'static Arc<KindSpec>> {
    own(&KINDS, kind)
}

fn conditions(filter: &Value, into: &mut Vec<(String, Value)>) {
    if let Some(all) = filter.get("all").and_then(Value::as_array) {
        for f in all {
            conditions(f, into);
        }
        return;
    }
    if let Some(any) = filter.get("any").and_then(Value::as_array) {
        for f in any {
            conditions(f, into);
        }
        return;
    }
    into.push((filter.get("field").and_then(Value::as_str).unwrap_or("").to_owned(), filter.get("value").cloned().unwrap_or(Value::Null)));
}

fn op_of_filter(f: &Value) -> &str {
    f.get("op").and_then(Value::as_str).unwrap_or("")
}

fn field_of_filter(f: &Value) -> &str {
    f.get("field").and_then(Value::as_str).unwrap_or("")
}

async fn check_refs(reader: &Reader, def: &OrderedMetricDefinition, filter: Option<&Value>, path: &str) -> Out<()> {
    let (Some(filter), Some(refs)) = (filter, &def.refs) else { return Ok(()) };
    if !reader.access.looks_up() {
        return Ok(());
    }
    let mut found = Vec::new();
    conditions(filter, &mut found);
    for (field, value) in found {
        if value.is_null() {
            continue;
        }
        let Some(r) = refs.get(&field) else { continue };
        for v in values_of(&value) {
            let id = text_of(v);
            let result = reader.access.lookup(&r.tool, Value::Object((r.input)(&id)), None).await?;
            let refused = result.clone().into_result().err();
            if refused.as_ref().is_some_and(|e| e.code == ErrorCode::Forbidden) {
                continue;
            }
            let held = match result.data() {
                Some(data) => r.holds.as_ref().is_none_or(|holds| holds(data, &id)),
                None => false,
            };
            if !held {
                if let Some(error) = refused {
                    if !matches!(error.code, ErrorCode::NotFound | ErrorCode::UnknownTool | ErrorCode::InvalidInput) {
                        return Err(Error::Tool(error).into());
                    }
                }
                return Err(invalid(path, format!("The {} {id} is not found in this Sub-account.", r.word)).into());
            }
        }
    }
    Ok(())
}

pub const CUSTOM_PREFIX: &str = "custom:";

#[derive(Clone, Debug)]
pub struct CustomRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub over: Option<String>,
    pub field: Option<String>,
    pub filter: Option<Value>,
    pub date_by: Option<String>,
    pub formula: Option<Value>,
    pub version: i64,
    pub deleted_at: Option<String>,
}

pub fn custom_id(key: &str) -> Option<&str> {
    key.strip_prefix(CUSTOM_PREFIX)
}

pub const ADDED: &str = "createdAt";

static UUID: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid pattern"));

pub async fn load_custom(db: &Db, place: &Place, id: &str) -> Result<Option<CustomRow>, Error> {
    if !UUID.is_match(id) {
        return Ok(None);
    }
    Ok(custom_rows(db, place, Some(id)).await?.into_iter().next())
}

async fn custom_rows(db: &Db, place: &Place, id: Option<&str>) -> Result<Vec<CustomRow>, Error> {
    let sql = format!(
        "SELECT id, name, kind, over, field, filter, date_by, formula, version::text AS version, deleted_at
       FROM report_metrics WHERE sub_account_id = $1 AND account_id = $2
       AND {}",
        if id.is_none() { "deleted_at IS NULL ORDER BY created_at, id" } else { "id = $3" }
    );
    let mut params = vec![text(&place.sub_account_id), text(&place.account_id)];
    if let Some(id) = id {
        params.push(text(id));
    }
    let found = rows(db, &sql, &params).await?;
    Ok(found
        .iter()
        .map(|r| CustomRow {
            id: r.string("id"),
            name: r.string("name"),
            kind: r.string("kind"),
            over: r.str("over"),
            field: r.str("field"),
            filter: Some(r.value("filter")).filter(|v| !v.is_null()),
            date_by: r.str("date_by"),
            formula: Some(r.value("formula")).filter(|v| !v.is_null()),
            version: r.str("version").map_or(0, |v| madops_base::shared::js::number(&v) as i64),
            deleted_at: r.str("deleted_at"),
        })
        .collect())
}

pub fn custom_fields_used(row: &CustomRow) -> Vec<String> {
    let mut out: Vec<String> = row.field.iter().cloned().collect();
    out.extend(filter_fields(row.filter.as_ref()));
    out.extend(row.date_by.iter().filter(|day| *day != ADDED).cloned());
    out
}

fn name_date(def: &mut OrderedMetricDefinition, row: &CustomRow, defs: &[FieldDef]) {
    if let (MetricSource::Records(src), Some(day)) = (&mut def.source, &row.date_by) {
        src.dated = defs.iter().find(|d| &d.key == day).map(|d| d.name.clone());
    }
}

pub fn note_of(def: &OrderedMetricDefinition) -> Option<(&'static str, &str)> {
    match &def.source {
        MetricSource::Records(RecordSource { dated: Some(date), .. }) => Some(("Counted by {date}, leaving out Records without it", date)),
        MetricSource::Records(_) if custom_id(&def.key).is_some() && counts_on(def, ADDED) => Some(("Counted by the day each was added", "")),
        source => source.note().or_else(|| counted_on(def)).map(|note| (note, "")),
    }
}

fn counted_on(def: &OrderedMetricDefinition) -> Option<&'static str> {
    match def.date_by.first()?.as_str() {
        "cancelled" => Some("Counted on the day they were cancelled"),
        "rescheduled" => Some("Counted on the day they were moved"),
        "closedOn" => Some("Counted on the day they closed"),
        _ => None,
    }
}

pub async fn hides_custom(db: &Db, place: &Place, row: &CustomRow, visibility: &RecordVisibility) -> Result<bool, Error> {
    let used = custom_fields_used(row);
    let Some(over) = &row.over else { return Ok(false) };
    if used.is_empty() {
        return Ok(false);
    }
    let defs = load_fields(db, place, Some(over), LoadFields::default()).await?;
    let hidden = hidden_keys(&defs, visibility);
    Ok(used.iter().any(|f| hidden.contains(f)))
}

pub fn custom_definition(row: &CustomRow) -> OrderedMetricDefinition {
    let key = format!("{CUSTOM_PREFIX}{}", row.id);
    let date_by = row.date_by.clone().unwrap_or_else(|| ADDED.into());
    if row.kind == "formula" {
        if let Some(formula) = &row.formula {
            let metrics: Vec<String> = formula.get("metrics").and_then(Value::as_array).map(|m| m.iter().map(text_of).collect()).unwrap_or_default();
            let source = MetricSource::Formula(FormulaSource {
                op: op_of(formula.get("op").and_then(Value::as_str).unwrap_or("")),
                metrics: [metrics.first().cloned().unwrap_or_default(), metrics.get(1).cloned().unwrap_or_default()],
                scale: None,
            });
            return define(&key, &row.name, "reporting", MetricUnit::Ratio, true, &[], &["ownerId", "tags"], &[&date_by], source);
        }
    }
    let source = RecordSource {
        kind: row.over.clone().unwrap_or_else(|| "contact".into()),
        sum: row.field.clone(),
        filter: row.filter.clone(),
        aliases: None,
        latest: None,
        empty: None,
        touch_fields: None,
        custom_fields: true,
        without_imported: false,
        dated: None,
    };
    define(&key, &row.name, "reporting", MetricUnit::Count, true, &["ownerId", "tags"], &["ownerId", "tags"], &[&date_by], MetricSource::Records(source))
}

pub async fn custom_catalog(reader: &Reader, place: &Place) -> Result<Vec<(OrderedMetricDefinition, CustomRow)>, Error> {
    let mut fields: HashMap<String, (BTreeSet<String>, HashSet<String>, Vec<FieldDef>)> = HashMap::new();
    let mut visible = Vec::new();
    for row in custom_rows(&reader.db, place, None).await? {
        let mut def = custom_definition(&row);
        let used = custom_fields_used(&row);
        if let Some(over) = &row.over {
            if !used.is_empty() {
                if !fields.contains_key(over) {
                    let defs = load_fields(&reader.db, place, Some(over), LoadFields::default()).await?;
                    let standard = resolve_kind(&reader.db, place, over).await?;
                    let money: HashSet<String> = defs.iter().filter(|d| d.type_ == "money").map(|d| d.key.clone()).chain(standard.money_columns.iter().cloned()).collect();
                    fields.insert(over.clone(), (hidden_keys(&defs, &reader.visibility), money, defs));
                }
                let (hidden, money, defs) = &fields[over];
                if used.iter().any(|f| hidden.contains(f)) {
                    continue;
                }
                if row.kind == "sum" && row.field.as_ref().is_some_and(|f| money.contains(f)) {
                    def.unit = MetricUnit::Money;
                }
                name_date(&mut def, &row, defs);
            }
        }
        if let MetricSource::Formula(formula) = &def.source {
            def.unit = formula_unit(reader, place, formula, 1).await?;
        }
        visible.push((def, row));
    }
    Ok(visible)
}

fn unit_of(op: FormulaOp, a: MetricUnit, b: MetricUnit) -> MetricUnit {
    let either = |unit| a == unit || b == unit;
    match op {
        FormulaOp::Sum | FormulaOp::Difference if a == b => a,
        FormulaOp::Ratio if a == b || a == MetricUnit::Ratio => MetricUnit::Ratio,
        FormulaOp::Ratio => a,
        FormulaOp::Product if either(MetricUnit::Money) => MetricUnit::Money,
        FormulaOp::Product if either(MetricUnit::Seconds) => MetricUnit::Seconds,
        FormulaOp::Product if a == b => a,
        _ => MetricUnit::Count,
    }
}

fn formula_unit<'a>(reader: &'a Reader, place: &'a Place, formula: &'a FormulaSource, depth: usize) -> futures::future::BoxFuture<'a, Result<MetricUnit, Error>> {
    Box::pin(async move {
        let mut units = Vec::new();
        for key in &formula.metrics {
            let unit = match resolve_at(reader, place, key, "metric", depth).await {
                Ok((def, _)) => def.unit,
                Err(Error::Tool(_)) => return Ok(MetricUnit::Ratio),
                Err(e) => return Err(e),
            };
            units.push(unit);
        }
        Ok(unit_of(formula.op, units[0], units[1]))
    })
}

pub async fn resolve_metric(reader: &Reader, place: &Place, key: &str, path: &str) -> Result<(OrderedMetricDefinition, Option<CustomRow>), Error> {
    resolve_at(reader, place, key, path, 0).await
}

async fn resolve_at(reader: &Reader, place: &Place, key: &str, path: &str, depth: usize) -> Result<(OrderedMetricDefinition, Option<CustomRow>), Error> {
    let Some(id) = custom_id(key) else {
        return match reader.registry.get(key) {
            Some(def) => Ok((def.clone(), None)),
            None => Err(invalid(path, format!("There is no Metric \"{key}\". List the Metrics to see those you may read.")).into()),
        };
    };
    let row = load_custom(&reader.db, place, id).await?;
    let Some(row) = row else { return Err(not_found().into()) };
    if row.deleted_at.is_some() || hides_custom(&reader.db, place, &row, &reader.visibility_in(place).await?).await? {
        return Err(not_found().into());
    }
    let mut def = custom_definition(&row);
    if let (true, Some(over)) = (row.kind == "sum" || !counts_on(&def, ADDED), &row.over) {
        let defs = load_fields(&reader.db, place, Some(over), LoadFields::default()).await?;
        name_date(&mut def, &row, &defs);
        if let Some(field) = &row.field {
            if defs.iter().find(|d| &d.key == field).is_some_and(|d| d.type_ == "money") || resolve_kind(&reader.db, place, over).await?.money_columns.contains(field) {
                def.unit = MetricUnit::Money;
            }
        }
    }
    if let (MetricSource::Formula(formula), true) = (&def.source, depth <= 4) {
        def.unit = formula_unit(reader, place, formula, depth + 1).await?;
    }
    Ok((def, Some(row)))
}

const MEASURED_TYPES: [&str; 5] = ["number", "money", "calculated", "date", "datetime"];

fn latest_of<'a>(src: &'a RecordSource, key: &str) -> Option<&'a String> {
    src.latest.as_ref().and_then(|m| m.get(key))
}

fn touch_of<'a>(src: &'a RecordSource, key: &str) -> Option<&'a String> {
    src.touch_fields.as_ref().and_then(|m| m.get(key))
}

fn alias_of<'a>(src: &'a RecordSource, key: &str) -> Option<&'a String> {
    src.aliases.as_ref().and_then(|m| m.get(key))
}

fn empty_has(src: &RecordSource, key: &str) -> bool {
    src.empty.as_ref().is_some_and(|e| e.iter().any(|f| f == key))
}

pub async fn measured_breakdowns(reader: &Reader, place: &Place, def: &OrderedMetricDefinition, breakdowns: &[String]) -> Result<IndexSet<String>, Error> {
    let mut measured = IndexSet::new();
    let MetricSource::Records(src) = &def.source else { return Ok(measured) };
    let spec = kind_spec(&src.kind);
    let mut columns: Vec<&String> = Vec::new();
    if let Some(spec) = spec {
        columns.extend(spec.date_columns.iter().chain(&spec.time_columns).chain(&spec.number_columns).chain(&spec.money_columns));
    }
    let mut fields: Option<Vec<FieldDef>> = None;
    for b in breakdowns {
        if b == CLIENT_BREAKDOWN || latest_of(src, b).is_some() || touch_of(src, b).is_some() {
            continue;
        }
        let read = alias_of(src, b).unwrap_or(b);
        if columns.contains(&read) || spec.and_then(|s| own(&s.figures, read)).is_some_and(|f| f.money) {
            measured.insert(b.clone());
            continue;
        }
        if !src.custom_fields {
            continue;
        }
        if fields.is_none() {
            fields = Some(load_fields(&reader.db, place, Some(&src.kind), LoadFields::default()).await?);
        }
        if let Some(field) = fields.as_ref().and_then(|f| f.iter().find(|f| &f.key == read)) {
            if MEASURED_TYPES.contains(&field.type_.as_str()) {
                measured.insert(b.clone());
            }
        }
    }
    Ok(measured)
}

#[derive(Clone, Debug, Default)]
pub struct Item {
    value: f64,
    micros: Option<i128>,
    currency: Option<String>,
    keys: Map<String, Value>,
    at: i64,
    distinct: Option<String>,
    contacts: Option<Vec<Option<String>>>,
    hits: f64,
    day: Option<String>,
    won_on: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Sum,
    Distinct,
    Ratio,
}

#[derive(Clone, Debug, Default)]
pub struct Figure {
    pub value: Option<f64>,
    pub currency: Option<String>,
    pub by_currency: Vec<(f64, String)>,
}

impl Figure {
    pub fn fields(&self, out: &mut Map<String, Value>) {
        out.insert("value".into(), self.value.map_or(Value::Null, number_value));
        out.insert("currency".into(), self.currency.clone().map_or(Value::Null, Value::String));
        out.insert(
            "byCurrency".into(),
            Value::Array(self.by_currency.iter().map(|(amount, currency)| json!({ "amountMicros": number_value(*amount), "currency": currency })).collect()),
        );
    }

    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        self.fields(&mut out);
        Value::Object(out)
    }
}

fn figure_of(items: &[&Item], mode: Mode, money: bool, fallback: &str, exact: &mut bool) -> Figure {
    if mode == Mode::Distinct {
        let mut seen: HashSet<&str> = HashSet::new();
        for item in items {
            for id in item.contacts.iter().flatten().flatten() {
                seen.insert(id);
            }
            if let Some(d) = &item.distinct {
                seen.insert(d);
            }
        }
        return Figure { value: Some(seen.len() as f64), currency: None, by_currency: vec![] };
    }
    if mode == Mode::Ratio {
        let mut hits = 0.0;
        let mut count = 0.0;
        for item in items {
            hits += item.hits;
            count += item.value;
        }
        return Figure { value: (count != 0.0 && !count.is_nan()).then(|| hits / count), currency: None, by_currency: vec![] };
    }
    if !money {
        return Figure { value: Some(round(items.iter().fold(0.0, |s, i| s + i.value))), currency: None, by_currency: vec![] };
    }
    let totals = totals_by_currency(items.iter().map(|i| (i.micros.unwrap_or_else(|| micros_of(i.value)), i.currency.clone().unwrap_or_else(|| fallback.to_owned()))));
    if totals.is_empty() {
        return Figure { value: Some(0.0), currency: Some(fallback.to_owned()), by_currency: vec![(0.0, fallback.to_owned())] };
    }
    let shown: Vec<(String, f64, bool)> = totals
        .iter()
        .map(|t| {
            let n = as_number(t.amount_micros);
            (t.currency.clone(), n.amount_micros.as_f64().unwrap_or(0.0), n.exact)
        })
        .collect();
    if shown.iter().any(|t| !t.2) {
        *exact = false;
    }
    let by_currency: Vec<(f64, String)> = shown.iter().filter(|t| t.2).map(|t| (t.1, t.0.clone())).collect();
    if shown.len() == 1 {
        return Figure { value: Some(shown[0].1), currency: Some(shown[0].0.clone()), by_currency };
    }
    Figure { value: None, currency: None, by_currency }
}

fn groups_of<'a>(items: &'a [Item], names: &[String]) -> Vec<(Map<String, Value>, Vec<&'a Item>)> {
    let mut index: HashMap<Vec<Option<String>>, usize> = HashMap::new();
    let mut groups: Vec<(Map<String, Value>, Vec<&'a Item>)> = Vec::new();
    for item in items {
        let mut combos: Vec<Vec<Option<String>>> = vec![Vec::new()];
        for name in names {
            let values: Vec<Option<String>> = match item.keys.get(name) {
                Some(Value::Array(list)) if !list.is_empty() => list.iter().map(|v| v.as_str().map(str::to_owned)).collect(),
                Some(Value::String(s)) => vec![Some(s.clone())],
                _ => vec![None],
            };
            combos = combos
                .into_iter()
                .flat_map(|c| {
                    values.iter().map(move |v| {
                        let mut next = c.clone();
                        next.push(v.clone());
                        next
                    })
                })
                .collect();
        }
        for combo in combos {
            let at = match index.get(&combo) {
                Some(&at) => at,
                None => {
                    let mut key = Map::new();
                    for (name, v) in names.iter().zip(&combo) {
                        key.insert(name.clone(), v.clone().map_or(Value::Null, Value::String));
                    }
                    groups.push((key, Vec::new()));
                    index.insert(combo, groups.len() - 1);
                    groups.len() - 1
                }
            };
            groups[at].1.push(item);
        }
    }
    groups
}

#[derive(Clone)]
struct Plan<'a> {
    def: &'a OrderedMetricDefinition,
    series: bool,
    breakdowns: Vec<String>,
    filter: Option<Value>,
    date_by: String,
    reads: IndexMap<String, String>,
    saved: bool,
}

impl Plan<'_> {
    fn dated_by(&self, zone: &str) -> Option<DatedBy> {
        (self.date_by != ADDED).then(|| DatedBy { field: self.date_by.clone(), zone: zone.to_owned() })
    }

    fn read<'b>(&'b self, b: &'b str) -> &'b str {
        self.reads.get(b).map_or(b, String::as_str)
    }
}

pub fn counts_on(def: &OrderedMetricDefinition, day: &str) -> bool {
    matches!(def.source, MetricSource::Formula(_)) || def.date_by.iter().any(|d| d == day)
}

fn day_of(def: &OrderedMetricDefinition, ask: &Ask) -> String {
    ask.date_by.clone().or_else(|| def.date_by.first().cloned()).unwrap_or_else(|| ADDED.into())
}

fn plan<'a>(def: &'a OrderedMetricDefinition, ask: &Ask) -> Result<Plan<'a>, ToolError> {
    let date_by = day_of(def, ask);
    if !counts_on(def, &date_by) {
        return Err(invalid("dateBy", format!("{} counts by {}, not \"{date_by}\".", def.name, def.date_by.join(" or "))));
    }
    let mut reads = IndexMap::new();
    for b in ask.breakdowns.iter().flatten() {
        let read = match (&def.source_model, b == "source") {
            (Some(model), true) => {
                if ask.model.as_deref() == Some("latest") {
                    model.latest.clone()
                } else {
                    model.first.clone()
                }
            }
            _ => b.clone(),
        };
        reads.insert(b.clone(), read);
    }
    Ok(Plan {
        def,
        series: ask.interval.is_some(),
        breakdowns: ask.breakdowns.clone().unwrap_or_default(),
        filter: ask.filter.clone(),
        date_by,
        reads,
        saved: ask.saved,
    })
}

pub fn allowed_list(names: &[String]) -> String {
    if names.is_empty() { "none".into() } else { names.join(", ") }
}

fn check_values(def: &OrderedMetricDefinition, filter: Option<&Value>, path: &str) -> Result<(), ToolError> {
    let (Some(filter), Some(values)) = (filter, &def.values) else { return Ok(()) };
    fn visit(def: &OrderedMetricDefinition, values: &IndexMap<String, Vec<String>>, f: &Value, path: &str) -> Result<(), ToolError> {
        if let Some(all) = f.get("all").and_then(Value::as_array) {
            return all.iter().try_for_each(|g| visit(def, values, g, path));
        }
        if let Some(any) = f.get("any").and_then(Value::as_array) {
            return any.iter().try_for_each(|g| visit(def, values, g, path));
        }
        let field = field_of_filter(f);
        let Some(allowed) = values.get(field) else { return Ok(()) };
        let value = f.get("value").unwrap_or(&Value::Null);
        if value.is_null() {
            return Ok(());
        }
        for v in values_of(value) {
            let s = string_of(v);
            if !allowed.contains(&s) {
                return Err(invalid(path, format!("The {field} \"{s}\" is not found in {}: it is one of {}.", def.name, allowed.join(", "))));
            }
        }
        Ok(())
    }
    visit(def, values, filter, path)
}

async fn currency_here(reader: &Reader, places: &[Place]) -> Result<String, Error> {
    let [only] = places else { return Ok(DEFAULT_CURRENCY.into()) };
    let key = format!("currency|{}", only.sub_account_id);
    if let Some(memo) = reader.memo(&key) {
        if let Memo::Currency(c) = &*memo {
            return Ok(c.clone());
        }
    }
    let found = place_currency(&reader.db, only).await?;
    reader.keep(&key, Memo::Currency(found.clone()));
    Ok(found)
}

pub async fn env_of(reader: &Reader, place: &Place, kind: &str, visibility: &RecordVisibility, linked: bool) -> Result<FilterEnv, Error> {
    let key = format!("env|{}|{kind}|{}", place.sub_account_id, if linked { "linked" } else { "own" });
    if let Some(memo) = reader.memo(&key) {
        if let Memo::Env(env) = &*memo {
            return Ok((**env).clone());
        }
    }
    let options = FilterEnvOptions { linked: Some(linked), list: None };
    let env = match reader.access.seen_with(visibility, place) {
        Some(ctx) => filter_env(&reader.db, place, kind, Sight::Context(&ctx), options).await?,
        None => filter_env(&reader.db, place, kind, Sight::Visibility(visibility), options).await?,
    };
    reader.keep(&key, Memo::Env(Box::new(env.clone())));
    Ok(env)
}

#[derive(Clone, Debug)]
struct TouchCondition {
    dim: String,
    op: String,
    value: Value,
    latest: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    First,
    Later,
}

struct Planned {
    env: FilterEnv,
    visibility: RecordVisibility,
    filter: Option<Value>,
    where_: Option<Where>,
    touches: Vec<TouchCondition>,
}

fn rewrite_into(src: &RecordSource, paths: &Paths, into: &mut Option<&mut Vec<TouchCondition>>, part: Option<Part>, f: &Value, top: bool) -> Result<Value, ToolError> {
    if let Some(all) = f.get("all").and_then(Value::as_array) {
        let mut out = Vec::new();
        for g in all {
            out.push(rewrite_into(src, paths, into, part, g, top)?);
        }
        return Ok(json!({ "all": out }));
    }
    if let Some(any) = f.get("any").and_then(Value::as_array) {
        let mut out = Vec::new();
        for g in any {
            out.push(rewrite_into(src, paths, into, part, g, false)?);
        }
        return Ok(json!({ "any": out }));
    }
    let field = field_of_filter(f);
    let op = op_of_filter(f);
    let at = paths.filter.clone().unwrap_or_else(|| "filter".into());
    let shared_checks = || -> Result<(), ToolError> {
        if !top {
            return Err(invalid(&at, format!("\"{field}\" can be combined with other conditions only when they must all hold (all), not any.")));
        }
        if !["is", "is_not", "empty", "not_empty"].contains(&op) {
            return Err(invalid(&at, format!("Filters on \"{field}\" use is, is_not, empty or not_empty, not \"{op}\".")));
        }
        Ok(())
    };
    if let Some(first) = latest_of(src, field) {
        shared_checks()?;
        if part == Some(Part::Later) {
            if let Some(into) = into {
                into.push(TouchCondition { dim: field.to_owned(), op: op.to_owned(), value: f.get("value").cloned().unwrap_or(Value::Null), latest: true });
            }
            return Ok(json!({ "all": [] }));
        }
        let mut next = f.as_object().cloned().unwrap_or_default();
        next.insert("field".into(), json!(first));
        return Ok(Value::Object(next));
    }
    if let Some(dim) = touch_of(src, field) {
        shared_checks()?;
        if let Some(into) = into {
            into.push(TouchCondition { dim: dim.clone(), op: op.to_owned(), value: f.get("value").cloned().unwrap_or(Value::Null), latest: false });
        }
        return Ok(json!({ "all": [] }));
    }
    if empty_has(src, field) {
        if op == "empty" || op == "is_not" {
            return Ok(json!({ "all": [] }));
        }
        return Ok(json!({ "field": "createdAt", "op": "empty" }));
    }
    match alias_of(src, field) {
        Some(alias) => {
            let mut next = f.as_object().cloned().unwrap_or_default();
            next.insert("field".into(), json!(alias));
            Ok(Value::Object(next))
        }
        None => Ok(f.clone()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn record_plan(
    reader: &Reader,
    place: &Place,
    src: &RecordSource,
    p: &Plan<'_>,
    paths: &Paths,
    keys_prefilter: Option<&Value>,
    part: Option<Part>,
    figure_key: Option<&Map<String, Value>>,
) -> Out<Planned> {
    let visibility = reader.visibility_in(place).await?;
    let mut touches: Vec<TouchCondition> = Vec::new();
    let mut parts: Vec<Value> = Vec::new();
    if let Some(f) = &src.filter {
        parts.push(f.clone());
    }
    if let Some(f) = &p.filter {
        parts.push(rewrite_into(src, paths, &mut Some(&mut touches), part, f, true)?);
    }
    if let Some(f) = keys_prefilter {
        parts.push(rewrite_into(src, paths, &mut Some(&mut touches), part, f, true)?);
    }
    let latest_name = src.latest.as_ref().and_then(|m| m.keys().next().cloned());
    if let (Some(part), Some(name)) = (part, latest_name) {
        touches.push(TouchCondition { dim: name, op: if part == Part::Later { "not_empty" } else { "empty" }.into(), value: Value::Null, latest: true });
    }
    let filter: Option<Value> = match parts.len() {
        0 => None,
        1 => parts.pop(),
        _ => Some(json!({ "all": parts })),
    };
    let linked = filter_fields(filter.as_ref()).iter().any(|f| is_linked_field(f));
    let env = env_of(reader, place, &src.kind, &visibility, linked).await?;
    if let Some(sum) = &src.sum {
        if env.hidden.contains(sum) {
            return Err(forbidden(&format!("Your Role hides the {sum} field of {}, which {} adds up.", env.spec.words, p.def.name), None).into());
        }
        if field_is_gone(&env, sum) {
            return Err(Failure::Broken(vec![sum.clone()]));
        }
    }
    let mut allowed: Vec<String> = p.def.breakdowns.clone();
    if src.custom_fields {
        allowed.extend(env.defs.iter().filter(|d| d.deleted_at.is_none() && !env.hidden.contains(&d.key)).map(|d| d.key.clone()));
    }
    allowed.push(CLIENT_BREAKDOWN.into());
    for b in &p.breakdowns {
        let first = latest_of(src, p.read(b));
        if !allowed.contains(b) || env.hidden.contains(b) || first.is_some_and(|f| env.hidden.contains(f)) {
            return Err(invalid(
                paths.breakdowns.as_deref().unwrap_or("breakdowns"),
                format!("{} cannot be broken down by \"{b}\". It allows: {}.", p.def.name, allowed_list(&allowed)),
            )
            .into());
        }
    }
    let filter_path = paths.filter.clone().unwrap_or_else(|| "filter".into());
    if let Some(f) = &p.filter {
        let asked = rewrite_into(src, paths, &mut None, Some(Part::First), f, true)?;
        let saved;
        let asked_env = if p.saved {
            saved = saved_filter_env(&env);
            &saved
        } else {
            &env
        };
        let broken = check_fields(asked_env, Some(&asked), &[], &[], &filter_path)?;
        if !broken.is_empty() {
            return Err(Failure::Broken(broken));
        }
        check_operators(asked_env, Some(&asked), &filter_path)?;
    }
    if let Some(f) = &src.filter {
        let broken = check_fields(&saved_filter_env(&env), Some(f), &[], &[], "filter")?;
        if !broken.is_empty() {
            return Err(Failure::Broken(broken));
        }
    }
    let figured = match figure_key {
        Some(key) => figure_key_where(&env, key, paths.breakdowns.as_deref().unwrap_or("key"))?,
        None => None,
    };
    let touched = touch_where(touches.clone());
    let where_ = both(both(touched, figured), not_imported(src));
    Ok(Planned { env, visibility, filter, where_, touches })
}

fn both(a: Option<Where>, b: Option<Where>) -> Option<Where> {
    match (a, b) {
        (Some(a), Some(b)) => Some(Arc::new(move |param: &mut dyn FnMut(Value) -> String| {
            let a = a(param);
            let b = b(param);
            format!("{a} AND {b}")
        })),
        (a, b) => a.or(b),
    }
}

fn not_imported(src: &RecordSource) -> Option<Where> {
    src.without_imported.then(|| -> Where {
        Arc::new(|_: &mut dyn FnMut(Value) -> String| {
            "NOT EXISTS (SELECT 1 FROM contacts i WHERE i.sub_account_id = r.sub_account_id AND i.account_id = r.account_id AND i.id = r.id AND i.attribution ->> 'via' = 'import')".to_owned()
        })
    })
}

fn parts_of(src: &RecordSource, p: &Plan<'_>, keys_prefilter: Option<&Value>) -> Vec<Option<Part>> {
    if src.latest.is_none() {
        return vec![None];
    }
    let mut names: Vec<String> = p.breakdowns.iter().map(|b| p.read(b).to_owned()).collect();
    names.extend(filter_fields(p.filter.as_ref()));
    names.extend(filter_fields(keys_prefilter));
    if names.iter().any(|n| latest_of(src, n).is_some()) { vec![Some(Part::First), Some(Part::Later)] } else { vec![None] }
}

#[derive(Clone, PartialEq, Eq)]
struct TouchDim {
    dim: String,
    latest: bool,
}

fn touch_dim_of(src: &RecordSource, p: &Plan<'_>, b: &str, part: Option<Part>) -> Option<TouchDim> {
    let read = p.read(b);
    if latest_of(src, read).is_some() {
        return (part == Some(Part::Later)).then(|| TouchDim { dim: read.to_owned(), latest: true });
    }
    let aliased = alias_of(src, read).map_or(read, String::as_str);
    touch_of(src, aliased).map(|dim| TouchDim { dim: dim.clone(), latest: false })
}

async fn touch_tuples(db: &Db, place: &Place, dims: &[TouchDim]) -> Result<Vec<IndexMap<String, Option<String>>>, Error> {
    let made: Vec<String> = dims.iter().filter(|d| !d.latest).map(|d| d.dim.clone()).collect();
    let mut sets: Vec<IndexMap<String, Option<String>>> = vec![IndexMap::new()];
    if !made.is_empty() {
        let found = rows(
            db,
            "SELECT DISTINCT (SELECT jsonb_object_agg(k, dims ->> k) FROM unnest($3::text[]) k) AS d FROM metric_facts
        WHERE sub_account_id = $1 AND account_id = $2 AND metric = 'form-submission' AND NOT deleted AND (dims ->> 'made') = 'true'",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&made)],
        )
        .await?;
        let none: IndexMap<String, Option<String>> = made.iter().map(|d| (d.clone(), None)).collect();
        let tuples: Vec<IndexMap<String, Option<String>>> = found
            .iter()
            .map(|r| {
                let d = r.value("d");
                made.iter().map(|m| (m.clone(), d.get(m).and_then(Value::as_str).map(str::to_owned))).collect()
            })
            .collect();
        sets = tuples.into_iter().filter(|t| t.values().any(Option::is_some)).collect();
        sets.push(none);
    }
    for d in dims.iter().filter(|d| d.latest) {
        let sources: Vec<String> = rows(db, &PLACE_TOUCH_SOURCES_SQL, &[text(&place.sub_account_id), text(&place.account_id)]).await?.iter().filter_map(|r| r.str("source")).collect();
        sets = sets
            .into_iter()
            .flat_map(|set| {
                sources.iter().map(move |source| {
                    let mut next = set.clone();
                    next.insert(d.dim.clone(), Some(source.clone()));
                    next
                })
            })
            .collect();
    }
    Ok(sets)
}

fn touch_where(touches: Vec<TouchCondition>) -> Option<Where> {
    if touches.is_empty() {
        return None;
    }
    let latest = latest_touch_source_sql(&ContactSql { sub: "r.sub_account_id", account: "r.account_id", id: "r.id", created_at: "r.created_at" });
    Some(Arc::new(move |param: &mut dyn FnMut(Value) -> String| {
        let mut parts: Vec<String> = Vec::new();
        for t in &touches {
            let values: Vec<Value> = values_of(&t.value).into_iter().filter(|v| !v.is_null()).map(|v| Value::String(text_of(v))).collect();
            if t.latest {
                parts.push(match t.op.as_str() {
                    "is" => format!("coalesce({latest} = ANY ({}::text[]), false)", param(Value::Array(values))),
                    "is_not" => format!("NOT coalesce({latest} = ANY ({}::text[]), false)", param(Value::Array(values))),
                    "empty" => format!("{latest} IS NULL"),
                    _ => format!("{latest} IS NOT NULL"),
                });
                continue;
            }
            let made = |cond: String| {
                format!(
                    "EXISTS (SELECT 1 FROM metric_facts f WHERE f.sub_account_id = r.sub_account_id AND f.account_id = r.account_id AND f.metric = 'form-submission' AND f.contact_id = r.id AND NOT f.deleted AND (f.dims ->> 'made') = 'true' AND {cond})"
                )
            };
            let dim = format!("(f.dims ->> {})", param(Value::String(t.dim.clone())));
            parts.push(match t.op.as_str() {
                "is" => made(format!("{dim} = ANY ({}::text[])", param(Value::Array(values)))),
                "is_not" => format!("NOT {}", made(format!("{dim} = ANY ({}::text[])", param(Value::Array(values))))),
                "empty" => format!("NOT {}", made(format!("{dim} IS NOT NULL"))),
                _ => made(format!("{dim} IS NOT NULL")),
            });
        }
        parts.join(" AND ")
    }))
}

fn breakdown_field(src: &RecordSource, p: &Plan<'_>, b: &str, part: Option<Part>) -> Option<String> {
    let read = p.read(b);
    if let Some(first) = latest_of(src, read) {
        return if part == Some(Part::Later) { None } else { Some(first.clone()) };
    }
    let field = alias_of(src, read).map_or(read, String::as_str);
    if empty_has(src, field) || touch_of(src, field).is_some() || b == CLIENT_BREAKDOWN { None } else { Some(field.to_owned()) }
}

struct Items {
    total: Vec<Item>,
    rows: Vec<Item>,
}

#[allow(clippy::too_many_arguments)]
async fn record_figures(reader: &Reader, places: &[Place], src: &RecordSource, p: &Plan<'_>, span: Span, zone: &str, interval: Option<Interval>, paths: &Paths) -> Out<Items> {
    let mut total: Vec<Item> = Vec::new();
    let mut out_rows: Vec<Item> = Vec::new();
    let fields_of = |part: Option<Part>| -> Vec<Option<String>> { p.breakdowns.iter().map(|b| breakdown_field(src, p, b, part)).collect() };
    let read_of = |part: Option<Part>| -> Vec<String> { fields_of(part).into_iter().flatten().collect() };
    let keys_of = |place: &Place, values: &[Option<String>], part: Option<Part>| -> Map<String, Value> {
        let fields = fields_of(part);
        let mut keys = Map::new();
        let mut next = 0;
        for (i, b) in p.breakdowns.iter().enumerate() {
            if b == CLIENT_BREAKDOWN {
                keys.insert(b.clone(), json!(place.sub_account_id));
            } else if fields[i].is_none() {
                keys.insert(b.clone(), Value::Null);
            } else {
                keys.insert(b.clone(), values.get(next).cloned().flatten().map_or(Value::Null, Value::String));
                next += 1;
            }
        }
        keys
    };
    let item_of = |group: &AggregateGroup, keys: Map<String, Value>, money: Option<&String>| -> Item {
        if src.sum.is_none() {
            return Item { value: group.count as f64, keys, day: group.day.clone(), ..Item::default() };
        }
        if let Some(currency) = money {
            let micros = micros_of(group.sum.clone().unwrap_or_else(|| "0".into()));
            return Item { value: micros as f64, micros: Some(micros), currency: Some(currency.clone()), keys, day: group.day.clone(), ..Item::default() };
        }
        let n = group.sum.as_deref().map_or(0.0, madops_base::shared::js::number);
        Item { value: if n.is_nan() { 0.0 } else { n }, keys, day: group.day.clone(), ..Item::default() }
    };
    let together = counted_together(reader, places, src, p, span, zone, interval).await?;
    let filter_path = paths.filter.clone().unwrap_or_else(|| "filter".into());
    let breakdowns_path = paths.breakdowns.clone().unwrap_or_else(|| "breakdowns".into());
    for place in places {
        if let Some((whole, grouped)) = together.as_ref().and_then(|t| t.get(&place.sub_account_id)) {
            for group in whole {
                if group.count > 0 {
                    total.push(item_of(group, Map::new(), None));
                }
            }
            if let (false, Some(grouped)) = (p.breakdowns.is_empty(), grouped) {
                out_rows.push(item_of(grouped, keys_of(place, &[], None), None));
            }
            continue;
        }
        for part in parts_of(src, p, None) {
            let read = read_of(part);
            let planned = record_plan(reader, place, src, p, paths, None, part, None).await?;
            let Planned { env, visibility, filter, where_, touches } = planned;
            let micros = src.sum.as_ref().is_some_and(|sum| env.spec.money_columns.contains(sum) || own(&env.spec.figures, sum).is_some_and(|f| f.money));
            let money = match &src.sum {
                Some(sum) if micros || env.defs.iter().find(|d| &d.key == sum).is_some_and(|d| d.type_ == "money") => Some(currency_here(reader, std::slice::from_ref(place)).await?),
                _ => None,
            };
            let touch_dims: Vec<Option<TouchDim>> = p.breakdowns.iter().map(|b| touch_dim_of(src, p, b, part)).collect();
            let by_touch = touch_dims.iter().any(Option::is_some);
            let mut ranges: Vec<Span> = vec![span];
            let dims = if where_.is_none() && !by_touch && p.date_by == ADDED { rollup_dims(reader, place, src, &env, &visibility, filter.as_ref(), &read).await? } else { None };
            if let Some(dims) = dims {
                let key = format!("rollups|{}|{}|{zone}", place.sub_account_id, src.kind);
                let state = match reader.memo(&key).as_deref() {
                    Some(Memo::State(state)) => state.clone(),
                    _ => {
                        let state = rollup_state(&reader.db, place, &src.kind, zone).await?;
                        reader.keep(&key, Memo::State(state.clone()));
                        state
                    }
                };
                let (served, missing) = read_rollups(&reader.db, &state, place, &src.kind, zone, &dims, span, reader.now).await?;
                if missing {
                    if let Some(rollups) = &reader.rollups {
                        rollups.want(RollupWant { place: place.clone(), kind: src.kind.clone(), zone: zone.to_owned(), dims: dims.clone() });
                    }
                }
                let empty: Vec<Counted> = Vec::new();
                let whole = served.counts.get(TOTAL_DIM).unwrap_or(&empty);
                for c in whole {
                    total.push(Item { value: c.n, day: c.day.clone(), ..Item::default() });
                }
                if !p.breakdowns.is_empty() {
                    let by = if read.is_empty() { whole } else { served.counts.get(dims.get(1).map_or(TOTAL_DIM, String::as_str)).unwrap_or(&empty) };
                    for c in by {
                        let values = if read.is_empty() { vec![] } else { vec![c.value.clone()] };
                        out_rows.push(Item { value: c.n, keys: keys_of(place, &values, part), ..Item::default() });
                    }
                }
                ranges = served.rest;
            }
            for range in ranges {
                let mut ask = AggregateOptions {
                    filter: filter.as_ref(),
                    dated_by: p.dated_by(zone),
                    created_from: Some(iso_ms(range.from)),
                    created_to: Some(iso_ms(range.to)),
                    path: Some(filter_path.clone()),
                    where_: where_.clone(),
                    ..AggregateOptions::default()
                };
                if let Some(sum) = &src.sum {
                    ask.sum = Some(sum.clone());
                    ask.sum_path = Some("field".into());
                    if money.is_some() && !micros {
                        ask.sum_scale = Some(6);
                    }
                }
                let mut whole_ask = ask.clone();
                if interval.is_some() {
                    whole_ask.day_in = Some(zone.to_owned());
                }
                let (whole, broken) = aggregate_records(&reader.db, &env, &visibility, &whole_ask).await?;
                if !broken.is_empty() {
                    return Err(Failure::Broken(broken));
                }
                for group in &whole {
                    if group.count > 0 {
                        total.push(item_of(group, Map::new(), money.as_ref()));
                    }
                }
                if p.breakdowns.is_empty() {
                    continue;
                }
                if !by_touch {
                    let grouped_ask = AggregateOptions { group_by: read.clone(), group_path: Some(breakdowns_path.clone()), ..ask.clone() };
                    let (grouped, _) = aggregate_records(&reader.db, &env, &visibility, &grouped_ask).await?;
                    for group in &grouped {
                        out_rows.push(item_of(group, keys_of(place, &group.keys, part), money.as_ref()));
                    }
                    continue;
                }
                let asked: Vec<TouchDim> = touch_dims.iter().flatten().cloned().collect();
                let latest_dims: HashSet<String> = asked.iter().filter(|d| d.latest).map(|d| d.dim.clone()).collect();
                let mut unique: Vec<TouchDim> = Vec::new();
                for d in &asked {
                    if !unique.iter().any(|e| e.dim == d.dim) {
                        unique.push(d.clone());
                    }
                }
                for tuple in touch_tuples(&reader.db, place, &unique).await? {
                    let mut these = touches.clone();
                    for (dim, v) in &tuple {
                        these.push(TouchCondition {
                            dim: dim.clone(),
                            op: if v.is_none() { "empty" } else { "is" }.into(),
                            value: v.clone().map_or(Value::Null, Value::String),
                            latest: latest_dims.contains(dim),
                        });
                    }
                    let grouped_ask = AggregateOptions { where_: both(touch_where(these), not_imported(src)), group_by: read.clone(), group_path: Some(breakdowns_path.clone()), ..ask.clone() };
                    let (grouped, _) = aggregate_records(&reader.db, &env, &visibility, &grouped_ask).await?;
                    for group in &grouped {
                        if !latest_dims.is_empty() && group.count == 0 {
                            continue;
                        }
                        let mut keys = keys_of(place, &group.keys, part);
                        for (i, b) in p.breakdowns.iter().enumerate() {
                            if let Some(dim) = &touch_dims[i] {
                                keys.insert(b.clone(), tuple.get(&dim.dim).cloned().flatten().map_or(Value::Null, Value::String));
                            }
                        }
                        out_rows.push(item_of(group, keys, money.as_ref()));
                    }
                }
            }
        }
    }
    Ok(Items { total, rows: out_rows })
}

type Together = IndexMap<String, (Vec<AggregateGroup>, Option<AggregateGroup>)>;

async fn counted_together(reader: &Reader, places: &[Place], src: &RecordSource, p: &Plan<'_>, span: Span, zone: &str, interval: Option<Interval>) -> Out<Option<Together>> {
    let Some(first) = places.first() else { return Ok(None) };
    let Some(spec) = kind_spec(&src.kind) else { return Ok(None) };
    if places.len() < 2 || p.date_by != ADDED || src.filter.is_some() || p.filter.is_some() || src.sum.is_some() || p.breakdowns.iter().any(|b| b != CLIENT_BREAKDOWN) {
        return Ok(None);
    }
    if hooks_of(&src.kind).is_some_and(|h| h.query.is_some()) {
        return Ok(None);
    }
    let seen = visibilities(reader, places).await?;
    let mut eligible: Vec<&Place> = places
        .iter()
        .filter(|place| seen.get(&place.sub_account_id).is_some_and(|v| sees_every(v, &spec.module)) && place.account_id == first.account_id)
        .collect();
    if reader.rollups.is_some() && !eligible.is_empty() {
        let ids: Vec<String> = eligible.iter().map(|p| p.sub_account_id.clone()).collect();
        let live = live_counts(&reader.db, &first.account_id, &ids, &src.kind).await?;
        eligible.retain(|place| live.get(&place.sub_account_id).copied().unwrap_or(0) < ROLLUP_MIN);
    }
    let mut out: Together = places.iter().filter(|place| seen.get(&place.sub_account_id).is_some_and(sees_nothing)).map(|place| (place.sub_account_id.clone(), (Vec::new(), None))).collect();
    if eligible.len() < 2 {
        return Ok(Some(out));
    }
    let head = eligible[0];
    let head_sight = seen.get(&head.sub_account_id).cloned().unwrap_or_else(|| reader.visibility.clone());
    let mut env = env_of(reader, head, &src.kind, &head_sight, false).await?;
    if let Some(sight) = &env.sight {
        if sight.where_.is_some() || sight.owned.is_some() || sight.none {
            return Ok(Some(out));
        }
    }
    env.sight = None;
    let mut counted: IndexMap<String, RecordVisibility> = IndexMap::new();
    for place in &eligible {
        if let Some(v) = seen.get(&place.sub_account_id) {
            counted.insert(place.sub_account_id.clone(), v.clone());
        }
    }
    let ask = AggregateOptions { created_from: Some(iso_ms(span.from)), created_to: Some(iso_ms(span.to)), where_: not_imported(src), ..AggregateOptions::default() };
    let whole_ask = AggregateOptions { day_in: interval.map(|_| zone.to_owned()), ..ask.clone() };
    let whole = aggregate_across(&reader.db, &env, &counted, &whole_ask).await?;
    let grouped = match interval {
        _ if p.breakdowns.is_empty() => Vec::new(),
        None => whole.clone(),
        Some(_) => aggregate_across(&reader.db, &env, &counted, &ask).await?,
    };
    for id in counted.keys() {
        out.insert(id.clone(), (Vec::new(), Some(AggregateGroup { keys: vec![], day: None, count: 0, sum: None, sub_account_id: None })));
    }
    for group in whole {
        if let Some(at) = out.get_mut(group.sub_account_id.as_deref().unwrap_or("")) {
            at.0.push(group);
        }
    }
    for group in grouped {
        if let Some(at) = out.get_mut(group.sub_account_id.as_deref().unwrap_or("")) {
            at.1 = Some(group);
        }
    }
    Ok(Some(out))
}

#[allow(clippy::too_many_arguments)]
async fn rollup_dims(reader: &Reader, place: &Place, src: &RecordSource, env: &FilterEnv, visibility: &RecordVisibility, filter: Option<&Value>, read: &[String]) -> Result<Option<Vec<String>>, Error> {
    if reader.rollups.is_none() || src.sum.is_some() || filter.is_some() || read.len() > 1 {
        return Ok(None);
    }
    let sight_narrows = env.sight.as_ref().is_some_and(|s| s.where_.is_some() || s.none);
    if visibility.only_assigned
        || visibility.record_ids.as_ref().is_some_and(|r| !r.is_empty())
        || visibility.modules_off.as_ref().is_some_and(|m| m.contains(&env.spec.module))
        || sight_narrows
    {
        return Ok(None);
    }
    let mut dims = vec![TOTAL_DIM.to_owned()];
    for field in read {
        let Some(dim) = dim_of(env, field) else { return Ok(None) };
        dims.push(dim);
    }
    let key = format!("live|{}|{}", place.sub_account_id, src.kind);
    let live = match reader.memo(&key).as_deref() {
        Some(Memo::Live(n)) => *n,
        _ => {
            let n = live_count(&reader.db, place, &src.kind).await?;
            reader.keep(&key, Memo::Live(n));
            n
        }
    };
    if live < ROLLUP_MIN {
        return Ok(None);
    }
    Ok(Some(dims))
}

async fn latest_sources(db: &Db, place: &Place, ids: &[String], created: &IndexMap<String, Value>) -> Result<IndexMap<String, String>, Error> {
    let mut out = IndexMap::new();
    let known: Vec<String> = ids.iter().filter(|id| created.get(*id).is_some_and(|v| !v.is_null())).cloned().collect();
    if known.is_empty() {
        return Ok(out);
    }
    let ats: Vec<String> = known.iter().map(|id| created.get(id).map(text_of).unwrap_or_default()).collect();
    let found = rows(db, &LATEST_SOURCES_SQL, &[text(&place.sub_account_id), text(&place.account_id), Param::array(&known), Param::array(&ats)]).await?;
    for r in found {
        if let Some(source) = r.str("source") {
            out.insert(r.string("id"), source);
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
async fn record_items(
    reader: &Reader,
    place: &Place,
    src: &RecordSource,
    p: &Plan<'_>,
    span: Span,
    zone: &str,
    paths: &Paths,
    keys_prefilter: Option<&Value>,
    figure_key: Option<&Map<String, Value>>,
) -> Out<(Vec<Item>, Vec<String>)> {
    let db = &reader.db;
    let mut ids: Vec<String> = Vec::new();
    let mut env: Option<FilterEnv> = None;
    for part in parts_of(src, p, keys_prefilter) {
        let planned = record_plan(reader, place, src, p, paths, keys_prefilter, part, figure_key).await?;
        let found = query_records(
            db,
            &planned.env,
            &planned.visibility,
            &QueryOptions {
                filter: planned.filter.as_ref(),
                dated_by: p.dated_by(zone),
                created_from: Some(iso_ms(span.from)),
                created_to: Some(iso_ms(span.to)),
                path: Some(paths.filter.clone().unwrap_or_else(|| "filter".into())),
                where_: planned.where_.clone(),
                ..QueryOptions::default()
            },
        )
        .await?;
        env = Some(planned.env);
        if !found.broken.is_empty() {
            return Err(Failure::Broken(found.broken));
        }
        ids.extend(found.ids);
    }
    let Some(env) = env else { return Ok((Vec::new(), Vec::new())) };
    let created = record_values(db, &env, &ids, "createdAt", "field").await?;
    let breakdowns_path = paths.breakdowns.clone().unwrap_or_else(|| "breakdowns".into());
    let mut field_values: HashMap<String, IndexMap<String, Value>> = HashMap::new();
    for b in &p.breakdowns {
        let read = p.read(b);
        if let Some(first) = latest_of(src, read) {
            let mut values = record_values(db, &env, &ids, first, &breakdowns_path).await?;
            for (id, source) in latest_sources(db, place, &ids, &created).await? {
                values.insert(id, Value::String(source));
            }
            field_values.insert(b.clone(), values);
            continue;
        }
        let Some(field) = breakdown_field(src, p, b, None) else { continue };
        field_values.insert(b.clone(), record_values(db, &env, &ids, &field, &breakdowns_path).await?);
    }
    let mut sums: Option<IndexMap<String, Value>> = None;
    let mut money = false;
    let mut currency: Option<String> = None;
    if let Some(sum) = src.sum.as_ref().filter(|s| !s.is_empty()) {
        sums = Some(record_values(db, &env, &ids, sum, "field").await?);
        money = env.defs.iter().find(|d| &d.key == sum).is_some_and(|d| d.type_ == "money");
        if money {
            currency = Some(currency_here(reader, std::slice::from_ref(place)).await?);
        }
    }
    let items = ids
        .iter()
        .map(|id| {
            let mut keys = Map::new();
            for b in &p.breakdowns {
                let v = if b == CLIENT_BREAKDOWN { json!(place.sub_account_id) } else { field_values.get(b).and_then(|m| m.get(id)).cloned().unwrap_or(Value::Null) };
                let key = match v {
                    Value::Array(list) => Value::Array(list.iter().map(|x| Value::String(text_of(x))).collect()),
                    Value::Null => Value::Null,
                    other => Value::String(text_of(&other)),
                };
                keys.insert(b.clone(), key);
            }
            let n = match &sums {
                Some(sums) => {
                    let raw = sums.get(id);
                    let n = js_to_number(raw);
                    if n.is_nan() { 0.0 } else { n }
                }
                None => 1.0,
            };
            let micros = money.then(|| js_round(n * MICROS) as i128);
            Item {
                value: if money { n * MICROS } else { n },
                micros,
                currency: currency.clone(),
                keys,
                at: created.get(id).and_then(|v| date_parse(&text_of(v))).unwrap_or(0),
                distinct: Some(id.clone()),
                ..Item::default()
            }
        })
        .collect();
    Ok((items, ids))
}

#[derive(Clone, Debug)]
pub struct FactRow {
    pub sub_account_id: String,
    pub id: String,
    pub value: String,
    pub currency: Option<String>,
    pub contact_id: Option<String>,
    pub dims: Map<String, Value>,
    pub local_day: Option<String>,
}

fn has_value(v: Option<&Value>) -> bool {
    !matches!(v, None | Some(Value::Null)) && v != Some(&Value::String(String::new()))
}

fn fact_matches(dims: &Map<String, Value>, f: &Value) -> bool {
    if let Some(all) = f.get("all").and_then(Value::as_array) {
        return all.iter().all(|g| fact_matches(dims, g));
    }
    if let Some(any) = f.get("any").and_then(Value::as_array) {
        return any.iter().any(|g| fact_matches(dims, g));
    }
    let v = dims.get(field_of_filter(f));
    let has = has_value(v);
    let wanted: Vec<String> = match f.get("value") {
        Some(Value::Array(list)) => list.iter().map(string_of).collect(),
        Some(other) => vec![string_of(other)],
        None => vec!["undefined".into()],
    };
    match op_of_filter(f) {
        "empty" => !has,
        "not_empty" => has,
        "is" => has && v.is_some_and(|v| wanted.contains(&text_of(v))),
        "is_not" => !has || !v.is_some_and(|v| wanted.contains(&text_of(v))),
        _ => false,
    }
}

fn check_fact_filter(def: &OrderedMetricDefinition, filter: Option<&Value>, path: &str) -> Result<(), ToolError> {
    let Some(filter) = filter else { return Ok(()) };
    fn visit(def: &OrderedMetricDefinition, f: &Value, at: &str) -> Result<(), ToolError> {
        if let Some(all) = f.get("all").and_then(Value::as_array) {
            for (i, g) in all.iter().enumerate() {
                visit(def, g, &format!("{at}.all.{i}"))?;
            }
            return Ok(());
        }
        if let Some(any) = f.get("any").and_then(Value::as_array) {
            for (i, g) in any.iter().enumerate() {
                visit(def, g, &format!("{at}.any.{i}"))?;
            }
            return Ok(());
        }
        let field = field_of_filter(f);
        if !def.filters.iter().any(|x| x == field) {
            return Err(invalid(&format!("{at}.field"), format!("{} cannot be filtered by \"{field}\". It allows: {}.", def.name, allowed_list(&def.filters))));
        }
        let op = op_of_filter(f);
        if !["is", "is_not", "empty", "not_empty"].contains(&op) {
            return Err(invalid(&format!("{at}.op"), format!("Filters on {} use is, is_not, empty or not_empty, not \"{op}\".", def.name)));
        }
        Ok(())
    }
    visit(def, filter, path)?;
    check_values(def, Some(filter), path)
}

fn pairs(map: Option<&std::collections::BTreeMap<String, String>>) -> Vec<(String, String)> {
    map.map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default()
}

async fn fill_from_contacts(reader: &Reader, places: &[Place], found: &mut [FactRow], fields: &[(String, String)], latest: &[(String, String)]) -> Result<(), Error> {
    let missing = |r: &FactRow, dim: &str| !has_value(r.dims.get(dim));
    let dims: Vec<&String> = fields.iter().map(|(k, _)| k).chain(latest.iter().map(|(k, _)| k)).collect();
    for place in places {
        let here: Vec<usize> = (0..found.len())
            .filter(|&i| {
                let r = &found[i];
                r.sub_account_id == place.sub_account_id && r.contact_id.is_some() && dims.iter().any(|d| missing(r, d))
            })
            .collect();
        if here.is_empty() {
            continue;
        }
        let visibility = reader.visibility_in(place).await?;
        let env = env_of(reader, place, "contact", &visibility, false).await?;
        let ids: Vec<String> = here.iter().filter_map(|&i| found[i].contact_id.as_ref()).collect::<IndexSet<_>>().into_iter().cloned().collect();
        let mut values: IndexMap<String, IndexMap<String, Value>> = IndexMap::new();
        let wanted: IndexSet<_> = fields.iter().chain(latest).map(|(_, field)| field).collect();
        for field in wanted {
            if !env.hidden.contains(field) {
                values.insert(field.clone(), record_values(&reader.db, &env, &ids, field, "field").await?);
            }
        }
        let sources = if latest.is_empty() {
            IndexMap::new()
        } else {
            let created = record_values(&reader.db, &env, &ids, "createdAt", "field").await?;
            latest_sources(&reader.db, place, &ids, &created).await?
        };
        for i in here {
            let r = &found[i];
            let mut next = r.dims.clone();
            let id = r.contact_id.clone().unwrap_or_default();
            for (dim, field) in fields {
                let v = values.get(field).and_then(|m| m.get(&id));
                if missing(r, dim) {
                    if let Some(v) = v.filter(|v| !v.is_null()) {
                        next.insert(dim.clone(), v.clone());
                    }
                }
            }
            for (dim, field) in latest {
                if !missing(r, dim) || !values.contains_key(field) {
                    continue;
                }
                let v = sources.get(&id).map(|s| Value::String(s.clone())).or_else(|| values.get(field).and_then(|m| m.get(&id)).cloned());
                if let Some(v) = v.filter(|v| !v.is_null()) {
                    next.insert(dim.clone(), v);
                }
            }
            found[i].dims = next;
        }
    }
    Ok(())
}

async fn fill_from_ads(reader: &Reader, places: &[Place], found: &mut Vec<FactRow>, src: &FactSource, dates: &DatesWithin) -> Result<(), Error> {
    for place in places {
        let here: Vec<usize> = (0..found.len()).filter(|&i| found[i].sub_account_id == place.sub_account_id).collect();
        if here.is_empty() {
            continue;
        }
        let payments = (src.fact != "won").then(|| if reader.access.looks_up() { Opportunities::Payments(reader, place) } else { Opportunities::None });
        let sales = Sales { reader, payments, people: matches!(src.measure, Measure::Distinct(_)), days: (dates.first.to_string(), dates.after_last.to_string()) };
        attribute_sales(&reader.db, place, found, here, sales).await?;
    }
    Ok(())
}

pub async fn seen_opportunities(reader: &Reader, place: &Place, ids: Vec<String>) -> Result<HashSet<String>, Error> {
    let visibility = reader.visibility_in(place).await?;
    let env = env_of(reader, place, "opportunity", &visibility, false).await?;
    let narrows = visibility.only_assigned || visibility.record_ids.as_ref().is_some_and(|r| !r.is_empty()) || env.sight.as_ref().is_some_and(|s| s.where_.is_some() || s.none);
    if ids.is_empty() || !narrows {
        let trashed = trashed_among(&reader.db, place, &ids).await?;
        return Ok(ids.into_iter().filter(|id| !trashed.contains(id)).collect());
    }
    Ok(query_records(&reader.db, &env, &visibility, &QueryOptions { ids: Some(ids), ..QueryOptions::default() }).await?.ids.into_iter().collect())
}

enum SeenRecords {
    All,
    Some(HashSet<String>),
}

#[allow(clippy::too_many_arguments)]
async fn fact_records_seen(
    reader: &Reader,
    place: &Place,
    def: &OrderedMetricDefinition,
    record: &FactRecord,
    visibility: &RecordVisibility,
    ids: &[String],
    breakdowns: &[String],
    filter: Option<&Value>,
    paths: &Paths,
) -> Out<SeenRecords> {
    if ids.is_empty() && visibility.hidden_fields.is_empty() {
        return Ok(SeenRecords::Some(HashSet::new()));
    }
    let env = env_of(reader, place, &record.kind, visibility, false).await?;
    if let Some(sum) = &record.sum {
        if env.hidden.contains(sum) {
            return Err(forbidden(&format!("Your Role hides the {sum} field of {}, which {} adds up.", env.spec.words, def.name), None).into());
        }
    }
    let hidden: Vec<String> = record.fields.iter().flatten().filter(|f| env.hidden.contains(*f)).cloned().collect();
    if !hidden.is_empty() {
        let mut allowed: Vec<String> = def.breakdowns.iter().filter(|b| !hidden.contains(b)).cloned().collect();
        for b in breakdowns {
            if hidden.contains(b) {
                allowed.push(CLIENT_BREAKDOWN.into());
                return Err(invalid(paths.breakdowns.as_deref().unwrap_or("breakdowns"), format!("{} cannot be broken down by \"{b}\". It allows: {}.", def.name, allowed_list(&allowed))).into());
            }
        }
        if let Some(named) = filter_fields(filter).into_iter().find(|f| hidden.contains(f)) {
            let filters: Vec<String> = def.filters.iter().filter(|f| !hidden.contains(f)).cloned().collect();
            return Err(invalid(paths.filter.as_deref().unwrap_or("filter"), format!("{} cannot be filtered by \"{named}\". It allows: {}.", def.name, allowed_list(&filters))).into());
        }
    }
    let narrows = visibility.only_assigned
        || visibility.record_ids.as_ref().is_some_and(|r| !r.is_empty())
        || env.sight.as_ref().is_some_and(|s| s.where_.is_some() || s.none);
    if ids.is_empty() {
        return Ok(if narrows { SeenRecords::Some(HashSet::new()) } else { SeenRecords::All });
    }
    if !narrows {
        let trashed = trashed_among(&reader.db, place, ids).await?;
        return Ok(if trashed.is_empty() { SeenRecords::All } else { SeenRecords::Some(ids.iter().filter(|id| !trashed.contains(*id)).cloned().collect()) });
    }
    let unique = ids.iter().collect::<IndexSet<_>>().into_iter().cloned().collect();
    let found = query_records(&reader.db, &env, visibility, &QueryOptions { ids: Some(unique), ..QueryOptions::default() }).await?;
    Ok(SeenRecords::Some(found.ids.into_iter().collect()))
}

struct FactRange {
    from: String,
    day: String,
    values: Vec<Param>,
}

fn can_group_facts(src: &FactSource, p: &Plan<'_>) -> bool {
    if src.record.is_some() || src.contact_fields.is_some() || src.latest.is_some() || src.ads {
        return false;
    }
    if p.breakdowns.iter().any(|b| p.read(b) == "contactId") {
        return false;
    }
    match &src.measure {
        Measure::Sum(sum) => (sum == "value") == (p.def.unit == MetricUnit::Money),
        Measure::Distinct(d) => d == "contact",
        _ => true,
    }
}

fn weekday_text(day: &str) -> String {
    let w = weekday_of(day).unwrap_or(0);
    (if w == 0 { 7 } else { w }).to_string()
}

async fn grouped_facts(db: &Db, src: &FactSource, p: &Plan<'_>, range: &FactRange, dimensions: &[String], by_weekday: bool) -> Result<Vec<Item>, Error> {
    let mut params: Vec<Param> = range.values.clone();
    let mut param = |value: Param| -> String {
        params.push(value);
        format!("${}", params.len())
    };
    let money = p.def.unit == MetricUnit::Money && matches!(src.measure, Measure::Sum(_));
    let fields: Vec<String> = dimensions
        .iter()
        .map(|field| {
            if field == CLIENT_BREAKDOWN {
                "sub_account_id".to_owned()
            } else if field == "contactId" {
                "contact_id".to_owned()
            } else if by_weekday && field == WEEKDAY_BREAKDOWN {
                "NULL".to_owned()
            } else {
                format!("dims -> {}::text", param(text(field)))
            }
        })
        .collect();
    let hits = match &src.measure {
        Measure::Ratio { field, is } => {
            let f = param(text(field));
            let i = param(text(is));
            format!("count(*) FILTER (WHERE dims -> {f}::text = to_jsonb({i}::text))")
        }
        _ => "0".to_owned(),
    };
    let amount = match &src.measure {
        Measure::Sum(field) if !money => {
            let f = param(text(field));
            format!("sum(CASE jsonb_typeof(dims -> {f}::text) WHEN 'number' THEN (dims ->> {f}::text)::numeric ELSE 0 END)")
        }
        Measure::Sum(_) => "sum(CASE WHEN value IN ('NaN', 'Infinity', '-Infinity') THEN 0 ELSE trunc(value) END)".to_owned(),
        _ => "count(*)".to_owned(),
    };
    let condition = match &src.filter_where {
        Some(w) => {
            let (absent, held): (Vec<_>, Vec<_>) = w.iter().partition(|(_, v)| v.is_null());
            let obj: Map<String, Value> = held.into_iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            let gone: String = absent.into_iter().map(|(k, _)| format!(" AND dims -> {}::text IS NULL", param(text(k)))).collect();
            format!(" AND dims @> {}::jsonb{gone}", param(text(stringify(&Value::Object(obj)))))
        }
        None => String::new(),
    };
    let ordered = !p.breakdowns.is_empty();
    let sql = format!(
        "SELECT local_day, dimensions, currency, {amount}::text AS amount, {hits}::text AS hits,
            {} AS contacts
       FROM (SELECT {} AS local_day, {} AS dimensions,
                    {}, value, dims, contact_id{}
               {}{condition}) facts
      GROUP BY local_day, dimensions, currency{}",
        if matches!(src.measure, Measure::Distinct(_)) { "json_agg(DISTINCT contact_id)" } else { "NULL" },
        range.day,
        if fields.is_empty() { "'[]'::jsonb".to_owned() } else { format!("jsonb_build_array({})", fields.join(", ")) },
        if money { "currency" } else { "NULL::text AS currency" },
        if ordered { ", row_number() OVER () AS position" } else { "" },
        range.from,
        if ordered { " ORDER BY min(position)" } else { "" },
    );
    let groups = rows(db, &sql, &params).await?;
    let mut items = Vec::new();
    for group in groups {
        let dimensions_value = group.value("dimensions");
        let mut dims = Map::new();
        for (i, field) in dimensions.iter().enumerate() {
            dims.insert(field.clone(), dimensions_value.get(i).cloned().unwrap_or(Value::Null));
        }
        let local_day = group.str("local_day");
        if by_weekday {
            if let Some(day) = &local_day {
                dims.insert(WEEKDAY_BREAKDOWN.into(), Value::String(weekday_text(day)));
            }
        }
        if let Some(filter) = &p.filter {
            if !fact_matches(&dims, filter) {
                continue;
            }
        }
        let mut keys = Map::new();
        for b in &p.breakdowns {
            let value = dims.get(p.read(b));
            keys.insert(b.clone(), match value {
                None | Some(Value::Null) => Value::Null,
                Some(v) => Value::String(text_of(v)),
            });
        }
        let amount = group.str("amount").unwrap_or_default();
        let contacts = match group.value("contacts") {
            Value::Array(list) => Some(list.iter().map(|v| v.as_str().map(str::to_owned)).collect()),
            _ => None,
        };
        items.push(Item {
            value: madops_base::shared::js::number(&amount),
            micros: money.then(|| micros_of(amount.as_str())),
            hits: group.str("hits").map_or(0.0, |h| madops_base::shared::js::number(&h)),
            contacts,
            currency: group.str("currency"),
            keys,
            day: local_day,
            at: 0,
            distinct: None,
            won_on: vec![],
        });
    }
    Ok(items)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Figure,
    Records,
}

struct FactItems {
    items: Vec<Item>,
    contact_ids: Vec<String>,
    records: Vec<(String, String)>,
}

fn booked_by(r: &FactRow, me: Option<&str>) -> bool {
    me.is_some() && (r.dims.get("userId").and_then(Value::as_str) == me || r.dims.get("userIds").and_then(Value::as_array).is_some_and(|all| all.iter().any(|u| u.as_str() == me)))
}

async fn booking_limits(reader: &Reader, places: &[Place], seen: &IndexMap<String, RecordVisibility>) -> Result<Vec<(Place, Ctx)>, Error> {
    let mut limited = Vec::new();
    for place in places {
        let Some(ctx) = seen.get(&place.sub_account_id).and_then(|v| reader.access.seen_with(v, place)) else { continue };
        if sight_of(&ctx, place, "booking").await?.where_.is_some() {
            limited.push((place.clone(), ctx));
        }
    }
    Ok(limited)
}

#[allow(clippy::too_many_arguments)]
async fn fact_items(reader: &Reader, places: &[Place], src: &FactSource, p: &Plan<'_>, span: Span, zone: &str, paths: &Paths, purpose: Purpose, keys_prefilter: Option<&Value>) -> Out<FactItems> {
    let db = &reader.db;
    let breakdowns_path = paths.breakdowns.as_deref().unwrap_or("breakdowns");
    let filter_path = paths.filter.as_deref().unwrap_or("filter");
    for b in &p.breakdowns {
        if !p.def.breakdowns.contains(b) && b != CLIENT_BREAKDOWN {
            let mut allowed = p.def.breakdowns.clone();
            allowed.push(CLIENT_BREAKDOWN.into());
            return Err(invalid(breakdowns_path, format!("{} cannot be broken down by \"{b}\". It allows: {}.", p.def.name, allowed_list(&allowed))).into());
        }
    }
    check_fact_filter(p.def, p.filter.as_ref(), filter_path)?;
    check_refs(reader, p.def, p.filter.as_ref(), filter_path).await?;
    if src.ads && src.record.is_none() {
        for place in places {
            let env = env_of(reader, place, "opportunity", &reader.visibility_in(place).await?, false).await?;
            if env.hidden.contains("value") {
                return Err(forbidden(&format!("Your Role hides the value field of {}, which {} takes into account.", env.spec.words, p.def.name), None).into());
            }
        }
    }
    let other = p.date_by == TAKES_PLACE;
    let column = if other { "at_other" } else { "at" };
    let from = if src.running { 0 } else { span.from };
    let dates = dates_within(from, span.to, zone);
    let mut dimensions: Vec<String> = p.breakdowns.iter().map(|b| p.read(b).to_owned()).collect();
    dimensions.extend(filter_fields(p.filter.as_ref()));
    dimensions.extend(filter_fields(keys_prefilter));
    let by_weekday = p.def.breakdowns.iter().any(|b| b == WEEKDAY_BREAKDOWN) && dimensions.iter().any(|d| d == WEEKDAY_BREAKDOWN);
    let sub_ids: Vec<String> = places.iter().map(|pl| pl.sub_account_id.clone()).collect();
    let range = FactRange {
        from: format!(
            "FROM metric_facts
     WHERE account_id = $1 AND sub_account_id = ANY ($2::uuid[]) AND metric = $3 AND NOT deleted
       AND (({column} >= $4 AND {column} < $5) OR ($8 AND on_date >= $6::date AND on_date < $7::date))"
        ),
        day: format!("CASE WHEN $10 THEN coalesce(({column} AT TIME ZONE $9)::date, on_date)::text END"),
        values: vec![
            places.first().map_or(Param::Null, |pl| text(&pl.account_id)),
            Param::array(&sub_ids),
            text(&src.fact),
            text(iso_ms(from)),
            text(iso_ms(span.to)),
            text(dates.first.to_string()),
            text(dates.after_last.to_string()),
            text((!other).to_string()),
            text(zone),
            text((p.series || by_weekday).to_string()),
        ],
    };
    let seen = visibilities(reader, places).await?;
    let fields: Vec<String> = dimensions.iter().cloned().collect::<IndexSet<_>>().into_iter().collect();
    let limited = if BOOKING_FACTS.contains(&src.fact.as_str()) { booking_limits(reader, places, &seen).await? } else { Vec::new() };
    if purpose == Purpose::Figure
        && reader.only_contact.is_none()
        && keys_prefilter.is_none()
        && fields.len() <= 100
        && can_group_facts(src, p)
        && limited.is_empty()
        && places.iter().all(|place| seen.get(&place.sub_account_id).is_some_and(|v| !v.only_assigned))
    {
        let items = grouped_facts(db, src, p, &range, &fields, by_weekday).await?;
        return Ok(FactItems { items, contact_ids: vec![], records: vec![] });
    }
    let found_rows = rows(db, &format!("SELECT sub_account_id, id, value::text AS value, currency, contact_id, dims, {} AS local_day {}", range.day, range.from), &range.values).await?;
    let mut found: Vec<FactRow> = found_rows
        .iter()
        .map(|r| FactRow {
            sub_account_id: r.string("sub_account_id"),
            id: r.string("id"),
            value: r.string("value"),
            currency: r.str("currency"),
            contact_id: r.str("contact_id"),
            dims: r.value("dims").as_object().cloned().unwrap_or_default(),
            local_day: r.str("local_day"),
        })
        .collect();
    if let Some(record) = src.record.as_ref().filter(|r| r.kind == "opportunity") {
        if dimensions.iter().any(|d| d == "ownerId") {
            for place in places {
                let facts: Vec<usize> = (0..found.len()).filter(|&i| found[i].sub_account_id == place.sub_account_id).collect();
                if facts.is_empty() {
                    continue;
                }
                let visibility = reader.visibility_in(place).await?;
                let env = env_of(reader, place, &record.kind, &visibility, false).await?;
                let ids: Vec<String> = facts.iter().map(|&i| found[i].id.clone()).collect();
                let owners = record_values(db, &env, &ids, "ownerId", "field").await?;
                for i in facts {
                    let owner = owners.get(&found[i].id).cloned().unwrap_or(Value::Null);
                    found[i].dims.insert("ownerId".into(), owner);
                }
            }
        }
    }
    if src.fact == "sale" && !src.ads {
        for place in places {
            let names = reader.access.may_view("marketing", place).await?;
            own_source(&reader.db, place, &mut found, names).await?;
        }
    }
    if src.contact_fields.is_some() || src.latest.is_some() {
        fill_from_contacts(reader, places, &mut found, &pairs(src.contact_fields.as_ref()), &pairs(src.latest.as_ref())).await?;
    }
    if src.ads {
        fill_from_ads(reader, places, &mut found, src, &dates).await?;
    }
    if by_weekday {
        for r in &mut found {
            if let Some(day) = r.local_day.clone() {
                r.dims.insert(WEEKDAY_BREAKDOWN.into(), Value::String(weekday_text(&day)));
            }
        }
    }
    let mut kept: Vec<FactRow> = found
        .into_iter()
        .filter(|r| {
            src.filter_where.iter().flatten().all(|(k, v)| match (r.dims.get(k), v) {
                (_, Value::Object(_) | Value::Array(_)) => false,
                (Some(have), want) => have == want,
                (None, want) => want.is_null(),
            })
        })
        .collect();
    if src.ads {
        kept.retain(|r| r.dims.contains_key("adCampaignId"));
    }
    let with_contact = |r: &FactRow| -> Map<String, Value> {
        let mut dims = r.dims.clone();
        dims.insert("contactId".into(), r.contact_id.clone().map_or(Value::Null, Value::String));
        dims
    };
    if let Some(filter) = &p.filter {
        kept.retain(|r| fact_matches(&with_contact(r), filter));
    }
    if let Some(filter) = keys_prefilter {
        kept.retain(|r| fact_matches(&with_contact(r), filter));
    }
    let only = reader.only_contact.clone();
    if let Some(only) = &only {
        kept.retain(|r| r.contact_id.as_ref() == Some(only));
    }
    let mut sees_all: HashSet<String> = HashSet::new();
    let mut visible: HashSet<String> = HashSet::new();
    let mut own: HashSet<String> = HashSet::new();
    for place in places {
        let visibility = match seen.get(&place.sub_account_id) {
            Some(v) => v.clone(),
            None => reader.visibility_in(place).await?,
        };
        if let (Some(record), None) = (&src.record, &only) {
            let ids: Vec<String> = kept.iter().filter(|r| r.sub_account_id == place.sub_account_id).map(|r| r.id.clone()).collect();
            let combined = match (keys_prefilter, &p.filter) {
                (Some(k), Some(f)) => Some(json!({ "all": [f, k] })),
                (Some(k), None) => Some(k.clone()),
                (None, f) => f.clone(),
            };
            match fact_records_seen(reader, place, p.def, record, &visibility, &ids, &p.breakdowns, combined.as_ref(), paths).await? {
                SeenRecords::All => {
                    sees_all.insert(place.sub_account_id.clone());
                }
                SeenRecords::Some(ids) => visible.extend(ids),
            }
            continue;
        }
        let site_figure = purpose == Purpose::Figure && src.site_totals && visibility.viewer_id.is_some();
        if !visibility.only_assigned || only.is_some() || site_figure {
            sees_all.insert(place.sub_account_id.clone());
            continue;
        }
        let ids: Vec<String> = kept
            .iter()
            .filter(|r| r.sub_account_id == place.sub_account_id)
            .filter_map(|r| r.contact_id.as_ref())
            .collect::<IndexSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        if ids.is_empty() {
            continue;
        }
        let env = filter_env(db, place, "contact", Sight::Visibility(&visibility), FilterEnvOptions::default()).await?;
        visible.extend(query_records(db, &env, &visibility, &QueryOptions { ids: Some(ids), ..QueryOptions::default() }).await?.ids);
        if BOOKING_FACTS.contains(&src.fact.as_str()) {
            own.extend(kept.iter().filter(|r| r.sub_account_id == place.sub_account_id && booked_by(r, visibility.viewer_id.as_deref())).map(|r| r.id.clone()));
        }
    }
    for (place, ctx) in &limited {
        let calendar = |r: &FactRow| ("calendar".to_owned(), r.dims.get("calendarId").and_then(Value::as_str).unwrap_or("").to_owned());
        let asked: Vec<_> = kept.iter().filter(|r| r.sub_account_id == place.sub_account_id).map(calendar).filter(|(_, id)| !id.is_empty()).collect();
        let hidden = unseen_objects(ctx, Some(place), &asked).await?;
        let me = ctx.visibility.viewer_id.as_deref();
        kept.retain(|r| r.sub_account_id != place.sub_account_id || !hidden.contains(&calendar(r).1) || booked_by(r, me));
    }
    let by_record = src.record.is_some() && only.is_none();
    kept.retain(|r| sees_all.contains(&r.sub_account_id) || own.contains(&r.id) || if by_record { visible.contains(&r.id) } else { r.contact_id.as_ref().is_some_and(|c| visible.contains(c)) });
    if purpose == Purpose::Records {
        kept.retain(|r| !r.dims.contains_key(WON_ON));
        if let (true, Measure::Sum(sum)) = (src.running, &src.measure) {
            let mut here: HashMap<Option<String>, f64> = HashMap::new();
            for r in &kept {
                *here.entry(r.contact_id.clone()).or_default() += js_to_number(r.dims.get(sum));
            }
            kept.retain(|r| here[&r.contact_id] > 0.0);
        }
        let mut records: IndexMap<String, (String, String)> = IndexMap::new();
        let mut contact_ids = IndexSet::new();
        for r in &kept {
            records.insert(format!("{}:{}", r.sub_account_id, r.id), (r.id.clone(), r.sub_account_id.clone()));
            if let Some(c) = &r.contact_id {
                contact_ids.insert(c);
            }
        }
        return Ok(FactItems { items: vec![], contact_ids: contact_ids.into_iter().cloned().collect(), records: records.into_values().collect() });
    }
    let items = kept
        .iter()
        .map(|r| {
            let mut keys = Map::new();
            for b in &p.breakdowns {
                let v = if b == CLIENT_BREAKDOWN { Some(Value::String(r.sub_account_id.clone())) } else { r.dims.get(p.read(b)).cloned() };
                keys.insert(b.clone(), match v {
                    None | Some(Value::Null) => Value::Null,
                    Some(v) => Value::String(text_of(&v)),
                });
            }
            let (value, micros) = match &src.measure {
                Measure::Sum(sum) if sum == "value" => (madops_base::shared::js::number(&r.value), Some(micros_of(r.value.as_str()))),
                Measure::Sum(sum) => (js_to_number(r.dims.get(sum)), None),
                _ => (1.0, None),
            };
            let distinct = match &src.measure {
                Measure::Distinct(d) if d == "contact" => r.contact_id.clone(),
                Measure::Distinct(d) => match r.dims.get(d) {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(text_of(v)),
                },
                _ => Some(r.id.clone()),
            };
            let hits = match &src.measure {
                Measure::Ratio { field, is } if r.dims.get(field).and_then(Value::as_str) == Some(is.as_str()) => 1.0,
                _ => 0.0,
            };
            Item { value, micros, currency: r.currency.clone(), keys, at: 0, day: r.local_day.clone(), distinct, hits, contacts: None, won_on: crate::widgets::strings(r.dims.get(WON_ON)) }
        })
        .collect();
    Ok(FactItems { items, contact_ids: vec![], records: vec![] })
}

fn mode_of(def: &OrderedMetricDefinition) -> Mode {
    if let MetricSource::Facts(src) = &def.source {
        match src.measure {
            Measure::Distinct(_) => return Mode::Distinct,
            Measure::Ratio { .. } => return Mode::Ratio,
            _ => {}
        }
    }
    Mode::Sum
}

async fn sales_waiting(reader: &Reader, places: &[Place], span: Span) -> Result<bool, Error> {
    let Some(first) = places.first() else { return Ok(false) };
    let subs: Vec<String> = places.iter().map(|place| place.sub_account_id.clone()).collect();
    let rows = reader
        .db
        .query(
            "SELECT payments.sales_waiting($1, $2::uuid[], $3::timestamptz, $4::timestamptz) AS waiting",
            &[Param::from(first.account_id.as_str()), Param::array(&subs), Param::from(iso_ms(span.from)), Param::from(iso_ms(span.to))],
        )
        .await?;
    Ok(rows.first().and_then(|row| row.bool("waiting")).unwrap_or(false))
}

async fn items_of(reader: &Reader, def: &OrderedMetricDefinition, ask: &Ask, span: Span, zone: &str, paths: &Paths) -> Out<Items> {
    let p = plan(def, ask)?;
    if reader.only_contact.is_some() && !matches!(def.source, MetricSource::Facts(_)) {
        return Err(forbidden(&format!("{} counts the Sub-account's Records; a Member reads only figures about themselves.", def.name), None).into());
    }
    match &def.source {
        MetricSource::Records(src) => record_figures(reader, &ask.places, src, &p, span, zone, ask.interval, paths).await,
        MetricSource::Facts(src) => {
            if ["sale", "item-sold"].contains(&src.fact.as_str()) && sales_waiting(reader, &ask.places, span).await? {
                return Err(invalid("metric", format!("{} is still counting the payments of these days. Look again in a few minutes.", def.name)).into());
            }
            let found = fact_items(reader, &ask.places, src, &p, span, zone, paths, Purpose::Figure, None).await?;
            Ok(Items { total: found.items.clone(), rows: found.items })
        }
        MetricSource::Formula(_) => Err(Error::other("formulas have no items").into()),
    }
}

fn in_currency(figure: &Figure, currency: &str) -> Figure {
    if figure.currency.as_deref() == Some(currency) {
        return figure.clone();
    }
    let value = figure.by_currency.iter().find(|(_, c)| c == currency).map_or(0.0, |(v, _)| *v);
    Figure { value: Some(value), currency: Some(currency.to_owned()), by_currency: vec![(value, currency.to_owned())] }
}

fn like_for_like(money: bool, now: &Figure, prior: &Answer) -> Option<(Figure, Vec<(String, Figure)>, Option<f64>, &'static str)> {
    if !money {
        let (change, trend) = trend_of(now.value, prior.total.value);
        return Some((prior.total.clone(), prior.series.clone(), change, trend));
    }
    let (Some(_), Some(currency)) = (now.value, now.currency.as_deref()) else { return None };
    let total = in_currency(&prior.total, currency);
    let series = prior.series.iter().map(|(date, f)| (date.clone(), if f.value.is_none() && f.by_currency.is_empty() { f.clone() } else { in_currency(f, currency) })).collect();
    let (change, trend) = trend_of(now.value, total.value);
    Some((total, series, change, trend))
}

fn trend_of(current: Option<f64>, previous: Option<f64>) -> (Option<f64>, &'static str) {
    let c = current.unwrap_or(0.0);
    let p = previous.unwrap_or(0.0);
    let change = if p == 0.0 { None } else { Some((c - p) / p) };
    (change, if c > p { "up" } else if c < p { "down" } else { "flat" })
}

fn combine(op: FormulaOp, a: f64, b: f64) -> Option<f64> {
    match op {
        FormulaOp::Ratio => (b != 0.0).then(|| a / b),
        FormulaOp::Sum => Some(a + b),
        FormulaOp::Difference => Some(a - b),
        FormulaOp::Product => Some(a * b),
    }
}

#[derive(Clone, Copy)]
struct Part2<'a> {
    total: &'a Figure,
    unit: MetricUnit,
}

fn combine_figures(op: FormulaOp, a: Option<Part2<'_>>, b: Option<Part2<'_>>, exact: &mut bool) -> Option<f64> {
    let (Some(a), Some(b)) = (a, b) else { return None };
    let (Some(x), Some(y)) = (a.total.value, b.total.value) else { return None };
    let a_money = a.unit == MetricUnit::Money;
    let b_money = b.unit == MetricUnit::Money;
    let additive = matches!(op, FormulaOp::Sum | FormulaOp::Difference);
    if a_money && b_money && a.total.currency != b.total.currency && !(additive && (x == 0.0 || y == 0.0)) {
        return None;
    }
    if additive && a_money != b_money {
        return None;
    }
    if op == FormulaOp::Product && a_money && b_money {
        return None;
    }
    if additive && a_money && x.fract() == 0.0 && y.fract() == 0.0 && x.is_finite() && y.is_finite() {
        let (xi, yi) = (x as i128, y as i128);
        let result = as_number(if op == FormulaOp::Sum { xi + yi } else { xi - yi });
        if !result.exact {
            *exact = false;
        }
        return result.amount_micros.as_f64();
    }
    if op == FormulaOp::Ratio && b_money && !a_money {
        return combine(op, x * MICROS, y).map(round);
    }
    combine(op, x, y).map(round)
}

fn formula_currency(a: Option<Part2<'_>>, b: Option<Part2<'_>>) -> String {
    if let (Some(a), Some(b)) = (a, b) {
        if a.unit == MetricUnit::Money && a.total.value == Some(0.0) && b.unit == MetricUnit::Money {
            if let Some(c) = &b.total.currency {
                return c.clone();
            }
        }
    }
    a.and_then(|a| a.total.currency.clone()).or_else(|| b.and_then(|b| b.total.currency.clone())).unwrap_or_else(|| DEFAULT_CURRENCY.into())
}

#[derive(Clone, Debug)]
pub struct Answer {
    pub metric: String,
    pub period: Span,
    pub time_zone: String,
    pub date_by: Option<String>,
    pub unit: MetricUnit,
    pub gaps: Vec<Value>,
    pub exact: bool,
    pub total: Figure,
    pub rows: Vec<(Map<String, Value>, Figure)>,
    pub series: Vec<(String, Figure)>,
}

impl Answer {
    fn fields(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("metric".into(), json!(self.metric));
        out.insert("period".into(), iso_span(self.period));
        out.insert("timeZone".into(), json!(self.time_zone));
        out.insert("dateBy".into(), json!(self.date_by));
        out.insert("unit".into(), json!(unit_name(self.unit)));
        out.insert("gaps".into(), Value::Array(self.gaps.clone()));
        out.insert("exact".into(), json!(self.exact));
        out.insert("total".into(), self.total.to_json());
        out.insert(
            "rows".into(),
            Value::Array(
                self.rows
                    .iter()
                    .map(|(key, f)| {
                        let mut r = Map::new();
                        r.insert("key".into(), Value::Object(key.clone()));
                        f.fields(&mut r);
                        Value::Object(r)
                    })
                    .collect(),
            ),
        );
        out.insert("series".into(), series_json(&self.series));
        out
    }
}

fn series_json(series: &[(String, Figure)]) -> Value {
    Value::Array(
        series
            .iter()
            .map(|(date, f)| {
                let mut r = Map::new();
                r.insert("date".into(), json!(date));
                f.fields(&mut r);
                Value::Object(r)
            })
            .collect(),
    )
}

fn sort_by_value<T>(rows: &mut [T], value: impl Fn(&T) -> Option<f64>) {
    rows.sort_by(|p, q| {
        let d = value(q).unwrap_or(0.0) - value(p).unwrap_or(0.0);
        d.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
    });
}

#[allow(clippy::too_many_arguments)]
fn formula_rows(op: FormulaOp, names: &[String], unit: MetricUnit, a: Option<&Answer>, b: Option<&Answer>, scaled: &dyn Fn(Option<f64>) -> Option<f64>, exact: &mut bool) -> Vec<(Map<String, Value>, Figure)> {
    let key_of = |k: &Map<String, Value>| stringify(&Value::Array(names.iter().map(|n| k.get(n).cloned().unwrap_or(Value::Null)).collect()));
    let ra: IndexMap<String, &(Map<String, Value>, Figure)> = a.map(|a| a.rows.iter().map(|r| (key_of(&r.0), r)).collect()).unwrap_or_default();
    let rb: IndexMap<String, &(Map<String, Value>, Figure)> = b.map(|b| b.rows.iter().map(|r| (key_of(&r.0), r)).collect()).unwrap_or_default();
    let mut ids: IndexSet<&String> = ra.keys().collect();
    ids.extend(rb.keys());
    let mut out = Vec::new();
    for id in ids {
        let x = ra.get(id);
        let y = rb.get(id);
        let (Some(a), Some(b)) = (a, b) else { continue };
        let Some(key) = x.or(y).map(|r| r.0.clone()) else { continue };
        let fa = x.map(|r| r.1.clone()).unwrap_or_else(|| Figure { value: Some(0.0), currency: if a.unit == MetricUnit::Money { y.and_then(|r| r.1.currency.clone()) } else { None }, by_currency: vec![] });
        let fb = y.map(|r| r.1.clone()).unwrap_or_else(|| Figure { value: Some(0.0), currency: if b.unit == MetricUnit::Money { x.and_then(|r| r.1.currency.clone()) } else { None }, by_currency: vec![] });
        let pa = Part2 { total: &fa, unit: a.unit };
        let pb = Part2 { total: &fb, unit: b.unit };
        let value = scaled(combine_figures(op, Some(pa), Some(pb), exact));
        let currency = (unit == MetricUnit::Money && value.is_some()).then(|| formula_currency(Some(pa), Some(pb)));
        out.push((key, Figure { value, currency, by_currency: vec![] }));
    }
    sort_by_value(&mut out, |r| r.1.value);
    out
}

fn answer<'a>(reader: &'a Reader, def: &'a OrderedMetricDefinition, ask: &'a Ask, span: Span, zone: &'a str, paths: &'a Paths, depth: u32) -> futures::future::BoxFuture<'a, Out<Answer>> {
    Box::pin(async move {
        let mut exact = def.exact;
        let mut base = Answer {
            metric: def.key.clone(),
            period: span,
            time_zone: zone.to_owned(),
            date_by: Some(day_of(def, ask)),
            unit: def.unit,
            gaps: vec![],
            exact: def.exact,
            total: Figure::default(),
            rows: vec![],
            series: vec![],
        };
        if let MetricSource::Formula(formula) = &def.source {
            let op = formula.op;
            let scale = formula.scale.unwrap_or(1.0);
            let scaled = move |v: Option<f64>| -> Option<f64> {
                match v {
                    Some(v) if scale != 1.0 => Some(round(v * scale)),
                    other => other,
                }
            };
            let metric_path = paths.metric.as_deref().unwrap_or("metric");
            let breakdowns_path = paths.breakdowns.as_deref().unwrap_or("breakdowns");
            if depth > 4 {
                return Err(invalid(metric_path, format!("{} refers to itself through other Metrics.", def.name)).into());
            }
            let names = ask.breakdowns.clone().unwrap_or_default();
            let other = names.iter().find(|n| !def.breakdowns.contains(n));
            if !names.is_empty() && def.breakdowns.is_empty() {
                return Err(invalid(breakdowns_path, format!("{} cannot be broken down. It allows: none.", def.name)).into());
            }
            if let Some(other) = other {
                return Err(invalid(breakdowns_path, format!("{} cannot be broken down by \"{other}\". It allows: {}.", def.name, allowed_list(&def.breakdowns))).into());
            }
            let Some(place) = ask.places.first() else { return Err(not_found().into()) };
            let mut parts: Vec<Answer> = Vec::new();
            for key in &formula.metrics {
                let (inner, _) = resolve_metric(reader, place, key, metric_path).await?;
                let inner_ask = Ask { metric: key.clone(), breakdowns: Some(names.clone()), date_by: ask.date_by.clone().filter(|day| counts_on(&inner, day)), model: None, ..ask.clone() };
                parts.push(answer(reader, &inner, &inner_ask, span, zone, paths, depth + 1).await?);
            }
            let a = parts.first();
            let b = parts.get(1);
            if parts.iter().any(|part| !part.exact) {
                exact = false;
            }
            let mut seen: HashSet<String> = HashSet::new();
            base.gaps = parts.iter().flat_map(|part| part.gaps.iter()).filter(|g| seen.insert(stringify(g))).cloned().collect();
            let pa = a.map(|a| Part2 { total: &a.total, unit: a.unit });
            let pb = b.map(|b| Part2 { total: &b.total, unit: b.unit });
            let value = scaled(combine_figures(op, pa, pb, &mut exact));
            let currency = (def.unit == MetricUnit::Money && value.is_some()).then(|| formula_currency(pa, pb));
            let mut series = Vec::new();
            if let Some(a) = a {
                for (i, (date, s)) in a.series.iter().enumerate() {
                    let other = b.and_then(|b| b.series.get(i));
                    let pa = Some(Part2 { total: s, unit: a.unit });
                    let pb = match (b, other) {
                        (Some(b), Some((_, o))) => Some(Part2 { total: o, unit: b.unit }),
                        _ => None,
                    };
                    let at = scaled(combine_figures(op, pa, pb, &mut exact));
                    let currency = (def.unit == MetricUnit::Money && at.is_some()).then(|| formula_currency(pa, pb));
                    series.push((date.clone(), Figure { value: at, currency, by_currency: vec![] }));
                }
            }
            let rows = if names.is_empty() { vec![] } else { formula_rows(op, &names, def.unit, a, b, &scaled, &mut exact) };
            let days: IndexSet<_> = parts.iter().map(|part| &part.date_by).collect();
            base.date_by = days.iter().find(|day| ***day == ask.date_by || days.len() == 1).copied().cloned().flatten();
            base.exact = exact;
            base.total = Figure { value, currency, by_currency: vec![] };
            base.rows = rows;
            base.series = series;
            return Ok(base);
        }
        let mut items = items_of(reader, def, ask, span, zone, paths).await?;
        items.rows.retain(|item| item.won_on.is_empty());
        let mode = mode_of(def);
        let money = def.unit == MetricUnit::Money;
        let here = if money { currency_here(reader, &ask.places).await? } else { DEFAULT_CURRENCY.to_owned() };
        let all: Vec<&Item> = items.total.iter().filter(|item| item.won_on.is_empty()).collect();
        let total = figure_of(&all, mode, money, &here, &mut exact);
        let mut result_rows: Vec<(Map<String, Value>, Figure)> = Vec::new();
        let names = ask.breakdowns.clone().unwrap_or_default();
        if !names.is_empty() {
            for (key, group) in groups_of(&items.rows, &names) {
                result_rows.push((key, figure_of(&group, mode, money, &here, &mut exact)));
            }
            sort_by_value(&mut result_rows, |r| r.1.value);
        }
        let mut series = Vec::new();
        if let Some(interval) = ask.interval {
            let mut by_bucket: HashMap<String, Vec<&Item>> = HashMap::new();
            for item in &items.total {
                let day = item.day.clone().unwrap_or_else(|| date_of(item.at, zone).to_string());
                let bucket = bucket_of(&day, interval).to_string();
                if !item.won_on.iter().any(|won| bucket_of(won, interval).to_string() == bucket) {
                    by_bucket.entry(bucket).or_default().push(item);
                }
            }
            for date in buckets(span, zone, interval) {
                let date = date.to_string();
                let group = if matches!(&def.source, MetricSource::Facts(src) if src.running) {
                    by_bucket.iter().filter(|(day, _)| **day <= date).flat_map(|(_, items)| items).copied().collect()
                } else {
                    by_bucket.get(&date).cloned().unwrap_or_default()
                };
                series.push((date, figure_of(&group, mode, money, &here, &mut exact)));
            }
        }
        base.gaps = gaps_of(reader, def, ask, span, zone).await?;
        base.exact = exact;
        base.total = total;
        base.rows = result_rows;
        base.series = series;
        Ok(base)
    })
}

async fn gaps_of(reader: &Reader, def: &OrderedMetricDefinition, ask: &Ask, span: Span, zone: &str) -> Result<Vec<Value>, Error> {
    let (Some(source), MetricSource::Facts(facts), true, [place]) = (&def.gaps, &def.source, reader.access.looks_up(), ask.places.as_slice()) else {
        return Ok(vec![]);
    };
    let listed = reader.access.lookup(&source.tool, Value::Object(source.input.clone()), None).await?;
    let Some(data) = listed.data() else { return Ok(vec![]) };
    let mut stopped = (source.stopped)(data, reader.language(&ask.places).await?);
    if stopped.is_empty() {
        return Ok(vec![]);
    }
    if let Some(filter) = &ask.filter {
        let fields: Vec<String> = def.filters.iter().chain(std::iter::once(&source.field)).cloned().collect::<IndexSet<_>>().into_iter().collect();
        let kinds = rows(
            &reader.db,
            "SELECT DISTINCT (SELECT jsonb_object_agg(k, dims -> k) FROM unnest($4::text[]) k) AS d FROM metric_facts
        WHERE sub_account_id = $1 AND account_id = $2 AND metric = $3 AND NOT deleted",
            &[text(&place.sub_account_id), text(&place.account_id), text(&facts.fact), Param::array(&fields)],
        )
        .await?;
        let in_scope: HashSet<String> = kinds
            .iter()
            .filter_map(|k| {
                let d = k.value("d").as_object().cloned().unwrap_or_default();
                fact_matches(&d, filter).then(|| text_of(d.get(&source.field).unwrap_or(&Value::String(String::new()))))
            })
            .collect();
        stopped.retain(|a| in_scope.contains(&a.id));
    }
    let first = date_of(span.from, zone).to_string();
    let to = date_of(span.to - 1, zone).to_string();
    let today = date_of(reader.now, zone).to_string();
    let end = if to <= today { to } else { today };
    let mut out = Vec::new();
    for a in stopped {
        let since = match &a.since {
            None => first.clone(),
            Some(s) => date_parse(s).map_or_else(|| "Invalid Date".to_owned(), |at| date_of(at, zone).to_string()),
        };
        let from = if since > first { since } else { first.clone() };
        if from <= end {
            out.push(json!({ "from": from, "to": end, "reason": a.reason }));
        }
    }
    Ok(out)
}

pub async fn zone_of(reader: &Reader, places: &[Place], given: Option<&str>) -> Result<String, Error> {
    if let Some(zone) = given {
        return Ok(zone.to_owned());
    }
    let Some(first) = places.first() else { return Err(not_found().into()) };
    let one = places.len() == 1;
    let key = format!("zone|{}", if one { &first.sub_account_id } else { &first.account_id });
    if let Some(Memo::Zone(zone)) = reader.memo(&key).as_deref() {
        return Ok(zone.clone());
    }
    let zone = if one { place_zone(&reader.db, first).await? } else { account_zone(&reader.db, &first.account_id).await? };
    reader.keep(&key, Memo::Zone(zone.clone()));
    Ok(zone)
}

pub async fn run_query(reader: &Reader, ask: &Ask) -> Out<Value> {
    let Some(place) = ask.places.first() else { return Err(not_found().into()) };
    let key = if ask.saved { Some(format!("figure|{}", ask.key())) } else { None };
    if let Some(key) = &key {
        if let Some(memo) = reader.memo(key) {
            if let Memo::Figure(found) = &*memo {
                return Ok(found.clone());
            }
        }
    }
    let (def, _) = resolve_metric(reader, place, &ask.metric, reader.paths.metric.as_deref().unwrap_or("metric")).await?;
    let mut found = run_definition(reader, &def, ask).await?;
    if reader.names {
        name_rows(reader, &ask.places, &def, &mut found).await?;
    }
    if let Some(key) = &key {
        reader.keep(key, Memo::Figure(found.clone()));
    }
    Ok(found)
}

fn modules_of<'a>(reader: &'a Reader, def: &'a OrderedMetricDefinition, place: Option<&'a Place>, catalog: Option<&'a Registry>, seen: &'a mut HashSet<String>) -> futures::future::BoxFuture<'a, Result<IndexSet<String>, Error>> {
    Box::pin(async move {
        let mut out: IndexSet<String> = IndexSet::new();
        out.insert(def.module.clone());
        out.extend(def.views.iter().flatten().cloned());
        if let (MetricSource::Records(src), Some(place)) = (&def.source, place) {
            out.insert(resolve_kind(&reader.db, place, &src.kind).await?.module.clone());
        }
        let MetricSource::Formula(formula) = &def.source else { return Ok(out) };
        if seen.contains(&def.key) {
            return Ok(out);
        }
        seen.insert(def.key.clone());
        for key in &formula.metrics {
            let mut inner = reader.registry.get(key).cloned();
            if inner.is_none() && place.is_some() && custom_id(key).is_some() {
                inner = match catalog {
                    Some(catalog) => catalog.get(&key.to_lowercase()).cloned(),
                    None => resolve_metric(reader, place.unwrap_or(&Place::new("", "")), key, "metric").await.ok().map(|(d, _)| d),
                };
            }
            if let Some(inner) = inner {
                let found = modules_of(reader, &inner, place, catalog, seen).await?;
                out.extend(found);
            }
        }
        Ok(out)
    })
}

async fn unviewable(reader: &Reader, def: &OrderedMetricDefinition, module: &str, place: &Place) -> Result<Error, Error> {
    let off = reader.visibility_in(place).await?.modules_off.is_some_and(|off| off.iter().any(|m| m == module));
    let reason = if off {
        format!("{} is switched off in this Sub-account, so {} has no figures.", module_in_words(module), def.name)
    } else {
        format!("Your Role does not allow you to {}, whose figures {} reads.", right_in_words(module, "view"), def.name)
    };
    Ok(forbidden(&reason, None).into())
}

async fn require_views(reader: &Reader, def: &OrderedMetricDefinition, places: &[Place], catalog: Option<&Registry>) -> Result<(), Error> {
    let mut seen = HashSet::new();
    for module in modules_of(reader, def, places.first(), catalog, &mut seen).await? {
        let key = format!("views|{module}|{}", canonical_json(&Value::Array(places.iter().map(|p| json!([p.account_id, p.sub_account_id])).collect())));
        let allowed = match reader.memo(&key).as_deref() {
            Some(Memo::Views(set)) => Some(set.clone()),
            _ => match reader.access.may_view_in(&module, places).await {
                Some(found) => {
                    let found = found?;
                    reader.keep(&key, Memo::Views(found.clone()));
                    Some(found)
                }
                None => None,
            },
        };
        if let Some(allowed) = allowed {
            if let Some(place) = places.iter().find(|place| !allowed.contains(&place.sub_account_id)) {
                return Err(unviewable(reader, def, &module, place).await?);
            }
            continue;
        }
        for place in places {
            if !reader.access.may_view(&module, place).await? {
                return Err(unviewable(reader, def, &module, place).await?);
            }
        }
    }
    Ok(())
}

#[derive(Default)]
pub struct FigureReads {
    pub fields: IndexMap<String, IndexSet<String>>,
    pub views: IndexSet<String>,
    pub metrics: IndexSet<String>,
}

pub fn figure_reads<'a>(reader: &'a Reader, place: &'a Place, def: &'a OrderedMetricDefinition, filter: Option<&'a Value>, into: &'a mut FigureReads, seen: &'a mut HashSet<String>) -> futures::future::BoxFuture<'a, Result<(), Error>> {
    Box::pin(async move {
        into.metrics.insert(def.key.clone());
        let mut walked = HashSet::new();
        for module in modules_of(reader, def, Some(place), None, &mut walked).await? {
            into.views.insert(module);
        }
        fn add(into: &mut FigureReads, kind: &str, field: &str) {
            into.fields.entry(kind.to_owned()).or_default().insert(field.to_owned());
        }
        match &def.source {
            MetricSource::Records(src) => {
                if let Some(sum) = &src.sum {
                    add(into, &src.kind, sum);
                }
                if let Some(day) = def.date_by.iter().find(|day| *day != ADDED) {
                    add(into, &src.kind, day);
                }
                let mut fields = filter_fields(src.filter.as_ref());
                fields.extend(filter_fields(filter));
                for field in fields {
                    let read = alias_of(src, &field).or_else(|| latest_of(src, &field)).cloned().unwrap_or(field);
                    add(into, &src.kind, &read);
                }
                Ok(())
            }
            MetricSource::Facts(src) => {
                if let Some(record) = &src.record {
                    if let Some(sum) = &record.sum {
                        add(into, &record.kind, sum);
                    }
                    for field in filter_fields(filter) {
                        if record.fields.iter().flatten().any(|f| f == &field) {
                            add(into, &record.kind, &field);
                        }
                    }
                } else if src.ads {
                    add(into, "opportunity", "value");
                }
                if src.fact == "sale" && !src.ads && filter_fields(filter).iter().any(|f| f == "utmCampaign") && reader.access.may_view("marketing", place).await? {
                    into.views.insert("marketing".to_owned());
                }
                let reads: Vec<String> = filter_fields(filter)
                    .into_iter()
                    .filter_map(|field| src.contact_fields.as_ref().and_then(|m| m.get(&field)).or_else(|| src.latest.as_ref().and_then(|m| m.get(&field))).cloned())
                    .collect();
                if reads.is_empty() {
                    return Ok(());
                }
                let defs = load_fields(&reader.db, place, Some("contact"), LoadFields::default()).await?;
                let hidden = hidden_keys(&defs, &reader.visibility_in(place).await?);
                for read in reads {
                    if !hidden.contains(&read) {
                        add(into, "contact", &read);
                    }
                }
                Ok(())
            }
            MetricSource::Formula(formula) => {
                if seen.contains(&def.key) {
                    return Ok(());
                }
                seen.insert(def.key.clone());
                for key in &formula.metrics {
                    let inner = match reader.registry.get(key) {
                        Some(d) => Some(d.clone()),
                        None if custom_id(key).is_some() => Some(resolve_metric(reader, place, key, "metric").await?.0),
                        None => None,
                    };
                    if let Some(inner) = inner {
                        figure_reads(reader, place, &inner, filter, into, seen).await?;
                    }
                }
                Ok(())
            }
        }
    })
}

pub async fn views_metric(reader: &Reader, def: &OrderedMetricDefinition, places: &[Place], catalog: Option<&Registry>) -> Result<bool, Error> {
    match require_views(reader, def, places, catalog).await {
        Ok(()) => Ok(true),
        Err(Error::Tool(e)) if e.code == ErrorCode::Forbidden => Ok(false),
        Err(e) => Err(e),
    }
}

async fn visibilities(reader: &Reader, places: &[Place]) -> Result<IndexMap<String, RecordVisibility>, Error> {
    if let Some(found) = reader.access.visibility_across(places).await {
        return found;
    }
    let mut out = IndexMap::new();
    for place in places {
        out.insert(place.sub_account_id.clone(), reader.visibility_in(place).await?);
    }
    Ok(out)
}

fn sees_every(visibility: &RecordVisibility, module: &str) -> bool {
    !visibility.only_assigned && visibility.record_ids.as_ref().is_none_or(Vec::is_empty) && !visibility.modules_off.as_ref().is_some_and(|m| m.iter().any(|x| x == module))
}

pub async fn run_definition(reader: &Reader, def: &OrderedMetricDefinition, ask: &Ask) -> Out<Value> {
    require_views(reader, def, &ask.places, None).await?;
    let paths = reader.paths.clone();
    let zone = zone_of(reader, &ask.places, ask.time_zone.as_deref()).await?;
    let span = resolve_period(&ask.period, &zone, reader.now, paths.period.as_deref().unwrap_or("period"))?;
    if !matches!(def.source, MetricSource::Formula(_)) {
        check_values(def, ask.filter.as_ref(), paths.filter.as_deref().unwrap_or("filter"))?;
    }
    let current = answer(reader, def, ask, span, &zone, &paths, 0).await?;
    let mut out = current.fields();
    if let Some((note, date)) = note_of(def) {
        out.insert("note".into(), json!(say(reader.language(&ask.places).await?, note, &[("date", date)])));
    }
    if let MetricSource::Records(RecordSource { dated: Some(date), .. }) = &def.source {
        out.insert("dateName".into(), json!(date));
    }
    let Some(compare) = &ask.compare else {
        out.insert("previous".into(), Value::Null);
        return Ok(Value::Object(out));
    };
    let before = previous_of(span, compare, &zone);
    let prior_ask = Ask { breakdowns: Some(vec![]), ..ask.clone() };
    let prior = answer(reader, def, &prior_ask, before, &zone, &paths, 0).await?;
    out.insert("exact".into(), json!(current.exact && prior.exact));
    let Some((prior_total, prior_series, change, trend)) = like_for_like(def.unit == MetricUnit::Money, &current.total, &prior) else {
        out.insert("previous".into(), Value::Null);
        return Ok(Value::Object(out));
    };
    out.insert(
        "previous".into(),
        json!({
            "compare": compare,
            "period": iso_span(before),
            "total": prior_total.to_json(),
            "series": series_json(&prior_series),
            "change": change.map_or(Value::Null, number_value),
            "trend": trend,
        }),
    );
    Ok(Value::Object(out))
}

pub struct Page {
    pub offset: usize,
    pub limit: usize,
}

pub async fn records_behind(reader: &Reader, def: &OrderedMetricDefinition, ask: &Ask, key: Option<&Map<String, Value>>, page: Page) -> Out<Value> {
    require_views(reader, def, &ask.places, None).await?;
    let paths = reader.paths.clone();
    let zone = zone_of(reader, &ask.places, ask.time_zone.as_deref()).await?;
    let span = resolve_period(&ask.period, &zone, reader.now, paths.period.as_deref().unwrap_or("period"))?;
    let key_names: Vec<String> = key.map(|k| k.keys().cloned().collect()).unwrap_or_default();
    let plan_ask = Ask { breakdowns: Some(key_names), ..ask.clone() };
    let p = plan(def, &plan_ask)?;
    let figure_field = |field: &str| match &def.source {
        MetricSource::Records(src) => is_figure(kind_spec(&src.kind).map(|s| s.as_ref()), p.reads.get(field).map_or(field, String::as_str)),
        _ => false,
    };
    let mut figure_key = Map::new();
    let mut filtered: Vec<Value> = Vec::new();
    for (field, value) in key.into_iter().flatten() {
        let read = p.reads.get(field).cloned().unwrap_or_else(|| field.clone());
        if figure_field(field) {
            if !def.breakdowns.contains(field) {
                let mut allowed = def.breakdowns.clone();
                allowed.push(CLIENT_BREAKDOWN.into());
                return Err(invalid(paths.breakdowns.as_deref().unwrap_or("key"), format!("{} cannot be broken down by \"{field}\". It allows: {}.", def.name, allowed_list(&allowed))).into());
            }
            figure_key.insert(read, value.clone());
        } else if value.is_null() {
            filtered.push(json!({ "field": read, "op": "empty" }));
        } else {
            filtered.push(json!({ "field": read, "op": "is", "value": value }));
        }
    }
    let key_filter = (key.is_some() && !filtered.is_empty()).then(|| json!({ "all": filtered }));
    let mut found: Vec<(String, String, String)> = Vec::new();
    let bare = Plan { breakdowns: vec![], ..p.clone() };
    match &def.source {
        MetricSource::Records(src) => {
            for place in &ask.places {
                let (_, ids) = record_items(reader, place, src, &bare, span, &zone, &paths, key_filter.as_ref(), (!figure_key.is_empty()).then_some(&figure_key)).await?;
                for id in ids {
                    found.push((src.kind.clone(), id, place.sub_account_id.clone()));
                }
            }
        }
        MetricSource::Facts(src) => {
            let items = fact_items(reader, &ask.places, src, &bare, span, &zone, &paths, Purpose::Records, key_filter.as_ref()).await?;
            if let (Some(record), None) = (&src.record, &reader.only_contact) {
                for (id, sub) in items.records {
                    found.push((record.kind.clone(), id, sub));
                }
            } else if reader.only_contact.is_some() {
                let sub = ask.places.first().map(|p| p.sub_account_id.clone()).unwrap_or_default();
                for id in items.contact_ids {
                    found.push(("contact".into(), id, sub.clone()));
                }
            } else {
                let mut seen_in: IndexMap<String, String> = IndexMap::new();
                for place in &ask.places {
                    let left: Vec<String> = items.contact_ids.iter().filter(|id| !seen_in.contains_key(*id)).cloned().collect();
                    if left.is_empty() {
                        break;
                    }
                    let visibility = reader.visibility_in(place).await?;
                    let env = env_of(reader, place, "contact", &visibility, false).await?;
                    for id in query_records(&reader.db, &env, &visibility, &QueryOptions { ids: Some(left), ..QueryOptions::default() }).await?.ids {
                        seen_in.insert(id, place.sub_account_id.clone());
                    }
                }
                for id in &items.contact_ids {
                    if let Some(sub) = seen_in.get(id) {
                        found.push(("contact".into(), id.clone(), sub.clone()));
                    }
                }
            }
        }
        MetricSource::Formula(_) => {}
    }
    let end = (page.offset + page.limit).min(found.len());
    let slice: Vec<&(String, String, String)> = if page.offset < found.len() { found[page.offset..end].iter().collect() } else { vec![] };
    let mut names: HashMap<String, String> = HashMap::new();
    for place in &ask.places {
        let mine: Vec<String> = slice.iter().filter(|f| f.2 == place.sub_account_id).map(|f| f.1.clone()).collect();
        if mine.is_empty() {
            continue;
        }
        let visibility = reader.visibility_in(place).await?;
        names.extend(match reader.access.seen_with(&visibility, place) {
            Some(ctx) => names_shown(&ctx, place, &mine).await?,
            None => record_names(&reader.db, &place.sub_account_id, &mine, Some(&visibility)).await?,
        });
    }
    let records: Vec<Value> = slice.iter().map(|f| json!({ "kind": f.0, "id": f.1, "name": names.get(&f.1).cloned().unwrap_or_default() })).collect();
    Ok(json!({ "records": records, "count": found.len() }))
}

pub async fn column_values(reader: &Reader, place: &Place, kind: &str, ids: &[String], columns: &[String]) -> Result<(Vec<String>, Vec<IndexMap<String, Value>>), Error> {
    let visibility = reader.visibility_in(place).await?;
    let env = match reader.access.seen_with(&visibility, place) {
        Some(ctx) => filter_env(&reader.db, place, kind, Sight::Context(&ctx), FilterEnvOptions::default()).await?,
        None => filter_env(&reader.db, place, kind, Sight::Visibility(&visibility), FilterEnvOptions::default()).await?,
    };
    let shown: Vec<String> = columns.iter().filter(|c| !env.hidden.contains(*c)).cloned().collect();
    let mut values = Vec::new();
    for c in &shown {
        let mut found = record_values(&reader.db, &env, ids, c, "columns").await.unwrap_or_default();
        if let (true, Some(table)) = (env.spec.money_columns.contains(c), &env.table) {
            let sql = format!("SELECT id, currency FROM {table} WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])");
            for row in rows(&reader.db, &sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(ids)]).await? {
                if let Some(amount) = found.get_mut(&row.string("id")).filter(|v| !v.is_null()) {
                    *amount = json!(written_micros(micros_of(&*amount) as i64, &row.string("currency")));
                }
            }
        }
        values.push(found);
    }
    Ok((shown, values))
}
