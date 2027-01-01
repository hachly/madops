// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::params;
use madops_base::record::country::place_language;
use madops_base::record::{Place, contact_sight, may_do, place_currency, reads_contacts, standard_values};
use madops_base::visibility::RecordVisibility;
use madops_base::tool::RoleAction;
use serde_json::{Map, Value, json};

use crate::common::{MODULE, PageLinks, can_take_payments, db_of, invalid, mail_to, settings_of, sql_rows};
use crate::deliveries::delivery_of;
use crate::invoice_terms::{discount_out, late_fee_out, next_part_due, parts_of, parts_out, tips_out};
use crate::invoicing::invoicing_out;
use crate::money::{money, money_of};
use crate::records::product_shared;
use crate::pricing::{closes, counts, taxes_by_rate};
use crate::ledger::REFUNDED_AT_PROVIDER;
use crate::renewals::{DAY_MS, kept_by_pause};
use crate::returns::{coupon_products, left_to_send, paid_by_line, refunded_count, restocked_count};
use crate::tax::{Rate, taxes_delivery};
use crate::tools::money_tools::gift_listed;
use crate::tools::sales::stock_held;
use crate::tracking::tracking_url;
use crate::util::{arr, b, day, get, ids, is_null, iso, iso_or_empty, n, opt_i64, s, st, unique};

fn place_params(place: &Place) -> (String, String) {
    (place.sub_account_id.clone(), place.account_id.clone())
}

pub fn account_out(row: &Value) -> Value {
    json!({
        "id": get(row, "id"),
        "provider": get(row, "provider"),
        "providerAccountId": get(row, "provider_account_id"),
        "subAccountId": get(row, "sub_account_id"),
        "status": get(row, "status"),
        "canTakePayments": can_take_payments(row),
        "requirements": get(row, "requirements"),
        "lossesCarriedBy": get(row, "losses_carried_by"),
        "isDefault": get(row, "is_default"),
        "createdAt": iso_or_empty(get(row, "created_at")),
    })
}

pub fn recurring_of(p: &Value) -> Value {
    if get(p, "interval").is_null() {
        return Value::Null;
    }
    let mut out = json!({ "interval": get(p, "interval"), "every": opt_i64(p, "every").unwrap_or(1) });
    if let Some(payments) = opt_i64(p, "payments") {
        out["payments"] = json!(payments);
    }
    out
}

pub fn sold_at(subscription: &Value, mut price: Value) -> Value {
    let terms = get(subscription, "terms");
    if terms.is_object() && get(terms, "priceId") == get(&price, "id") {
        for key in ["currency", "interval", "every", "payments"] {
            price[key] = get(terms, key).clone();
        }
    }
    price
}

pub fn payments_made(subscription: &Value) -> i64 {
    n(subscription, "renewals") + i64::from(get(subscription, "starts_at").is_null())
}

pub fn price_out(p: &Value) -> Value {
    json!({
        "id": get(p, "id"),
        "amount": money_of(get(p, "amount_micros"), &st(p, "currency")),
        "recurring": recurring_of(p),
        "active": get(p, "active"),
        "inStore": get(p, "in_store"),
        "replacedBy": null,
    })
}

fn prices_out(prices: &[Value]) -> Vec<Value> {
    let first = |p: &Value| s(p, "first_price_id").unwrap_or_else(|| st(p, "id"));
    let now = |p: &Value| prices.iter().filter(|q| b(q, "active") && first(q) == first(p)).max_by_key(|q| st(q, "created_at"));
    prices
        .iter()
        .map(|p| {
            let mut out = price_out(p);
            if let Some(now) = now(p).filter(|_| !b(p, "active")) {
                out["replacedBy"] = get(now, "id").clone();
            }
            out
        })
        .collect()
}

pub fn variant_unit(price: &Value, variant: Option<&Value>) -> i64 {
    match variant {
        Some(v) if !v.is_null() && !get(v, "price_micros").is_null() && get(v, "currency") == get(price, "currency") => n(v, "price_micros"),
        _ => n(price, "amount_micros"),
    }
}

pub fn variant_out(v: &Value) -> Value {
    let price = if get(v, "price_micros").is_null() || get(v, "currency").is_null() { Value::Null } else { money_of(get(v, "price_micros"), &st(v, "currency")) };
    json!({ "id": get(v, "id"), "options": get(v, "options"), "sku": get(v, "sku"), "stock": get(v, "stock"), "price": price, "imageUrl": get(v, "image_url") })
}

pub fn product_ships(row: &Value) -> bool {
    !product_gift_card(row) && get(get(row, "details"), "ships").as_bool().unwrap_or(true)
}

pub fn product_gift_card(row: &Value) -> bool {
    b(get(row, "details"), "giftCard")
}

fn detail(row: &Value, key: &str) -> Value {
    get(get(row, "details"), key).clone()
}

pub async fn product_out(db: &Db, place: &Place, row: &Value, visibility: Option<&RecordVisibility>) -> Result<Value, Error> {
    products_out(db, place, std::slice::from_ref(row), visibility).await?.pop().ok_or_else(|| Error::other("a product came back empty"))
}

pub async fn products_out(db: &Db, place: &Place, rows: &[Value], visibility: Option<&RecordVisibility>) -> Result<Vec<Value>, Error> {
    let (sub, account) = place_params(place);
    let of: Vec<String> = rows.iter().map(|row| st(row, "id")).collect();
    let mut prices: HashMap<String, Vec<Value>> = HashMap::new();
    for row in db
        .query(
            "SELECT * FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND product_id = ANY ($3::uuid[]) AND deleted_at IS NULL ORDER BY position, created_at, id",
            params![sub.as_str(), account.as_str(), Param::array(&of)],
        )
        .await?
    {
        prices.entry(row.string("product_id")).or_default().push(row.to_json());
    }
    let mut variants: HashMap<String, Vec<Value>> = HashMap::new();
    for row in db
        .query(
            "SELECT * FROM payments.variants WHERE sub_account_id = $1 AND account_id = $2 AND product_id = ANY ($3::uuid[]) AND deleted_at IS NULL ORDER BY created_at, id",
            params![sub.as_str(), account.as_str(), Param::array(&of)],
        )
        .await?
    {
        variants.entry(row.string("product_id")).or_default().push(variant_out(&row.to_json()));
    }
    let mut shared: HashMap<String, _> = product_shared(db, place, &of, visibility).await?.into_iter().collect();
    Ok(rows
        .iter()
        .zip(of)
        .map(|(row, id)| {
            let shared = shared.remove(&id);
            let seo = get(get(row, "details"), "seo");
            json!({
                "id": id,
                "name": get(row, "name"),
                "description": get(row, "description"),
                "imageUrl": detail(row, "imageUrl"),
                "moreImageUrls": arr(get(row, "details"), "moreImageUrls"),
        "collection": detail(row, "collection"),
                "taxCode": detail(row, "taxCode"),
                "seo": { "title": get(seo, "title"), "description": get(seo, "description"), "handle": get(seo, "handle") },
                "prices": prices_out(&prices.remove(&id).unwrap_or_default()),
                "options": get(row, "options"),
                "variants": variants.remove(&id).unwrap_or_default(),
                "allowBackorders": get(row, "allow_backorders"),
                "ships": product_ships(row),
                "giftCard": product_gift_card(row),
        "weightGrams": detail(row, "weightGrams"),
                "tags": shared.as_ref().map_or_else(Vec::new, |s| s.tags.clone()),
                "fields": shared.map_or_else(Map::new, |s| s.fields),
                "deletedAt": iso(get(row, "trashed_at")),
                "createdAt": iso_or_empty(get(row, "created_at")),
            })
        })
        .collect())
}

pub async fn product_row(db: &Db, place: &Place, id: &str, lock: bool, trashed: bool) -> Result<Option<Value>, Error> {
    let sql = format!(
        "SELECT * FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL{}{}",
        if trashed { "" } else { " AND trashed_at IS NULL" },
        if lock { " FOR UPDATE" } else { "" }
    );
    Ok(db.query(&sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?.first().map(|r| r.to_json()))
}

pub async fn follow_prices(db: &Db, place: &Place, mut items: Vec<&mut Value>) -> Result<(), Error> {
    items.retain(|item| !is_null(item, "priceId"));
    let named: Vec<String> = items.iter().map(|item| st(item, "priceId")).collect();
    if named.is_empty() {
        return Ok(());
    }
    let now: HashMap<String, Value> = sql_rows(
        db,
        "SELECT DISTINCT ON (a.id) a.id::text AS named, p.id FROM payments.prices a
           JOIN payments.prices p ON p.sub_account_id = a.sub_account_id AND p.account_id = a.account_id AND p.product_id = a.product_id
            AND coalesce(p.first_price_id, p.id) = coalesce(a.first_price_id, a.id) AND p.active AND p.deleted_at IS NULL
          WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = ANY ($3::uuid[]) ORDER BY a.id, p.id = a.id DESC, p.created_at DESC",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&named)],
    )
    .await?
    .into_iter()
    .map(|r| (st(&r, "named"), get(&r, "id").clone()))
    .collect();
    for item in &mut items {
        if let Some(id) = now.get(&st(item, "priceId")) {
            item["priceId"] = id.clone();
        }
    }
    Ok(())
}

pub async fn follow_items(db: &Db, place: &Place, rows: Vec<&mut Value>) -> Result<(), Error> {
    follow_prices(db, place, rows.into_iter().filter_map(|row| row["items"].as_array_mut()).flatten().collect()).await
}

pub async fn selling_price(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
    Ok(db
        .query(
            "SELECT p.*, pr.name AS product_name, pr.trashed_at AS product_trashed, pr.details AS details FROM payments.prices p
         JOIN payments.products pr ON pr.sub_account_id = p.sub_account_id AND pr.account_id = p.account_id AND pr.id = p.product_id
        WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3 AND p.deleted_at IS NULL AND p.active AND pr.deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
        )
        .await?
        .first()
        .map(|r| r.to_json()))
}

pub fn tax_rate_out(r: &Value) -> Value {
    let region = if get(r, "country").is_null() { Value::Null } else { json!({ "country": get(r, "country"), "city": get(r, "city"), "region": get(r, "region") }) };
    json!({ "id": get(r, "id"), "label": get(r, "label"), "rateBps": Rate::of_row(r).bps(), "region": region, "productIds": get(r, "product_ids"), "onDelivery": b(r, "on_delivery") })
}

pub async fn tax_rates(db: &Db, place: &Place) -> Result<Vec<Value>, Error> {
    Ok(db
        .query(
            "SELECT * FROM payments.tax_rates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at, id",
            params![place.sub_account_id.as_str(), place.account_id.as_str()],
        )
        .await?
        .iter()
        .map(|r| r.to_json())
        .collect())
}

async fn gift_cards_here(db: &Db, place: &Place) -> Result<bool, Error> {
    let found = db
        .query(
            "SELECT EXISTS (SELECT 1 FROM payments.gift_cards WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND balance_micros > 0)
                 OR EXISTS (SELECT 1 FROM payments.products p JOIN payments.prices c ON c.sub_account_id = p.sub_account_id AND c.account_id = p.account_id AND c.product_id = p.id AND c.active AND c.deleted_at IS NULL
                             WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.deleted_at IS NULL AND p.trashed_at IS NULL AND p.details->>'giftCard' = 'true') AS here",
            params![place.sub_account_id.as_str(), place.account_id.as_str()],
        )
        .await?;
    Ok(found.first().is_some_and(|r| r.value("here") == json!(true)))
}

pub async fn settings_out(db: &Db, place: &Place) -> Result<Value, Error> {
    let settings = settings_of(db, place, false).await?;
    let currency = place_currency(db, place).await?;
    let late_fee = if get(&settings, "late_fee_micros").is_null() {
        Value::Null
    } else {
        json!({
            "amount": { "amountMicros": n(&settings, "late_fee_micros"), "currency": s(&settings, "late_fee_currency").unwrap_or_else(|| "USD".into()) },
            "afterDays": if get(&settings, "late_fee_after_days").is_null() { 0 } else { n(&settings, "late_fee_after_days") },
        })
    };
    Ok(json!({
        "currency": currency,
        "pricesIncludeTax": get(&settings, "prices_include_tax"),
        "automaticTax": get(&settings, "automatic_tax"),
        "automaticTaxOnDelivery": taxes_delivery(&settings),
        "taxRates": tax_rates(db, place).await?.iter().map(tax_rate_out).collect::<Vec<_>>(),
        "reminderDays": get(&settings, "reminder_days"),
        "lateFee": late_fee,
        "retries": { "afterDays": get(&settings, "retry_days"), "thenCancel": get(&settings, "retry_then_cancel") },
        "methods": get(&settings, "methods"),
        "guestCheckout": get(&settings, "guest_checkout"),
        "giftCards": gift_cards_here(db, place).await?,
        "invoicing": invoicing_out(&settings, place_language(db, place).await?),
    }))
}

pub fn coupon_out(c: &Value) -> Value {
    let amount_off = if get(c, "amount_off_micros").is_null() { Value::Null } else { money_of(get(c, "amount_off_micros"), &s(c, "currency").unwrap_or_else(|| "USD".into())) };
    json!({
        "id": get(c, "id"),
        "code": get(c, "code"),
        "name": get(c, "name"),
        "percentOffBps": get(c, "percent_off_bps"),
        "amountOff": amount_off,
        "productIds": get(c, "product_ids"),
        "startsAt": iso(get(c, "starts_at")),
        "endsAt": iso(get(c, "ends_at")),
        "maxRedemptions": get(c, "max_redemptions"),
        "perCustomer": get(c, "per_customer"),
        "duration": get(c, "duration"),
        "cycles": get(c, "cycles"),
        "redemptions": get(c, "redemptions"),
        "active": get(c, "active"),
        "createdAt": iso_or_empty(get(c, "created_at")),
    })
}

pub fn shipping_out(r: &Value) -> Value {
    let currency = st(r, "currency");
    let of = |key: &str| if get(r, key).is_null() { Value::Null } else { money_of(get(r, key), &currency) };
    json!({
        "id": get(r, "id"),
        "label": get(r, "label"),
        "countries": get(r, "countries"),
        "region": get(r, "region"),
        "city": get(r, "city"),
        "kind": get(r, "kind"),
        "amount": of("amount_micros"),
        "freeAbove": of("free_above_micros"),
        "steps": arr(r, "steps").iter().map(|step| json!({ "from": get(step, "from"), "amount": money_of(get(step, "amountMicros"), &currency) })).collect::<Vec<_>>(),
        "postalCodes": arr(r, "postal_codes"),
        "days": arr(r, "days"),
        "cutoff": get(r, "cutoff"),
        "active": get(r, "active"),
    })
}

pub fn line_out(l: &Value, currency: &str) -> Value {
    let mut out = json!({
        "id": get(l, "id"),
        "kind": if closes(l) { json!("closed") } else { get(l, "kind").clone() },
        "productId": get(l, "productId"),
        "priceId": get(l, "priceId"),
        "variantId": get(l, "variantId"),
        "description": get(l, "description"),
        "quantity": get(l, "quantity"),
        "unitAmount": money_of(get(l, "unitMicros"), currency),
        "discount": if get(l, "discountMicros").is_null() { Value::Null } else { money_of(get(l, "discountMicros"), currency) },
        "taxRateId": get(l, "taxRateId"),
        "taxRateBps": Rate::of_line(l).bps(),
        "tax": money_of(get(l, "taxMicros"), currency),
        "total": money_of(get(l, "totalMicros"), currency),
        "optional": get(l, "optional"),
    });
    if b(l, "noTax") {
        out["noTax"] = json!(true);
    }
    if !get(l, "stockTaken").is_null() {
        out["fromStock"] = get(l, "stockTaken").clone();
    }
    out
}

pub fn due_of(row: &Value) -> i64 {
    (n(row, "total_micros") - n(row, "paid_micros") - n(row, "processing_micros")).max(0)
}

pub fn covered_of(row: &Value) -> i64 {
    n(row, "paid_micros") + n(row, "processing_micros")
}

pub fn next_due_on(row: &Value) -> String {
    let schedule = get(row, "payment_schedule");
    let next = if schedule.is_array() { next_part_due(&parts_of(schedule), covered_of(row)) } else { None };
    next.unwrap_or_else(|| day(get(row, "due_on")))
}

fn parts_overdue(row: &Value, today: &str) -> bool {
    !get(row, "payment_schedule").is_null() && n(row, "paid_micros") < n(row, "total_micros") && next_due_on(row).as_str() < today
}

pub fn invoice_status(row: &Value, today: &str) -> &'static str {
    let state = st(row, "state");
    if state == "void" {
        return "void";
    }
    if state == "draft" {
        return "draft";
    }
    let total = n(row, "total_micros");
    let paid = n(row, "paid_micros");
    let refunded = refunded_of(row);
    let processing = n(row, "processing_micros");
    if paid > 0 && refunded >= paid {
        return "refunded";
    }
    if refunded > 0 {
        return "partly-refunded";
    }
    if paid >= total {
        return "paid";
    }
    if processing > 0 && paid + processing >= total {
        return "processing";
    }
    if paid > 0 && !parts_overdue(row, today) {
        return "partly-paid";
    }
    if next_due_on(row).as_str() < today {
        return "overdue";
    }
    if paid > 0 {
        return "partly-paid";
    }
    if processing > 0 {
        return "processing";
    }
    "sent"
}

pub fn status_label(status: &str) -> String {
    let words = status.replace('-', " ");
    words[..1].to_uppercase() + &words[1..]
}

pub fn invoice_out(links: &PageLinks, row: &Value, today: &str) -> Value {
    let c = st(row, "currency");
    let lines = arr(row, "lines");
    let discounted: i64 = lines.iter().filter(|l| counts(l)).map(|l| n(l, "discountMicros")).sum();
    let schedule = get(row, "payment_schedule");
    let opt = |key: &str| get(row, key).clone();
    json!({
        "id": get(row, "id"),
        "number": get(row, "number"),
        "version": n(row, "version"),
        "name": get(row, "name"),
        "contactId": get(row, "contact_id"),
        "companyId": get(row, "company_id"),
        "billedCompany": get(row, "billed_company"),
        "opportunityId": get(row, "opportunity_id"),
        "subscriptionId": get(row, "subscription_id"),
        "status": invoice_status(row, today),
        "currency": c,
        "lines": lines.iter().map(|l| line_out(l, &c)).collect::<Vec<_>>(),
        "subtotal": money(n(row, "subtotal_micros") + discounted, &c),
        "tax": money_of(get(row, "tax_micros"), &c),
        "taxes": taxes_by_rate(lines, &c),
        "total": money_of(get(row, "total_micros"), &c),
        "amountPaid": money_of(get(row, "paid_micros"), &c),
        "amountRefunded": money(refunded_of(row), &c),
        "amountRefunding": money(n(row, "refunding_micros"), &c),
        "amountDue": money(if st(row, "state") == "void" { 0 } else { due_of(row) }, &c),
        "issuedOn": day(get(row, "issued_on")),
        "dueOn": day(get(row, "due_on")),
        "allowPartial": get(row, "allow_partial"),
        "methods": get(row, "methods"),
        "paymentAccountId": get(row, "payment_account_id"),
        "payUrl": links.invoice(&st(row, "pay_token")),
        "sentAt": iso(get(row, "sent_at")),
        "voidedAt": iso(get(row, "voided_at")),
        "createdAt": iso_or_empty(get(row, "created_at")),
        "terms": get(row, "terms"),
        "discount": discount_out(Some(get(row, "discount")), &c),
        "discountTotal": money(discounted, &c),
        "automaticTax": opt("automatic_tax"),
        "tips": tips_out(Some(get(row, "tips")), &c),
        "paymentSchedule": if schedule.is_null() { Value::Null } else { Value::Array(parts_out(&parts_of(schedule), covered_of(row), &c, today, st(row, "state") == "sent")) },
        "nextDueOn": next_due_on(row),
        "lateFee": late_fee_out(Some(get(row, "late_fee")), &c),
        "attachments": if get(row, "attachments").is_null() { json!([]) } else { opt("attachments") },
    })
}

pub const REFUNDING_SQL: &str = "(SELECT coalesce(sum(r.amount_micros), 0) FROM payments.refunds r
   WHERE r.sub_account_id = p.sub_account_id AND r.account_id = p.account_id AND r.payment_id = p.id AND r.status = 'pending' AND r.provider_refund_id IS NULL AND r.deleted_at IS NULL)";

const REFUNDING_PART_SQL: &str = "(SELECT coalesce(sum(r.amount_micros - r.fee_micros), 0) FROM payments.refunds r
   WHERE r.sub_account_id = p.sub_account_id AND r.account_id = p.account_id AND r.payment_id = p.id AND r.status = 'pending' AND r.provider_refund_id IS NULL AND r.deleted_at IS NULL)";

fn invoice_refunding_sum(pending: &str) -> String {
    format!(
        "sum(LEAST(p.refunded_micros - p.fee_refunded_micros, p.amount_micros - p.tip_micros - p.fee_micros) - LEAST(GREATEST(p.refunded_micros - p.fee_refunded_micros - {pending}, 0), p.amount_micros - p.tip_micros - p.fee_micros))"
    )
}

pub static INVOICE_REFUNDING_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "(SELECT coalesce({}, 0)
   FROM payments.payments p WHERE p.sub_account_id = i.sub_account_id AND p.account_id = i.account_id AND p.invoice_id = i.id AND NOT p.duplicate AND p.deleted_at IS NULL)",
        invoice_refunding_sum(REFUNDING_PART_SQL)
    )
});

pub static REFUNDING_BY_INVOICE_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT p.invoice_id, {} AS refunding_micros
   FROM payments.payments p
   LEFT JOIN (
     SELECT payment_id, sum(amount_micros - fee_micros) AS pending
       FROM payments.refunds
      WHERE sub_account_id = $1 AND account_id = $2 AND status = 'pending' AND provider_refund_id IS NULL AND deleted_at IS NULL
      GROUP BY payment_id
   ) r ON r.payment_id = p.id
  WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.invoice_id IS NOT NULL AND NOT p.duplicate AND p.deleted_at IS NULL
    AND p.refunded_micros <> p.fee_refunded_micros
  GROUP BY p.invoice_id",
        invoice_refunding_sum("coalesce(r.pending, 0)")
    )
});

pub async fn invoice_row(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Value>, Error> {
    let sql = format!(
        "SELECT i.*, {} AS refunding_micros FROM payments.invoices i WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.id = $3 AND i.deleted_at IS NULL{}",
        *INVOICE_REFUNDING_SQL,
        if lock { " FOR UPDATE" } else { "" }
    );
    Ok(db.query(&sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?.first().map(|r| r.to_json()))
}

pub fn refunded_of(row: &Value) -> i64 {
    (n(row, "refunded_micros") - n(row, "refunding_micros")).max(0)
}

pub fn subscription_charge(p: &Value) -> bool {
    !get(p, "subscription_id").is_null() && get(p, "checkout_id").is_null() && get(p, "invoice_id").is_null()
}

pub fn unanswered(p: &Value) -> bool {
    s(p, "status").as_deref() == Some("processing") && get(p, "provider_payment_id").is_null() && !get(p, "provider_key").is_null()
}

pub const TAKEN_BACK: &str = "It was marked paid by mistake.";

fn payment_status(p: &Value) -> Value {
    if st(p, "status") == "failed" && s(p, "failure").as_deref() == Some(TAKEN_BACK) { json!("taken-back") } else { get(p, "status").clone() }
}

pub fn payment_out(p: &Value) -> Value {
    let c = st(p, "currency");
    let mut out = Map::new();
    if let Some(check) = p.get("check").filter(|v| madops_base::js::truthy(v)) {
        out.insert("check".into(), json!({ "url": get(check, "url") }));
    }
    let rest = json!({
        "id": get(p, "id"),
        "providerPaymentId": get(p, "provider_payment_id"),
        "paymentAccountId": get(p, "payment_account_id"),
        "amount": money_of(get(p, "amount_micros"), &c),
        "tax": money_of(get(p, "tax_micros"), &c),
        "tip": money(n(p, "tip_micros"), &c),
        "fee": money(n(p, "fee_micros"), &c),
        "refunded": money(refunded_of(p), &c),
        "refunding": money(n(p, "refunding_micros"), &c),
        "method": get(p, "method"),
        "methodName": get(p, "method_name"),
        "status": payment_status(p),
        "note": get(p, "note"),
        "contactId": get(p, "contact_id"),
        "invoiceId": get(p, "invoice_id"),
        "orderId": get(p, "order_id"),
        "subscriptionId": get(p, "subscription_id"),
        "imported": get(p, "imported"),
        "createdAt": iso_or_empty(get(p, "created_at")),
    });
    out.extend(crate::util::object(rest));
    Value::Object(out)
}

pub async fn payment_row(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Value>, Error> {
    let sql = format!(
        "SELECT p.*, {REFUNDING_SQL} AS refunding_micros FROM payments.payments p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3 AND p.deleted_at IS NULL{}",
        if lock { " FOR UPDATE OF p" } else { "" }
    );
    Ok(db.query(&sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?.first().map(|r| r.to_json()))
}

pub async fn page_closed(db: &Db, place: &Place, payment: &Value) -> Result<bool, Error> {
    let Some(checkout_id) = s(payment, "checkout_id") else { return Ok(false) };
    let found = sql_rows(
        db,
        "SELECT 1 FROM payments.checkouts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND payment_id = $4 AND status = 'closed'",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id, st(payment, "id")],
    )
    .await?;
    Ok(!found.is_empty())
}

pub fn refund_out(r: &Value) -> Value {
    let c = st(r, "currency");
    json!({
        "id": get(r, "id"),
        "paymentId": get(r, "payment_id"),
        "amount": money_of(get(r, "amount_micros"), &c),
        "fee": money(n(r, "fee_micros"), &c),
        "status": get(r, "status"),
        "paymentAccountId": get(r, "payment_account_id"),
        "reason": get(r, "reason"),
        "failure": get(r, "failure"),
    })
}

pub fn order_line_out(l: &Value, currency: &str) -> Value {
    json!({
        "id": get(l, "id"),
        "productId": get(l, "productId"),
        "priceId": get(l, "priceId"),
        "variantId": get(l, "variantId"),
        "description": get(l, "description"),
        "quantity": get(l, "quantity"),
        "fulfilled": get(l, "fulfilled"),
        "unitAmount": money_of(get(l, "unitMicros"), currency),
        "total": money_of(get(l, "totalMicros"), currency),
        "recurring": get(l, "recurring"),
        "opens": match get(l, "opens") {
            Value::Null => Value::Null,
            o => json!({ "on": get(o, "on"), "renewsOn": get(o, "renewsOn") }),
        },
        "trial": match get(l, "trial") {
            Value::Null => Value::Null,
            t => {
                let pays = get(l, "pays");
                json!({ "days": get(t, "days"), "paysFrom": get(t, "paysFrom"), "first": money_of(get(pays, "firstMicros"), currency), "payments": get(pays, "payments"), "then": money_of(get(pays, "thenMicros"), currency) })
            }
        },
        "giftCard": b(l, "giftCard"),
    })
}

pub async fn orders_out(db: &Db, place: &Place, orders: &[Value]) -> Result<Vec<Value>, Error> {
    let order_ids: Vec<String> = orders.iter().map(|o| st(o, "id")).collect();
    let checkouts: HashMap<String, Value> = if orders.is_empty() {
        HashMap::new()
    } else {
        sql_rows(
            db,
            "SELECT o.id, c.customer || coalesce(o.delivery, '{}') AS customer, (o.shipping_micros IS NOT NULL OR o.pickup OR c.customer ? 'delivery') AS delivered, c.customer ->> 'made' = o.contact_id::text AS made,
                    jsonb_path_query_array(c.items, '$[*] ? (@.charge.reference.kind == \"calendars.booking\").lineId') AS booked FROM payments.orders o JOIN payments.checkouts c ON c.sub_account_id = o.sub_account_id AND c.account_id = o.account_id AND c.id = o.checkout_id
              WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = ANY ($3::uuid[])",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&order_ids)],
        )
        .await?
        .iter()
        .map(|r| (st(r, "id"), r.clone()))
        .collect()
    };
    let pays = if orders.is_empty() {
        Vec::new()
    } else {
        db.query(
            "SELECT p.id, p.order_id, p.amount_micros, p.refunded_micros, p.status,
                    EXISTS (SELECT 1 FROM payments.payment_disputes d WHERE d.sub_account_id = p.sub_account_id AND d.account_id = p.account_id AND d.payment_id = p.id AND d.stage = 'lost') AS dispute_lost,
                    (SELECT coalesce(sum(r.amount_micros), 0)::text FROM payments.refunds r WHERE r.sub_account_id = p.sub_account_id AND r.account_id = p.account_id AND r.payment_id = p.id AND r.status = 'succeeded' AND r.reason = $4 AND r.deleted_at IS NULL) AS refunded_outside,
                    (SELECT coalesce(sum(r.amount_micros), 0)::text FROM payments.refunds r WHERE r.sub_account_id = p.sub_account_id AND r.account_id = p.account_id AND r.payment_id = p.id AND r.status <> 'failed' AND r.deleted_at IS NULL
                        AND NOT EXISTS (SELECT 1 FROM payments.orders o, jsonb_array_elements(o.lines) l WHERE o.sub_account_id = p.sub_account_id AND o.account_id = p.account_id AND o.id = p.order_id AND l->'refunds' @> jsonb_build_array(jsonb_build_object('id', r.id)))) AS refunded_as_amount
               FROM payments.payments p
              WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.order_id = ANY ($3::uuid[]) AND p.deleted_at IS NULL AND NOT p.duplicate ORDER BY p.created_at, p.id",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&order_ids), REFUNDED_AT_PROVIDER],
        )
        .await?
        .iter()
        .map(|r| r.to_json())
        .collect()
    };
    let mut by_order: HashMap<String, Vec<Value>> = HashMap::new();
    for p in pays {
        by_order.entry(st(&p, "order_id")).or_default().push(p);
    }
    let limited = coupon_products(db, place, orders).await?;
    let mut cards: HashMap<String, Vec<Value>> = HashMap::new();
    if orders.iter().any(|o| arr(o, "lines").iter().any(|l| b(l, "giftCard"))) {
        let sold = sql_rows(
            db,
            "SELECT g.*, o.number AS order_number FROM payments.gift_cards g JOIN payments.orders o ON o.sub_account_id = g.sub_account_id AND o.account_id = g.account_id AND o.id = g.order_id
              WHERE g.sub_account_id = $1 AND g.account_id = $2 AND g.order_id = ANY ($3::uuid[]) AND g.deleted_at IS NULL ORDER BY g.line_id, g.unit",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&order_ids)],
        )
        .await?;
        for card in &sold {
            cards.entry(st(card, "order_id")).or_default().push(gift_listed(card));
        }
    }
    orders
        .iter()
        .map(|o| {
            let checkout = checkouts.get(&st(o, "id"));
            let delivered = checkout.filter(|c| b(c, "delivered")).map(|c| get(c, "customer"));
            let mut o = o.clone();
            for line in o["lines"].as_array_mut().into_iter().flatten() {
                line["booking"] = json!(checkout.is_some_and(|c| arr(c, "booked").contains(get(line, "id"))));
            }
            let o = &o;
            let mut out = order_with(o, by_order.get(&st(o, "id")).map_or(&[][..], Vec::as_slice), delivered, &limited)?;
            out["madeContact"] = json!(checkout.is_some_and(|c| b(c, "made")));
            out["giftCards"] = json!(cards.remove(&st(o, "id")).unwrap_or_default());
            Ok(out)
        })
        .collect()
}

pub struct DeliverySight {
    kept_from: Vec<String>,
    reads: bool,
    sends: bool,
}

pub async fn delivery_sight(ctx: &Ctx, place: &Place) -> Result<DeliverySight, Error> {
    let reads = reads_contacts(ctx, place).await?;
    let sends = !reads && (may_do(ctx, place, MODULE, RoleAction::Edit).await? || may_do(ctx, place, "orders", RoleAction::Edit).await?);
    Ok(DeliverySight { kept_from: madops_base::shared::with_other_forms_set(&ctx.visibility.hidden_fields).into_iter().collect(), reads, sends })
}

pub async fn seen_delivery(ctx: &Ctx, place: &Place, order: Value) -> Result<Value, Error> {
    Ok(delivery_seen(&delivery_sight(ctx, place).await?, order))
}

pub fn delivery_seen(sight: &DeliverySight, mut order: Value) -> Value {
    let hidden = |key: &str| sight.kept_from.iter().any(|kept| kept == key);
    let to_send = order["fulfilment"] != "fulfilled" && order["status"] != "refunded";
    if order["delivery"].is_object() {
        if !sight.reads && !(sight.sends && to_send) {
            for key in ["address", "phone", "note"] {
                order["delivery"][key] = Value::Null;
            }
        }
        if hidden("address") {
            order["delivery"]["address"] = Value::Null;
        }
        if hidden("firstName") || hidden("lastName") {
            order["delivery"]["name"] = Value::Null;
            order["delivery"]["buyer"] = Value::Null;
        }
        if hidden("phone") {
            order["delivery"]["phone"] = Value::Null;
        }
    }
    if !sight.reads {
        order["checkoutId"] = Value::Null;
    }
    order
}

pub async fn order_emails(db: &Db, place: &Place, orders: &[(Option<String>, Option<String>)]) -> Result<Vec<Option<String>>, Error> {
    let contacts = unique(orders.iter().filter_map(|(contact, _)| contact.clone()));
    let checkouts = unique(orders.iter().filter_map(|(_, checkout)| checkout.clone()));
    let held_by = standard_values(db, place, "contact", &contacts, &["email".to_owned(), "emails".to_owned()], false).await?;
    let given: HashMap<String, Value> = sql_rows(
        db,
        "SELECT id, email, customer FROM payments.checkouts WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&checkouts)],
    )
    .await?
    .into_iter()
    .map(|k| (st(&k, "id"), k))
    .collect();
    let mail_of = |(contact, checkout): &(Option<String>, Option<String>)| {
        let values = contact.as_ref().and_then(|id| held_by.get(id));
        let own: Vec<String> = values.and_then(|v| v.get("emails")).and_then(Value::as_array).into_iter().flatten().filter_map(|e| s(e, "value")).collect();
        let given = checkout.as_ref().and_then(|id| given.get(id)).and_then(|checkout| mail_to(checkout, &own));
        given.or_else(|| values.and_then(|v| v.get("email")).and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned))
    };
    Ok(orders.iter().map(mail_of).collect())
}

pub async fn sees_emails(ctx: &Ctx, place: &Place) -> Result<bool, Error> {
    Ok(!madops_base::shared::hidden_addresses(&contact_sight(ctx, place).await?.hidden_fields).email)
}

pub async fn with_emails(ctx: &Ctx, place: &Place, mut orders: Vec<Value>) -> Result<Vec<Value>, Error> {
    if orders.is_empty() || !sees_emails(ctx, place).await? {
        return Ok(orders);
    }
    let of: Vec<_> = orders.iter().map(|o| (s(o, "contactId"), s(o, "checkoutId"))).collect();
    for (order, email) in orders.iter_mut().zip(order_emails(db_of(ctx)?, place, &of).await?) {
        order["email"] = json!(email);
    }
    Ok(orders)
}

pub async fn order_out(db: &Db, place: &Place, o: &Value) -> Result<Value, Error> {
    orders_out(db, place, std::slice::from_ref(o)).await?.into_iter().next().ok_or_else(|| Error::other("the order vanished"))
}

pub fn trackings_of(tracking: &Value) -> Vec<Value> {
    let every = arr(tracking, "all");
    if every.is_empty() && !tracking.is_null() { vec![one_tracking(tracking)] } else { every.iter().map(one_tracking).collect() }
}

fn one_tracking(t: &Value) -> Value {
    json!({ "carrier": get(t, "carrier"), "number": get(t, "number"), "url": tracking_url(&st(t, "carrier"), &st(t, "number")) })
}

fn order_with(o: &Value, pays: &[Value], customer: Option<&Value>, coupon_products: &HashMap<String, Vec<Value>>) -> Result<Value, Error> {
    let paid: i64 = pays.iter().filter(|p| s(p, "status").as_deref() == Some("succeeded")).map(|p| n(p, "amount_micros")).sum();
    let refunded: i64 = pays.iter().map(|p| n(p, "refunded_micros")).sum();
    let total = n(o, "total_micros");
    let status = if paid == 0 && total > 0 {
        "unpaid"
    } else if refunded == 0 {
        if paid >= total { "paid" } else { "unpaid" }
    } else if refunded >= paid {
        "refunded"
    } else {
        "partly-refunded"
    };
    let lines = arr(o, "lines");
    let any = lines.iter().any(|l| n(l, "fulfilled") > 0);
    let none_left = lines.iter().all(|l| left_to_send(l) == 0);
    let done = none_left && (any || lines.iter().all(|l| b(l, "giftCard")));
    let c = st(o, "currency");
    let outside: i64 = pays.iter().map(|p| n(p, "refunded_outside")).sum();
    let as_amount: i64 = pays.iter().map(|p| n(p, "refunded_as_amount")).sum();
    let paid_each = paid_by_line(o, coupon_products)?;
    let line_out = |(l, paid): (&Value, &i64)| {
        let mut out = order_line_out(l, &c);
        out["booking"] = json!(b(l, "booking"));
        out["paid"] = money(*paid, &c);
        out["refunded"] = json!(refunded_count(l));
        out["restocked"] = json!(restocked_count(l));
        out["restockable"] = json!(if get(l, "variantId").is_null() { 0 } else { stock_held(l) });
        out
    };
    Ok(json!({
        "id": get(o, "id"),
        "number": get(o, "number"),
        "contactId": get(o, "contact_id"),
        "status": status,
        "fulfilment": if done { "fulfilled" } else if none_left { "nothing-to-send" } else if any { "partial" } else { "unfulfilled" },
        "lines": lines.iter().zip(&paid_each).map(line_out).collect::<Vec<_>>(),
        "refundedAtProvider": if outside > 0 { money(outside, &c) } else { Value::Null },
        "refundedAsAmount": if as_amount > 0 { money(as_amount, &c) } else { Value::Null },
        "shipping": if get(o, "shipping_micros").is_null() { Value::Null } else { money_of(get(o, "shipping_micros"), &c) },
        "pickup": get(o, "pickup"),
        "delivery": customer.map(|x| delivery_of(x, b(o, "pickup"))),
        "tax": money_of(get(o, "tax_micros"), &c),
        "discount": money_of(get(o, "discount_micros"), &c),
        "total": money_of(get(o, "total_micros"), &c),
        "couponCode": get(o, "coupon_code"),
        "tracking": if get(o, "tracking").is_null() { Value::Null } else { one_tracking(get(o, "tracking")) },
        "trackings": trackings_of(get(o, "tracking")),
        "paymentIds": pays.iter().map(|p| get(p, "id").clone()).collect::<Vec<_>>(),
        "paymentAccountId": get(o, "payment_account_id"),
        "subscriptionId": get(o, "subscription_id"),
        "checkoutId": get(o, "checkout_id"),
        "disputeLost": pays.iter().any(|p| b(p, "dispute_lost")),
        "imported": get(o, "imported"),
        "source": get(o, "source"),
        "createdAt": iso_or_empty(get(o, "created_at")),
    }))
}

pub async fn starting_orders(db: &Db, place: &Place, subscriptions: &[String]) -> Result<HashMap<String, Value>, Error> {
    let at = "(extract(epoch FROM created_at) * 1000000)::bigint AS at";
    let started = sql_rows(
        db,
        &format!("SELECT id, checkout_id, {at} FROM payments.subscriptions WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])"),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), Param::array(subscriptions)],
    )
    .await?;
    let checkouts: Vec<String> = started.iter().filter_map(|r| s(r, "checkout_id")).collect();
    let orders = sql_rows(
        db,
        &format!(
            "SELECT id, subscription_id, checkout_id, source, {at} FROM payments.orders
              WHERE sub_account_id = $1 AND account_id = $2 AND (subscription_id = ANY ($3::uuid[]) OR checkout_id = ANY ($4::uuid[])) ORDER BY created_at, id"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), Param::array(subscriptions), Param::array(&checkouts)],
    )
    .await?;
    let mut named: HashMap<&str, &Value> = HashMap::new();
    let mut of_checkout: HashMap<&str, Vec<&Value>> = HashMap::new();
    for order in &orders {
        if let Some(id) = get(order, "subscription_id").as_str() {
            named.entry(id).or_insert(order);
        }
        if let Some(id) = get(order, "checkout_id").as_str().filter(|_| get(order, "source") != "upsell") {
            of_checkout.entry(id).or_default().push(order);
        }
    }
    let mut out = HashMap::new();
    for row in &started {
        let bought = || of_checkout.get(get(row, "checkout_id").as_str()?)?.iter().find(|o| n(o, "at") >= n(row, "at")).copied();
        if let Some(order) = named.get(st(row, "id").as_str()).copied().or_else(bought) {
            out.insert(st(row, "id"), get(order, "id").clone());
        }
    }
    Ok(out)
}

pub fn subscription_out(s_row: &Value) -> Value {
    let r = s_row;
    let scheduled = if get(r, "scheduled_price_id").is_null() {
        Value::Null
    } else {
        json!({
            "priceId": get(r, "scheduled_price_id"),
            "quantity": if get(r, "scheduled_quantity").is_null() { get(r, "quantity").clone() } else { get(r, "scheduled_quantity").clone() },
            "at": if matches!(st(r, "status").as_str(), "paused" | "past-due") { Value::Null } else { iso_or_empty(get(r, "current_period_end")) },
            "plannedBy": get(get(r, "terms"), "plannedBy"),
        })
    };
    json!({
        "id": get(r, "id"),
        "contactId": get(r, "contact_id"),
        "priceId": get(r, "price_id"),
        "quantity": get(r, "quantity"),
        "status": get(r, "status"),
        "paymentAccountId": get(r, "payment_account_id"),
        "paymentMethodId": get(r, "payment_method_id"),
        "currentPeriodEnd": iso_or_empty(get(r, "current_period_end")),
        "cancelAtPeriodEnd": get(r, "cancel_at_period_end"),
        "resumesOn": if get(r, "resumes_on").is_null() { Value::Null } else { json!(day(get(r, "resumes_on"))) },
        "paidDaysLeft": kept_by_pause(r).filter(|_| st(r, "status") == "paused").map(|left| if left > 0 { (left / DAY_MS).max(1) } else { 0 }),
        "couponCode": get(r, "coupon_code"),
        "movedToId": get(r, "moved_to_id"),
        "scheduledChange": scheduled,
        "createdAt": iso_or_empty(get(r, "created_at")),
        "startsAt": iso(get(r, "starts_at")),
    })
}

pub async fn subscription_row(db: &Db, place: &Place, id: &str, lock: bool, nowait: Option<&str>) -> Result<Option<Value>, Error> {
    let locking = if lock {
        if nowait.is_none() { " FOR UPDATE" } else { " FOR UPDATE NOWAIT" }
    } else {
        ""
    };
    let sql = format!("SELECT * FROM payments.subscriptions WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL{locking}");
    match db.query(&sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await {
        Ok(rows) => Ok(rows.first().map(|r| r.to_json())),
        Err(error) => {
            let error: Error = error.into();
            if let Some(message) = nowait {
                if error.pg_code() == Some("55P03") {
                    return Err(invalid("id", message).into());
                }
            }
            Err(error)
        }
    }
}

pub fn card_out(c: &Value) -> Value {
    json!({
        "id": get(c, "id"),
        "contactId": get(c, "contact_id"),
        "brand": get(c, "brand"),
        "last4": get(c, "last4"),
        "expMonth": get(c, "exp_month"),
        "expYear": get(c, "exp_year"),
        "paymentAccountId": get(c, "payment_account_id"),
        "agreement": { "text": get(c, "agreement_text"), "at": iso_or_empty(get(c, "agreement_at")) },
        "removedAt": iso(get(c, "removed_at")),
    })
}

pub const KEPT_FOR_REST: &str = "That card is kept only for the rest of a booking, so nothing else is charged to it.";
pub const KEPT_FOR_REST_SQL: &str = "EXISTS (SELECT 1 FROM payments.card_links l WHERE l.sub_account_id = k.sub_account_id AND l.account_id = k.account_id AND l.card_id = k.id AND l.agreed IS NOT NULL)";

pub async fn contact_card_row(db: &Db, place: &Place, contact_id: &str) -> Result<Option<Value>, Error> {
    Ok(db
        .query(
            &format!("SELECT * FROM payments.cards k WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL AND removed_at IS NULL AND NOT {KEPT_FOR_REST_SQL} ORDER BY created_at DESC, id DESC LIMIT 1"),
            params![place.sub_account_id.as_str(), place.account_id.as_str(), contact_id],
        )
        .await?
        .first()
        .map(|r| r.to_json()))
}

pub async fn free_to_charge(db: &Db, card: &Value) -> Result<(), Error> {
    let kept = db.query_opt(&format!("SELECT 1 FROM payments.cards k WHERE k.sub_account_id = $1 AND k.account_id = $2 AND k.id = $3 AND {KEPT_FOR_REST_SQL}"), params![st(card, "sub_account_id"), st(card, "account_id"), st(card, "id")]).await?;
    if kept.is_some() { Err(invalid("paymentMethodId", KEPT_FOR_REST).into()) } else { Ok(()) }
}

pub async fn card_row(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
    Ok(db
        .query("SELECT * FROM payments.cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL", params![place.sub_account_id.as_str(), place.account_id.as_str(), id])
        .await?
        .first()
        .map(|r| r.to_json()))
}
