// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{BusinessEventInput, Ctx, NestedCallOptions, kept};
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::json::iso_ms;
use madops_base::record::state::lock_records;
use madops_base::record::{db_of, json_object, one, place_of, rows, text};
use madops_base::tool::{Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::booking::{BOOKING_KIND, Versioned, booking_trashed, load_booking, load_bookings, log_booking, row_zone_for_contact, take_under_contact};
use crate::defs;
use crate::schemas::id;
use crate::store::{Find, get_object, kinds, same_value};
use crate::time::spoken;
use crate::tools::bookings::update_booking;
use crate::tools::common::str_of;

fn micros(v: Option<&Value>) -> i64 {
    v.and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64))).unwrap_or(0)
}

fn amount_of(v: &Value) -> Option<&Value> {
    v.get("amountMicros")
}

fn key(k: &str) -> NestedCallOptions {
    NestedCallOptions { key: Some(k.to_owned()), ..Default::default() }
}

fn with_payment(payment: &Value, fields: &[(&str, Value)]) -> Value {
    let mut map = payment.as_object().cloned().unwrap_or_default();
    for (k, v) in fields {
        map.insert((*k).to_owned(), v.clone());
    }
    Value::Object(map)
}

async fn charge(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let booking_id = if str_of(&input, "recordKind") == Some(BOOKING_KIND) { str_of(&input, "recordId").map(str::to_owned) } else { None };
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "bookingId": booking_id, "charged": false, "skipped": skipped })));
    let Some(booking_id) = booking_id.clone() else { return nothing("The event names no booking.") };
    take_under_contact(db, &place, &booking_id, false).await?;
    let version = lock_records(db, &place, std::slice::from_ref(&booking_id)).await?.get(&booking_id).copied();
    let row = load_booking(db, &place, &booking_id).await?;
    let (Some(row), Some(version)) = (row, version) else { return nothing("The booking is gone.") };
    if booking_trashed(db, &place, &booking_id).await? {
        return nothing("The booking is in the trash with its Contact.");
    }
    let due = row.payment.get("due").cloned().unwrap_or(Value::Null);
    if row.status == "cancelled" || row.status == "held" {
        return nothing(&format!("The booking is {}.", row.status));
    }
    if due.is_null() || micros(amount_of(&due)) <= 0 {
        return nothing("Nothing is left to pay.");
    }
    let cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let what = format!("{} on {}", str_of(&cal.data, "name").unwrap_or(""), spoken(row.start_at, &row_zone_for_contact(db, &place, &row, &cal.data, ctx.now()).await?, true));
    let charged = ctx
        .tools()
        .call_with("payments.cards.charge", json!({ "contactId": row.contact_id, "amount": due, "description": format!("The rest for {what}") }), key(&format!("rest:{}", row.id)))
        .await?;
    let now = ctx.now();
    let why = match charged.into_result() {
        Ok(payment) => {
            let paid = micros(row.payment.get("paid").and_then(amount_of)) + micros(amount_of(&due));
            let mut ids: Vec<Value> = row.payment.get("paymentIds").and_then(Value::as_array).cloned().unwrap_or_default();
            ids.push(payment.get("id").cloned().unwrap_or(Value::Null));
            let mut next = row.clone();
            next.payment = with_payment(
                &row.payment,
                &[("status", json!("paid")), ("paymentIds", Value::Array(ids)), ("paid", json!({ "amountMicros": paid, "currency": due.get("currency") })), ("due", Value::Null)],
            );
            let saved = update_booking(db, &place, &next, now).await?;
            log_booking(&ctx, Some(&Versioned { row, version }), &saved)?;
            return Ok(json!({ "bookingId": booking_id, "charged": true, "skipped": null }));
        }
        Err(error) => error.message,
    };
    let invoice = ctx
        .tools()
        .call_with(
            "payments.invoices.create",
            json!({ "contactId": row.contact_id, "lines": [{ "description": format!("The rest for {what}"), "unitAmount": due, "quantity": 1 }] }),
            key(&format!("rest-invoice:{}", row.id)),
        )
        .await?;
    let invoice_id = invoice.data().and_then(|d| d.get("id")).cloned();
    let linked = match &invoice_id {
        None => false,
        Some(invoice_id) => ctx.tools().call_with("payments.invoices.send", json!({ "ids": [invoice_id], "channels": ["email"] }), key(&format!("rest-link:{}", row.id))).await?.ok(),
    };
    let mut next = row.clone();
    next.payment = with_payment(&row.payment, &[("restInvoiceId", invoice_id.unwrap_or(Value::Null)), ("restFailedAt", json!(iso_ms(now)))]);
    let saved = update_booking(db, &place, &next, now).await?;
    let about = json!({ "kind": BOOKING_KIND, "id": row.id });
    log_booking(&ctx, Some(&Versioned { row, version }), &saved)?;
    let data = json!({
        "kind": "booking-rest-failed",
        "title": format!("The rest for {what} was not paid"),
        "detail": format!("Charging the Contact's saved card failed: {why}{}", if linked { " They were emailed an invoice with a link to pay it." } else { "" }),
        "about": about,
        "fix": null,
    });
    ctx.activity.event(BusinessEventInput::new("needs-attention.raised", json_object(&data)));
    Ok(json!({ "bookingId": booking_id, "charged": false, "skipped": why }))
}

async fn settle(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let invoice_id = if str_of(&input, "recordKind") == Some("invoice") { str_of(&input, "recordId").map(str::to_owned) } else { None };
    let nothing = |skipped: &str, booking_id: Option<&str>| Ok(kept(&ctx, json!({ "bookingId": booking_id, "settled": false, "skipped": skipped })));
    let Some(invoice_id) = invoice_id else { return nothing("The event names no invoice.", None) };
    let found = one(db, "SELECT id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND payment->>'restInvoiceId' = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&invoice_id)]).await?;
    let Some(found) = found else { return nothing("No booking waits on this invoice.", None) };
    let found_id = found.string("id");
    let version = lock_records(db, &place, std::slice::from_ref(&found_id)).await?.get(&found_id).copied();
    let row = load_booking(db, &place, &found_id).await?;
    let (Some(row), Some(version)) = (row, version) else { return nothing("The booking is gone.", Some(&found_id)) };
    let listed = ctx.tools().call("payments.invoices.list", json!({ "contactId": row.contact_id, "status": "paid", "limit": 200 })).await?;
    let invoice = listed.data().and_then(|d| d.get("invoices")).and_then(Value::as_array).and_then(|all| all.iter().find(|i| str_of(i, "id") == Some(invoice_id.as_str())).cloned());
    let Some(invoice) = invoice else { return nothing("The invoice is not paid.", Some(&row.id)) };
    let due = row.payment.get("due").cloned().unwrap_or(Value::Null);
    if due.is_null() || micros(amount_of(&due)) <= 0 {
        return nothing("Nothing is left to pay.", Some(&row.id));
    }
    let got = micros(invoice.get("amountPaid").and_then(amount_of));
    let paid = micros(row.payment.get("paid").and_then(amount_of)) + got;
    let left = micros(amount_of(&due)) - got;
    let currency = due.get("currency").cloned().unwrap_or(Value::Null);
    let mut next = row.clone();
    next.payment = with_payment(
        &row.payment,
        &[
            ("status", json!(if left <= 0 { "paid" } else { "part-paid" })),
            ("paid", json!({ "amountMicros": paid, "currency": currency })),
            ("due", if left <= 0 { Value::Null } else { json!({ "amountMicros": left, "currency": currency }) }),
            ("restInvoiceId", Value::Null),
        ],
    );
    let saved = update_booking(db, &place, &next, ctx.now()).await?;
    let booking_id = row.id.clone();
    log_booking(&ctx, Some(&Versioned { row, version }), &saved)?;
    Ok(json!({ "bookingId": booking_id, "settled": true, "skipped": null }))
}

async fn payment_follow(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "bookingIds": [], "skipped": skipped })));
    if str_of(&input, "recordKind") != Some("refund") || input.get("recordId") == Some(&Value::Null) {
        return nothing("The event names no refund.");
    }
    let read = ctx.tools().call("payments.payments.get", json!({ "id": input.get("recordId") })).await?;
    let Some(first) = read.data().cloned() else { return nothing("The payment is not found.") };
    let payment_id = str_of(&first, "id").unwrap_or("").to_owned();
    let found = rows(
        db,
        "SELECT b.id FROM bookings b WHERE b.sub_account_id = $1 AND b.account_id = $2
           AND (b.payment->'paymentIds' ? $3 OR b.visit_id IN (SELECT p.visit_id FROM bookings p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.payment->'paymentIds' ? $3 AND p.visit_id IS NOT NULL))",
        &[text(&place.sub_account_id), text(&place.account_id), text(&payment_id)],
    )
    .await?;
    if found.is_empty() {
        return nothing("No booking is paid by this payment.");
    }
    let ids: Vec<String> = found.iter().map(|r| r.string("id")).collect();
    let versions = lock_records(db, &place, &ids).await?;
    let held = load_bookings(db, &place, &ids).await?;
    let payment_ids = |payment: &Value| -> Vec<String> { payment.get("paymentIds").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect() };
    let mut next: HashMap<String, Value> = HashMap::new();
    for row in held.iter().filter(|r| !payment_ids(&r.payment).is_empty()) {
        let (mut taken, mut back) = (0i64, 0i64);
        let mut currency = row.payment.get("paid").and_then(|p| p.get("currency")).filter(|c| !c.is_null()).cloned().unwrap_or(json!(""));
        for id in payment_ids(&row.payment) {
            let got = if id == payment_id {
                Some(first.clone())
            } else {
                ctx.tools().call("payments.payments.get", json!({ "id": id })).await?.data().cloned()
            };
            let Some(p) = got else { continue };
            taken += micros(p.get("amount").and_then(amount_of));
            back += micros(p.get("refunded").and_then(amount_of));
            currency = p.get("amount").and_then(|a| a.get("currency")).cloned().unwrap_or(Value::Null);
        }
        let all = back > 0 && back >= taken;
        let mut payment: Map<String, Value> = row.payment.as_object().cloned().unwrap_or_default();
        if back > 0 {
            payment.insert("refunded".into(), json!({ "amountMicros": back, "currency": currency }));
        }
        if all {
            payment.insert("status".into(), json!("refunded"));
        }
        next.insert(row.id.clone(), Value::Object(payment));
    }
    for row in held.iter().filter(|r| payment_ids(&r.payment).is_empty() && r.visit_id.is_some()) {
        let Some(payer) = next.get(row.visit_id.as_deref().unwrap_or("")).cloned() else { continue };
        let mut payment: Map<String, Value> = row.payment.as_object().cloned().unwrap_or_default();
        match payer.get("status") {
            Some(status) => {
                payment.insert("status".into(), status.clone());
            }
            None => {
                payment.shift_remove("status");
            }
        }
        next.insert(row.id.clone(), Value::Object(payment));
    }
    let mut changed: Vec<String> = Vec::new();
    for row in held {
        let Some(payment) = next.get(&row.id).cloned() else { continue };
        if same_value(&payment, &row.payment) {
            continue;
        }
        let mut updated = row.clone();
        updated.payment = payment;
        let saved = update_booking(db, &place, &updated, ctx.now()).await?;
        let version = versions.get(&row.id).copied().unwrap_or(1);
        changed.push(row.id.clone());
        log_booking(&ctx, Some(&Versioned { row, version }), &saved)?;
    }
    if changed.is_empty() {
        return nothing("The bookings show this refund already.");
    }
    Ok(json!({ "bookingIds": changed, "skipped": null }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            input: event_job_input(),
            output: z::object([("bookingId", id().nullable()), ("charged", z::boolean()), ("skipped", z::string().nullable())]),
            handler: handler(charge),
            ..defs::calendars_rest_charge()
        },
        Tool {
            input: event_job_input(),
            output: z::object([("bookingId", id().nullable()), ("settled", z::boolean()), ("skipped", z::string().nullable())]),
            handler: handler(settle),
            ..defs::calendars_rest_settle()
        },
        Tool {
            input: event_job_input(),
            output: z::object([("bookingIds", z::array(id())), ("skipped", z::string().nullable())]),
            handler: handler(payment_follow),
            ..defs::calendars_bookings_payment_follow()
        },
    ]
}
