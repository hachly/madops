// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use base64::Engine;
use madops_base::collate::locale_compare;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::{JsonObject, stringify};
use madops_base::params;
use madops_base::record::{
    ColumnTargets, FileOwner, IMPORT_LINE_VERSION, IMPORT_OUTCOME, IMPORT_STATUS, IMPORT_UNDONE_SQL, MappedColumn, Place, PlaceMoneyText, RecordUndoTarget, RejectedFile, RejectedRow, RowResult, acting_user,
    add_rejected_file, import_counts, import_file_owner, import_line_target, mapped_columns, nothing_imported, place_money_text, read_import_file, row_cells, slug,
};
use madops_base::shared::html_text::plain_text;
use madops_base::shared::js::trim;
use madops_base::tool::{ActionClass, RoleAction, Tool, ToolNeed, handler};
use madops_base::z::{self, Schema};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::common::{catalogue_copy, db_of, invalid, not_found, pay_tool, place_of, sql_one, sql_rows};
use crate::deps::deps;
use crate::money::{format, is_whole_minor};
use crate::schemas::{EXAMPLE_ID, id};
use crate::tools::catalogue::{add_product, change_product, handle_taken};
use crate::util::{arr, get, n, num, st};

pub const PRODUCT_IMPORT: &str = "product-import";
const TABLE: &str = "payments.product_imports";

pub fn product_import_owner() -> Arc<dyn FileOwner> {
    import_file_owner(TABLE)
}

pub fn product_import_undo_target() -> Arc<dyn RecordUndoTarget> {
    import_line_target(TABLE)
}

const STANDARD: [&str; 22] = [
    "name",
    "description",
    "sku",
    "price",
    "currency",
    "interval",
    "every",
    "option",
    "optionName",
    "stock",
    "stockCounted",
    "imageUrl",
    "collection",
    "taxCode",
    "seoTitle",
    "seoDescription",
    "handle",
    "allowBackorders",
    "forSale",
    "ships",
    "weightGrams",
    "giftCard",
];

fn import_job() -> Schema {
    let mut shape = vec![("id", id()), ("status", IMPORT_STATUS.clone())];
    shape.extend(import_counts());
    shape.push(("rejectedFileId", id().nullable()));
    shape.push(("undone", z::boolean()));
    shape.push((
        "results",
        z::array(z::object([("row", z::number().int()), ("outcome", IMPORT_OUTCOME.clone()), ("productId", id().nullable()), ("reason", z::string().nullable())])).optional(),
    ));
    z::object(shape)
}

fn interval_of(word: &str) -> Option<Option<&'static str>> {
    Some(match word {
        "" | "one-time" | "one time" | "once" => None,
        "day" | "daily" => Some("day"),
        "week" | "weekly" => Some("week"),
        "month" | "monthly" => Some("month"),
        "year" | "yearly" | "annual" | "annually" => Some("year"),
        _ => return None,
    })
}

const YES: [&str; 6] = ["yes", "y", "true", "1", "continue", "active"];
const NO: [&str; 7] = ["no", "n", "false", "0", "deny", "draft", "archived"];
const NO_OPTIONS: &str = "Default Title";

static HANDLE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z0-9]+(-[a-z0-9]+)*$").expect("handle pattern"));
static STOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]{1,9}$").expect("stock pattern"));
static OVERSOLD: LazyLock<Regex> = LazyLock::new(|| Regex::new("^-[0-9]{1,9}$").expect("oversold pattern"));
static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)</?(a|b|br|div|em|h[1-6]|i|img|li|meta|ol|p|span|strong|table|ul)\b[^>]*>").expect("tag pattern"));
static EVERY: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]{1,4}$").expect("every pattern"));
static CURRENCY: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z]{3}$").expect("currency pattern"));

#[derive(Clone, Debug)]
struct PriceIn {
    amount_micros: i64,
    currency: String,
    recurring: Option<(String, i64)>,
}

impl PriceIn {
    fn json(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("amount".into(), json!({ "amountMicros": self.amount_micros, "currency": self.currency }));
        if let Some((interval, every)) = &self.recurring {
            out.insert("recurring".into(), json!({ "interval": interval, "every": every }));
        }
        out
    }
}

fn same_price(a: &PriceIn, b: &PriceIn) -> bool {
    a.amount_micros == b.amount_micros
        && a.currency == b.currency
        && a.recurring.as_ref().map(|r| &r.0) == b.recurring.as_ref().map(|r| &r.0)
        && a.recurring.as_ref().map_or(1, |r| r.1) == b.recurring.as_ref().map_or(1, |r| r.1)
}

#[derive(Clone, Debug, Default)]
struct RowIn {
    row: i64,
    name: Option<String>,
    description: Option<String>,
    sku: Option<String>,
    price: Option<PriceIn>,
    options: JsonObject,
    stock: Option<i64>,
    allow_backorders: Option<bool>,
    image_url: Option<String>,
    collection: Option<String>,
    tax_code: Option<String>,
    seo_title: Option<String>,
    seo_description: Option<String>,
    handle: Option<String>,
    for_sale: Option<bool>,
    ships: Option<bool>,
    weight_grams: Option<i64>,
    gift_card: Option<bool>,
}

#[derive(Clone, Debug)]
struct PlannedVariant {
    id: Option<String>,
    options: JsonObject,
    sku: Option<String>,
    stock: Option<i64>,
    price: Option<(i64, String)>,
}

impl PlannedVariant {
    fn json(&self) -> Value {
        let mut out = Map::new();
        if let Some(id) = &self.id {
            out.insert("id".into(), json!(id));
        }
        out.insert("options".into(), Value::Object(self.options.clone()));
        if let Some(sku) = &self.sku {
            out.insert("sku".into(), json!(sku));
        }
        if let Some(stock) = self.stock {
            out.insert("stock".into(), json!(stock));
        }
        if let Some((micros, currency)) = &self.price {
            out.insert("price".into(), json!({ "amountMicros": micros, "currency": currency }));
        }
        Value::Object(out)
    }
}

struct Planned {
    rows: Vec<RowIn>,
    name: Option<String>,
    handle: Option<String>,
    prices: Vec<PriceIn>,
    options: Vec<(String, Vec<String>)>,
    variants: Vec<PlannedVariant>,
    dropped: Vec<(i64, String)>,
}

struct Outcome {
    row: i64,
    outcome: &'static str,
    product_id: Option<String>,
    reason: Option<String>,
}

fn entries(options: &JsonObject) -> Vec<(String, String)> {
    madops_base::js::js_keys(options).into_iter().map(|k| (k.clone(), crate::util::js_string(&options[k]))).collect()
}

fn options_key(options: &JsonObject) -> String {
    let mut pairs = entries(options);
    pairs.sort_by(|(a, _), (b, _)| locale_compare(a, b));
    stringify(&json!(pairs.into_iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>()))
}

fn options_json(options: &[(String, Vec<String>)]) -> Value {
    Value::Array(options.iter().map(|(option, values)| json!({ "option": option, "values": values })).collect())
}

fn plan_of(rows_in: &[RowIn]) -> Planned {
    let with_options: Vec<&RowIn> = rows_in.iter().filter(|r| !r.options.is_empty()).collect();
    let plain: Vec<&RowIn> = rows_in.iter().filter(|r| r.options.is_empty()).collect();
    let mut prices: Vec<PriceIn> = Vec::new();
    for r in &plain {
        if let Some(price) = &r.price {
            if !prices.iter().any(|p| same_price(p, price)) {
                prices.push(price.clone());
            }
        }
    }
    let first_option_price = with_options.iter().find_map(|r| r.price.clone());
    if prices.is_empty() {
        if let Some(price) = first_option_price {
            prices.push(price);
        }
    }
    let base = prices.first().cloned();
    let mut options: Vec<(String, Vec<String>)> = Vec::new();
    let mut variants: Vec<PlannedVariant> = Vec::new();
    let mut dropped: Vec<(i64, String)> = Vec::new();
    let mut seen: HashMap<String, i64> = HashMap::new();
    for r in &with_options {
        let key = options_key(&r.options);
        if let Some(earlier) = seen.get(&key) {
            let named = entries(&r.options).iter().map(|(o, v)| format!("{o}: {v}")).collect::<Vec<_>>().join(", ");
            dropped.push((r.row, format!("Row {earlier} is the same variant ({named}).")));
            continue;
        }
        seen.insert(key, r.row);
        for (option, value) in entries(&r.options) {
            match options.iter_mut().find(|(o, _)| *o == option) {
                None => options.push((option, vec![value])),
                Some((_, values)) => {
                    if !values.contains(&value) {
                        values.push(value);
                    }
                }
            }
        }
        let own = match (&r.price, &base) {
            (Some(price), Some(base)) if price.amount_micros != base.amount_micros || price.currency != base.currency => Some((price.amount_micros, price.currency.clone())),
            _ => None,
        };
        variants.push(PlannedVariant { id: None, options: r.options.clone(), sku: r.sku.clone(), stock: r.stock, price: own });
    }
    if with_options.is_empty() {
        let sku = rows_in.iter().find_map(|r| r.sku.clone());
        let stock = rows_in.iter().find_map(|r| r.stock);
        if sku.is_some() || stock.is_some() {
            variants.push(PlannedVariant { id: None, options: Map::new(), sku, stock, price: None });
        }
    }
    Planned {
        rows: rows_in.to_vec(),
        name: rows_in.iter().find_map(|r| r.name.clone()),
        handle: rows_in.iter().find_map(|r| r.handle.clone()),
        prices,
        options,
        variants,
        dropped,
    }
}

fn amount_problem(amount_micros: i64, currency: &str, what: &str) -> Option<String> {
    if amount_micros < 0 {
        return Some(format!("{what} cannot be negative ({}).", format(amount_micros, currency)));
    }
    if !is_whole_minor(amount_micros, currency) {
        return Some(format!("{what} must be a whole number of the currency's smallest unit, such as cents."));
    }
    None
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

struct OptionColumn {
    index: usize,
    name: String,
    named_by: Option<usize>,
}

fn option_columns(columns: &[MappedColumn], header: &[String]) -> Vec<OptionColumn> {
    let of = |field: &str| columns.iter().filter(|c| c.field.as_deref() == Some(field)).map(|c| c.index).collect::<Vec<_>>();
    let (names, values) = (of("optionName"), of("option"));
    values
        .iter()
        .map(|&index| {
            let named_by = names.iter().copied().filter(|n| *n < index).max().filter(|n| !values.iter().any(|v| n < v && *v < index));
            OptionColumn { index, name: trim(header.get(index).map_or("", String::as_str)).to_owned(), named_by }
        })
        .collect()
}

fn cell(cells: &[String], index: usize) -> &str {
    trim(cells.get(index).map_or("", String::as_str))
}

struct Reading<'a> {
    db: &'a Db,
    place: &'a Place,
    columns: &'a [MappedColumn],
    option_columns: &'a [OptionColumn],
    option_names: HashMap<(String, usize), String>,
    readers: HashMap<String, PlaceMoneyText>,
}

impl Reading<'_> {
    async fn read_row(&mut self, product: &str, cells: &[String], row: i64) -> Result<Result<RowIn, String>, Error> {
        let given = row_cells(cells, self.columns).given;
        let field = |key: &str| given.get(key).cloned();
        let mut out = RowIn { row, ..RowIn::default() };
        for column in self.option_columns {
            let given_name = column.named_by.map_or("", |index| cell(cells, index));
            let place = (product.to_owned(), column.index);
            if !given_name.is_empty() {
                self.option_names.insert(place.clone(), given_name.to_owned());
            }
            let value = cell(cells, column.index);
            if !value.is_empty() && !(column.named_by.is_some() && value == NO_OPTIONS) {
                out.options.insert(self.option_names.get(&place).unwrap_or(&column.name).clone(), json!(value));
            }
        }
        out.name = field("name");
        out.description = field("description").map(|text| if TAGS.is_match(&text) { plain_text(&text).map_or(text, |plain| plain.replace("\n * ", "\n• ")) } else { text }).filter(|text| !text.is_empty());
        out.sku = field("sku");
        out.collection = field("collection");
        out.tax_code = field("taxCode");
        out.seo_title = field("seoTitle");
        out.seo_description = field("seoDescription");
        for (key, max, value) in [("collection", 100, &out.collection), ("taxCode", 100, &out.tax_code), ("seoTitle", 200, &out.seo_title), ("seoDescription", 500, &out.seo_description)] {
            if value.as_deref().map_or(0, utf16_len) > max {
                return Ok(Err(format!("{key}: at most {max} characters.")));
            }
        }
        if let Some(given_handle) = field("handle") {
            let mut handle = given_handle.to_lowercase();
            if !handle.contains(' ') && !HANDLE.is_match(&handle) {
                handle = slug(&handle);
            }
            if !handle.is_empty() && (!HANDLE.is_match(&handle) || utf16_len(&handle) > 200) {
                return Ok(Err(format!("handle: \"{given_handle}\" is not a handle; a handle is lower-case letters and digits joined by hyphens.")));
            }
            out.handle = Some(handle).filter(|h| !h.is_empty());
        }
        if let Some(image_url) = field("imageUrl") {
            if z::url_with(Some("^https$"), None).max(2000).parse(&json!(image_url)).is_err() {
                return Ok(Err(format!("imageUrl: \"{image_url}\" is not an https address.")));
            }
            out.image_url = Some(image_url);
        }
        let counted = !self.columns.iter().any(|c| c.field.as_deref() == Some("stockCounted")) || field("stockCounted").is_some_and(|word| !NO.contains(&word.to_lowercase().as_str()));
        if let Some(stock) = field("stock").filter(|_| counted) {
            let stock = if OVERSOLD.is_match(&stock) { "0".to_owned() } else { stock };
            if !STOCK.is_match(&stock) {
                return Ok(Err(format!("stock: \"{stock}\" is not a whole number of items.")));
            }
            out.stock = stock.parse().ok();
        }
        for column in self.columns {
            let Some(key @ ("allowBackorders" | "forSale" | "ships" | "giftCard")) = column.field.as_deref() else { continue };
            let given_word = cell(cells, column.index);
            if given_word.is_empty() {
                continue;
            }
            let word = given_word.to_lowercase();
            if !YES.contains(&word.as_str()) && !NO.contains(&word.as_str()) {
                return Ok(Err(format!("{key}: \"{given_word}\" is not yes or no.")));
            }
            let yes = YES.contains(&word.as_str());
            match key {
                "allowBackorders" => out.allow_backorders = Some(yes),
                "ships" => out.ships = Some(yes),
                "giftCard" => out.gift_card = Some(yes),
                _ => out.for_sale = Some(yes && out.for_sale != Some(false)),
            }
        }
        if let Some(weight) = field("weightGrams") {
            let grams = weight.parse::<f64>().ok().filter(|g| (0.0..1e9).contains(g));
            let Some(grams) = grams else { return Ok(Err(format!("weightGrams: \"{weight}\" is not a weight in grams."))) };
            out.weight_grams = Some(grams.round() as i64).filter(|g| *g > 0);
        }
        let interval_given = field("interval");
        let Some(interval) = interval_of(&interval_given.as_deref().unwrap_or_default().to_lowercase()) else {
            return Ok(Err(format!("interval: \"{}\" is not one-time, day, week, month or year.", interval_given.unwrap_or_default())));
        };
        let mut every = 1;
        if let Some(every_given) = field("every") {
            let parsed: i64 = every_given.parse().unwrap_or(0);
            if !EVERY.is_match(&every_given) || parsed < 1 {
                return Ok(Err(format!("every: \"{every_given}\" is not a whole number of intervals.")));
            }
            if interval.is_none() {
                return Ok(Err("every: a one-time price repeats at no interval; give an interval too.".to_owned()));
            }
            every = parsed;
        }
        let currency_given = field("currency");
        if let Some(price_text) = field("price") {
            let mut currency: Option<String> = None;
            if let Some(code) = &currency_given {
                if !CURRENCY.is_match(code) {
                    return Ok(Err(format!("currency: \"{code}\" is not a three-letter currency code.")));
                }
                currency = Some(code.to_uppercase());
            }
            let key = currency.clone().unwrap_or_default();
            if !self.readers.contains_key(&key) {
                let reader = place_money_text(self.db, self.place, currency.as_deref()).await?;
                self.readers.insert(key.clone(), reader);
            }
            let Some(reader) = self.readers.get(&key) else { return Err(Error::other("the money reader went missing")) };
            let micros = match reader.read(&price_text) {
                Ok(micros) => micros,
                Err(problem) => return Ok(Err(format!("price: {}", problem.message))),
            };
            let what = format!("The price {}", format(micros, &reader.currency));
            if let Some(problem) = amount_problem(micros, &reader.currency, &what) {
                return Ok(Err(format!("price: {problem}")));
            }
            out.price = Some(PriceIn { amount_micros: micros, currency: reader.currency.clone(), recurring: interval.map(|i| (i.to_owned(), every)) });
        } else if interval.is_some() || currency_given.is_some() {
            return Ok(Err("price: an interval or a currency was given with no price.".to_owned()));
        }
        Ok(Ok(out))
    }
}

struct Match {
    id: String,
    name: String,
    by: String,
}

fn label(id: &str, name: &str) -> String {
    format!("{name} ({id})")
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let Some(files) = deps(&ctx)?.files() else { return Err(Error::other("payments.products.import.start needs the file store (createPayments files)")) };
    let file_name = st(&input, "fileName");
    let table = read_import_file(&file_name, &st(&input, "contentBase64"))?;
    let (header, lines) = (table.header, table.lines);
    let mapping = get(&input, "mapping").as_object().cloned().unwrap_or_default();
    let refuse = |_: &str| false;
    let columns = mapped_columns(&header, &mapping, &ColumnTargets { standard: &STANDARD, custom: &refuse, hidden: &refuse, unknown: None })?;
    if !columns.iter().any(|c| matches!(c.field.as_deref(), Some("name" | "handle" | "sku"))) {
        return Err(invalid("mapping", "Map a column to name (or to sku, to change products already there by their SKU).").into());
    }
    let option_columns = option_columns(&columns, &header);
    db.query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", params![format!("payments.product-import:{}", place.sub_account_id)]).await?;

    let mut reading = Reading { db, place: &place, columns: &columns, option_columns: &option_columns, option_names: HashMap::new(), readers: HashMap::new() };
    let mut results: Vec<Outcome> = Vec::new();
    let reject = |results: &mut Vec<Outcome>, row: i64, reason: String| results.push(Outcome { row, outcome: "rejected", product_id: None, reason: Some(reason) });

    let mut groups = IndexMap::<String, Vec<RowIn>>::new();
    let mut last_key: Option<String> = None;
    for (i, cells) in lines.iter().enumerate() {
        let row = i as i64 + 1;
        let given = row_cells(cells, &columns).given;
        let key = if let Some(handle) = given.get("handle") {
            Some(format!("handle:{}", handle.to_lowercase()))
        } else if let Some(name) = given.get("name") {
            Some(format!("name:{}", name.to_lowercase()))
        } else if last_key.as_ref().is_some_and(|k| !k.starts_with("sku:")) {
            last_key.clone()
        } else {
            given.get("sku").map(|sku| format!("sku:{sku}"))
        };
        let Some(key) = key else {
            reject(&mut results, row, "The row has no name, and no row above it to go with.".to_owned());
            continue;
        };
        last_key = Some(key.clone());
        let read = match reading.read_row(&key, cells, row).await? {
            Ok(read) => read,
            Err(reason) => {
                reject(&mut results, row, reason);
                continue;
            }
        };
        groups.entry(key).or_default().push(read);
    }
    let planned: Vec<Planned> = groups.into_values().map(|rows| plan_of(&rows)).collect();

    let skus = crate::util::unique(planned.iter().flat_map(|p| p.variants.iter().filter_map(|v| v.sku.clone())));
    let by_sku = sql_rows(
        db,
        "SELECT v.sku, v.product_id, p.name FROM payments.variants v
         JOIN payments.products p ON p.sub_account_id = v.sub_account_id AND p.account_id = v.account_id AND p.id = v.product_id AND p.deleted_at IS NULL AND p.trashed_at IS NULL
         WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.deleted_at IS NULL AND v.sku = ANY ($3::text[])",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), skus],
    )
    .await?;
    let names = crate::util::unique(planned.iter().filter_map(|p| p.name.as_ref().map(|n| n.to_lowercase())));
    let by_name = sql_rows(
        db,
        "SELECT id, name FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND trashed_at IS NULL AND lower(name) = ANY ($3::text[]) ORDER BY id",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), names],
    )
    .await?;

    let mut to_apply: Vec<(&Planned, Option<String>)> = Vec::new();
    let mut claimed = HashMap::new();
    for plan in &planned {
        let first_row = plan.rows.first().map_or(0, |r| r.row);
        let reject_all = |results: &mut Vec<Outcome>, reason: &str| {
            for r in &plan.rows {
                reject(results, r.row, reason.to_owned());
            }
        };
        if plan.rows.iter().any(|r| r.for_sale == Some(false)) {
            reject_all(&mut results, "It is not for sale in this file, so it was left out.");
            continue;
        }
        for (row, reason) in &plan.dropped {
            reject(&mut results, *row, reason.clone());
        }
        let plan_skus: HashSet<&str> = plan.variants.iter().filter_map(|v| v.sku.as_deref()).collect();
        let sku_holders: IndexMap<_, _> = by_sku
            .iter()
            .filter(|s| get(s, "sku").as_str().is_some_and(|sku| plan_skus.contains(sku)))
            .map(|s| (st(s, "product_id"), s))
            .collect();
        let mut found: Option<Match> = None;
        if sku_holders.len() > 1 {
            let held = sku_holders.iter().map(|(id, s)| label(id, &st(s, "name"))).collect::<Vec<_>>().join(" and ");
            reject_all(&mut results, &format!("Its SKUs belong to {} products: {held}.", sku_holders.len()));
            continue;
        }
        if let Some((_, holder)) = sku_holders.first() {
            found = Some(Match { id: st(holder, "product_id"), name: st(holder, "name"), by: format!("the SKU {}", st(holder, "sku")) });
        } else if let Some(plan_name) = &plan.name {
            let lower = plan_name.to_lowercase();
            let named: Vec<&Value> = by_name.iter().filter(|p| st(p, "name").to_lowercase() == lower).collect();
            if named.len() > 1 {
                let ids = named.iter().map(|p| st(p, "id")).collect::<Vec<_>>().join(", ");
                reject_all(&mut results, &format!("{} products are named {plan_name}: {ids}; give a SKU one of them has to say which.", named.len()));
                continue;
            }
            if let Some(one) = named.first() {
                found = Some(Match { id: st(one, "id"), name: st(one, "name"), by: "its name".to_owned() });
            }
        }
        match &found {
            Some(m) => {
                if get(&input, "updateExisting").as_bool() != Some(true) {
                    reject_all(&mut results, &format!("{} is already in the catalogue (matched by {}); import with updateExisting to change it.", label(&m.id, &m.name), m.by));
                    continue;
                }
                if let Some(earlier) = claimed.get(&m.id) {
                    reject_all(&mut results, &format!("Row {earlier} already changes {}.", label(&m.id, &m.name)));
                    continue;
                }
                claimed.insert(m.id.clone(), first_row);
            }
            None => {
                let Some(plan_name) = &plan.name else {
                    reject_all(&mut results, "A new product needs a name.");
                    continue;
                };
                if plan.prices.is_empty() {
                    reject_all(&mut results, &format!("{plan_name} has no price: a new product needs one."));
                    continue;
                }
            }
        }
        let variant_problem = plan.variants.iter().find_map(|v| v.price.as_ref().and_then(|(micros, currency)| amount_problem(*micros, currency, "A variant price")));
        if let Some(problem) = variant_problem {
            reject_all(&mut results, &format!("price: {problem}"));
            continue;
        }
        if let Some(handle) = &plan.handle {
            if handle_taken(db, &place, handle, found.as_ref().map(|m| m.id.as_str())).await? {
                reject_all(&mut results, &format!("seo.handle: Another product's page address already ends with \"{handle}\". Choose another handle."));
                continue;
            }
        }
        to_apply.push((plan, found.map(|m| m.id)));
    }

    let mut changing: Vec<String> = to_apply.iter().filter_map(|(_, id)| id.clone()).collect();
    changing.sort();
    if !changing.is_empty() {
        db.query(
            "SELECT id FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY id FOR UPDATE",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), changing],
        )
        .await?;
    }

    for (plan, id) in &to_apply {
        let rows = &plan.rows;
        let description = rows.iter().find_map(|r| r.description.clone());
        let allow_backorders = rows.iter().find_map(|r| r.allow_backorders);
        let mut images = crate::util::unique(rows.iter().filter_map(|r| r.image_url.clone())).into_iter();
        let image_url = images.next();
        let more_images: Vec<String> = images.take(50).collect();
        let collection = rows.iter().find_map(|r| r.collection.clone());
        let tax_code = rows.iter().find_map(|r| r.tax_code.clone());
        let seo_title = rows.iter().find_map(|r| r.seo_title.clone());
        let seo_description = rows.iter().find_map(|r| r.seo_description.clone());
        let mut seo = Map::new();
        if let Some(title) = seo_title {
            seo.insert("title".into(), json!(title));
        }
        if let Some(text) = seo_description {
            seo.insert("description".into(), json!(text));
        }
        if let Some(handle) = &plan.handle {
            seo.insert("handle".into(), json!(handle));
        }
        let mut details = Map::new();
        if let Some(text) = description {
            details.insert("description".into(), json!(text));
        }
        if let Some(allow) = allow_backorders {
            details.insert("allowBackorders".into(), json!(allow));
        }
        if let Some(url) = image_url {
            details.insert("imageUrl".into(), json!(url));
        }
        if !more_images.is_empty() {
            details.insert("moreImageUrls".into(), json!(more_images));
        }
        if let Some(ships) = rows.iter().find_map(|r| r.ships) {
            details.insert("ships".into(), json!(ships));
        }
        if let Some(grams) = rows.iter().find_map(|r| r.weight_grams) {
            details.insert("weightGrams".into(), json!(grams));
        }
        if let Some(gift_card) = rows.iter().find_map(|r| r.gift_card) {
            details.insert("giftCard".into(), json!(gift_card));
        }
        if let Some(text) = collection {
            details.insert("collection".into(), json!(text));
        }
        if let Some(text) = tax_code {
            details.insert("taxCode".into(), json!(text));
        }
        if !seo.is_empty() {
            details.insert("seo".into(), Value::Object(seo));
        }
        let product_id: String;
        match id {
            None => {
                let mut add = Map::new();
                add.insert("name".into(), json!(plan.name.clone().unwrap_or_default()));
                add.insert("prices".into(), Value::Array(plan.prices.iter().map(|p| Value::Object(p.json())).collect()));
                add.extend(details);
                let made = add_product(&ctx, &Value::Object(add)).await?;
                product_id = st(&made, "id");
                if !plan.options.is_empty() || !plan.variants.is_empty() {
                    change_product(
                        &ctx,
                        &json!({ "id": product_id, "options": options_json(&plan.options), "variants": plan.variants.iter().map(PlannedVariant::json).collect::<Vec<_>>() }),
                    )
                    .await?;
                }
            }
            Some(id) => {
                product_id = id.clone();
                let product = sql_one(
                    db,
                    "SELECT * FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
                )
                .await?
                .ok_or_else(not_found)?;
                let on_sale = sql_rows(
                    db,
                    "SELECT * FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND deleted_at IS NULL AND active ORDER BY position, id",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
                )
                .await?;
                let kept: Vec<PriceIn> = on_sale
                    .iter()
                    .map(|p| PriceIn {
                        amount_micros: num(get(p, "amount_micros")),
                        currency: st(p, "currency"),
                        recurring: if get(p, "interval").is_null() { None } else { Some((st(p, "interval"), if get(p, "every").is_null() { 1 } else { n(p, "every") })) },
                    })
                    .collect();
                let fresh: Vec<&PriceIn> = plan.prices.iter().filter(|p| !on_sale.iter().zip(&kept).any(|(there, k)| get(there, "payments").is_null() && same_price(k, p))).collect();
                let variants = sql_rows(
                    db,
                    "SELECT * FROM payments.variants WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND deleted_at IS NULL ORDER BY id",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
                )
                .await?;
                let mut options: Vec<(String, Vec<String>)> = arr(&product, "options").iter().map(|o| (st(o, "option"), crate::util::strings(o, "values"))).collect();
                for (option, values) in &plan.options {
                    match options.iter_mut().find(|(k, _)| k == option) {
                        None => options.push((option.clone(), values.clone())),
                        Some((_, known)) => {
                            for v in values {
                                if !known.contains(v) {
                                    known.push(v.clone());
                                }
                            }
                        }
                    }
                }
                let words_of = |v: &Value| get(v, "options").as_object().cloned().unwrap_or_default();
                let there: HashMap<String, String> = variants.iter().map(|v| (options_key(&words_of(v)), st(v, "id"))).collect();
                let by_words = |p: &PlannedVariant| there.get(&options_key(&p.options)).filter(|_| p.sku.is_none() || !p.options.is_empty()).cloned();
                let mut taken: HashSet<String> = plan.variants.iter().filter_map(by_words).collect();
                let mut plan_variants: Vec<PlannedVariant> = Vec::new();
                for p in &plan.variants {
                    let mut p = PlannedVariant { id: by_words(p), ..p.clone() };
                    let holder = variants.iter().find(|v| p.id.is_none() && p.sku.is_some() && get(v, "sku").as_str() == p.sku.as_deref() && !taken.contains(&st(v, "id")));
                    let mut options = holder.map(words_of).unwrap_or_default();
                    let same_names = p.options.keys().all(|option| options.contains_key(option));
                    if let Some(holder) = holder.filter(|_| same_names || p.options.len() >= options.len()) {
                        if !same_names {
                            options.clear();
                        }
                        options.extend(p.options.clone());
                        let id = st(holder, "id");
                        let key = options_key(&options);
                        if there.get(&key).is_none_or(|other| *other == id) && !plan_variants.iter().any(|q| options_key(&q.options) == key) {
                            taken.insert(id.clone());
                            p = PlannedVariant { id: Some(id), options, ..p };
                        }
                    }
                    if p.id.is_none() {
                        p.id = there.get(&options_key(&p.options)).filter(|id| taken.insert((*id).clone())).cloned();
                    }
                    plan_variants.push(p);
                }
                let mut listed: Vec<Value> = variants
                    .iter()
                    .filter(|v| !plan_variants.iter().any(|p| p.id.as_deref() == get(v, "id").as_str()))
                    .map(|v| json!({ "id": get(v, "id"), "options": get(v, "options") }))
                    .collect();
                listed.extend(plan_variants.iter().map(PlannedVariant::json));
                let said = |list: &[Value], option: &str, value: &str| list.iter().any(|v| get(get(v, "options"), option).as_str() == Some(value));
                for (option, values) in &mut options {
                    values.retain(|value| said(&listed, option, value) || !said(&variants, option, value));
                }
                options.retain(|(_, values)| !values.is_empty());
                let product_name = st(&product, "name");
                let name = plan.name.as_ref().filter(|name| **name != product_name && name.to_lowercase() != product_name.to_lowercase());
                let mut change = Map::new();
                change.insert("id".into(), json!(id));
                if let Some(name) = name {
                    change.insert("name".into(), json!(name));
                }
                change.extend(details);
                if !fresh.is_empty() {
                    let mut prices: Vec<Value> = on_sale
                        .iter()
                        .zip(&kept)
                        .map(|(p, k)| {
                            let mut price = Map::new();
                            price.insert("id".into(), get(p, "id").clone());
                            price.extend(k.json());
                            price.remove("recurring");
                            price.insert("active".into(), json!(true));
                            Value::Object(price)
                        })
                        .collect();
                    prices.extend(fresh.iter().map(|p| Value::Object(p.json())));
                    change.insert("prices".into(), Value::Array(prices));
                }
                if !plan.variants.is_empty() || !plan.options.is_empty() {
                    change.insert("options".into(), options_json(&options));
                    change.insert("variants".into(), Value::Array(listed));
                }
                change_product(&ctx, &Value::Object(change)).await?;
            }
        }
        for r in &plan.rows {
            if plan.dropped.iter().any(|(row, _)| *row == r.row) {
                continue;
            }
            results.push(Outcome { row: r.row, outcome: if id.is_none() { "added" } else { "updated" }, product_id: Some(product_id.clone()), reason: None });
        }
    }

    results.sort_by_key(|r| r.row);
    let distinct = |outcome: &str| crate::util::unique(results.iter().filter(|r| r.outcome == outcome).filter_map(|r| r.product_id.clone())).len() as i64;
    let added = distinct("added");
    let updated = distinct("updated");
    let rejected = results.iter().filter(|r| r.outcome == "rejected").count() as i64;
    if added == 0 && updated == 0 {
        let rows: Vec<RowResult> = results.iter().map(|r| RowResult { row: r.row, reason: r.reason.clone() }).collect();
        return Err(nothing_imported(&file_name, &rows).into());
    }
    let import_id = new_id();
    let rejected_rows: Vec<RejectedRow> = results
        .iter()
        .filter(|r| r.outcome == "rejected")
        .map(|r| RejectedRow { row: r.row, reason: r.reason.clone(), cells: lines.get((r.row - 1) as usize).cloned().unwrap_or_default() })
        .collect();
    let rejected_file_id = add_rejected_file(
        &ctx,
        files.as_ref(),
        RejectedFile { owner_kind: PRODUCT_IMPORT, owner_id: &import_id, file_name: &file_name, header: &header, rows: &rejected_rows, reason_last: false },
    )
    .await?;
    let results_json: Vec<Value> = results.iter().map(|r| json!({ "row": r.row, "outcome": r.outcome, "productId": r.product_id, "reason": r.reason })).collect();
    db.query(
        &format!(
            "INSERT INTO {TABLE} (sub_account_id, account_id, id, file_name, status, rows, added, updated, rejected, results, created_by_kind, created_by_id, created_for, rejected_file_id, entry_id, created_at)
         VALUES ($1, $2, $3, $4, 'finished', $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, clock_timestamp())"
        ),
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            import_id.as_str(),
            file_name.as_str(),
            lines.len() as i64,
            added,
            updated,
            rejected,
            stringify(&Value::Array(results_json)),
            ctx.tenant.principal.kind.as_str(),
            ctx.tenant.principal.id.as_str(),
            acting_user(&ctx.tenant),
            rejected_file_id.clone(),
            ctx.activity.entry_id()
        ],
    )
    .await?;
    let after = crate::util::object(json!({ "fileName": file_name, "rows": lines.len(), "added": added, "updated": updated, "rejected": rejected, "rejectedFileId": rejected_file_id }));
    ctx.activity.change(ChangeLine::new(PRODUCT_IMPORT, import_id.as_str(), None, Some(after), None, IMPORT_LINE_VERSION));
    Ok(json!({
        "id": import_id,
        "status": "finished",
        "rows": lines.len(),
        "added": added,
        "updated": updated,
        "rejected": rejected,
        "rejectedFileId": rejected_file_id,
        "undone": false,
    }))
}

async fn get_job(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let job = sql_one(
        db,
        &format!(
            "SELECT i.id, i.status, i.rows, i.added, i.updated, i.rejected, i.rejected_file_id, i.results, {IMPORT_UNDONE_SQL} AS undone
         FROM {TABLE} i WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.id = $3"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&input, "id")],
    )
    .await?
    .ok_or_else(not_found)?;
    let mut out = Map::new();
    out.insert("id".into(), get(&job, "id").clone());
    out.insert("status".into(), get(&job, "status").clone());
    out.insert("rows".into(), get(&job, "rows").clone());
    out.insert("added".into(), get(&job, "added").clone());
    out.insert("updated".into(), get(&job, "updated").clone());
    out.insert("rejected".into(), get(&job, "rejected").clone());
    out.insert("rejectedFileId".into(), get(&job, "rejected_file_id").clone());
    out.insert("undone".into(), get(&job, "undone").clone());
    if get(&input, "results").as_bool() == Some(true) {
        out.insert("results".into(), get(&job, "results").clone());
    }
    Ok(Value::Object(out))
}

pub fn tools() -> Vec<Tool> {
    let sample = base64::engine::general_purpose::STANDARD.encode("name,price,interval,size,sku\nTrail guide,49.00,,,\nTrail guide,19.00,month,,\nRain shell,120.00,,M,SHELL-M\n,120.00,,L,SHELL-L\n");
    vec![
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.products.import.start",
                title: "Import products from a CSV file",
                description: "Imports products from a CSV file (not from the payment provider: that is payments.products.import). mapping names, for each CSV column, the field it fills, or null to skip it: name, description, sku, price (such as 49.00, 49,00 or $49.00), currency (a three-letter code; the Sub-account's when left out), interval (empty or one-time for a one-time price; day, week, month or year for a recurring one) and every (how many intervals, 1 when left out), option (any number of columns, each an option named by its column's header, such as Size or Colour, its cell the row's value), optionName (a column whose cells name the option in the option column after it, as in Shopify's export), stock (a whole number), stockCounted (an empty cell means the stock is not counted), imageUrl (an https address of the picture, kept as given; a product's rows can each give one), collection, taxCode, seoTitle, seoDescription, handle, allowBackorders, ships and giftCard (yes or no), weightGrams and forSale (a product that is not, such as a draft, is left out). HTML in a description comes in as plain text. Rows with the same handle, else the same name, are one product, and a row with neither goes with the row above it. A row with option values is one variant with its SKU and stock (its price, when it differs from the product's first, is the variant's own); a row without is a price of the product. A product matches one already there by a variant's SKU, else by its name: with updateExisting it is changed (empty cells blank nothing, prices on sale stay and new ones are added, a row is the variant with its options, else the one with its SKU, which then takes the row's options, else a new one); without, its rows are rejected naming it. Every row gets a result and rejected rows come back as a file. The import is one Activity log entry, undone in one step.",
                input: z::object([
                    ("fileName", z::string().min(1).max(255)),
                    ("contentBase64", z::string().max(140_000_000)),
                    ("mapping", z::record(z::string(), z::string().nullable())),
                    ("updateExisting", z::boolean().default(false)),
                ]),
                output: import_job(),
                tables: vec![TABLE, "payments.products", "payments.prices", "payments.variants", "records", "record_state", "owned_files"],
                action_class: ActionClass::Reversible,
                needs: vec![ToolNeed {
                    action: RoleAction::Edit,
                    module: None,
                    for_: "updating existing products",
                    when: Some(Arc::new(|input: &Value| input.get("updateExisting").and_then(Value::as_bool) == Some(true))),
                }],
                copy: catalogue_copy(),
                examples: vec![json!({
                    "fileName": "products.csv",
                    "contentBase64": sample,
                    "mapping": { "name": "name", "price": "price", "interval": "interval", "size": "option", "sku": "sku" },
                    "updateExisting": true,
                })],
                handler: handler(start),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.products.import.get",
                title: "Read a product import's results",
                description: "A product import's status and counts (rows, products added and changed, rows rejected), whether it was undone and its rejected-rows file; with results, a result per row (added, updated or rejected, with the product or the reason).",
                input: z::object([("id", id()), ("results", z::query_boolean().optional())]),
                output: import_job(),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "id": EXAMPLE_ID, "results": true })],
                handler: handler(get_job),
                ..Tool::default()
            },
        ),
    ]
}
