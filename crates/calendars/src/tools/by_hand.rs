// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, NestedCallOptions, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::record::country::place_language;
use madops_base::record::{Place, db_of, invalid, not_found, place_of, require_right};
use madops_base::shared::words::words;
use madops_base::tool::{RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::booking::{BookingRow, Versioned, booking_out_at, load_booking, log_booking, notes_for, notes_of, record_version, rest_charge_at, take_under_contact, visible_booking};
use crate::defs;
use crate::schemas::{booking, id, local_date, paid_by_hand};
use crate::store::{Find, get_object, kinds, same_value};
use crate::tools::bookings::{BOOKING_TOKEN, CLOSE_CHECKOUT, RefundDueCause, amount_micros, asked_now, holds_it_all, keep_only_paid, money, overpaid_key, owes, payment_refund_due_key, raise, refund_due, refund_due_key, rest_failed_key, sale_items, strings_of, unpaid, update_booking, whole_visit, with_due};
use crate::tools::common::{booking_view, pass_on, str_of};
use crate::tools::rest::{caught_up, rest_invoice};
use crate::undo::{live_of, money_went_back};

async fn payer(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Versioned, Error> {
    let row = visible_booking(ctx, db, place, id, false).await?.row;
    let lead = row.visit_id.filter(|_| row.recurrence.is_none()).unwrap_or(row.id);
    take_under_contact(db, place, &lead, true).await?;
    visible_booking(ctx, db, place, &lead, true).await
}

async fn save(ctx: &Ctx, db: &Db, place: &Place, before: Versioned, next: BookingRow) -> Result<(), Error> {
    let others = whole_visit(db, place, &before.row.id).await?.into_iter().filter(|r| r.id != before.row.id).collect::<Vec<_>>();
    let payment = next.payment.clone();
    let mut all = vec![(before, next)];
    for row in others {
        let mut follows = row.payment.clone();
        for key in ["status", "paymentIds"] {
            follows[key] = payment[key].clone();
        }
        if let Some(follows) = follows.as_object_mut() {
            follows.shift_remove("byHand");
            follows.extend(payment.get("byHand").map(|by_hand| ("byHand".to_owned(), by_hand.clone())));
        }
        let next = BookingRow { payment: follows, ..row.clone() };
        all.push((Versioned { version: record_version(db, place, &row.id).await?, row }, next));
    }
    for (was, next) in all.into_iter().filter(|(was, next)| was.row.payment != next.payment) {
        let saved = update_booking(db, place, &next, ctx.now()).await?;
        log_booking(ctx, Some(&was), &saved)?;
    }
    Ok(())
}

async fn answer(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Value, Error> {
    let Some(row) = load_booking(db, place, id).await? else { return Err(not_found().into()) };
    let notes = notes_of(db, place, std::slice::from_ref(&row.id)).await?;
    Ok(booking_out_at(&booking_view(ctx).await?, &row, notes_for(&notes, &row.id)))
}

fn still_on(pays_for: &[BookingRow]) -> Result<Value, Error> {
    let mut on = Map::new();
    for row in pays_for {
        let dates: Vec<_> = live_of(row)?.into_iter().map(|o| o.original_date).collect();
        if !dates.is_empty() {
            on.insert(row.id.clone(), json!([row.seats, row.lines, dates]));
        }
    }
    Ok(Value::Object(on))
}

async fn mark_paid(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("");
    let row = caught_up(&ctx, db, &place, payer(&ctx, db, &place, id).await?).await?.row;
    let mut everyone = whole_visit(db, &place, &row.id).await?;
    if everyone.is_empty() {
        everyone.push(row.clone());
    }
    if everyone.iter().all(|r| r.status == "cancelled") {
        return Err(invalid("id", "This appointment is cancelled, so nothing is paid for it.").into());
    }
    let was = row.payment.clone();
    let amount = |v: &Value| amount_micros(Some(v)).unwrap_or(0.0);
    let currency = everyone.iter().find_map(|r| str_of(&r.total, "currency")).unwrap_or("");
    let due = money(amount(&with_due(&was, &everyone)["due"]), currency);
    if amount(&due) <= 0.0 && was["byHand"]["method"] == input["method"] && was["byHand"]["methodName"] == input["methodName"] {
        return Ok(kept(&ctx, answer(&ctx, db, &place, id).await?));
    }
    let paid_already = || invalid("id", "This appointment is paid already.");
    if was["status"] == "paid" {
        return Err(paid_already().into());
    }
    if amount(&due) <= 0.0 || !matches!(str_of(&was, "status"), Some("none" | "pending" | "part-paid" | "refunded")) {
        return Err(invalid("id", "Nothing is left to pay for this appointment.").into());
    }
    require_right(&ctx, &place, "payments", RoleAction::Edit, "marking it paid").await?;
    if !was["restInvoiceId"].is_null() && was["restFailedAt"].is_null() {
        return Err(invalid("id", "The rest is being asked for again, on a new invoice or from the card they saved. Take no other money for it meanwhile, and look here again in a few minutes.").into());
    }
    let first = amount(&was["due"]);
    let deposit = was["status"] == "pending" && first > 0.0 && first < amount(&due);
    let due = if deposit { money(first, currency) } else { due };
    let mut ask = input.clone();
    let sent = match str_of(&was, "restInvoiceId") {
        Some(invoice_id) => rest_invoice(&ctx, &row, invoice_id).await?,
        None => None,
    };
    let open = |i: &Value| amount(&i["total"]) - amount(&i["amountPaid"]);
    let invoice = sent.filter(|i| i["status"] != "void");
    if invoice.as_ref().is_some_and(|i| open(i) <= 0.0) {
        return Err(paid_already().into());
    }
    let tool = if let Some(invoice) = &invoice {
        ask["id"] = invoice["id"].clone();
        ask["amount"] = money(open(invoice), currency);
        "payments.invoices.record-payment"
    } else {
        if let Some(ask) = ask.as_object_mut() {
            ask.shift_remove("id");
        }
        let mut name = row.lines[0]["name"].as_str().unwrap_or("Appointment");
        let of_deposit = words(place_language(db, &place).await?, "server.booking.depositFor", &[("name", name)]);
        if deposit {
            name = &of_deposit;
        }
        ask["sale"] = json!({ "reference": { "kind": BOOKING_TOKEN, "id": row.id }, "contactId": owes(&everyone, &row).contact_id, "items": sale_items(&row, &due, name, true), "waiting": was["restPaymentId"], "invoice": was["restInvoiceId"], "discounted": amount(&was["discount"]) > 0.0 });
        "payments.orders.mark-paid"
    };
    let made = match ctx.tools().call_with(tool, ask, NestedCallOptions { key: Some("by-hand".to_owned()), ..Default::default() }).await?.into_result() {
        Ok(made) => made,
        Err(refused) => {
            let now = match &invoice {
                Some(invoice) => rest_invoice(&ctx, &row, str_of(invoice, "id").unwrap_or("")).await?,
                None => None,
            };
            return Err(pass_on(if now.is_some_and(|i| i["status"] == "paid") { paid_already() } else { refused }));
        }
    };
    let Some(now) = load_booking(db, &place, &row.id).await? else { return Err(not_found().into()) };
    if now.status == "cancelled" && row.status != "cancelled" {
        return Err(invalid("id", "That time was taken while it waited for the payment, so it cannot be booked. Book another time for them.").into());
    }
    let mut payment = now.payment.clone();
    if invoice.is_some() {
        let got = amount(&made["payment"]["amount"]);
        let left = amount(&due) - got;
        let mut ids = strings_of(payment.get("paymentIds"));
        ids.extend(str_of(&made["payment"], "id").map(str::to_owned));
        payment["paymentIds"] = json!(ids);
        payment["paid"] = money(amount(&was["paid"]) + got, currency);
        payment["due"] = if left > 0.0 { money(left, currency) } else { Value::Null };
        payment["status"] = json!(if left > 0.0 { "part-paid" } else { "paid" });
    }
    if amount(&payment["due"]) <= 0.0 {
        payment["restInvoiceId"] = Value::Null;
    }
    if invoice.is_none() && !was["restPaymentId"].is_null() {
        payment["restPaymentId"] = Value::Null;
        payment["restRound"] = json!(was["restRound"].as_i64().unwrap_or(0) + 1);
    }
    payment["byHand"] = json!({ "paymentId": made["payment"]["id"], "method": input["method"], "methodName": made["payment"]["methodName"], "was": { "status": was["status"], "paid": was["paid"], "due": was["due"], "restInvoiceId": was["restInvoiceId"], "cardFor": was["cardFor"], "on": still_on(&everyone)? } });
    if !was["restFailedAt"].is_null() {
        raise(&ctx, "calendars.booking.rest-paid", &row.id, json!({ "bookingId": row.id, "attentionResolved": rest_failed_key(&row.id) }));
    }
    payment["byHand"]["was"]["byHand"] = was["byHand"].clone();
    if deposit {
        payment["byHand"]["was"]["restHoursBefore"] = was["restHoursBefore"].clone();
        payment["restHoursBefore"] = Value::Null;
    }
    let next = BookingRow { payment, ..now.clone() };
    save(&ctx, db, &place, Versioned { version: record_version(db, &place, &now.id).await?, row: now }, next).await?;
    answer(&ctx, db, &place, id).await
}

async fn mark_unpaid(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("");
    let before = payer(&ctx, db, &place, id).await?;
    let row = before.row;
    let by_hand = row.payment["byHand"].clone();
    let Some(payment_id) = str_of(&by_hand, "paymentId") else {
        if matches!(str_of(&row.payment, "status"), Some("none" | "pending" | "part-paid")) {
            return Ok(kept(&ctx, answer(&ctx, db, &place, id).await?));
        }
        return Err(invalid("id", "Nobody marked this appointment paid by hand.").into());
    };
    if money_went_back(&ctx, &row.payment).await? {
        return Err(invalid("id", "Money for this appointment went back already, so there is nothing to take back.").into());
    }
    require_right(&ctx, &place, "payments", RoleAction::Refund, "taking back that it was paid").await?;
    let taken = ctx
        .tools()
        .call_with("payments.payments.take-back", json!({ "id": payment_id }), NestedCallOptions { key: Some("by-hand".to_owned()), ..Default::default() })
        .await?
        .into_result()
        .map_err(pass_on)?;
    let Some(now) = load_booking(db, &place, &row.id).await? else { return Err(not_found().into()) };
    let mut payment = now.payment.clone();
    let amount = |v: &Value| amount_micros(Some(v)).unwrap_or(0.0);
    let ids = strings_of(payment.get("paymentIds"));
    let others = taken["others"].as_array().into_iter().flatten().filter(|p| str_of(p, "id").is_some_and(|id| ids.iter().any(|i| i == id)));
    let (mut off, mut back) = (vec![payment_id], amount(&taken["payment"]["amount"]));
    for other in others {
        off.extend(str_of(other, "id"));
        back += amount(&other["amount"]);
    }
    payment["paymentIds"] = json!(ids.iter().filter(|id| !off.contains(&id.as_str())).collect::<Vec<_>>());
    payment["refunded"] = Value::Null;
    let was = &by_hand["was"];
    for key in ["status", "paid", "due", "restInvoiceId"] {
        payment[key] = was[key].clone();
    }
    if let Some(hours) = was.get("restHoursBefore") {
        payment["restHoursBefore"] = hours.clone();
    }
    if let Some(card_for) = was.get("cardFor").filter(|_| rest_charge_at(&payment, now.start_at, ctx.now()).is_some_and(|at| at > ctx.now())) {
        payment["cardFor"] = card_for.clone();
    }
    if let Some(payment) = payment.as_object_mut() {
        payment.shift_remove("byHand");
        payment.extend(was.get("byHand").filter(|before| !before.is_null()).map(|before| ("byHand".to_owned(), before.clone())));
    }
    let mut everyone = whole_visit(db, &place, &now.id).await?;
    if everyone.is_empty() {
        everyone.push(now.clone());
    }
    let currency = everyone.iter().find_map(|r| str_of(&r.total, "currency")).unwrap_or("");
    let left = amount(&now.payment["paid"]) - back;
    let more_came = left > amount(&was["paid"]);
    if more_came {
        payment["paid"] = money(left, currency);
        payment["status"] = json!("part-paid");
    }
    let promised = amount(&payment["goesBack"]);
    if left <= 0.0
        && let Some(payment) = payment.as_object_mut()
    {
        payment.retain(|key, _| key != "goesBack" && key != "aside");
    }
    let mut next = BookingRow { payment, ..now.clone() };
    keep_only_paid(&mut next)?;
    payment = next.payment.clone();
    let everyone: Vec<BookingRow> = everyone.iter().map(|row| if row.id == next.id { next.clone() } else { row.clone() }).collect();
    if unpaid(&next) {
        payment = asked_now(&payment, &everyone);
    } else if str_of(&payment, "status") == Some("part-paid") {
        if more_came || everyone.iter().any(|r| r.status != "cancelled") {
            if let Some(payment) = payment.as_object_mut() {
                payment.shift_remove("goesBack");
            }
            let mut unpaid = payment.clone();
            unpaid["paid"] = Value::Null;
            let over = promised.min(left - amount(&with_due(&unpaid, &everyone)["due"]));
            if over > 0.0 {
                payment["goesBack"] = money(over, currency);
            }
        }
        payment = with_due(&payment, &everyone);
    }
    let someone_else = str_of(&taken["payment"], "contactId") != Some(owes(&everyone, &next).contact_id.as_str());
    if !payment["restInvoiceId"].is_null() && (someone_else || amount(&payment["due"]) != amount(&was["due"])) {
        payment["restFailedAt"] = Value::Null;
        payment["cardFor"] = Value::Null;
    }
    let mut settled: Vec<String> = off.iter().map(|id| payment_refund_due_key(&now.id, id)).collect();
    if (more_came || promised > 0.0) && payment["goesBack"].is_null() {
        settled.extend(ids.iter().map(|id| overpaid_key(&now.id, id)).chain([refund_due_key(&now.id)]));
    }
    raise(&ctx, "calendars.booking.rest-paid", &now.id, json!({ "bookingId": now.id, "attentionResolved": settled }));
    let still = amount(&payment["goesBack"]);
    if still > 0.0 && still < promised {
        let cal = get_object(db, &place, kinds::CALENDAR, &now.calendar_id, Find { lock: false, trash: true }).await?;
        let (much, from) = (payment["goesBack"].clone(), holds_it_all(&ctx, &payment, still).await?);
        let cause = if more_came { RefundDueCause::Overpaid(much, from) } else { RefundDueCause::Part(None, much, from, now.recurrence.is_some()) };
        refund_due(&ctx, &now, &cal.data, &cause);
    }
    let given_away = everyone.iter().any(|r| str_of(&taken["payment"], "contactId") != Some(r.contact_id.as_str()));
    let closes = given_away || back != amount(&payment["due"]) || !same_value(&was["on"], &still_on(&everyone)?);
    if closes {
        payment["checkout"] = Value::Null;
    }
    let sale = json!({ "kind": BOOKING_TOKEN, "id": now.visit_id.as_deref().unwrap_or(&now.id) });
    let before = Versioned { version: record_version(db, &place, &now.id).await?, row: now };
    save(&ctx, db, &place, before, BookingRow { payment, ..next }).await?;
    if closes {
        ctx.tools().call(CLOSE_CHECKOUT, json!({ "reference": sale, "givenAway": given_away })).await?.into_result().map_err(pass_on)?;
    }
    answer(&ctx, db, &place, id).await
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            input: z::object([
                ("id", id()),
                ("method", paid_by_hand().describe("How the money came. card-in-person: a card machine at the counter; other: another way, such as an invoice from elsewhere.")),
                ("methodName", z::string().trim().min(1).max(40.0).optional().describe("With method other: one of the business's own names (ownNames of payments.manual-methods.get).")),
                ("paidOn", local_date().optional().describe("The day it was paid; today when left out, never a day to come.")),
                ("note", z::string().trim().max(2000.0).optional()),
            ]),
            output: booking(),
            handler: handler(mark_paid),
            ..defs::calendars_bookings_mark_paid()
        },
        Tool { input: z::object([("id", id())]), output: booking(), handler: handler(mark_unpaid), ..defs::calendars_bookings_mark_unpaid() },
    ]
}
