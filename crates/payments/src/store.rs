// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::params;
use madops_base::record::{Place, place_currency};
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value, json};

use crate::common::{PageLinks, can_take_payments, invalid, settings_of, today};
use crate::invoice_terms::{discount_out, late_fee_out, next_part_due, parts_of, parts_out, tips_out};
use crate::invoicing::invoicing_out;
use crate::money::{money, money_of};
use crate::records::product_shared;
use crate::util::{b, day, get, ids, iso, iso_or_empty, n, s, st};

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

pub fn price_out(p: &Value) -> Value {
    let interval = get(p, "interval");
    json!({
        "id": get(p, "id"),
        "amount": money_of(get(p, "amount_micros"), &st(p, "currency")),
        "recurring": if interval.is_null() { Value::Null } else { json!({ "interval": interval, "every": if get(p, "every").is_null() { 1 } else { n(p, "every") } }) },
        "active": get(p, "active"),
    })
}

pub fn variant_unit(price: &Value, variant: Option<&Value>) -> i64 {
    match variant {
        Some(v) if !v.is_null() && !get(v, "price_micros").is_null() && get(v, "currency") == get(price, "currency") => n(v, "price_micros"),
        _ => n(price, "amount_micros"),
    }
}

pub fn variant_out(v: &Value) -> Value {
    let price = if get(v, "price_micros").is_null() || get(v, "currency").is_null() { Value::Null } else { money_of(get(v, "price_micros"), &st(v, "currency")) };
    json!({ "id": get(v, "id"), "options": get(v, "options"), "sku": get(v, "sku"), "stock": get(v, "stock"), "price": price })
}

fn detail(row: &Value, key: &str) -> Value {
    get(get(row, "details"), key).clone()
}

pub async fn product_out(db: &Db, place: &Place, row: &Value, visibility: Option<&RecordVisibility>) -> Result<Value, Error> {
    let (sub, account) = place_params(place);
    let id = st(row, "id");
    let prices = db
        .query(
            "SELECT * FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND deleted_at IS NULL ORDER BY position, created_at, id",
            params![sub.as_str(), account.as_str(), id.as_str()],
        )
        .await?;
    let variants = db
        .query(
            "SELECT * FROM payments.variants WHERE sub_account_id = $1 AND account_id = $2 AND product_id = $3 AND deleted_at IS NULL ORDER BY created_at, id",
            params![sub.as_str(), account.as_str(), id.as_str()],
        )
        .await?;
    let shared = product_shared(db, place, std::slice::from_ref(&id), visibility).await?.into_iter().find(|(k, _)| *k == id).map(|(_, v)| v);
    let seo = get(get(row, "details"), "seo");
    Ok(json!({
        "id": id,
        "name": get(row, "name"),
        "description": get(row, "description"),
        "imageUrl": detail(row, "imageUrl"),
        "collection": detail(row, "collection"),
        "taxCode": detail(row, "taxCode"),
        "seo": { "title": get(seo, "title"), "description": get(seo, "description"), "handle": get(seo, "handle") },
        "prices": prices.iter().map(|p| price_out(&p.to_json())).collect::<Vec<_>>(),
        "options": get(row, "options"),
        "variants": variants.iter().map(|v| variant_out(&v.to_json())).collect::<Vec<_>>(),
        "allowBackorders": get(row, "allow_backorders"),
        "tags": shared.as_ref().map_or_else(Vec::new, |s| s.tags.clone()),
        "fields": shared.map_or_else(Map::new, |s| s.fields),
        "deletedAt": iso(get(row, "trashed_at")),
        "createdAt": iso_or_empty(get(row, "created_at")),
    }))
}

pub async fn product_row(db: &Db, place: &Place, id: &str, lock: bool, trashed: bool) -> Result<Option<Value>, Error> {
    let sql = format!(
        "SELECT * FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL{}{}",
        if trashed { "" } else { " AND trashed_at IS NULL" },
        if lock { " FOR UPDATE" } else { "" }
    );
    Ok(db.query(&sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?.first().map(|r| r.to_json()))
}

pub async fn selling_price(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
    Ok(db
        .query(
            "SELECT p.*, pr.name AS product_name, pr.trashed_at AS product_trashed FROM payments.prices p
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
    json!({ "id": get(r, "id"), "label": get(r, "label"), "rateBps": get(r, "rate_bps"), "region": region, "productIds": get(r, "product_ids") })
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
        "taxRates": tax_rates(db, place).await?.iter().map(tax_rate_out).collect::<Vec<_>>(),
        "reminderDays": get(&settings, "reminder_days"),
        "lateFee": late_fee,
        "retries": { "afterDays": get(&settings, "retry_days"), "thenCancel": get(&settings, "retry_then_cancel") },
        "methods": get(&settings, "methods"),
        "guestCheckout": get(&settings, "guest_checkout"),
        "invoicing": invoicing_out(&settings),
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
        "kind": get(r, "kind"),
        "amount": of("amount_micros"),
        "freeAbove": of("free_above_micros"),
        "active": get(r, "active"),
    })
}

pub fn line_out(l: &Value, currency: &str) -> Value {
    json!({
        "id": get(l, "id"),
        "kind": get(l, "kind"),
        "productId": get(l, "productId"),
        "priceId": get(l, "priceId"),
        "description": get(l, "description"),
        "quantity": get(l, "quantity"),
        "unitAmount": money_of(get(l, "unitMicros"), currency),
        "discount": if get(l, "discountMicros").is_null() { Value::Null } else { money_of(get(l, "discountMicros"), currency) },
        "taxRateId": get(l, "taxRateId"),
        "taxRateBps": get(l, "taxRateBps"),
        "tax": money_of(get(l, "taxMicros"), currency),
        "total": money_of(get(l, "totalMicros"), currency),
        "optional": get(l, "optional"),
    })
}

pub fn due_of(row: &Value) -> i64 {
    (n(row, "total_micros") - n(row, "paid_micros") - n(row, "processing_micros")).max(0)
}

pub fn covered_of(row: &Value) -> i64 {
    n(row, "paid_micros") + n(row, "processing_micros")
}

pub fn invoice_due_date(due_on: &Value, schedule: &Value, covered: i64) -> String {
    let next = if schedule.is_array() { next_part_due(&parts_of(schedule), covered) } else { None };
    next.unwrap_or_else(|| day(due_on))
}

pub fn next_due_on(row: &Value) -> String {
    invoice_due_date(get(row, "due_on"), get(row, "payment_schedule"), covered_of(row))
}

fn parts_overdue(row: &Value, now: i64) -> bool {
    !get(row, "payment_schedule").is_null() && n(row, "paid_micros") < n(row, "total_micros") && next_due_on(row) < today(now)
}

pub fn invoice_status(row: &Value, now: i64) -> &'static str {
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
    if paid >= total && total > 0 {
        return "paid";
    }
    if processing > 0 && paid + processing >= total {
        return "processing";
    }
    if paid > 0 && !parts_overdue(row, now) {
        return "partly-paid";
    }
    if next_due_on(row) < today(now) {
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

pub fn invoice_out(links: &PageLinks, row: &Value, now: i64) -> Value {
    let c = st(row, "currency");
    let lines = crate::util::arr(row, "lines");
    let discounted: i64 = lines.iter().filter(|l| !b(l, "optional") || b(l, "chosen")).map(|l| n(l, "discountMicros")).sum();
    let schedule = get(row, "payment_schedule");
    let opt = |key: &str| get(row, key).clone();
    json!({
        "id": get(row, "id"),
        "number": get(row, "number"),
        "name": get(row, "name"),
        "contactId": get(row, "contact_id"),
        "companyId": get(row, "company_id"),
        "opportunityId": get(row, "opportunity_id"),
        "subscriptionId": get(row, "subscription_id"),
        "status": invoice_status(row, now),
        "currency": c,
        "lines": lines.iter().map(|l| line_out(l, &c)).collect::<Vec<_>>(),
        "subtotal": money(n(row, "subtotal_micros") + discounted, &c),
        "tax": money_of(get(row, "tax_micros"), &c),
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
        "paymentSchedule": if schedule.is_null() { Value::Null } else { Value::Array(parts_out(&parts_of(schedule), covered_of(row), &c, &today(now), st(row, "state") == "sent")) },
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
        "status": get(p, "status"),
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
    })
}

pub async fn orders_out(db: &Db, place: &Place, orders: &[Value]) -> Result<Vec<Value>, Error> {
    let pays = if orders.is_empty() {
        Vec::new()
    } else {
        let order_ids: Vec<String> = orders.iter().map(|o| st(o, "id")).collect();
        db.query(
            "SELECT id, order_id, amount_micros, refunded_micros, status FROM payments.payments
            WHERE sub_account_id = $1 AND account_id = $2 AND order_id = ANY ($3::uuid[]) AND deleted_at IS NULL AND NOT duplicate ORDER BY created_at, id",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&order_ids)],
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
    Ok(orders.iter().map(|o| order_with(o, by_order.get(&st(o, "id")).map_or(&[][..], Vec::as_slice))).collect())
}

pub async fn order_out(db: &Db, place: &Place, o: &Value) -> Result<Value, Error> {
    orders_out(db, place, std::slice::from_ref(o)).await?.into_iter().next().ok_or_else(|| Error::other("the order vanished"))
}

fn order_with(o: &Value, pays: &[Value]) -> Value {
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
    let lines = crate::util::arr(o, "lines");
    let done = lines.iter().all(|l| n(l, "fulfilled") >= n(l, "quantity"));
    let any = lines.iter().any(|l| n(l, "fulfilled") > 0);
    let c = st(o, "currency");
    json!({
        "id": get(o, "id"),
        "number": get(o, "number"),
        "contactId": get(o, "contact_id"),
        "status": status,
        "fulfilment": if done { "fulfilled" } else if any { "partial" } else { "unfulfilled" },
        "lines": lines.iter().map(|l| order_line_out(l, &c)).collect::<Vec<_>>(),
        "shipping": if get(o, "shipping_micros").is_null() { Value::Null } else { money_of(get(o, "shipping_micros"), &c) },
        "pickup": get(o, "pickup"),
        "tax": money_of(get(o, "tax_micros"), &c),
        "discount": money_of(get(o, "discount_micros"), &c),
        "total": money_of(get(o, "total_micros"), &c),
        "couponCode": get(o, "coupon_code"),
        "tracking": get(o, "tracking"),
        "paymentIds": pays.iter().map(|p| get(p, "id").clone()).collect::<Vec<_>>(),
        "paymentAccountId": get(o, "payment_account_id"),
        "subscriptionId": get(o, "subscription_id"),
        "imported": get(o, "imported"),
        "source": get(o, "source"),
        "createdAt": iso_or_empty(get(o, "created_at")),
    })
}

pub fn subscription_out(s_row: &Value) -> Value {
    let r = s_row;
    let scheduled = if get(r, "scheduled_price_id").is_null() {
        Value::Null
    } else {
        json!({
            "priceId": get(r, "scheduled_price_id"),
            "quantity": if get(r, "scheduled_quantity").is_null() { get(r, "quantity").clone() } else { get(r, "scheduled_quantity").clone() },
            "at": iso_or_empty(get(r, "current_period_end")),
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

pub async fn contact_card_row(db: &Db, place: &Place, contact_id: &str) -> Result<Option<Value>, Error> {
    Ok(db
        .query(
            "SELECT * FROM payments.cards WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL AND removed_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), contact_id],
        )
        .await?
        .first()
        .map(|r| r.to_json()))
}

pub async fn card_row(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
    Ok(db
        .query("SELECT * FROM payments.cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL", params![place.sub_account_id.as_str(), place.account_id.as_str(), id])
        .await?
        .first()
        .map(|r| r.to_json()))
}
