// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{JsonObject, iso_ms, js_number, same_value, stringify};
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::params;
use madops_base::record::{Place, place_currency, slug};
use madops_base::tool::{ActionClass, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::common::{business_event, catalogue_copy, db_of, invalid, log_place, methods_of, not_found, pay_tool, place_of, sales_account, settings_of, snap_place, sql_one, sql_rows};
use crate::coupons::keep_coupon_expiry;
use crate::deliveries::{served, served_input};
use crate::deps::deps;
use crate::invoice_terms::late_fee_input;
use crate::invoicing::{invoicing_input, invoicing_out, invoicing_with, settings_out_schema};
use crate::money::{format, is_whole_minor, money_of};
use crate::product_reviews::PRODUCT_TOKEN;
use crate::records::{add_product_record, mirror_product_trash};
use crate::schemas::{EXAMPLE_ID, bps, country_code, coupon, id, instant, money_input_schema, payment_method_kind, price_input, product, shipping_rate, tax_bps, tax_rate, usd, variant};
use crate::store::{coupon_out, product_out, product_row, recurring_of, settings_out, shipping_out, tax_rate_out, tax_rates, variant_out};
use crate::tax::{Rate, taxes_delivery};
use crate::tools::invoices::look_again;
use crate::tools::subscriptions::look_at_past_due;
use crate::util::{arr, b, get, is_null, ms_of, n, num, numf, s, st, strings};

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

pub async fn price_used(db: &Db, place: &Place, price_id: &str) -> Result<bool, Error> {
    let found = sql_one(
        db,
        "SELECT EXISTS (SELECT 1 FROM payments.invoices WHERE sub_account_id = $1 AND account_id = $2 AND lines @> jsonb_build_array(jsonb_build_object('priceId', $3::text)))
         OR EXISTS (SELECT 1 FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND lines @> jsonb_build_array(jsonb_build_object('priceId', $3::text)))
         OR EXISTS (SELECT 1 FROM payments.subscriptions WHERE sub_account_id = $1 AND account_id = $2 AND $3::uuid IN (price_id, scheduled_price_id))
         OR EXISTS (SELECT 1 FROM payments.links WHERE sub_account_id = $1 AND account_id = $2 AND items @> jsonb_build_array(jsonb_build_object('priceId', $3::text)))
         OR EXISTS (SELECT 1 FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND lines @> jsonb_build_array(jsonb_build_object('priceId', $3::text))) AS used",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), price_id],
    )
    .await?;
    Ok(found.is_some_and(|f| b(&f, "used")))
}

async fn insert_price(ctx: &Ctx, place: &Place, product_id: &str, price: &Value, position: i64, from: Option<&Value>) -> Result<String, Error> {
    let db = db_of(ctx)?;
    let id = new_id();
    let amount = get(price, "amount");
    let recurring = get(price, "recurring");
    db.query(
        "INSERT INTO payments.prices (sub_account_id, account_id, id, product_id, amount_micros, currency, interval, every, payments, active, position, in_store, first_price_id, created_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            product_id,
            n(amount, "amountMicros"),
            st(amount, "currency"),
            get(recurring, "interval"),
            get(recurring, "every"),
            get(recurring, "payments"),
            price.get("active").and_then(Value::as_bool).unwrap_or(true),
            position,
            price.get("inStore").and_then(Value::as_bool).unwrap_or(true),
            from.map(|old| s(old, "first_price_id").unwrap_or_else(|| st(old, "id")))
        ],
    )
    .await?;
    add_public_token(db, &NewPublicToken { kind: "payments.price".into(), value: Some(id.clone()), expires_at: None, plain: true }).await?;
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
        ("moreImageUrls", z::array(z::url().max(2000)).max(50).optional().describe("Its other pictures, in the order a store shows them after imageUrl.")),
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
        ("ships", z::boolean().optional().describe("Whether it is sent to the buyer; false for a download, a service or anything else with nothing to deliver, which asks for no address and no shipping.")),
        ("weightGrams", z::whole_number_in(Some(0.0), None).nullable().optional().describe("What one weighs, in grams, for shipping rates charged by weight.")),
        (
            "giftCard",
            z::boolean()
                .optional()
                .describe("Whether it is a gift card: each one sold, once paid for, becomes a gift card worth its price, emailed to the buyer or to whoever they give it to. Its prices are one-time and above zero (its variants are its amounts); it is never taxed, shipped, discounted or paid for with a gift card, and is not sold on an invoice."),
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
    for key in ["imageUrl", "collection", "taxCode", "weightGrams"] {
        clear_or_set(&mut next, key, given.get(key));
    }
    match given.get("moreImageUrls").and_then(Value::as_array) {
        Some(urls) if urls.is_empty() => {
            next.shift_remove("moreImageUrls");
        }
        Some(urls) => {
            next.insert("moreImageUrls".into(), json!(urls));
        }
        None => {}
    }
    match given.get("giftCard").and_then(Value::as_bool) {
        Some(true) => {
            next.insert("giftCard".into(), json!(true));
        }
        Some(false) => {
            next.shift_remove("giftCard");
        }
        None => {}
    }
    match given.get("ships").and_then(Value::as_bool) {
        Some(false) => {
            next.insert("ships".into(), json!(false));
        }
        Some(true) => {
            next.shift_remove("ships");
        }
        None => {}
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
                ("id", id().optional().describe("Which of the product's variants this is. With it, new words in options rename the variant, which keeps its price, stock, SKU and picture. Left out, it is the variant with exactly these options, or a new one.")),
                ("options", z::record(z::string(), z::string())),
                ("sku", z::string().optional()),
                ("stock", z::whole_number_in(Some(0.0), None).nullable().optional().describe("How many there are; null: not counted, so it never sells out. Left out, a known variant keeps its own, and a new one starts at 0 when the product's other variants are counted.")),
                ("price", money_input_schema().nullable().optional()),
                ("imageUrl", z::url().max(2000).nullable().optional().describe("Its own picture, shown in the store and at checkout once it is chosen; without one the product's is shown.")),
            ]))
            .optional()
            .describe("All its variants. One left out is refused, not removed, unless removeVariants names it."),
        ),
        ("removeVariants", z::array(id()).optional().describe("The ids of the variants to remove, with their price, stock and SKU.")),
        ("allowBackorders", z::boolean().optional()),
    ];
    shape.extend(details_input());
    z::object(shape)
}

async fn check_gift_card(db: &Db, place: &Place, product_id: &str) -> Result<(), Error> {
    let wrong = sql_one(
        db,
        "SELECT EXISTS (SELECT 1 FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND active AND deleted_at IS NULL AND interval IS NOT NULL) AS renews,
                EXISTS (SELECT 1 FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND active AND deleted_at IS NULL AND amount_micros <= 0)
                OR EXISTS (SELECT 1 FROM payments.variants WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND deleted_at IS NULL AND price_micros <= 0) AS free",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id],
    )
    .await?
    .unwrap_or_default();
    if b(&wrong, "renews") {
        return Err(invalid("prices", "A gift card is bought once: give it one-time prices only.").into());
    }
    if b(&wrong, "free") {
        return Err(invalid("prices", "A gift card is worth its price, so every price must be above zero.").into());
    }
    Ok(())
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
    add_public_token(db, &NewPublicToken { kind: PRODUCT_TOKEN.into(), value: Some(id.clone()), expires_at: None, plain: true }).await?;
    log_place(ctx, "product", &place, &id, None).await?;
    let mut price_ids = Vec::new();
    for (position, price) in arr(input, "prices").iter().enumerate() {
        price_ids.push(insert_price(ctx, &place, &id, price, position as i64, None).await?);
    }
    if b(&details, "giftCard") {
        check_gift_card(db, &place, &id).await?;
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

pub const PLAN_AT: &str = "memberships.offers.plans.at-price";

pub async fn plan_misfit(ctx: &Ctx, price: Value) -> Result<Option<String>, Error> {
    match ctx.tools().call(PLAN_AT, price).await?.into_result() {
        Ok(found) => Ok(s(&found, "offer")),
        Err(error) if error.code == ErrorCode::UnknownTool => Ok(None),
        Err(error) => Err(error.into()),
    }
}

async fn fits_plan(ctx: &Ctx, path: &str, price: Value) -> Result<(), Error> {
    plan_misfit(ctx, price).await?.map_or(Ok(()), |offer| Err(invalid(path, format!("The Offer \"{offer}\" sells at this price. Change it in the Offer.")).into()))
}

pub fn price_at(row: &Value) -> Value {
    json!({ "id": get(row, "id"), "amount": money_of(get(row, "amount_micros"), &st(row, "currency")), "recurring": recurring_of(row), "active": b(row, "active") && is_null(row, "deleted_at") })
}

pub async fn change_product(ctx: &Ctx, input: &Value) -> Result<Value, Error> {
    change_product_as(ctx, input, false).await
}

pub async fn change_product_as(ctx: &Ctx, input: &Value, whole: bool) -> Result<Value, Error> {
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
    let mut next_details = details_with(&product_details, input);
    if !same(&next_name, get(&product, "name")) && seo_handle(&next_details).is_none() {
        let address = slug(&st(&product, "name"));
        if !address.is_empty() && address.len() <= 200 && !handle_taken(db, &place, &address, Some(&product_id)).await? {
            next_details = details_with(&next_details, &json!({ "seo": { "handle": address } }));
        }
    }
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
                price_ids.push(insert_price(ctx, &place, &product_id, given_price, position, None).await?);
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
            let mut recurring = Some(given_price.get("recurring").cloned().unwrap_or_else(|| recurring_of(old))).filter(|r| !r.is_null());
            if let Some(Value::Object(r)) = &mut recurring {
                r.entry("payments").or_insert_with(|| get(old, "payments").clone());
            }
            let amount = get(given_price, "amount");
            let same_amount = num(get(old, "amount_micros")) as f64 == crate::util::numf(get(amount, "amountMicros")) && get(old, "currency") == get(amount, "currency");
            let given_interval = recurring.as_ref().map_or(&Value::Null, |r| get(r, "interval"));
            let given_every = recurring.as_ref().map_or(&Value::Null, |r| get(r, "every"));
            let given_payments = recurring.as_ref().map_or(&Value::Null, |r| get(r, "payments"));
            let old_cycle_every = if old_interval.is_null() { Value::Null } else { json!(old_every) };
            let same_recurring = same(given_interval, old_interval) && same(given_every, &old_cycle_every) && same(given_payments, get(old, "payments"));
            let active = given_price.get("active").and_then(Value::as_bool).unwrap_or(true);
            let in_store = given_price.get("inStore").and_then(Value::as_bool).unwrap_or_else(|| b(old, "in_store"));
            if !same_amount || !same_recurring || active != b(old, "active") {
                fits_plan(ctx, &format!("prices.{i}.id"), json!({ "id": old_id, "amount": amount, "recurring": recurring, "active": active })).await?;
            }
            if same_amount && same_recurring {
                if active != b(old, "active") || in_store != b(old, "in_store") {
                    let before = snap_place(db, "price", &place, &old_id).await?;
                    db.query(
                        "UPDATE payments.prices SET active = $4, in_store = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                        params![place.sub_account_id.as_str(), place.account_id.as_str(), old_id.as_str(), active, in_store],
                    )
                    .await?;
                    log_place(ctx, "price", &place, &old_id, before.as_ref()).await?;
                    changes += 1;
                }
                continue;
            }
            if b(old, "active") {
                deactivate_price(ctx, db, &place, &old_id).await?;
            }
            let mut fresh = Map::new();
            fresh.insert("amount".into(), amount.clone());
            if let Some(r) = &recurring {
                fresh.insert("recurring".into(), r.clone());
            }
            fresh.insert("active".into(), json!(active));
            fresh.insert("inStore".into(), json!(in_store));
            let made = insert_price(ctx, &place, &product_id, &Value::Object(fresh), n(old, "position"), Some(old)).await?;
            if let Some(last) = price_ids.last_mut() {
                *last = made;
            }
            changes += 1;
        }
        for old in &existing {
            let old_id = st(old, "id");
            if kept_ids.contains(&old_id) || !b(old, "active") {
                continue;
            }
            fits_plan(ctx, "prices", json!({ "id": old_id, "active": false })).await?;
            deactivate_price(ctx, db, &place, &old_id).await?;
            changes += 1;
        }
    }

    let mut variant_ids: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let listed = given(input, "variants").and_then(Value::as_array);
    if listed.is_some() || given(input, "options").is_some() || !arr(input, "removeVariants").is_empty() {
        let variants = listed.map_or(&[][..], Vec::as_slice);
        let options = next_options.as_array().cloned().unwrap_or_default();
        let unknown = |given: &Value| -> Option<String> {
            let map = get(given, "options").as_object()?;
            let wrong = madops_base::js::js_keys(map).into_iter().find(|option| {
                let known = options.iter().find(|o| get(o, "option").as_str() == Some(option.as_str()));
                !known.is_some_and(|k| arr(k, "values").iter().any(|x| same(x, &map[*option])))
            })?;
            Some(format!("\"{wrong}: {}\" is not one of the product's options.", crate::util::js_string(&map[wrong])))
        };
        for (i, v) in variants.iter().enumerate() {
            if let Some(why) = unknown(v) {
                return Err(invalid(format!("variants.{i}.options"), why).into());
            }
            if variants[..i].iter().any(|other| same_options(get(other, "options"), get(v, "options"))) {
                return Err(invalid(format!("variants.{i}.options"), "Two variants have the same options.").into());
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
        let removing = strings(input, "removeVariants");
        for (i, id) in removing.iter().enumerate() {
            if !existing.iter().any(|e| st(e, "id") == *id) {
                return Err(invalid(format!("removeVariants.{i}"), "No such variant on this product.").into());
            }
        }
        let mut kept_ids: HashSet<String> = HashSet::new();
        for (i, v) in variants.iter().enumerate() {
            let Some(id) = given(v, "id") else { continue };
            if !existing.iter().any(|e| get(e, "id") == id) {
                return Err(invalid(format!("variants.{i}.id"), "No such variant on this product.").into());
            }
            if !kept_ids.insert(st(v, "id")) {
                return Err(invalid(format!("variants.{i}.id"), "This variant is given twice.").into());
            }
        }
        let targets: Vec<Option<&Value>> = variants
            .iter()
            .map(|v| match given(v, "id") {
                Some(id) => existing.iter().find(|e| get(e, "id") == id),
                None => existing.iter().find(|e| !kept_ids.contains(&st(e, "id")) && same_options(get(e, "options"), get(v, "options"))),
            })
            .collect();
        kept_ids.extend(targets.iter().flatten().map(|e| st(e, "id")));
        if let Some(i) = removing.iter().position(|id| kept_ids.contains(id)) {
            return Err(invalid(format!("removeVariants.{i}"), "This variant is also among the variants to keep.").into());
        }
        let left: Vec<&Value> = existing.iter().filter(|e| !kept_ids.contains(&st(e, "id")) && !removing.contains(&st(e, "id"))).collect();
        let lost: Vec<&Value> = if listed.is_some() { left } else { left.into_iter().filter(|e| unknown(e).is_some()).collect() };
        if !whole && !lost.is_empty() {
            let named = lost.iter().map(|e| format!("{} (id {})", variant_said(e), st(e, "id"))).collect::<Vec<_>>().join("; ");
            return Err(invalid(
                "variants",
                format!("This would lose {named}. To keep a variant, also under new words, give it in variants with its id; to remove it, name its id in removeVariants."),
            )
            .into());
        }
        let going: Vec<&Value> = existing.iter().filter(|e| removing.contains(&st(e, "id")) || lost.iter().any(|l| get(l, "id") == get(e, "id"))).collect();
        let counted = existing.iter().any(|e| !get(e, "stock").is_null());
        for (v, old) in variants.iter().zip(targets) {
            let v_options = get(v, "options");
            let Some(old) = old else {
                let id = new_id();
                let sku = sku_of(v).unwrap_or_else(|| json!(sku_for(next_name.as_str().unwrap_or_default(), v_options)));
                let price = given(v, "price");
                let stock = v.get("stock").cloned().unwrap_or_else(|| if counted { json!(0) } else { Value::Null });
                db.query(
                    "INSERT INTO payments.variants (sub_account_id, account_id, id, product_id, options, sku, stock, price_micros, currency, image_url, created_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, clock_timestamp())",
                    params![
                        place.sub_account_id.as_str(),
                        place.account_id.as_str(),
                        id.as_str(),
                        product_id.as_str(),
                        stringify(v_options),
                        sku,
                        &stock,
                        price.map(|p| get(p, "amountMicros")),
                        price.map(|p| get(p, "currency")),
                        given(v, "imageUrl")
                    ],
                )
                .await?;
                log_place(ctx, "variant", &place, &id, None).await?;
                variant_ids.push(id);
                changes += 1;
                continue;
            };
            let old_id = st(old, "id");
            variant_ids.push(old_id.clone());
            let sku = match given(v, "sku") {
                Some(_) => sku_of(v).unwrap_or_else(|| json!(sku_for(next_name.as_str().unwrap_or_default(), v_options))),
                None => get(old, "sku").clone(),
            };
            let stock = v.get("stock").unwrap_or(get(old, "stock")).clone();
            let (price, currency) = match v.get("price") {
                None => (get(old, "price_micros").clone(), get(old, "currency").clone()),
                Some(Value::Null) => (Value::Null, Value::Null),
                Some(p) => (json!(crate::util::js_string(get(p, "amountMicros"))), get(p, "currency").clone()),
            };
            let image_url = v.get("imageUrl").unwrap_or(get(old, "image_url")).clone();
            if same_options(v_options, get(old, "options")) && same(&image_url, get(old, "image_url")) && same(&sku, get(old, "sku")) && same(&stock, get(old, "stock")) && same(&price, get(old, "price_micros")) && same(&currency, get(old, "currency")) {
                continue;
            }
            let before = snap_place(db, "variant", &place, &old_id).await?;
            db.query(
                "UPDATE payments.variants SET sku = $4, stock = $5, price_micros = $6, currency = $7, image_url = $8, options = $9, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), old_id.as_str(), &sku, &stock, &price, &currency, &image_url, stringify(v_options)],
            )
            .await?;
            log_place(ctx, "variant", &place, &old_id, before.as_ref()).await?;
            changes += 1;
        }
        for old in going {
            let old_id = st(old, "id");
            removed.push(variant_said(old));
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
    if changes > 0 && b(&next_details, "giftCard") {
        check_gift_card(db, &place, &product_id).await?;
    }
    Ok(json!({ "id": product_id, "changes": changes, "priceIds": price_ids, "variantIds": variant_ids, "removed": removed }))
}

fn variant_said(variant: &Value) -> String {
    let words = crate::util::js_join(&crate::util::js_values(get(variant, "options")), " / ");
    let mut said = Vec::new();
    if !get(variant, "price_micros").is_null() {
        said.push(format(num(get(variant, "price_micros")), &st(variant, "currency")));
    }
    said.push(if get(variant, "stock").is_null() { "stock not counted".to_owned() } else { format!("{} in stock", n(variant, "stock")) });
    said.push(format!("SKU {}", st(variant, "sku")));
    format!("{} ({})", if words.is_empty() { "the variant without options".to_owned() } else { format!("\"{words}\"") }, said.join(", "))
}

fn sku_of(variant: &Value) -> Option<Value> {
    s(variant, "sku").map(|sku| sku.trim().to_owned()).filter(|sku| !sku.is_empty()).map(Value::from)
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
    let sold = "SELECT id FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND active AND deleted_at IS NULL ORDER BY position, id";
    for price in sql_rows(db, sold, params![place.sub_account_id.as_str(), place.account_id.as_str(), product_id.as_str()]).await? {
        if let Some(offer) = plan_misfit(&ctx, json!({ "id": get(&price, "id"), "active": false })).await? {
            return Err(invalid("id", format!("The Offer \"{offer}\" sells this product. Delete the Offer instead.")).into());
        }
    }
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

fn rate_given(path: &str, given: &Value) -> Result<Rate, ToolError> {
    let bps = numf(given);
    let percent = js_number((bps * 10_000.0).round() / 1_000_000.0);
    if !(0.0..=10_000.0).contains(&bps) {
        return Err(invalid(path, format!("The rate {percent}% is not between 0% and 100%.")));
    }
    Rate::given(bps).ok_or_else(|| invalid(path, format!("The rate {percent}% has more than 4 decimals.")))
}

async fn tax_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let rate = rate_given("rateBps", get(&input, "rateBps"))?;
    let product_ids = strings(&input, "productIds");
    own_products(&ctx, &place, &product_ids).await?;
    let id = new_id();
    let region = get(&input, "region");
    db.query(
        "INSERT INTO payments.tax_rates (sub_account_id, account_id, id, label, rate_bps, rate_ppm, country, city, region, product_ids, on_delivery, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            get(&input, "label"),
            rate.rate_bps,
            rate.rate_ppm,
            get(region, "country"),
            named(region, "city"),
            named(region, "region"),
            product_ids,
            input.get("onDelivery") != Some(&Value::Bool(false))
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

fn named(place: &Value, key: &str) -> Option<String> {
    s(place, key).map(|text| madops_base::shared::js::trim(&text).to_owned()).filter(|text| !text.is_empty())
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
        if r.get("rateBps").is_none() && r.get("onDelivery").is_none() && !b(r, "removed") {
            return Err(invalid(format!("taxRates.{i}.rateBps"), "Give the rate, or remove it.").into());
        }
        if r.get("rateBps").is_some() {
            rate_given(&format!("taxRates.{i}.rateBps"), get(r, "rateBps"))?;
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
    for (i, r) in given_rates.iter().enumerate() {
        let rate_id = st(r, "id");
        let Some(old) = rates.iter().find(|x| st(x, "id") == rate_id) else { continue };
        let removed = b(r, "removed");
        let rate = if removed || r.get("rateBps").is_none() { Rate::of_row(old) } else { rate_given(&format!("taxRates.{i}.rateBps"), get(r, "rateBps"))? };
        let on_delivery = r.get("onDelivery").and_then(Value::as_bool);
        if !removed && Rate::of_row(old) == rate && on_delivery.is_none_or(|on| on == b(old, "on_delivery")) {
            continue;
        }
        let before = crate::common::snap(db, "tax-rate", &crate::common::RowPlace::from(&place), &rate_id, true).await?;
        db.query(
            "UPDATE payments.tax_rates SET rate_bps = $4, rate_ppm = $5, deleted_at = CASE WHEN $6 THEN clock_timestamp() END, on_delivery = coalesce($7, on_delivery), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), rate_id.as_str(), rate.rate_bps, rate.rate_ppm, removed, on_delivery],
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
    let on_delivery = given(&input, "automaticTaxOnDelivery").filter(|on| **on != json!(taxes_delivery(&current)));
    next.insert("automatic_tax_on_delivery".into(), on_delivery.unwrap_or(get(&current, "automatic_tax_on_delivery")).clone());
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
    if same_value(&invoicing_out(&Value::Object(merged), "en"), &invoicing_out(&current, "en")) {
        next.insert("invoicing".into(), current_invoicing.clone());
    }
    let field = |key: &str| next.get(key).unwrap_or(&Value::Null);
    let unchanged = same(field("prices_include_tax"), get(&current, "prices_include_tax"))
        && same(field("automatic_tax"), get(&current, "automatic_tax"))
        && same(field("automatic_tax_on_delivery"), get(&current, "automatic_tax_on_delivery"))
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
        let new_days = !same_value(field("reminder_days"), get(&current, "reminder_days"));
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
             late_fee_after_days = $8, retry_days = $9, retry_then_cancel = $10, methods = $11, guest_checkout = $12, invoicing = $13, reminders_since = coalesce($14::timestamptz, reminders_since), automatic_tax_on_delivery = $15, version = version + 1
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
                stringify(field("invoicing")),
                new_days.then(|| iso_ms(ctx.now())),
                field("automatic_tax_on_delivery")
            ],
        )
        .await?;
        log_place(&ctx, "payment-settings", &place, &settings_id, before.as_ref()).await?;
        if new_days && !arr(&Value::Object(next.clone()), "reminder_days").is_empty() {
            look_again(&ctx, &place).await?;
        }
        if !same_value(field("retry_days"), get(&current, "retry_days")) {
            look_at_past_due(&ctx, &place, arr(&current, "retry_days").is_empty()).await?;
        }
        changes += 1;
    }
    if changes == 0 {
        business_event(&ctx, "payments.settings.saved", None, json!({ "changed": false }));
    }
    settings_out(db, &place).await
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
            return Err(invalid("endsAt", "The coupon would end before it starts.").into());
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

fn steps_stored(kind: &str, steps: &[Value], currency: &str) -> Result<Value, ToolError> {
    if !steps.is_empty() && !matches!(kind, "weight" | "total") {
        return Err(invalid("steps", "Only a rate charged by weight or by order total has steps."));
    }
    let mut out: Vec<Value> = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        let amount = get(step, "amount");
        check_amount(&format!("steps.{i}.amount"), amount, "The shipping amount")?;
        if st(amount, "currency") != currency {
            return Err(invalid(format!("steps.{i}.amount"), format!("A shipping rate is in one currency: this one is in {currency}.")));
        }
        if out.iter().any(|o| get(o, "from") == get(step, "from")) {
            return Err(invalid(format!("steps.{i}.from"), "Two steps start at the same place."));
        }
        out.push(json!({ "from": get(step, "from"), "amountMicros": get(amount, "amountMicros") }));
    }
    out.sort_by_key(|o| n(o, "from"));
    Ok(Value::Array(out))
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
    let countries = strings(&input, "countries");
    let (region, city) = (named(&input, "region"), named(&input, "city"));
    if (region.is_some() || city.is_some()) && (countries.len() != 1 || kind == "pickup") {
        return Err(invalid(if region.is_some() { "region" } else { "city" }, "A delivery rate for a state or a city is for one country.").into());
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
    let steps = steps_stored(&kind, arr(&input, "steps"), &currency)?;
    let (codes, days, cutoff) = served(&input, &Value::Null, kind == "pickup")?;
    db.query(
        "INSERT INTO payments.shipping_rates (sub_account_id, account_id, id, label, countries, kind, amount_micros, free_above_micros, currency, steps, region, city, postal_codes, days, cutoff, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            get(&input, "label"),
            countries,
            kind.as_str(),
            amount_micros,
            free_above.map(|f| get(f, "amountMicros")),
            currency,
            stringify(&steps),
            region,
            city,
            codes,
            days,
            cutoff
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
    let steps = match given(&input, "steps") {
        Some(_) => steps_stored(&st(&row, "kind"), arr(&input, "steps"), &st(&row, "currency"))?,
        None => get(&row, "steps").clone(),
    };
    let (codes, days, cutoff) = served(&input, &row, st(&row, "kind") == "pickup")?;
    let serves_alike = codes == strings(&row, "postal_codes") && days == strings(&row, "days") && cutoff == s(&row, "cutoff");
    let removed = b(&input, "removed");
    if !removed && serves_alike && same(&next_amount, get(&row, "amount_micros")) && same(&next_free_above, get(&row, "free_above_micros")) && same(&active, get(&row, "active")) && same_value(&steps, get(&row, "steps")) {
        return Ok(kept(&ctx, shipping_out(&row)));
    }
    let row_id = st(&row, "id");
    let before = snap_place(db, "shipping-rate", &place, &row_id).await?;
    db.query(
        "UPDATE payments.shipping_rates SET amount_micros = $4, free_above_micros = $5, active = $6, steps = $7, deleted_at = CASE WHEN $8 THEN clock_timestamp() END, postal_codes = $9, days = $10, cutoff = $11, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), &next_amount, &next_free_above, &active, stringify(&steps), removed, codes, days, cutoff],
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

fn shipping_steps() -> Schema {
    z::array(z::object([("from", z::whole_number_in(Some(1.0), None)), ("amount", money_input_schema())]))
        .max(20)
        .describe("What the rate charges once the order reaches from: grams for a rate by weight, millionths of the currency for one by order total. Below the first step it charges its amount.")
}

fn settings_sensitive(input: &Value) -> bool {
    ["methods", "taxRates", "pricesIncludeTax", "automaticTax", "automaticTaxOnDelivery"].iter().any(|k| input.get(*k).is_some())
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
                description: "Changes a product's name, description, picture, collection, tax code, search-engine title, description and handle (null clears one), prices, options and variants. Prices listed replace the active set: a listed id keeps that price, a new amount on a price already sold makes a new price (the old one stops selling), and a price left out stops selling. Variants are given all together, each by its id: new words in its options (and in the product's options) rename it, and it keeps its price, stock, SKU and picture. One without an id is found by its exact options, or is new. A variant left out is refused, naming what would be lost, unless removeVariants names it.",
                input: product_change(),
                output: product(),
                tables: vec!["payments.products", "payments.prices", "payments.variants"],
                action_class: ActionClass::Reversible,
                undo: UndoRule::none("Change the product back instead."),
                copy: catalogue_copy(),
                includes: vec![PLAN_AT],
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
                includes: vec![PLAN_AT],
                handler: handler(remove),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.inventory.adjust",
                title: "Adjust stock",
                description: "Adds stock to a variant by hand, or with a negative change takes it off: for a delivery, a loss or a count. Not for a sale: an invoice paid in full, a checkout and an order take what they sold from stock themselves. Stock never goes below zero.",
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
                description: "Adds a tax rate in basis points (2000 is 20%, 887.5 is 8.875%), for buyers in a region (or everywhere) and for some products (or all). Of two rates for the same place and products, the older one is charged unless a line names the other. Lines keep the rate they were made with.",
                input: z::object([
                    ("label", z::string().trim().min(1)),
                    ("rateBps", tax_bps()),
                    ("region", z::object([("country", country_code()), ("city", z::string().optional()), ("region", z::string().optional())]).optional()),
                    ("productIds", z::array(id()).optional()),
                    ("onDelivery", z::boolean().optional().describe("Whether an order's delivery is taxed too. Yes unless you say no.")),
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
                asked_as: vec!["remind customers to pay", "chase overdue invoices", "chase unpaid invoices", "send a reminder when an invoice is overdue", "late payment reminders"],
                description: "Changes how prices show tax, tax rates (their rate, or removed), invoice reminders (reminderDays: so many days after the due date, or before it with a minus, whoever has not paid gets the link to pay, with no workflow needed) and the late fee (a flat amount so many days after the due date, or the full one: flat or basis points of what is still due, grace days, every n days or months, a cap), retries of failed renewals, the payment methods offered by default, guest checkout, and the invoice settings (invoicing), a group at a time: only the fields given change, and null clears one. Sent invoices keep the tax they were sent with, and an invoice with a late fee or tips of its own keeps them. New reminder days reach the invoices already sent too, each on its own day; for days already past, use payments.invoices.remind. Saving the values already set changes nothing.",
                input: z::object([
                    ("pricesIncludeTax", z::boolean().optional()),
                    ("automaticTax", z::boolean().optional()),
                    ("automaticTaxOnDelivery", z::boolean().optional()),
                    ("taxRates", z::array(z::object([("id", id()), ("rateBps", tax_bps().optional()), ("onDelivery", z::boolean().optional()), ("removed", z::literal(true).optional())])).optional()),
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
                undo: UndoRule::none("Change the coupon back instead."),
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
                description: "Adds a shipping rate for some countries, or for one country's state (region) or city: a flat amount, by weight or by order total (its amount, and the higher step the order reaches), optionally free above an order total, or pickup in store. It can deliver only to some ZIP codes and only on some days of the week, up to a last time to order for the same day. Where a rate for the buyer's ZIP code, state or city fits, the wider ones are not offered.",
                input: z::object([
                    ("label", z::string().min(1)),
                    ("countries", z::array(country_code()).default(json!([]))),
                    ("region", z::string().optional()),
                    ("city", z::string().optional()),
                    ("kind", z::enumeration(&["flat", "weight", "total", "pickup"])),
                    ("amount", money_input_schema().optional()),
                    ("freeAbove", money_input_schema().optional()),
                    ("steps", shipping_steps().optional()),
                ])
                .extend(served_input()),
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
                description: "Changes a shipping rate's amount, steps, free-shipping threshold, ZIP codes, days of delivery or last time to order, switches it off, or removes it (orders keep what they were charged).",
                input: z::object([("id", id()), ("amount", money_input_schema().optional()), ("freeAbove", money_input_schema().nullable().optional()), ("steps", shipping_steps().optional()), ("active", z::boolean().optional()), ("removed", z::literal(true).optional())]).extend(served_input()),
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
