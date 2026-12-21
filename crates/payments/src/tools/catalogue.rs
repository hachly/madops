// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{JsonObject, iso_ms, js_number, same_value, stringify};
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::params;
use madops_base::record::{Place, place_currency};
use madops_base::tool::{ActionClass, RoleAction, SensitiveKind, Sensitivity, Tool, handler};
use madops_base::z::{self, Schema};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::common::{business_event, catalogue_copy, db_of, invalid, log_place, methods_of, not_found, pay_tool, place_of, sales_account, settings_of, snap_place, sql_one, sql_rows};
use crate::coupons::keep_coupon_expiry;
use crate::deps::deps;
use crate::invoice_terms::late_fee_input;
use crate::invoicing::{invoicing_input, invoicing_out, invoicing_with, settings_out_schema};
use crate::money::{format, is_whole_minor};
use crate::product_reviews::PRODUCT_TOKEN;
use crate::records::{add_product_record, mirror_product_trash};
use crate::schemas::{EXAMPLE_ID, bps, country_code, coupon, id, instant, money_input_schema, payment_method_kind, price_input, product, shipping_rate, tax_rate, usd, variant};
use crate::store::{coupon_out, product_out, product_row, settings_out, shipping_out, tax_rate_out, tax_rates, variant_out};
use crate::util::{arr, b, get, ms_of, n, num, s, st, strings};

const HANDLE: &str = "^[a-z0-9]+(-[a-z0-9]+)*$";

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

fn given<'a>(input: &'a Value, key: &str) -> Option<&'a Value> {
    input.get(key).filter(|v| !v.is_null())
}

fn check_amount(path: &str, amount: &Value, what: &str) -> Result<(), ToolError> {
    let micros = n(amount, "amountMicros");
    let currency = st(amount, "currency");
    if micros < 0 {
        return Err(invalid(path, format!("{what} cannot be negative ({}).", format(micros, &currency))));
    }
    if !is_whole_minor(micros, &currency) {
        return Err(invalid(path, format!("{what} must be a whole number of the currency's smallest unit, such as cents.")));
    }
    Ok(())
}

fn price_what(amount: &Value) -> String {
    format!("The price {}", format(n(amount, "amountMicros"), &st(amount, "currency")))
}

async fn price_used(db: &Db, place: &Place, price_id: &str) -> Result<bool, Error> {
    let found = sql_one(
        db,
        "SELECT EXISTS (SELECT 1 FROM payments.invoices WHERE sub_account_id = $1 AND account_id = $2 AND lines @> jsonb_build_array(jsonb_build_object('priceId', $3::text)))
         OR EXISTS (SELECT 1 FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND lines @> jsonb_build_array(jsonb_build_object('priceId', $3::text)))
         OR EXISTS (SELECT 1 FROM payments.subscriptions WHERE sub_account_id = $1 AND account_id = $2 AND price_id = $3::uuid)
         OR EXISTS (SELECT 1 FROM payments.links WHERE sub_account_id = $1 AND account_id = $2 AND items @> jsonb_build_array(jsonb_build_object('priceId', $3::text)))
         OR EXISTS (SELECT 1 FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND lines @> jsonb_build_array(jsonb_build_object('priceId', $3::text))) AS used",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), price_id],
    )
    .await?;
    Ok(found.is_some_and(|f| b(&f, "used")))
}

async fn insert_price(ctx: &Ctx, place: &Place, product_id: &str, price: &Value, position: i64) -> Result<String, Error> {
    let db = db_of(ctx)?;
    let id = new_id();
    let amount = get(price, "amount");
    let recurring = get(price, "recurring");
    db.query(
        "INSERT INTO payments.prices (sub_account_id, account_id, id, product_id, amount_micros, currency, interval, every, active, position, created_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            product_id,
            n(amount, "amountMicros"),
            st(amount, "currency"),
            get(recurring, "interval"),
            get(recurring, "every"),
            price.get("active").and_then(Value::as_bool).unwrap_or(true),
            position
        ],
    )
    .await?;
    add_public_token(db, &NewPublicToken { kind: "payments.price".into(), value: Some(id.clone()), expires_at: None, uuid: false }).await?;
    log_place(ctx, "price", place, &id, None).await?;
    Ok(id)
}

static NOT_SKU: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^A-Z0-9]+").expect("sku pattern"));

fn sku_for(name: &str, options: &Value) -> String {
    let mut parts = vec![name.to_owned()];
    parts.extend(crate::util::js_values(options).iter().map(crate::util::js_string));
    let upper = parts.join("-").to_uppercase();
    let dashed = NOT_SKU.replace_all(&upper, "-");
    let trimmed = dashed.strip_prefix('-').unwrap_or(&dashed);
    let trimmed = trimmed.strip_suffix('-').unwrap_or(trimmed);
    let base: String = trimmed.chars().take(40).collect();
    let mut bytes = [0u8; 3];
    rand::fill(&mut bytes[..]);
    format!("{base}-{}", bytes.iter().map(|b| format!("{b:02X}")).collect::<String>())
}

fn same_options(a: &Value, b: &Value) -> bool {
    let (Some(a), Some(b)) = (a.as_object(), b.as_object()) else { return false };
    a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(w, v)))
}

fn details_input() -> Vec<(&'static str, Schema)> {
    vec![
        ("imageUrl", z::url().max(2000).nullable().optional().describe("Its picture: a media library file's address.")),
        ("collection", z::string().trim().min(1).max(100).nullable().optional().describe("The collection it is listed under.")),
        ("taxCode", z::string().trim().min(1).max(100).nullable().optional().describe("Its tax code as the payment provider names it. Kept and answered; tax is not worked out from it yet.")),
        (
            "seo",
            z::object([
                ("title", z::string().trim().max(200).nullable().optional()),
                ("description", z::string().trim().max(500).nullable().optional()),
                ("handle", z::string().trim().to_lower_case().regex(HANDLE, Some("A handle is lower-case letters and digits joined by hyphens.")).max(200).nullable().optional()),
            ])
            .optional(),
        ),
    ]
}

fn clear_or_set(next: &mut JsonObject, key: &str, value: Option<&Value>) {
    match value {
        None => {}
        Some(Value::Null) => {
            next.shift_remove(key);
        }
        Some(Value::String(text)) if text.is_empty() => {
            next.shift_remove(key);
        }
        Some(v) => {
            next.insert(key.to_owned(), v.clone());
        }
    }
}

fn details_with(current: &Value, given: &Value) -> Value {
    let mut next: JsonObject = current.as_object().cloned().unwrap_or_default();
    for key in ["imageUrl", "collection", "taxCode"] {
        clear_or_set(&mut next, key, given.get(key));
    }
    if let Some(given_seo) = given.get("seo") {
        let mut seo: JsonObject = next.get("seo").and_then(Value::as_object).cloned().unwrap_or_default();
        for key in ["title", "description", "handle"] {
            clear_or_set(&mut seo, key, given_seo.get(key));
        }
        if seo.is_empty() {
            next.shift_remove("seo");
        } else {
            next.insert("seo".into(), Value::Object(seo));
        }
    }
    Value::Object(next)
}

fn seo_handle(details: &Value) -> Option<&Value> {
    details.get("seo").and_then(|seo| seo.get("handle"))
}

pub async fn handle_taken(db: &Db, place: &Place, handle: &str, except_id: Option<&str>) -> Result<bool, Error> {
    let held = sql_one(
        db,
        "SELECT id FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND details -> 'seo' ->> 'handle' = $3 AND ($4::uuid IS NULL OR id <> $4) LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), handle, except_id],
    )
    .await?;
    Ok(held.is_some())
}

async fn claim_handle(db: &Db, place: &Place, handle: Option<&str>, product_id: Option<&str>) -> Result<(), Error> {
    let Some(handle) = handle else { return Ok(()) };
    db.query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", params![format!("payments.product-handle:{}:{handle}", place.sub_account_id)]).await?;
    if handle_taken(db, place, handle, product_id).await? {
        return Err(invalid("seo.handle", format!("Another product's page address already ends with \"{handle}\". Choose another handle.")).into());
    }
    Ok(())
}

fn product_add() -> Schema {
    let mut shape = vec![
        ("name", z::string().trim().min(1)),
        ("description", z::string().optional()),
        ("prices", z::array(price_input()).min(1)),
        ("allowBackorders", z::boolean().optional()),
    ];
    shape.extend(details_input());
    z::object(shape)
}

pub fn product_change() -> Schema {
    let mut shape = vec![
        ("id", id()),
        ("name", z::string().trim().min(1).optional()),
        ("description", z::string().nullable().optional()),
        ("prices", z::array(price_input()).optional()),
        ("options", z::array(z::object([("option", z::string().min(1)), ("values", z::array(z::string().min(1)).min(1))])).optional()),
        (
            "variants",
            z::array(z::object([
                ("options", z::record(z::string(), z::string())),
                ("sku", z::string().optional()),
                ("stock", z::whole_number_in(Some(0.0), None).nullable().optional()),
                ("price", money_input_schema().optional()),
            ]))
            .optional(),
        ),
        ("allowBackorders", z::boolean().optional()),
    ];
    shape.extend(details_input());
    z::object(shape)
}

pub async fn add_product(ctx: &Ctx, input: &Value) -> Result<Value, Error> {
    let place = place_of(ctx)?;
    let db = db_of(ctx)?;
    for (i, p) in arr(input, "prices").iter().enumerate() {
        check_amount(&format!("prices.{i}.amount"), get(p, "amount"), &price_what(get(p, "amount")))?;
    }
    let id = new_id();
    let details = details_with(&json!({}), input);
    claim_handle(db, &place, seo_handle(&details).and_then(Value::as_str), None).await?;
    db.query(
        "INSERT INTO payments.products (sub_account_id, account_id, id, name, description, allow_backorders, details, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            get(input, "name"),
            given(input, "description"),
            input.get("allowBackorders").and_then(Value::as_bool).unwrap_or(false),
            stringify(&details)
        ],
    )
    .await?;
    add_product_record(db, &place, &id).await?;
    add_public_token(db, &NewPublicToken { kind: PRODUCT_TOKEN.into(), value: Some(id.clone()), expires_at: None, uuid: false }).await?;
    log_place(ctx, "product", &place, &id, None).await?;
    let mut price_ids = Vec::new();
    for (position, price) in arr(input, "prices").iter().enumerate() {
        price_ids.push(insert_price(ctx, &place, &id, price, position as i64).await?);
    }
    Ok(json!({ "id": id, "priceIds": price_ids }))
}

async fn deactivate_price(ctx: &Ctx, db: &Db, place: &Place, price_id: &str) -> Result<(), Error> {
    let before = snap_place(db, "price", place, price_id).await?;
    db.query(
        "UPDATE payments.prices SET active = false, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), price_id],
    )
    .await?;
    log_place(ctx, "price", place, price_id, before.as_ref()).await?;
    Ok(())
}

pub async fn change_product(ctx: &Ctx, input: &Value) -> Result<Value, Error> {
    let place = place_of(ctx)?;
    let db = db_of(ctx)?;
    let product = product_row(db, &place, &st(input, "id"), true, false).await?.ok_or_else(not_found)?;
    let product_id = st(&product, "id");
    let mut changes = 0i64;
    let product_before = snap_place(db, "product", &place, &product_id).await?;
    let next_name = given(input, "name").unwrap_or(get(&product, "name")).clone();
    let next_description = input.get("description").unwrap_or(get(&product, "description")).clone();
    let next_options = given(input, "options").unwrap_or(get(&product, "options")).clone();
    let next_backorders = given(input, "allowBackorders").unwrap_or(get(&product, "allow_backorders")).clone();
    let product_details = match get(&product, "details") {
        Value::Null => json!({}),
        other => other.clone(),
    };
    let next_details = details_with(&product_details, input);
    if seo_handle(&next_details) != product.get("details").and_then(seo_handle) {
        claim_handle(db, &place, seo_handle(&next_details).and_then(Value::as_str), Some(&product_id)).await?;
    }
    let product_changed = !same(&next_name, get(&product, "name"))
        || !same(&next_description, get(&product, "description"))
        || !same_value(&next_options, get(&product, "options"))
        || !same(&next_backorders, get(&product, "allow_backorders"))
        || !same_value(&next_details, &product_details);
    if product_changed {
        db.query(
            "UPDATE payments.products SET name = $4, description = $5, options = $6, allow_backorders = $7, details = $8, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![
                place.sub_account_id.as_str(),
                place.account_id.as_str(),
                product_id.as_str(),
                &next_name,
                &next_description,
                stringify(&next_options),
                &next_backorders,
                stringify(&next_details)
            ],
        )
        .await?;
        log_place(ctx, "product", &place, &product_id, product_before.as_ref()).await?;
        changes += 1;
    }

    let mut price_ids: Vec<String> = Vec::new();
    if let Some(prices) = given(input, "prices").and_then(Value::as_array) {
        for (i, p) in prices.iter().enumerate() {
            check_amount(&format!("prices.{i}.amount"), get(p, "amount"), &price_what(get(p, "amount")))?;
        }
        let existing = sql_rows(
            db,
            "SELECT * FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND deleted_at IS NULL ORDER BY position, id FOR UPDATE",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id.as_str()],
        )
        .await?;
        let mut kept_ids: HashSet<String> = HashSet::new();
        let mut position = existing.iter().fold(0, |max, p| max.max(n(p, "position") + 1));
        for (i, given_price) in prices.iter().enumerate() {
            let Some(given_id) = given_price.get("id").filter(|v| !v.is_null()) else {
                price_ids.push(insert_price(ctx, &place, &product_id, given_price, position).await?);
                position += 1;
                changes += 1;
                continue;
            };
            let Some(old) = existing.iter().find(|p| get(p, "id") == given_id) else {
                return Err(invalid(format!("prices.{i}.id"), "No such price on this product.").into());
            };
            let old_id = st(old, "id");
            kept_ids.insert(old_id.clone());
            price_ids.push(old_id.clone());
            let old_interval = get(old, "interval");
            let old_every = if get(old, "every").is_null() { 1 } else { n(old, "every") };
            let recurring = match given(given_price, "recurring") {
                Some(r) => Some(r.clone()),
                None if old_interval.is_null() => None,
                None => Some(json!({ "interval": old_interval, "every": old_every })),
            };
            let amount = get(given_price, "amount");
            let same_amount = num(get(old, "amount_micros")) as f64 == crate::util::numf(get(amount, "amountMicros")) && get(old, "currency") == get(amount, "currency");
            let given_interval = recurring.as_ref().map_or(&Value::Null, |r| get(r, "interval"));
            let given_every = recurring.as_ref().map_or(&Value::Null, |r| get(r, "every"));
            let old_cycle_every = if old_interval.is_null() { Value::Null } else { json!(old_every) };
            let same_recurring = same(given_interval, old_interval) && same(given_every, &old_cycle_every);
            let active = given_price.get("active").and_then(Value::as_bool).unwrap_or(true);
            if same_amount && same_recurring {
                if active != b(old, "active") {
                    let before = snap_place(db, "price", &place, &old_id).await?;
                    db.query(
                        "UPDATE payments.prices SET active = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                        params![place.sub_account_id.as_str(), place.account_id.as_str(), old_id.as_str(), active],
                    )
                    .await?;
                    log_place(ctx, "price", &place, &old_id, before.as_ref()).await?;
                    changes += 1;
                }
                continue;
            }
            if price_used(db, &place, &old_id).await? {
                if b(old, "active") {
                    deactivate_price(ctx, db, &place, &old_id).await?;
                }
                let mut fresh = Map::new();
                fresh.insert("amount".into(), amount.clone());
                if let Some(r) = &recurring {
                    fresh.insert("recurring".into(), r.clone());
                }
                fresh.insert("active".into(), json!(active));
                let made = insert_price(ctx, &place, &product_id, &Value::Object(fresh), position).await?;
                position += 1;
                if let Some(last) = price_ids.last_mut() {
                    *last = made;
                }
            } else {
                let before = snap_place(db, "price", &place, &old_id).await?;
                db.query(
                    "UPDATE payments.prices SET amount_micros = $4, currency = $5, interval = $6, every = $7, active = $8, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    params![
                        place.sub_account_id.as_str(),
                        place.account_id.as_str(),
                        old_id.as_str(),
                        get(amount, "amountMicros"),
                        get(amount, "currency"),
                        given_interval,
                        given_every,
                        active
                    ],
                )
                .await?;
                log_place(ctx, "price", &place, &old_id, before.as_ref()).await?;
            }
            changes += 1;
        }
        for old in &existing {
            let old_id = st(old, "id");
            if kept_ids.contains(&old_id) || !b(old, "active") {
                continue;
            }
            deactivate_price(ctx, db, &place, &old_id).await?;
            changes += 1;
        }
    }

    if let Some(variants) = given(input, "variants").and_then(Value::as_array) {
        let options = next_options.as_array().cloned().unwrap_or_default();
        for (i, v) in variants.iter().enumerate() {
            if let Some(map) = get(v, "options").as_object() {
                for option in madops_base::js::js_keys(map) {
                    let value = &map[option];
                    let known = options.iter().find(|o| get(o, "option").as_str() == Some(option.as_str()));
                    if !known.is_some_and(|k| arr(k, "values").iter().any(|x| same(x, value))) {
                        return Err(invalid(format!("variants.{i}.options"), format!("\"{option}: {}\" is not one of the product's options.", crate::util::js_string(value))).into());
                    }
                }
            }
            if let Some(price) = given(v, "price") {
                check_amount(&format!("variants.{i}.price"), price, "A variant price")?;
            }
        }
        let existing = sql_rows(
            db,
            "SELECT * FROM payments.variants WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND deleted_at IS NULL ORDER BY id FOR UPDATE",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id.as_str()],
        )
        .await?;
        let mut kept_ids: HashSet<String> = HashSet::new();
        for v in variants {
            let v_options = get(v, "options");
            let Some(old) = existing.iter().find(|e| same_options(get(e, "options"), v_options)) else {
                let id = new_id();
                let sku = match given(v, "sku") {
                    Some(sku) => sku.clone(),
                    None => json!(sku_for(next_name.as_str().unwrap_or_default(), v_options)),
                };
                let price = given(v, "price");
                db.query(
                    "INSERT INTO payments.variants (sub_account_id, account_id, id, product_id, options, sku, stock, price_micros, currency, created_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, clock_timestamp())",
                    params![
                        place.sub_account_id.as_str(),
                        place.account_id.as_str(),
                        id.as_str(),
                        product_id.as_str(),
                        stringify(v_options),
                        sku,
                        given(v, "stock"),
                        price.map(|p| get(p, "amountMicros")),
                        price.map(|p| get(p, "currency"))
                    ],
                )
                .await?;
                log_place(ctx, "variant", &place, &id, None).await?;
                kept_ids.insert(id);
                changes += 1;
                continue;
            };
            let old_id = st(old, "id");
            kept_ids.insert(old_id.clone());
            let sku = given(v, "sku").unwrap_or(get(old, "sku")).clone();
            let stock = v.get("stock").unwrap_or(get(old, "stock")).clone();
            let (price, currency) = match v.get("price") {
                None => (get(old, "price_micros").clone(), get(old, "currency").clone()),
                Some(p) => (json!(crate::util::js_string(get(p, "amountMicros"))), get(p, "currency").clone()),
            };
            if same(&sku, get(old, "sku")) && same(&stock, get(old, "stock")) && same(&price, get(old, "price_micros")) && same(&currency, get(old, "currency")) {
                continue;
            }
            let before = snap_place(db, "variant", &place, &old_id).await?;
            db.query(
                "UPDATE payments.variants SET sku = $4, stock = $5, price_micros = $6, currency = $7, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), old_id.as_str(), &sku, &stock, &price, &currency],
            )
            .await?;
            log_place(ctx, "variant", &place, &old_id, before.as_ref()).await?;
            changes += 1;
        }
        for old in &existing {
            let old_id = st(old, "id");
            if kept_ids.contains(&old_id) {
                continue;
            }
            let before = snap_place(db, "variant", &place, &old_id).await?;
            db.query(
                "UPDATE payments.variants SET deleted_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), old_id.as_str()],
            )
            .await?;
            log_place(ctx, "variant", &place, &old_id, before.as_ref()).await?;
            changes += 1;
        }
    }
    Ok(json!({ "id": product_id, "changes": changes, "priceIds": price_ids }))
}

async fn own_products(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<(), Error> {
    for (i, id) in ids.iter().enumerate() {
        if product_row(db_of(ctx)?, place, id, false, false).await?.is_none() {
            return Err(invalid(format!("productIds.{i}"), "No such product in this Sub-account.").into());
        }
    }
    Ok(())
}

fn coupon_name() -> Schema {
    z::string().trim().min(1).max(200)
}

fn durations() -> Schema {
    z::enumeration(&["once", "repeating", "forever"])
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let made = add_product(&ctx, &input).await?;
    let row = product_row(db, &place, &st(&made, "id"), false, false).await?.ok_or_else(not_found)?;
    product_out(db, &place, &row, Some(&ctx.visibility)).await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let done = change_product(&ctx, &input).await?;
    let row = product_row(db, &place, &st(&done, "id"), false, false).await?.ok_or_else(not_found)?;
    let out = product_out(db, &place, &row, Some(&ctx.visibility)).await?;
    Ok(if n(&done, "changes") == 0 { kept(&ctx, out) } else { out })
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let product = product_row(db, &place, &st(&input, "id"), true, false).await?.ok_or_else(not_found)?;
    let product_id = st(&product, "id");
    let before = snap_place(db, "product", &place, &product_id).await?;
    db.query(
        "UPDATE payments.products SET trashed_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id.as_str()],
    )
    .await?;
    log_place(&ctx, "product", &place, &product_id, before.as_ref()).await?;
    mirror_product_trash(db, &place, std::slice::from_ref(&product_id)).await?;
    let row = product_row(db, &place, &product_id, false, true).await?.ok_or_else(not_found)?;
    product_out(db, &place, &row, Some(&ctx.visibility)).await
}

async fn adjust(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let variant = sql_one(
        db,
        "SELECT * FROM payments.variants WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&input, "variantId")],
    )
    .await?
    .ok_or_else(not_found)?;
    let change = n(&input, "change");
    if change == 0 {
        return Ok(kept(&ctx, variant_out(&variant)));
    }
    let stock = if get(&variant, "stock").is_null() { 0 } else { n(&variant, "stock") };
    if stock + change < 0 {
        let there = if stock == 1 { "is 1".to_owned() } else { format!("are {stock}") };
        return Err(invalid("change", format!("Stock cannot go below zero: there {there} in stock.")).into());
    }
    let variant_id = st(&variant, "id");
    let before = snap_place(db, "variant", &place, &variant_id).await?;
    db.query(
        "UPDATE payments.variants SET stock = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), variant_id.as_str(), stock + change],
    )
    .await?;
    log_place(&ctx, "variant", &place, &variant_id, before.as_ref()).await?;
    let row = sql_one(
        db,
        "SELECT * FROM payments.variants WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), variant_id.as_str()],
    )
    .await?
    .ok_or_else(not_found)?;
    Ok(variant_out(&row))
}

fn rate_shown(bps: i64) -> String {
    js_number(bps as f64 / 100.0)
}

async fn tax_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let rate = n(&input, "rateBps");
    if !(0..=10_000).contains(&rate) {
        return Err(invalid("rateBps", format!("The rate {}% is not between 0% and 100%.", rate_shown(rate))).into());
    }
    let product_ids = strings(&input, "productIds");
    own_products(&ctx, &place, &product_ids).await?;
    let id = new_id();
    let region = get(&input, "region");
    db.query(
        "INSERT INTO payments.tax_rates (sub_account_id, account_id, id, label, rate_bps, country, city, region, product_ids, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            get(&input, "label"),
            rate,
            get(region, "country"),
            get(region, "city"),
            get(region, "region"),
            product_ids
        ],
    )
    .await?;
    log_place(&ctx, "tax-rate", &place, &id, None).await?;
    let row = sql_one(
        db,
        "SELECT * FROM payments.tax_rates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
    )
    .await?
    .ok_or_else(not_found)?;
    Ok(tax_rate_out(&row))
}

fn micros_or_null(value: &Value) -> Option<i64> {
    if value.is_null() { None } else { Some(num(value)) }
}

async fn settings_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let fee_given: Option<Value> = match input.get("lateFee") {
        Some(fee) => Some(fee.clone()),
        None => input.get("invoicing").and_then(|i| i.get("lateFee")).cloned(),
    };
    let has_kind = |fee: &Value| fee.as_object().is_some_and(|m| m.contains_key("kind"));
    let flat_fee: Option<Value> = fee_given.as_ref().filter(|fee| !fee.is_null() && !has_kind(fee)).cloned();
    let full_fee: Option<Value> = fee_given.as_ref().map(|fee| if !fee.is_null() && has_kind(fee) { fee.clone() } else { Value::Null });
    if let Some(flat) = &flat_fee {
        let amount = get(flat, "amount");
        if n(amount, "amountMicros") < 0 {
            return Err(invalid("lateFee.amount", format!("The late fee cannot be negative ({}).", format(n(amount, "amountMicros"), &st(amount, "currency")))).into());
        }
        check_amount("lateFee.amount", amount, "The late fee")?;
    }
    let rates = tax_rates(db, &place).await?;
    let given_rates = arr(&input, "taxRates");
    for (i, r) in given_rates.iter().enumerate() {
        if !rates.iter().any(|x| get(x, "id") == get(r, "id")) {
            return Err(invalid(format!("taxRates.{i}.id"), "No such tax rate in this Sub-account.").into());
        }
        let rate = n(r, "rateBps");
        if !(0..=10_000).contains(&rate) {
            return Err(invalid(format!("taxRates.{i}.rateBps"), format!("The rate {}% is not between 0% and 100%.", rate_shown(rate))).into());
        }
    }
    let account = sales_account(db, &place).await?;
    let supported = methods_of(&deps, account.as_ref()).await?;
    for kind in ["invoices", "links", "forms"] {
        for (i, m) in arr(get(&input, "methods"), kind).iter().enumerate() {
            let name = m.as_str().unwrap_or_default();
            if !supported.iter().any(|x| x == name) {
                return Err(invalid(format!("methods.{kind}.{i}"), format!("The Payment account does not support {name}; it supports {}.", supported.join(", "))).into());
            }
        }
    }
    let mut changes = 0;
    for r in given_rates {
        let rate_id = st(r, "id");
        let Some(old) = rates.iter().find(|x| st(x, "id") == rate_id) else { continue };
        if n(old, "rate_bps") == n(r, "rateBps") {
            continue;
        }
        let before = crate::common::snap(db, "tax-rate", &crate::common::RowPlace::from(&place), &rate_id, true).await?;
        db.query(
            "UPDATE payments.tax_rates SET rate_bps = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), rate_id.as_str(), n(r, "rateBps")],
        )
        .await?;
        log_place(&ctx, "tax-rate", &place, &rate_id, before.as_ref()).await?;
        changes += 1;
    }
    let current = settings_of(db, &place, true).await?;
    let current_invoicing = match get(&current, "invoicing") {
        Value::Null => json!({}),
        other => other.clone(),
    };
    let late_fee_micros = match (&fee_given, &flat_fee) {
        (None, _) => get(&current, "late_fee_micros").clone(),
        (Some(_), None) => Value::Null,
        (Some(_), Some(flat)) => json!(crate::util::js_string(get(get(flat, "amount"), "amountMicros"))),
    };
    let late_fee_currency = match (&fee_given, &flat_fee) {
        (None, _) => get(&current, "late_fee_currency").clone(),
        (Some(_), None) => Value::Null,
        (Some(_), Some(flat)) => get(get(flat, "amount"), "currency").clone(),
    };
    let late_fee_after_days = match (&fee_given, &flat_fee) {
        (None, _) => get(&current, "late_fee_after_days").clone(),
        (Some(_), None) => Value::Null,
        (Some(_), Some(flat)) => get(flat, "afterDays").clone(),
    };
    let currency = place_currency(db, &place).await?;
    let invoicing = invoicing_with(&current_invoicing, input.get("invoicing"), full_fee.as_ref(), &currency)?;
    let retry_days = match input.get("retries") {
        Some(retries) => {
            let mut days: Vec<i64> = Vec::new();
            for d in arr(retries, "afterDays") {
                let d = num(d);
                if !days.contains(&d) {
                    days.push(d);
                }
            }
            days.sort();
            json!(days)
        }
        None => get(&current, "retry_days").clone(),
    };
    let mut methods: JsonObject = get(&current, "methods").as_object().cloned().unwrap_or_default();
    if let Some(given_methods) = get(&input, "methods").as_object() {
        for key in madops_base::js::js_keys(given_methods) {
            methods.insert(key.clone(), given_methods[key].clone());
        }
    }
    let mut next = Map::new();
    next.insert("prices_include_tax".into(), given(&input, "pricesIncludeTax").unwrap_or(get(&current, "prices_include_tax")).clone());
    next.insert("automatic_tax".into(), given(&input, "automaticTax").unwrap_or(get(&current, "automatic_tax")).clone());
    next.insert("reminder_days".into(), given(&input, "reminderDays").unwrap_or(get(&current, "reminder_days")).clone());
    next.insert("late_fee_micros".into(), late_fee_micros);
    next.insert("late_fee_currency".into(), late_fee_currency);
    next.insert("late_fee_after_days".into(), late_fee_after_days);
    next.insert("invoicing".into(), invoicing);
    next.insert("retry_days".into(), retry_days);
    next.insert("retry_then_cancel".into(), input.get("retries").and_then(|r| given(r, "thenCancel")).unwrap_or(get(&current, "retry_then_cancel")).clone());
    next.insert("methods".into(), Value::Object(methods));
    next.insert("guest_checkout".into(), given(&input, "guestCheckout").unwrap_or(get(&current, "guest_checkout")).clone());
    let mut merged = current.as_object().cloned().unwrap_or_default();
    for (k, v) in &next {
        merged.insert(k.clone(), v.clone());
    }
    if same_value(&invoicing_out(&Value::Object(merged)), &invoicing_out(&current)) {
        next.insert("invoicing".into(), current_invoicing.clone());
    }
    let field = |key: &str| next.get(key).unwrap_or(&Value::Null);
    let unchanged = same(field("prices_include_tax"), get(&current, "prices_include_tax"))
        && same(field("automatic_tax"), get(&current, "automatic_tax"))
        && same_value(field("reminder_days"), get(&current, "reminder_days"))
        && micros_or_null(field("late_fee_micros")) == micros_or_null(get(&current, "late_fee_micros"))
        && same(field("late_fee_currency"), get(&current, "late_fee_currency"))
        && same(field("late_fee_after_days"), get(&current, "late_fee_after_days"))
        && same_value(field("retry_days"), get(&current, "retry_days"))
        && same(field("retry_then_cancel"), get(&current, "retry_then_cancel"))
        && same_value(field("methods"), get(&current, "methods"))
        && same(field("guest_checkout"), get(&current, "guest_checkout"))
        && same_value(field("invoicing"), &current_invoicing);
    if !unchanged {
        let settings_id = match s(&current, "id") {
            Some(existing) => existing,
            None => {
                let made = new_id();
                db.query(
                    "INSERT INTO payments.settings (sub_account_id, account_id, id) VALUES ($1, $2, $3)",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), made.as_str()],
                )
                .await?;
                made
            }
        };
        let before = snap_place(db, "payment-settings", &place, &settings_id).await?;
        db.query(
            "UPDATE payments.settings SET prices_include_tax = $3, automatic_tax = $4, reminder_days = $5, late_fee_micros = $6, late_fee_currency = $7,
             late_fee_after_days = $8, retry_days = $9, retry_then_cancel = $10, methods = $11, guest_checkout = $12, invoicing = $13, version = version + 1
           WHERE sub_account_id = $1 AND account_id = $2",
            params![
                place.sub_account_id.as_str(),
                place.account_id.as_str(),
                field("prices_include_tax"),
                field("automatic_tax"),
                field("reminder_days"),
                field("late_fee_micros"),
                field("late_fee_currency"),
                field("late_fee_after_days"),
                field("retry_days"),
                field("retry_then_cancel"),
                stringify(field("methods")),
                field("guest_checkout"),
                stringify(field("invoicing"))
            ],
        )
        .await?;
        log_place(&ctx, "payment-settings", &place, &settings_id, before.as_ref()).await?;
        changes += 1;
    }
    if changes == 0 {
        business_event(&ctx, "payments.settings.saved", None, json!({ "changed": false }));
    }
    settings_out(db, &place).await
}

fn day_part(value: &Value) -> String {
    value.as_str().unwrap_or_default().chars().take(10).collect()
}

fn same_instant(a: &Value, b: &Value) -> bool {
    match (a.is_null(), b.is_null()) {
        (true, true) => true,
        (false, false) => matches!((ms_of(a), ms_of(b)), (Some(x), Some(y)) if x == y),
        _ => false,
    }
}

fn sorted_ids(value: &Value) -> Value {
    let mut ids: Vec<Value> = value.as_array().cloned().unwrap_or_default();
    ids.sort_by_key(crate::util::js_string);
    Value::Array(ids)
}

fn or_null(value: Option<&Value>) -> &Value {
    value.unwrap_or(&Value::Null)
}

async fn coupon_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let percent = given(&input, "percentOffBps");
    let amount_off = given(&input, "amountOff");
    if percent.is_none() == amount_off.is_none() {
        return Err(invalid("percentOffBps", "Give either a percentage off or an amount off, not both and not neither.").into());
    }
    if percent.is_some_and(|p| !(1..=10_000).contains(&num(p))) {
        return Err(invalid("percentOffBps", "A percentage off is between 0.01% and 100%.").into());
    }
    if let Some(off) = amount_off {
        if n(off, "amountMicros") <= 0 {
            return Err(invalid("amountOff", "An amount off is more than zero.").into());
        }
        check_amount("amountOff", off, "The amount off")?;
    }
    let product_ids = strings(&input, "productIds");
    own_products(&ctx, &place, &product_ids).await?;
    let starts_at = given(&input, "startsAt");
    let ends_at = given(&input, "endsAt");
    if let (Some(starts), Some(ends)) = (starts_at, ends_at) {
        if matches!((ms_of(ends), ms_of(starts)), (Some(e), Some(s)) if e < s) {
            return Err(invalid("endsAt", format!("The coupon would end ({}) before it starts ({}).", day_part(ends), day_part(starts))).into());
        }
    }
    let code = st(&input, "code");
    let taken = sql_one(
        db,
        "SELECT * FROM payments.coupons WHERE sub_account_id = $1 AND account_id = $2 AND upper(code) = upper($3) AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), code.as_str()],
    )
    .await?;
    if let Some(taken) = taken {
        let was = coupon_out(&taken);
        let unchanged = same(get(&was, "code"), get(&input, "code"))
            && same(get(&was, "name"), or_null(given(&input, "name")))
            && same(get(&was, "percentOffBps"), or_null(percent))
            && same_value(get(&was, "amountOff"), or_null(amount_off))
            && same_value(&sorted_ids(get(&was, "productIds")), &sorted_ids(&json!(product_ids)))
            && same_instant(get(&was, "startsAt"), or_null(starts_at))
            && same_instant(get(&was, "endsAt"), or_null(ends_at))
            && same(get(&was, "maxRedemptions"), or_null(given(&input, "maxRedemptions")))
            && same(get(&was, "perCustomer"), or_null(given(&input, "perCustomer")))
            && same(get(&was, "duration"), get(&input, "duration"))
            && same(get(&was, "cycles"), or_null(given(&input, "cycles")));
        if unchanged {
            return Ok(kept(&ctx, was));
        }
        return Err(invalid("code", format!("The code {code} is taken.")).into());
    }
    let id = new_id();
    db.query(
        "INSERT INTO payments.coupons (sub_account_id, account_id, id, code, percent_off_bps, amount_off_micros, currency, product_ids, starts_at, ends_at, max_redemptions,
           per_customer, duration, cycles, name, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            code.as_str(),
            percent,
            amount_off.map(|a| get(a, "amountMicros")),
            amount_off.map(|a| get(a, "currency")),
            product_ids,
            starts_at,
            ends_at,
            given(&input, "maxRedemptions"),
            given(&input, "perCustomer"),
            get(&input, "duration"),
            given(&input, "cycles"),
            given(&input, "name")
        ],
    )
    .await?;
    log_place(&ctx, "coupon", &place, &id, None).await?;
    let row = sql_one(
        db,
        "SELECT * FROM payments.coupons WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
    )
    .await?
    .ok_or_else(not_found)?;
    keep_coupon_expiry(&ctx, &row, None).await?;
    Ok(coupon_out(&row))
}

fn when(given: Option<&Value>, kept: &Value) -> Option<i64> {
    match given {
        None => ms_of(kept),
        Some(Value::Null) => None,
        Some(v) => ms_of(v),
    }
}

async fn coupon_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = sql_one(
        db,
        "SELECT * FROM payments.coupons WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&input, "id")],
    )
    .await?
    .ok_or_else(not_found)?;
    let percent = given(&input, "percentOffBps");
    let amount_off = given(&input, "amountOff");
    if percent.is_some() && amount_off.is_some() {
        return Err(invalid("percentOffBps", "Give either a percentage off or an amount off, not both.").into());
    }
    if percent.is_some_and(|p| !(1..=10_000).contains(&num(p))) {
        return Err(invalid("percentOffBps", "A percentage off is between 0.01% and 100%.").into());
    }
    if let Some(off) = amount_off {
        if n(off, "amountMicros") <= 0 {
            return Err(invalid("amountOff", "An amount off is more than zero.").into());
        }
        check_amount("amountOff", off, "The amount off")?;
    }
    own_products(&ctx, &place, &strings(&input, "productIds")).await?;
    let next_name = match input.get("name") {
        None => get(&row, "name").clone(),
        Some(v) => v.clone(),
    };
    let next_active = given(&input, "active").unwrap_or(get(&row, "active")).clone();
    let next_starts = when(input.get("startsAt"), get(&row, "starts_at"));
    let next_ends = when(input.get("endsAt"), get(&row, "ends_at"));
    let next_max = input.get("maxRedemptions").unwrap_or(get(&row, "max_redemptions")).clone();
    let next_per_customer = input.get("perCustomer").unwrap_or(get(&row, "per_customer")).clone();
    let next_code = given(&input, "code").unwrap_or(get(&row, "code")).clone();
    let next_percent = if amount_off.is_some() { Value::Null } else { percent.unwrap_or(get(&row, "percent_off_bps")).clone() };
    let next_amount_micros = match (percent, amount_off) {
        (Some(_), _) => Value::Null,
        (None, Some(off)) => json!(crate::util::js_string(get(off, "amountMicros"))),
        (None, None) => get(&row, "amount_off_micros").clone(),
    };
    let next_currency = match (percent, amount_off) {
        (Some(_), _) => Value::Null,
        (None, Some(off)) => get(off, "currency").clone(),
        (None, None) => get(&row, "currency").clone(),
    };
    let next_product_ids = given(&input, "productIds").unwrap_or(get(&row, "product_ids")).clone();
    let next_duration = given(&input, "duration").unwrap_or(get(&row, "duration")).clone();
    let next_cycles = input.get("cycles").unwrap_or(get(&row, "cycles")).clone();
    let terms: [(&str, bool); 6] = [
        ("code", !same(&next_code, get(&row, "code"))),
        ("percentOffBps", !same(&next_percent, get(&row, "percent_off_bps"))),
        ("amountOff", micros_or_null(&next_amount_micros) != micros_or_null(get(&row, "amount_off_micros")) || !same(&next_currency, get(&row, "currency"))),
        ("productIds", !same_value(&sorted_ids(&next_product_ids), &sorted_ids(get(&row, "product_ids")))),
        ("duration", !same(&next_duration, get(&row, "duration"))),
        ("cycles", !same(&next_cycles, get(&row, "cycles"))),
    ];
    let changed_term = terms.iter().find(|(_, changed)| *changed).map(|(term, _)| *term);
    let redemptions = n(&row, "redemptions");
    if let Some(term) = changed_term {
        if redemptions > 0 {
            let times = if redemptions == 1 { "time" } else { "times" };
            return Err(invalid(
                term,
                format!("This coupon was used {redemptions} {times}, so its code, what it takes off, its products and how long it lasts stay: switch it off and add a new one instead."),
            )
            .into());
        }
    }
    if let (Some(starts), Some(ends)) = (next_starts, next_ends) {
        if ends < starts {
            return Err(invalid(if input.get("endsAt").is_none() { "startsAt" } else { "endsAt" }, "The coupon would end before it starts.").into());
        }
    }
    if !next_max.is_null() && num(&next_max) < redemptions {
        return Err(invalid("maxRedemptions", format!("This coupon was used {redemptions} times already, so it cannot be limited to fewer.")).into());
    }
    let row_id = st(&row, "id");
    if !same(&next_code, get(&row, "code")) {
        let taken = sql_one(
            db,
            "SELECT id FROM payments.coupons WHERE sub_account_id = $1 AND account_id = $2 AND upper(code) = upper($3) AND id <> $4 AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), &next_code, row_id.as_str()],
        )
        .await?;
        if taken.is_some() {
            return Err(invalid("code", format!("The code {} is taken.", crate::util::js_string(&next_code))).into());
        }
    }
    let unchanged = changed_term.is_none()
        && same(&next_name, get(&row, "name"))
        && same(&next_active, get(&row, "active"))
        && next_starts == ms_of(get(&row, "starts_at"))
        && next_ends == ms_of(get(&row, "ends_at"))
        && same(&next_max, get(&row, "max_redemptions"))
        && same(&next_per_customer, get(&row, "per_customer"));
    if unchanged {
        return Ok(kept(&ctx, coupon_out(&row)));
    }
    let before = snap_place(db, "coupon", &place, &row_id).await?;
    db.query(
        "UPDATE payments.coupons SET name = $4, active = $5, starts_at = $6, ends_at = $7, max_redemptions = $8, per_customer = $9, code = $10, percent_off_bps = $11,
           amount_off_micros = $12, currency = $13, product_ids = $14, duration = $15, cycles = $16, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            row_id.as_str(),
            &next_name,
            &next_active,
            next_starts.map(iso_ms),
            next_ends.map(iso_ms),
            &next_max,
            &next_per_customer,
            &next_code,
            &next_percent,
            &next_amount_micros,
            &next_currency,
            &next_product_ids,
            &next_duration,
            &next_cycles
        ],
    )
    .await?;
    log_place(&ctx, "coupon", &place, &row_id, before.as_ref()).await?;
    let after = sql_one(
        db,
        "SELECT * FROM payments.coupons WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
    )
    .await?
    .ok_or_else(not_found)?;
    keep_coupon_expiry(&ctx, &after, Some(ms_of(get(&row, "ends_at")))).await?;
    Ok(coupon_out(&after))
}

async fn shipping_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let kind = st(&input, "kind");
    let amount = given(&input, "amount");
    let free_above = given(&input, "freeAbove");
    if kind == "flat" && amount.is_none() {
        return Err(invalid("amount", "A flat rate needs an amount.").into());
    }
    if let Some(a) = amount {
        check_amount("amount", a, "The shipping amount")?;
    }
    if let Some(f) = free_above {
        check_amount("freeAbove", f, "The free-shipping threshold")?;
    }
    if let (Some(a), Some(f)) = (amount, free_above) {
        if get(f, "currency") != get(a, "currency") {
            return Err(invalid(
                "freeAbove",
                format!(
                    "A shipping rate is in one currency: its amount is in {}, so its free-shipping threshold cannot be in {}.",
                    st(a, "currency"),
                    st(f, "currency")
                ),
            )
            .into());
        }
    }
    let id = new_id();
    let amount_micros = match amount {
        Some(a) => get(a, "amountMicros").clone(),
        None if kind == "pickup" => json!(0),
        None => Value::Null,
    };
    let currency = match amount.or(free_above) {
        Some(m) => st(m, "currency"),
        None => place_currency(db, &place).await?,
    };
    db.query(
        "INSERT INTO payments.shipping_rates (sub_account_id, account_id, id, label, countries, kind, amount_micros, free_above_micros, currency, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            get(&input, "label"),
            strings(&input, "countries"),
            kind.as_str(),
            amount_micros,
            free_above.map(|f| get(f, "amountMicros")),
            currency
        ],
    )
    .await?;
    log_place(&ctx, "shipping-rate", &place, &id, None).await?;
    let row = sql_one(
        db,
        "SELECT * FROM payments.shipping_rates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
    )
    .await?
    .ok_or_else(not_found)?;
    Ok(shipping_out(&row))
}

async fn shipping_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = sql_one(
        db,
        "SELECT * FROM payments.shipping_rates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&input, "id")],
    )
    .await?
    .ok_or_else(not_found)?;
    let amount = given(&input, "amount");
    let free_above = given(&input, "freeAbove");
    if let Some(a) = amount {
        check_amount("amount", a, "The shipping amount")?;
    }
    if let Some(f) = free_above {
        check_amount("freeAbove", f, "The free-shipping threshold")?;
    }
    for (path, money) in [("amount", amount), ("freeAbove", free_above)] {
        if let Some(m) = money {
            if get(m, "currency") != get(&row, "currency") {
                return Err(invalid(
                    path,
                    format!("This shipping rate is in {}, so it cannot be changed to an amount in {}.", crate::util::js_string(get(&row, "currency")), st(m, "currency")),
                )
                .into());
            }
        }
    }
    let next_amount = match amount {
        Some(a) => json!(crate::util::js_string(get(a, "amountMicros"))),
        None => get(&row, "amount_micros").clone(),
    };
    let next_free_above = match input.get("freeAbove") {
        None => get(&row, "free_above_micros").clone(),
        Some(Value::Null) => Value::Null,
        Some(f) => json!(crate::util::js_string(get(f, "amountMicros"))),
    };
    let active = given(&input, "active").unwrap_or(get(&row, "active")).clone();
    if same(&next_amount, get(&row, "amount_micros")) && same(&next_free_above, get(&row, "free_above_micros")) && same(&active, get(&row, "active")) {
        return Ok(kept(&ctx, shipping_out(&row)));
    }
    let row_id = st(&row, "id");
    let before = snap_place(db, "shipping-rate", &place, &row_id).await?;
    db.query(
        "UPDATE payments.shipping_rates SET amount_micros = $4, free_above_micros = $5, active = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), &next_amount, &next_free_above, &active],
    )
    .await?;
    log_place(&ctx, "shipping-rate", &place, &row_id, before.as_ref()).await?;
    let after = sql_one(
        db,
        "SELECT * FROM payments.shipping_rates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
    )
    .await?
    .ok_or_else(not_found)?;
    Ok(shipping_out(&after))
}

fn settings_sensitive(input: &Value) -> bool {
    ["methods", "taxRates", "pricesIncludeTax", "automaticTax"].iter().any(|k| input.get(*k).is_some())
}

pub fn tools() -> Vec<Tool> {
    vec![
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.products.create",
                title: "Add a product",
                description: "Adds a product to the catalogue with one or more prices, one-time or recurring, in whole minor units, and optionally its picture (a media library address), collection, tax code and how it shows to search engines (seo: title, description, handle). It sells at once.",
                input: product_add(),
                output: product(),
                tables: vec!["payments.products", "payments.prices", "records", "record_state"],
                action_class: ActionClass::Reversible,
                copy: catalogue_copy(),
                examples: vec![json!({ "name": "Starter kit", "prices": [{ "amount": usd(49.0) }, { "amount": usd(19.0), "recurring": { "interval": "month", "every": 1 } }] })],
                handler: handler(create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.products.update",
                title: "Change a product",
                description: "Changes a product's name, description, picture, collection, tax code, search-engine title, description and handle (null clears one), prices, options and variants. Prices listed replace the active set: a listed id keeps that price, a new amount on a price already sold makes a new price (the old one stops selling), and a price left out stops selling. Variants are given by their options, with stock, an optional SKU and an optional price.",
                input: product_change(),
                output: product(),
                tables: vec!["payments.products", "payments.prices", "payments.variants"],
                action_class: ActionClass::Reversible,
                copy: catalogue_copy(),
                examples: vec![json!({ "id": EXAMPLE_ID, "name": "Starter kit plus" })],
                handler: handler(update),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Delete,
            Tool {
                name: "payments.products.delete",
                title: "Delete a product",
                description: "Puts a product in the trash: it sells nothing new, and past orders, invoices and subscriptions keep their lines and prices. Undo puts it back.",
                input: z::object([("id", id())]),
                output: product(),
                tables: vec!["payments.products", "records"],
                action_class: ActionClass::Reversible,
                copy: catalogue_copy(),
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(remove),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.inventory.adjust",
                title: "Adjust stock",
                description: "Adds stock to a variant by hand, or with a negative change takes it off. Stock never goes below zero.",
                input: z::object([("variantId", id()), ("change", z::whole_number())]),
                output: variant(),
                tables: vec!["payments.variants"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "variantId": EXAMPLE_ID, "change": 5 })],
                handler: handler(adjust),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.taxes.create",
                title: "Add a tax rate",
                description: "Adds a tax rate in basis points (2000 is 20%), for buyers in a region (or everywhere) and for some products (or all). Lines keep the rate they were made with.",
                input: z::object([
                    ("label", z::string().trim().min(1)),
                    ("rateBps", bps()),
                    ("region", z::object([("country", country_code()), ("city", z::string().optional()), ("region", z::string().optional())]).optional()),
                    ("productIds", z::array(id()).optional()),
                ]),
                output: tax_rate(),
                tables: vec!["payments.tax_rates"],
                action_class: ActionClass::Reversible,
                copy: catalogue_copy(),
                examples: vec![json!({ "label": "VAT", "rateBps": 2000 })],
                handler: handler(tax_create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.settings.update",
                title: "Change payment settings",
                description: "Changes how prices show tax, tax rates, invoice reminders and the late fee (a flat amount so many days after the due date, or the full one: flat or basis points of what is still due, grace days, every n days or months, a cap), retries of failed renewals, the payment methods offered by default, guest checkout, and the invoice settings (invoicing), a group at a time: only the fields given change, and null clears one. Sent invoices keep the tax they were sent with, and an invoice with a late fee or tips of its own keeps them. Saving the values already set changes nothing.",
                input: z::object([
                    ("pricesIncludeTax", z::boolean().optional()),
                    ("automaticTax", z::boolean().optional()),
                    ("taxRates", z::array(z::object([("id", id()), ("rateBps", bps())])).optional()),
                    ("reminderDays", z::array(z::whole_number()).optional()),
                    ("lateFee", z::union(vec![late_fee_input(), z::object([("amount", money_input_schema()), ("afterDays", z::whole_number())])]).nullable().optional()),
                    ("invoicing", invoicing_input().optional()),
                    ("retries", z::object([("afterDays", z::array(z::whole_number_in(Some(1.0), None))), ("thenCancel", z::boolean())]).optional()),
                    (
                        "methods",
                        z::object([
                            ("invoices", z::array(payment_method_kind()).optional()),
                            ("links", z::array(payment_method_kind()).optional()),
                            ("forms", z::array(payment_method_kind()).optional()),
                        ])
                        .optional(),
                    ),
                    ("guestCheckout", z::boolean().optional()),
                ]),
                output: settings_out_schema(),
                tables: vec!["payments.settings", "payments.tax_rates"],
                action_class: ActionClass::Reversible,
                copy: catalogue_copy(),
                sensitive: Some(Sensitivity { kind: SensitiveKind::KeysPermissionsPayments, applies_to: Some(Arc::new(settings_sensitive)), agents_only: false, agents_at_run_time: false }),
                examples: vec![json!({ "reminderDays": [3] })],
                handler: handler(settings_update),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.coupons.create",
                title: "Add a coupon",
                description: "Adds a coupon code, with a name of its own to tell it by, for a percentage or an amount off, for some products or all, with optional start and end dates, a redemption limit and a per-customer limit.",
                input: z::object([
                    ("code", z::string().trim().min(1)),
                    ("name", coupon_name().optional()),
                    ("percentOffBps", bps().optional()),
                    ("amountOff", money_input_schema().optional()),
                    ("productIds", z::array(id()).optional()),
                    ("startsAt", instant().optional()),
                    ("endsAt", instant().optional()),
                    ("maxRedemptions", z::whole_number_in(Some(1.0), None).optional()),
                    ("perCustomer", z::whole_number_in(Some(1.0), None).optional()),
                    ("duration", durations().default("once")),
                    ("cycles", z::whole_number_in(Some(1.0), None).optional()),
                ]),
                output: coupon(),
                tables: vec!["payments.coupons"],
                action_class: ActionClass::Reversible,
                copy: catalogue_copy(),
                examples: vec![json!({ "code": "SPRING10", "percentOffBps": 1000 })],
                handler: handler(coupon_create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.coupons.update",
                title: "Change a coupon",
                description: "Changes a coupon. Always: its name, whether it is on, when it starts and ends, how many times it may be used in all (never fewer than it was used already) and per customer. Only while it was never used: its code, what it takes off (a percentage or an amount), the products it is for, and how long it lasts on a subscription (duration, cycles), because those were the terms of every sale that used it.",
                input: z::object([
                    ("id", id()),
                    ("name", coupon_name().nullable().optional()),
                    ("active", z::boolean().optional()),
                    ("startsAt", instant().nullable().optional()),
                    ("endsAt", instant().nullable().optional()),
                    ("maxRedemptions", z::whole_number_in(Some(1.0), None).nullable().optional()),
                    ("perCustomer", z::whole_number_in(Some(1.0), None).nullable().optional()),
                    ("code", z::string().trim().min(1).optional()),
                    ("percentOffBps", bps().optional()),
                    ("amountOff", money_input_schema().optional()),
                    ("productIds", z::array(id()).optional()),
                    ("duration", durations().optional()),
                    ("cycles", z::whole_number_in(Some(1.0), None).nullable().optional()),
                ]),
                output: coupon(),
                tables: vec!["payments.coupons"],
                action_class: ActionClass::Reversible,
                copy: catalogue_copy(),
                examples: vec![json!({ "id": EXAMPLE_ID, "active": false })],
                handler: handler(coupon_update),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.shipping.create",
                title: "Add a shipping rate",
                description: "Adds a shipping rate for some countries: a flat amount, by weight or by order total, optionally free above an order total, or pickup in store.",
                input: z::object([
                    ("label", z::string().min(1)),
                    ("countries", z::array(country_code()).default(json!([]))),
                    ("kind", z::enumeration(&["flat", "weight", "total", "pickup"])),
                    ("amount", money_input_schema().optional()),
                    ("freeAbove", money_input_schema().optional()),
                ]),
                output: shipping_rate(),
                tables: vec!["payments.shipping_rates"],
                action_class: ActionClass::Reversible,
                copy: catalogue_copy(),
                examples: vec![json!({ "label": "France flat", "countries": ["FR"], "kind": "flat", "amount": usd(5.0) })],
                handler: handler(shipping_create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.shipping.update",
                title: "Change a shipping rate",
                description: "Changes a shipping rate's amount or free-shipping threshold, or switches it off.",
                input: z::object([("id", id()), ("amount", money_input_schema().optional()), ("freeAbove", money_input_schema().nullable().optional()), ("active", z::boolean().optional())]),
                output: shipping_rate(),
                tables: vec!["payments.shipping_rates"],
                action_class: ActionClass::Reversible,
                copy: catalogue_copy(),
                examples: vec![json!({ "id": EXAMPLE_ID, "active": false })],
                handler: handler(shipping_update),
                ..Tool::default()
            },
        ),
    ]
}
