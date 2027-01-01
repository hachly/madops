// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Row};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::event_jobs::event_job_input;
use madops_base::json::iso_ms;
use madops_base::record::country::{place_today, place_zone};
use madops_base::record::kinds::{record_names, standard_values};
use madops_base::record::state::lock_records;
use madops_base::record::{Place, db_of, json_object, not_found, one, place_of, rows, text};
use madops_base::shared::wall_clock::date_of;
use madops_base::tool::{Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::booking::{BOOKING_KIND, BookingRow, Versioned, booking_trashed, load_booking, load_bookings, log_booking, record_version, row_zone_for_contact, take_under_contact, went_back};
use crate::defs;
use crate::schemas::id;
use crate::store::{Find, get_object, kinds, same_value};
use crate::time::spoken;
use crate::tools::bookings::{BOOKING_TOKEN, RefundDueCause, card_covers, following, given_away, goes_back, holds_it_all, money, overpaid_key, owes, raise, refund_due, payment_refund_due_key, refund_due_key, refunded_of, refund_due_keys, rest_failed_key, service_names, tell_visit, update_booking, whole_visit, with_due};
use crate::tools::common::{pass_on, str_of};

fn micros(v: Option<&Value>) -> i64 {
    v.and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64))).unwrap_or(0)
}

fn amount_of(v: &Value) -> Option<&Value> {
    v.get("amountMicros")
}

fn key(k: &str) -> NestedCallOptions {
    NestedCallOptions { key: Some(k.to_owned()), ..Default::default() }
}

fn round(row: &BookingRow) -> i64 {
    micros(row.payment.get("restRound"))
}

fn asking(what: &str, row: &BookingRow) -> NestedCallOptions {
    key(&if round(row) == 0 { format!("{what}:{}", row.id) } else { format!("{what}:{}:{}", row.id, round(row)) })
}

fn once(row: &BookingRow, round: i64) -> String {
    format!("calendar-rest:{}:{round}", row.id)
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
    let (Some(mut row), Some(version)) = (row, version) else { return nothing("The booking is gone.") };
    let visit = whole_visit(db, &place, &row.id).await?;
    let services: Vec<BookingRow> = visit.iter().filter(|r| r.status != "cancelled").cloned().collect();
    let over = row.status == "cancelled" && services.is_empty();
    let set = |field: &str| row.payment.get(field).is_some_and(madops_base::js::truthy);
    if set("restPaymentId") {
        return nothing("The charge has no answer yet.");
    }
    if set("restFailedAt") && !over {
        return nothing("It was asked for already.");
    }
    if set("restInvoiceId") {
        let invoice_id = str_of(&row.payment, "restInvoiceId").unwrap_or("").to_owned();
        let news = on_the_invoice(&ctx, &row, &invoice_id).await?;
        if news.any() {
            paid(&ctx, db, &place, Versioned { row, version }, news).await?;
            return Ok(json!({ "bookingId": booking_id, "charged": false, "skipped": "Its invoice was paid in part or changed meanwhile." }));
        }
        if !is_void(&ctx, &row, &invoice_id).await? {
            let voided = ctx.tools().call_with("payments.invoices.void", json!({ "id": invoice_id, "closing": true }), asking("rest-void", &row)).await?;
            if let Err(error) = voided.into_result() {
                return nothing(&error.message);
            }
        }
        if !on_invoice(&ctx, &invoice_id, "processing").await?.is_empty() {
            return Ok(json!({ "bookingId": booking_id, "charged": false, "skipped": "A payment on its invoice has no answer yet." }));
        }
        ask_anew(&ctx, db, &place, Versioned { row, version }).await?;
        return Ok(json!({ "bookingId": booking_id, "charged": false, "skipped": "Its invoice no longer asked for the right amount." }));
    }
    if went_back(&row.payment) {
        return nothing("The deposit went back, so staff ask for what is left.");
    }
    if !visit.is_empty() && !row.payment.get("due").is_none_or(Value::is_null) {
        row.payment = with_due(&with_order_discount(&ctx, &row).await?, &visit);
    }
    let due = row.payment.get("due").cloned().unwrap_or(Value::Null);
    if over || row.status == "held" {
        return nothing(&format!("The booking is {}.", row.status));
    }
    if due.is_null() || micros(amount_of(&due)) <= 0 {
        return nothing("Nothing is left to pay.");
    }
    let what = what_of(&ctx, db, &place, &row).await?;
    let owing = owes(&visit, &row);
    if booking_trashed(db, &place, &owing.id).await? {
        if !services.iter().chain([&row]).any(|r| r.status == "showed") {
            return nothing("The booking is in the trash with its Contact.");
        }
        let owed = madops_base::shared::money::format(micros(amount_of(&due)), str_of(&due, "currency").unwrap_or(""));
        let names = record_names(db, &place.sub_account_id, std::slice::from_ref(&owing.contact_id), None).await?;
        let who = names.get(&owing.contact_id).filter(|name| !name.is_empty()).map_or("The Contact", String::as_str);
        let trash = json!({ "label": "Open Deleted Contacts", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "contacts/trash") });
        rest_unpaid(&ctx, &row, format!("{owed} is still owed for {what}"), format!("{who} is in the trash, so nobody is asked to pay it."), trash);
        return Ok(json!({ "bookingId": booking_id, "charged": false, "skipped": "The booking is in the trash with its Contact; staff are told what is owed." }));
    }
    let mut back = 0;
    for id in row.payment["paymentIds"].as_array().into_iter().flatten() {
        let read = ctx.tools().call("payments.payments.get", json!({ "id": id })).await?.answered_or(&[ErrorCode::NotFound])?.unwrap_or(Value::Null);
        let held = match str_of(&read["dispute"], "stage") {
            Some("lost") => Some("The bank took money for it back in a dispute. Ask for what is left to pay."),
            Some("created") => Some("A payment for it is disputed. If the bank decides for you, the saved card is charged then. If they pay another way first, mark the appointment paid, or their card is charged too."),
            _ => None,
        };
        if let Some(why) = held {
            let mut next = row.clone();
            next.payment = with_payment(&row.payment, &[("restFailedAt", json!(iso_ms(ctx.now()))), ("restTotal", Value::Null)]);
            let saved = update_booking(db, &place, &next, ctx.now()).await?;
            rest_unpaid(&ctx, &row, format!("The rest for {what} was not charged"), why.to_owned(), Value::Null);
            log_booking(&ctx, Some(&Versioned { row, version }), &saved)?;
            return Ok(json!({ "bookingId": booking_id, "charged": false, "skipped": why }));
        }
        back += refunded_of(&read) as i64;
    }
    if back > 0 && back >= micros(row.payment.get("paid").and_then(amount_of)) {
        return Err(ToolError::new(ErrorCode::OperationInProgress, "Its deposit is being refunded.").into());
    }
    if visit.iter().chain([&row]).any(given_away) {
        refused(&ctx, db, &place, Versioned { row, version }, &what, "Some or all of it went to someone else, so no saved card was charged.").await?;
        return Ok(json!({ "bookingId": booking_id, "charged": false, "skipped": "Some or all of it went to someone else, so whoever owes the rest is sent an invoice." }));
    }
    if !card_covers(&row, micros(amount_of(&due)) as f64) {
        refused(&ctx, db, &place, Versioned { row, version }, &what, "No card was kept for this much, so none was charged.").await?;
        return Ok(json!({ "bookingId": booking_id, "charged": false, "skipped": "No card was kept for this much." }));
    }
    let charged = ctx
        .tools()
        .call_with("payments.cards.charge", json!({ "contactId": row.contact_id, "restOf": { "kind": BOOKING_TOKEN, "id": row.id }, "amount": due, "description": format!("The rest for {what}"), "once": once(&row, round(&row)) }), asking("rest", &row))
        .await?;
    match charged.into_result() {
        Ok(payment) if str_of(&payment, "status") == Some("succeeded") => {
            paid(&ctx, db, &place, Versioned { row, version }, News::of(&payment)).await?;
            Ok(json!({ "bookingId": booking_id, "charged": true, "skipped": null }))
        }
        Ok(payment) => {
            let mut next = row.clone();
            next.payment = with_payment(&row.payment, &[("restPaymentId", payment.get("id").cloned().unwrap_or(Value::Null)), ("cardFor", Value::Null)]);
            let saved = update_booking(db, &place, &next, ctx.now()).await?;
            log_booking(&ctx, Some(&Versioned { row, version }), &saved)?;
            Ok(json!({ "bookingId": booking_id, "charged": false, "skipped": "The charge has no answer yet." }))
        }
        Err(mut error) if error.reason.as_deref() == Some("refund-waits") || (error.retry_after_seconds.is_some() && ctx.now() < fell_due(&row) + 86_400_000) => {
            error.code = ErrorCode::OperationInProgress;
            Err(error.into())
        }
        Err(error) => {
            refused(&ctx, db, &place, Versioned { row, version }, &what, &format!("{CARD_FAILED} {}", error.message)).await?;
            Ok(json!({ "bookingId": booking_id, "charged": false, "skipped": error.message }))
        }
    }
}

pub async fn rest_invoice(ctx: &Ctx, row: &BookingRow, invoice_id: &str) -> Result<Option<Value>, Error> {
    let mut ask = json!({ "contactId": row.contact_id, "limit": 200 });
    loop {
        let page = ctx.tools().call("payments.invoices.list", ask.clone()).await?.into_result().map_err(pass_on)?;
        if let Some(found) = page["invoices"].as_array().into_iter().flatten().find(|i| i["id"] == invoice_id) {
            return Ok(Some(found.clone()));
        }
        match (page["cursor"].is_string(), ask.get("contactId").is_some()) {
            (true, _) => ask["cursor"] = page["cursor"].clone(),
            (false, true) => ask = json!({ "limit": 200 }),
            (false, false) => return Ok(None),
        }
    }
}

async fn is_void(ctx: &Ctx, row: &BookingRow, invoice_id: &str) -> Result<bool, Error> {
    Ok(rest_invoice(ctx, row, invoice_id).await?.is_some_and(|i| i["status"] == "void"))
}

async fn ask_anew(ctx: &Ctx, db: &Db, place: &Place, was: Versioned) -> Result<(), Error> {
    let mut next = was.row.clone();
    let by_staff = went_back(&next.payment) && micros(next.payment.get("due").and_then(amount_of)) > 0 && !over(db, place, &next).await?;
    let failed_at = if by_staff { json!(iso_ms(ctx.now())) } else { Value::Null };
    next.payment = with_payment(&was.row.payment, &[("restInvoiceId", Value::Null), ("restFailedAt", failed_at), ("restRound", json!(round(&was.row) + 1))]);
    let saved = update_booking(db, place, &next, ctx.now()).await?;
    log_booking(ctx, Some(&was), &saved)?;
    raise(ctx, "calendars.booking.rest-invoice-voided", &next.id, json!({ "bookingId": next.id, "attentionResolved": rest_failed_key(&next.id) }));
    if by_staff {
        let what = what_of(ctx, db, place, &next).await?;
        rest_unpaid(ctx, &next, format!("The rest for {what} was not charged"), "Its invoice was voided and the deposit went back. Ask for what is left to pay.".to_owned(), Value::Null);
    }
    Ok(())
}

fn fell_due(row: &BookingRow) -> i64 {
    let hours = row.payment.get("restHoursBefore").and_then(Value::as_f64).unwrap_or(0.0);
    row.created_at.max(row.start_at - (hours * 3_600_000.0) as i64)
}

async fn over(db: &Db, place: &Place, row: &BookingRow) -> Result<bool, Error> {
    Ok(row.status == "cancelled" && whole_visit(db, place, &row.id).await?.iter().all(|r| r.status == "cancelled"))
}

async fn on_invoice(ctx: &Ctx, invoice_id: &str, status: &str) -> Result<Vec<Value>, Error> {
    let asked = json!({ "invoiceId": invoice_id, "kind": "payment", "status": status, "limit": 200 });
    let listed = ctx.tools().call("payments.transactions.list", asked).await?.into_result()?;
    Ok(listed.get("transactions").and_then(Value::as_array).cloned().unwrap_or_default())
}

#[derive(Default)]
struct News {
    ids: Vec<Value>,
    got: i64,
    change: i64,
    total: Option<i64>,
    settled: bool,
    by_card: bool,
}

impl News {
    fn of(payment: &Value) -> News {
        News { ids: payment.get("id").cloned().into_iter().collect(), got: micros(payment.get("amount").and_then(amount_of)), by_card: true, ..News::default() }
    }

    fn any(&self) -> bool {
        !self.ids.is_empty() || self.change != 0 || self.settled
    }
}

async fn on_the_invoice(ctx: &Ctx, row: &BookingRow, invoice_id: &str) -> Result<News, Error> {
    let held: Vec<&Value> = row.payment.get("paymentIds").and_then(Value::as_array).into_iter().flatten().collect();
    let paid_of = |i: &Option<Value>| i.as_ref().map(|i| micros(amount_of(&i["amountPaid"])));
    let mut invoice = rest_invoice(ctx, row, invoice_id).await?;
    let new = loop {
        let new: Vec<Value> = on_invoice(ctx, invoice_id, "succeeded").await?.into_iter().filter(|t| t.get("id").is_some_and(|id| !held.contains(&id))).collect();
        if new.is_empty() {
            break new;
        }
        let again = rest_invoice(ctx, row, invoice_id).await?;
        let same = paid_of(&again) == paid_of(&invoice);
        invoice = again;
        if same {
            break new;
        }
    };
    let part = |t: &Value, field: &str| micros(t.get(field).and_then(amount_of));
    let got = new.iter().map(|t| part(t, "amount") - part(t, "tip") - part(t, "fee")).sum();
    let mut news = News { ids: new.iter().filter_map(|t| t.get("id").cloned()).collect(), got, ..News::default() };
    let Some(invoice) = invoice.filter(|i| i["status"] != "void") else { return Ok(news) };
    let total = micros(amount_of(&invoice["total"]));
    let open = total - micros(amount_of(&invoice["amountPaid"]));
    news.change = match row.payment.get("restTotal").and_then(Value::as_i64) {
        Some(known) => total - known,
        None if row.payment.get("restFailedAt").is_some_and(madops_base::js::truthy) => open + got - micros(row.payment.get("due").and_then(amount_of)),
        None => 0,
    };
    news.total = Some(total);
    news.settled = open <= 0;
    Ok(news)
}

pub async fn caught_up(ctx: &Ctx, db: &Db, place: &Place, was: Versioned) -> Result<Versioned, Error> {
    let Some(invoice_id) = str_of(&was.row.payment, "restInvoiceId").map(str::to_owned) else { return Ok(was) };
    let news = on_the_invoice(ctx, &was.row, &invoice_id).await?;
    if !news.any() {
        return Ok(was);
    }
    let id = was.row.id.clone();
    paid(ctx, db, place, was, news).await?;
    let row = load_booking(db, place, &id).await?.ok_or_else(not_found)?;
    Ok(Versioned { version: record_version(db, place, &id).await?, row })
}

async fn paid(ctx: &Ctx, db: &Db, place: &Place, was: Versioned, news: News) -> Result<(), Error> {
    let row = &was.row;
    let News { ids: payment_ids, got, change, total, settled, by_card } = news;
    let closed = settled || !row.payment.get("restInvoiceId").is_some_and(madops_base::js::truthy);
    let due = row.payment.get("due").cloned().unwrap_or(Value::Null);
    let before = row.payment.get("paid").cloned().unwrap_or(Value::Null);
    let currency = [&due, &before].into_iter().find_map(|m| m.get("currency")).cloned().unwrap_or(Value::Null);
    let left = micros(amount_of(&due)) + change - got;
    let mut ids: Vec<Value> = row.payment.get("paymentIds").and_then(Value::as_array).cloned().unwrap_or_default();
    ids.extend(payment_ids.iter().cloned());
    let mut changes = vec![
        ("status", json!(if left <= 0 { "paid" } else { "part-paid" })),
        ("paymentIds", Value::Array(ids)),
        ("paid", json!({ "amountMicros": micros(amount_of(&before)) + got, "currency": currency })),
        ("due", if left <= 0 { Value::Null } else { json!({ "amountMicros": left, "currency": currency }) }),
    ];
    if let Some(total) = total {
        changes.push(("restTotal", json!(total)));
    }
    if by_card {
        changes.push(("cardFor", Value::Null));
    }
    if change != 0 {
        changes.push(("restChange", json!(micros(row.payment.get("restChange")) + change)));
    }
    if payment_ids.iter().any(|id| row.payment.get("restPaymentId") == Some(id)) {
        changes.push(("restPaymentId", Value::Null));
    }
    if closed {
        changes.extend([("restInvoiceId", Value::Null), ("restRound", json!(round(row) + 1))]);
    }
    if closed || left <= 0 {
        changes.push(("restFailedAt", Value::Null));
    }
    let after_all = over(db, place, row).await?;
    let currency = currency.as_str().unwrap_or("").to_owned();
    let mut next = row.clone();
    next.payment = with_payment(&row.payment, &changes);
    let too_much = (got > 0 && left < 0 && !after_all).then(|| goes_back(&mut next.payment, -left as f64, &currency));
    let saved = update_booking(db, place, &next, ctx.now()).await?;
    log_booking(ctx, Some(&was), &saved)?;
    tell_visit(ctx, db, place, &saved.row).await?;
    if got > 0 && (after_all || left < 0) {
        let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
        if let Some(amount) = too_much {
            let from = holds_it_all(ctx, &saved.row.payment, amount).await?;
            refund_due(ctx, &saved.row, &cal.data, &RefundDueCause::Overpaid(money(amount, &currency), from));
        }
        for (i, id) in payment_ids.iter().filter_map(Value::as_str).enumerate().filter(|_| after_all) {
            refund_due(ctx, &saved.row, &cal.data, &RefundDueCause::PaidAfterCancel(id.to_owned(), (i + 1, payment_ids.len())));
        }
    }
    if left <= 0 {
        raise(ctx, "calendars.booking.rest-paid", &row.id, json!({ "bookingId": row.id, "attentionResolved": rest_failed_key(&row.id) }));
    }
    Ok(())
}

const CARD_FAILED: &str = "Charging the Contact's saved card failed:";

async fn refused(ctx: &Ctx, db: &Db, place: &Place, was: Versioned, what: &str, why: &str) -> Result<(), Error> {
    let row = &was.row;
    let visit = whole_visit(db, place, &row.id).await?;
    let due = row.payment.get("due").cloned().unwrap_or(Value::Null);
    let payer = owes(&visit, row).contact_id.clone();
    let reached = standard_values(db, place, "contact", std::slice::from_ref(&payer), &["email".to_owned(), "phone".to_owned()], false).await?;
    let has = |field: &str| reached.get(&payer).and_then(|c| c.get(field)).and_then(Value::as_str).is_some_and(|v| !v.is_empty());
    let (channel, told) = if has("phone") && !has("email") { ("sms", "texted") } else { ("email", "emailed") };
    let due_on = place_today(db, place, ctx.now()).await?.max(date_of(row.start_at, &place_zone(db, place).await?).into_string());
    let invoice = ctx
        .tools()
        .call_with(
            "payments.invoices.create",
            json!({ "contactId": payer, "lines": [{ "description": format!("The rest for {what}"), "unitAmount": due, "quantity": 1 }], "dueOn": due_on, "lateFee": { "kind": "none" }, "wholePrice": true, "insteadOf": { "once": (0..=round(row)).map(|n| once(row, n)).collect::<Vec<_>>(), "restOf": { "kind": BOOKING_TOKEN, "id": row.id } } }),
            asking("rest-invoice", &row),
        )
        .await?;
    if let CallResult::Err(error) = &invoice
        && error.reason.as_deref() == Some("refund-waits")
    {
        return Err(ToolError { code: ErrorCode::OperationInProgress, ..error.clone() }.into());
    }
    let invoice_id = invoice.data().and_then(|d| d.get("id")).cloned();
    let asked = match &invoice_id {
        None => format!(" No invoice could be made for it: {}", invoice.into_result().err().map_or(String::new(), |e| e.message)),
        Some(invoice_id) => match ctx.tools().call_with("payments.invoices.send", json!({ "ids": [invoice_id], "channels": [channel] }), asking("rest-link", &row)).await?.into_result() {
            Ok(_) => format!(" They were {told} an invoice with a link to pay it."),
            Err(error) => format!(" An invoice was made, but it was not sent: {}", error.message),
        },
    };
    let mut next = row.clone();
    next.payment = with_payment(&row.payment, &[("restInvoiceId", invoice_id.unwrap_or(Value::Null)), ("restTotal", json!(micros(amount_of(&due)))), ("restPaymentId", Value::Null), ("restFailedAt", json!(iso_ms(ctx.now())))]);
    let saved = update_booking(db, place, &next, ctx.now()).await?;
    log_booking(ctx, Some(&was), &saved)?;
    rest_unpaid(ctx, row, format!("The rest for {what} was not paid"), format!("{why}{asked}"), Value::Null);
    Ok(())
}

fn rest_unpaid(ctx: &Ctx, row: &BookingRow, title: String, detail: String, fix: Value) {
    let data = json!({ "kind": "booking-rest-failed", "title": title, "detail": detail, "about": { "kind": BOOKING_KIND, "id": row.id }, "fix": fix });
    ctx.activity.event(BusinessEventInput::new("needs-attention.raised", json_object(&data)));
}

async fn what_of(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow) -> Result<String, Error> {
    let services: Vec<BookingRow> = whole_visit(db, place, &row.id).await?.into_iter().filter(|r| r.status != "cancelled").collect();
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let names = if services.is_empty() { str_of(&cal.data, "name").unwrap_or("").to_owned() } else { service_names(db, place, &services).await? };
    Ok(format!("{names} on {}", spoken(row.start_at, &row_zone_for_contact(db, place, row, &cal.data, ctx.now()).await?, true)))
}

async fn with_order_discount(ctx: &Ctx, row: &BookingRow) -> Result<Value, Error> {
    let ids: Vec<&Value> = row.payment.get("paymentIds").and_then(Value::as_array).into_iter().flatten().collect();
    if row.payment.get("discount").is_some() || ids.is_empty() {
        return Ok(row.payment.clone());
    }
    let listed = ctx.tools().call("payments.orders.list", json!({ "contactId": row.contact_id, "limit": 200 })).await?.answered()?;
    let orders = listed.as_ref().and_then(|d| d.get("orders")).and_then(Value::as_array);
    let paid = orders.into_iter().flatten().find(|o| o.get("paymentIds").and_then(Value::as_array).is_some_and(|all| all.iter().any(|id| ids.contains(&id))));
    Ok(match paid.and_then(|o| o.get("discount")).filter(|off| micros(amount_of(off)) > 0) {
        Some(off) => with_payment(&row.payment, &[("discount", off.clone())]),
        None => row.payment.clone(),
    })
}

pub fn held_by_dispute(payment: &Value) -> bool {
    !payment["restFailedAt"].is_null() && payment["restInvoiceId"].is_null() && payment["restTotal"].is_null()
}

async fn waiting_on(db: &Db, place: &Place, by: &str, id: &str) -> Result<Option<Row>, Error> {
    one(db, "SELECT id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND payment->>$4 = $3", &[text(&place.sub_account_id), text(&place.account_id), text(id), text(by)]).await
}

async fn settle(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str, booking_id: Option<&str>| Ok(kept(&ctx, json!({ "bookingId": booking_id, "settled": false, "skipped": skipped })));
    let (by, names) = match str_of(&input, "recordKind") {
        Some("invoice") => ("restInvoiceId", "The event names no invoice."),
        _ => ("restPaymentId", "The event names no payment."),
    };
    let Some(paid_by) = str_of(&input, "recordId") else { return nothing(names, None) };
    if str_of(&input, "type") == Some("payments.dispute") {
        let sql = "SELECT id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND payment->'paymentIds' ? $3 AND coalesce(visit_id, id) = id";
        let Some(id) = one(db, sql, &[text(&place.sub_account_id), text(&place.account_id), text(paid_by)]).await?.map(|r| r.string("id")) else { return nothing("No booking is paid by this payment.", None) };
        let version = lock_records(db, &place, std::slice::from_ref(&id)).await?.get(&id).copied();
        let (Some(row), Some(version)) = (load_booking(db, &place, &id).await?, version) else { return nothing("The booking is gone.", Some(&id)) };
        let read = ctx.tools().call("payments.payments.get", json!({ "id": paid_by })).await?.into_result()?;
        if !held_by_dispute(&row.payment) || str_of(&read["dispute"], "stage") == Some("created") || over(db, &place, &row).await? {
            return nothing("No rest waits for this dispute.", Some(&id));
        }
        ask_anew(&ctx, db, &place, Versioned { row, version }).await?;
        return Ok(json!({ "bookingId": id, "settled": false, "skipped": "The rest is due again." }));
    }
    let mut found = waiting_on(db, &place, by, paid_by).await?;
    let payment = match by {
        "restPaymentId" if found.is_some() => Some(ctx.tools().call("payments.payments.get", json!({ "id": paid_by })).await?.into_result()?),
        "restPaymentId" => ctx.tools().call("payments.payments.get", json!({ "id": paid_by })).await?.answered_or(&[ErrorCode::NotFound])?,
        _ => None,
    };
    let status = payment.as_ref().and_then(|p| str_of(p, "status"));
    let on_closing = if found.is_none() && status == Some("failed") { payment.as_ref().and_then(|p| str_of(p, "invoiceId")) } else { None };
    if let Some(invoice_id) = on_closing {
        found = waiting_on(db, &place, "restInvoiceId", invoice_id).await?;
    }
    let Some(found) = found else { return nothing("No booking waits on this payment.", None) };
    let found_id = found.string("id");
    let version = lock_records(db, &place, std::slice::from_ref(&found_id)).await?.get(&found_id).copied();
    let row = load_booking(db, &place, &found_id).await?;
    let (Some(row), Some(version)) = (row, version) else { return nothing("The booking is gone.", Some(&found_id)) };
    let settled = || Ok(json!({ "bookingId": found_id, "settled": true, "skipped": null }));
    if let Some(invoice_id) = on_closing {
        if !is_void(&ctx, &row, invoice_id).await? || !on_invoice(&ctx, invoice_id, "processing").await?.is_empty() {
            return nothing("Its invoice can still be paid.", Some(&found_id));
        }
        ask_anew(&ctx, db, &place, Versioned { row, version }).await?;
        return settled();
    }
    if let Some(payment) = &payment {
        match status {
            Some("succeeded") => paid(&ctx, db, &place, Versioned { row, version }, News::of(payment)).await?,
            Some("failed") if row.payment.get("restInvoiceId").is_some_and(madops_base::js::truthy) || over(db, &place, &row).await? => {
                let mut next = row.clone();
                next.payment = with_payment(&row.payment, &[("restPaymentId", Value::Null), ("restRound", json!(round(&row) + 1))]);
                let saved = update_booking(db, &place, &next, ctx.now()).await?;
                log_booking(&ctx, Some(&Versioned { row, version }), &saved)?;
            }
            Some("failed") => {
                let what = what_of(&ctx, db, &place, &row).await?;
                refused(&ctx, db, &place, Versioned { row, version }, &what, &format!("{CARD_FAILED} The bank or the payment provider refused it.")).await?;
            }
            _ => return nothing("The payment has no answer yet.", Some(&found_id)),
        }
        return settled();
    }
    let news = on_the_invoice(&ctx, &row, paid_by).await?;
    if !news.any() {
        return nothing("The booking shows this already.", Some(&found_id));
    }
    paid(&ctx, db, &place, Versioned { row, version }, news).await?;
    settled()
}

async fn payment_follow(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "bookingIds": [], "skipped": skipped })));
    if str_of(&input, "recordKind") != Some("refund") || input.get("recordId") == Some(&Value::Null) {
        return nothing("The event names no refund.");
    }
    let read = ctx.tools().call("payments.payments.get", json!({ "id": input.get("recordId") })).await?;
    let Some(first) = read.answered_or(&[ErrorCode::NotFound])? else { return nothing("The payment is not found.") };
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
    let mut settled: HashMap<String, Vec<String>> = HashMap::new();
    let follows = |r: &BookingRow| r.visit_id.as_ref().is_some_and(|visit| *visit != r.id) && r.payment.get("paid").is_none_or(Value::is_null);
    for row in held.iter().filter(|r| !follows(r) && !payment_ids(&r.payment).is_empty()) {
        let (mut taken, mut back) = (0i64, 0i64);
        let mut currency = row.payment.get("paid").and_then(|p| p.get("currency")).filter(|c| !c.is_null()).cloned().unwrap_or(json!(""));
        for id in payment_ids(&row.payment) {
            let Some(p) = ctx.tools().call("payments.payments.get", json!({ "id": id })).await?.answered_or(&[ErrorCode::NotFound])? else { continue };
            let part = |field: &str| micros(p.get(field).and_then(amount_of));
            let (amount, refunded) = (part("amount") - part("fee"), refunded_of(&p) as i64);
            taken += amount;
            back += refunded;
            if refunded > 0 {
                settled.entry(row.id.clone()).or_default().push(overpaid_key(&row.id, &id));
            }
            if refunded >= amount {
                settled.entry(row.id.clone()).or_default().push(payment_refund_due_key(&row.id, &id));
            }
            currency = p.get("amount").and_then(|a| a.get("currency")).cloned().unwrap_or(Value::Null);
        }
        let all = back > 0 && back >= taken.max(micros(row.payment.get("paid").and_then(amount_of)));
        let mut payment: Map<String, Value> = row.payment.as_object().cloned().unwrap_or_default();
        if back > 0 || payment.get("refunded").is_some_and(|r| !r.is_null()) {
            payment.insert("refunded".into(), if back > 0 { json!({ "amountMicros": back, "currency": currency }) } else { Value::Null });
        }
        let owed = payment.get("due").is_some_and(|due| !due.is_null()) && (row.status != "cancelled" || whole_visit(db, &place, &row.id).await?.iter().any(|r| r.status != "cancelled"));
        if all && !owed {
            payment.insert("status".into(), json!("refunded"));
        } else if payment.get("status") == Some(&json!("refunded")) {
            payment.insert("status".into(), json!(if payment.get("due").is_some_and(|due| !due.is_null()) { "part-paid" } else { "paid" }));
        }
        next.insert(row.id.clone(), Value::Object(payment));
    }
    for row in held.iter().filter(|r| follows(r)) {
        let Some(payer) = next.get(row.visit_id.as_deref().unwrap_or("")) else { continue };
        let payment = following(&row.payment, payer);
        next.insert(row.id.clone(), payment);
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
        let goes = micros(saved.row.payment.get("goesBack").and_then(amount_of));
        let mut keys = settled.remove(&row.id).unwrap_or_default();
        if goes > 0 && micros(saved.row.payment.get("refunded").and_then(amount_of)) >= goes {
            keys.push(refund_due_key(&row.id));
        }
        let payer = next.get(saved.row.visit_id.as_deref().unwrap_or("")).unwrap_or(&saved.row.payment);
        if str_of(&saved.row.payment, "status") == Some("refunded") || went_back(payer) {
            raise(&ctx, "calendars.booking.refunded", &row.id, json!({ "bookingId": row.id, "attentionResolved": refund_due_keys(&row) }));
        } else if !keys.is_empty() {
            raise(&ctx, "calendars.booking.part-refunded", &row.id, json!({ "bookingId": row.id, "attentionResolved": keys }));
        }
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
