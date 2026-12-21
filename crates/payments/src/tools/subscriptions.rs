// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::attention::fix_page;
use madops_base::context::{ChangeLine, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::{iso_ms, stringify};
use madops_base::params;
use madops_base::record::{Place, RecordUndoTarget, Restored, UndoItem};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, due_event, schedule_event};
use madops_base::seams::payment_providers::{FoundCharge, IDEMPOTENCY_WINDOW_MS};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::card_link_store::{CardLinkAsked, make_card_link};
use crate::common::{
    Message, RowUndo, SEND_MESSAGE, account_of, business_event, call_error, can_take_payments, contact_info, db_of, due_under, invalid, lock_under, log_place, methods_of, not_found,
    page_links, pay_tool, place_of, provider_of, record_event, send_to_contact, settings_of, snap_place, sql_one, sql_rows, take_referenced, today,
};
use crate::coupons::{CouponCustomer, coupon_covers, coupon_fits, coupon_for, coupon_off, redeem_coupon};
use crate::deps::{Deps, deps};
use crate::document_emails::long_day_of_ms;
use crate::ledger::{ChargeInput, ReceiptAbout, call_off, charge, provider_word, receipt_words, refund, send_receipt, settle_charge};
use crate::money::{format, share, times};
use crate::pricing::totals;
use crate::renewals::{Cycle, DAY_MS, FIRST_RECEIPT, RENEW_EVENT, RENEW_TOOL, anchor_of, keep_renewal, period_after, period_end_after, period_start, renew_key};
use crate::schemas::{EXAMPLE_ID, id, instant, invoice, local_date, money_schema, payment, recurring, saved_card, subscription};
use crate::store::{INVOICE_REFUNDING_SQL, REFUNDING_SQL, card_out, invoice_out, invoice_row, payment_out, payment_row, subscription_charge, subscription_out, subscription_row, unanswered};
use crate::tax::{LineTax, TaxBasis, TaxBookOptions, basis_tax, charge_basis, start_basis, tax_book, with_tax};
use crate::tools::invoices::{insert_invoice, pay_invoice_row, send_invoice, visible_contact_or_missing};
use crate::util::{arr, b, day, get, is_null, ms_of, n, num, opt_i64, s, st};

fn setting() -> Option<Sensitivity> {
    Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments))
}

const CANCEL_NOW: &str = "payments.subscriptions.cancel-now";
const CANCEL_NOTICE: &str = "payments.subscription.cancellation-due";
const CALL_OFF: &str = "payments.subscriptions.call-off";

fn at_of(row: &Value, key: &str) -> i64 {
    ms_of(get(row, key)).unwrap_or(0)
}

async fn price_row(db: &Db, place: &Place, price_id: &str) -> Result<Option<Value>, Error> {
    sql_one(db, "SELECT * FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), price_id]).await
}

async fn any_card(db: &Db, place: &Place, card_id: &str) -> Result<Option<Value>, Error> {
    sql_one(db, "SELECT * FROM payments.cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), card_id]).await
}

async fn live_card(db: &Db, place: &Place, card_id: &str) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        "SELECT * FROM payments.cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), card_id],
    )
    .await
}

async fn subscription_coupon(ctx: &Ctx, place: &Place, code: Option<&str>, contact_id: &str, price: &Value, subscription_id: &str) -> Result<Option<String>, Error> {
    let customer = CouponCustomer { email: None, contact_id: Some(contact_id.to_owned()) };
    let Some(coupon) = coupon_for(db_of(ctx)?, place, code, true, Some(&customer), None, ctx.now()).await? else { return Ok(None) };
    let currency = st(price, "currency");
    if !coupon_fits(&coupon, &currency) {
        let other = s(&coupon, "currency").unwrap_or_else(|| "another currency".to_owned());
        return Err(invalid("couponCode", format!("The code {} takes an amount off in {other}, and this price is in {currency}.", st(&coupon, "code"))).into());
    }
    redeem_coupon(ctx, place, &coupon, &json!({ "subscriptionId": subscription_id, "contactId": contact_id, "productIds": [get(price, "product_id")] })).await?;
    Ok(s(&coupon, "code"))
}

async fn recurring_price(ctx: &Ctx, place: &Place, id: &str) -> Result<Value, Error> {
    let price = sql_one(
        db_of(ctx)?,
        "SELECT p.*, pr.name AS product_name FROM payments.prices p JOIN payments.products pr ON pr.sub_account_id = p.sub_account_id AND pr.account_id = p.account_id AND pr.id = p.product_id
      WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3 AND p.deleted_at IS NULL AND pr.deleted_at IS NULL AND pr.trashed_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    match price {
        Some(price) if !get(&price, "interval").is_null() && b(&price, "active") => Ok(price),
        _ => Err(invalid("priceId", "That is not a recurring price in the catalogue.").into()),
    }
}

async fn visible_subscription(ctx: &Ctx, place: &Place, id: &str, nowait: Option<&str>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let row = lock_under(ctx, place, "subscription", &[id.to_owned()], || subscription_row(db, place, id, true, nowait), &[], &[]).await?;
    let row = row.ok_or_else(not_found)?;
    visible_contact_or_missing(ctx, place, &st(&row, "contact_id"), "contact", false).await?;
    Ok(row)
}

async fn change(ctx: &Ctx, place: &Place, id: &str, set: &str, values: Vec<Param>, card_link: bool) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let before = snap_place(db, "subscription", place, id).await?;
    let mut all = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id)];
    all.extend(values);
    db.query(&format!("UPDATE payments.subscriptions SET {set}, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), &all).await?;
    if card_link {
        card_link_of(db, id).await?;
    }
    log_place(ctx, "subscription", place, id, before.as_ref()).await?;
    let row = subscription_row(db, place, id, false, None).await?.ok_or_else(not_found)?;
    keep_due(ctx, place, &row).await?;
    Ok(row)
}

fn resume_at(row: &Value) -> Option<i64> {
    let on = get(row, "resumes_on");
    if on.is_null() {
        return None;
    }
    madops_base::js::date_parse(&format!("{}T00:00:00Z", day(on)))
}

fn due_of(row: &Value, retry_days: &[Value]) -> Option<i64> {
    match st(row, "status").as_str() {
        "active" | "moving" => Some(at_of(row, "current_period_end")),
        "paused" => resume_at(row),
        "past-due" => {
            let after = usize::try_from(n(row, "retry_count")).ok().and_then(|i| retry_days.get(i));
            match (ms_of(get(row, "failed_at")), after) {
                (Some(failed), Some(after)) => Some(failed + num(after) * DAY_MS),
                _ => None,
            }
        }
        _ => None,
    }
}

async fn keep_due(ctx: &Ctx, place: &Place, row: &Value) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let id = st(row, "id");
    if st(row, "status") != "cancelled" && ends_at_period_end(row) {
        return keep_renewal(ctx, &id, at_of(row, "current_period_end")).await;
    }
    let settings = settings_of(db, place, false).await?;
    match due_of(row, arr(&settings, "retry_days")) {
        Some(at) if !(b(row, "retrying") && past_asking(ctx, at)) => keep_renewal(ctx, &id, at).await,
        _ => {
            cancel_events(db, &renew_key(&id)).await?;
            Ok(())
        }
    }
}

fn try_of(row: &Value) -> i64 {
    if st(row, "status") == "past-due" { n(row, "retry_count") + 1 } else { 0 }
}

fn renewal_key(row: &Value) -> String {
    format!("renewal:{}:{}:{}", st(row, "id"), iso_ms(at_of(row, "current_period_end")), try_of(row))
}

const ASK_AGAIN_MS: i64 = 60_000;
const CHECK_ASK_MS: i64 = 15 * 60_000;
const CHECK_WAIT_MS: i64 = 3 * 24 * 3_600_000;

fn past_asking(ctx: &Ctx, at: i64) -> bool {
    ctx.now() - at >= IDEMPOTENCY_WINDOW_MS
}

async fn pending_charge(db: &Db, place: &Place, subscription_id: &str) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        "SELECT * FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND subscription_id = $3 AND checkout_id IS NULL AND invoice_id IS NULL AND status = 'processing'
          AND (provider_payment_id IS NULL OR method IN ('card', 'apple-pay', 'google-pay')) AND provider_key IS NOT NULL AND deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1 FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), subscription_id],
    )
    .await
}

async fn bought_with_pending(db: &Db, place: &Place, row: &Value) -> Result<bool, Error> {
    let Some(checkout_id) = s(row, "checkout_id") else { return Ok(false) };
    let found = sql_one(
        db,
        "SELECT p.id FROM payments.payments p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.checkout_id = $3 AND p.status = 'processing' AND p.deleted_at IS NULL
        AND (p.subscription_id = $4 OR p.id = (SELECT c.payment_id FROM payments.checkouts c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $3)) LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id.as_str(), st(row, "id")],
    )
    .await?;
    Ok(found.is_some())
}

async fn await_answer(ctx: &Ctx, place: &Place, row: &Value, held: bool) -> Result<Value, Error> {
    let id = st(row, "id");
    let marked = if b(row, "retrying") { row.clone() } else { change(ctx, place, &id, "retrying = true", Vec::new(), false).await? };
    keep_renewal(ctx, &id, ctx.now() + if held { CHECK_ASK_MS } else { ASK_AGAIN_MS }).await?;
    Ok(marked)
}

pub async fn subscription_payment_settled(ctx: &Ctx, deps: &Deps, place: &Place, payment: &Value, outcome: &str) -> Result<(), Error> {
    let Some(subscription_id) = s(payment, "subscription_id") else { return Ok(()) };
    if !subscription_charge(payment) {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let Some(row) = subscription_row(db, place, &subscription_id, true, None).await? else { return Ok(()) };
    let row_id = st(&row, "id");
    let status = st(&row, "status");
    if cancelled_charge(&row) {
        if outcome == "succeeded" {
            return_try(ctx, deps, place, payment).await?;
        }
        return Ok(());
    }
    if b(&row, "retrying") {
        if outcome != "succeeded" {
            if status == "paused" {
                change(ctx, place, &row_id, "retrying = false", Vec::new(), false).await?;
            }
            return Ok(());
        }
        let Some(price) = price_row(db, place, &st(&row, "price_id")).await? else { return Ok(()) };
        let renewed = paid(ctx, place, &row, &price, None).await?;
        if let Some(card) = move_card(db, place, &renewed).await? {
            move_when_free(ctx, place, &renewed, &card, false).await?;
        }
        return Ok(());
    }
    if outcome != "failed" || n(&row, "renewals") > 0 {
        return Ok(());
    }
    let first = sql_one(
        db,
        "SELECT id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND subscription_id = $3 AND invoice_id IS NULL AND deleted_at IS NULL ORDER BY created_at, id LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
    )
    .await?;
    if first.is_some_and(|f| s(&f, "id") == s(payment, "id")) {
        change(ctx, place, &row_id, "status = 'cancelled', cancel_at_period_end = false, retrying = false", Vec::new(), false).await?;
    }
    Ok(())
}

async fn return_try(ctx: &Ctx, deps: &Deps, place: &Place, payment: &Value) -> Result<(), Error> {
    let left = n(payment, "amount_micros") - n(payment, "refunded_micros");
    if left <= 0 || b(payment, "duplicate") {
        return Ok(());
    }
    let needs_attention = |why: &str| {
        business_event(
            ctx,
            "payments.needs-attention",
            Some(&place.sub_account_id),
            json!({
                "paymentId": get(payment, "id"),
                "message": format!("A subscription payment of {} went through after the subscription was cancelled, and {why}: refund it in the Payment account.", format(left, &st(payment, "currency"))),
            }),
        );
    };
    if get(payment, "provider_payment_id").is_null() {
        needs_attention("the payment provider did not name it");
        return Ok(());
    }
    match refund(ctx, deps, place, payment, left, Some("The subscription was cancelled before this payment went through.")).await {
        Ok(_) => Ok(()),
        Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => {
            needs_attention(&format!("the provider refused its refund ({})", error.message));
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn ended_for_undo(row: &Value, now: i64) -> Option<String> {
    let end = at_of(row, "current_period_end");
    let on: String = iso_ms(end).chars().take(10).collect();
    if st(row, "status") == "cancelled" {
        return Some(format!("The subscription has ended (its paid period ran to {on}), so undo cannot renew it again: start a new subscription instead."));
    }
    if b(row, "cancel_at_period_end") && end <= now {
        return Some(format!("The subscription's paid period ended on {on}, when it was set to end, so undo cannot renew it again: start a new subscription instead."));
    }
    None
}

struct SubscriptionUndo(RowUndo);

#[async_trait]
impl RecordUndoTarget for SubscriptionUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.0.lock_version_of(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        self.0.restore_row(db, place, record_id, state).await
    }

    async fn may_undo(&self, ctx: &Ctx, place: &Place, record_id: &str) -> Result<(), Error> {
        let row = subscription_row(db_of(ctx)?, place, record_id, false, None).await?;
        match row.and_then(|r| ended_for_undo(&r, ctx.now())) {
            Some(why) => Err(invalid("entryId", why).into()),
            None => Ok(()),
        }
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        for item in items {
            match subscription_row(db_of(ctx)?, place, &item.record_id, false, None).await? {
                Some(row) => {
                    keep_due(ctx, place, &row).await?;
                    let ending = b(&row, "cancel_at_period_end");
                    if item.was.as_ref().is_some_and(|was| b(was, "cancel_at_period_end") != ending) {
                        queue_cancellation(ctx, &item.record_id, at_of(&row, "current_period_end")).await?;
                    }
                }
                None => {
                    cancel_events(db_of(ctx)?, &renew_key(&item.record_id)).await?;
                }
            }
        }
        Ok(())
    }
}

pub fn subscription_undo_target() -> Arc<dyn RecordUndoTarget> {
    Arc::new(SubscriptionUndo(RowUndo { kind: "subscription" }))
}

fn cycle_of(price: &Value) -> Cycle {
    Cycle { interval: s(price, "interval"), every: opt_i64(price, "every") }
}

async fn resume(ctx: &Ctx, place: &Place, row: &Value, at: i64) -> Result<Value, Error> {
    let id = st(row, "id");
    if !get(row, "failed_at").is_null() {
        return change(ctx, place, &id, "status = 'past-due', resumes_on = NULL", Vec::new(), false).await;
    }
    let price = price_row(db_of(ctx)?, place, &st(row, "price_id")).await?.ok_or_else(not_found)?;
    let end = at_of(row, "current_period_end");
    let next = if end >= at { end } else { period_end_after(anchor_of(row), &cycle_of(&price), at, true) };
    change(ctx, place, &id, "status = 'active', resumes_on = NULL, current_period_end = $4", vec![Param::from(iso_ms(next))], false).await
}

async fn card_link_of(db: &Db, id: &str) -> Result<Option<String>, Error> {
    Ok(sql_one(db, "SELECT payments.subscription_card_token($1) AS token", params![id]).await?.and_then(|r| s(&r, "token")))
}

fn failed_key(id: &str) -> String {
    format!("subscription-failed:{id}")
}

fn moving_key(id: &str) -> String {
    format!("subscription-moving:{id}")
}

async fn paid(ctx: &Ctx, place: &Place, row: &Value, price: &Value, basis: Option<&TaxBasis>) -> Result<Value, Error> {
    let now = ctx.now();
    let owed = period_end_after(anchor_of(row), &cycle_of(price), at_of(row, "current_period_end"), false);
    let status = st(row, "status");
    let late = owed <= now && status != "paused" && status != "moving";
    let next = if late { period_after(now, s(price, "interval").as_deref(), opt_i64(price, "every")) } else { owed };
    let kept_basis = match basis {
        None => Param::Null,
        Some(basis) => Param::from(stringify(&serde_json::to_value(basis)?)),
    };
    let id = st(row, "id");
    let changed = change(
        ctx,
        place,
        &id,
        "status = CASE WHEN status IN ('moving', 'paused') THEN status ELSE 'active' END, current_period_end = $4, renewals = renewals + 1, retry_count = 0, failed_at = NULL, retrying = false, tax_basis = coalesce($5::jsonb, tax_basis), period_anchor = coalesce($6::timestamptz, period_anchor)",
        vec![Param::from(iso_ms(next)), kept_basis, if late { Param::from(iso_ms(now)) } else { Param::Null }],
        false,
    )
    .await?;
    if status == "past-due" || b(row, "retrying") {
        record_event(
            ctx,
            "payments.subscription.recovered",
            None,
            "subscription",
            &id,
            json!({ "subscriptionId": id, "contactId": get(row, "contact_id"), "attentionResolved": failed_key(&id) }),
        );
    }
    Ok(changed)
}

async fn charge_amount(ctx: &Ctx, place: &Place, row: &Value, quantity: i64, price: &Value, count: i64) -> Result<i64, Error> {
    let currency = st(price, "currency");
    let unit = if s(price, "id") == s(row, "price_id") && !is_null(row, "unit_amount_micros") { n(row, "unit_amount_micros") } else { n(price, "amount_micros") };
    let full = times((unit, currency.as_str()), quantity as f64, "quantity")?;
    let Some(code) = s(row, "coupon_code") else { return Ok(full) };
    let coupon = sql_one(
        db_of(ctx)?,
        "SELECT * FROM payments.coupons WHERE sub_account_id = $1 AND account_id = $2 AND upper(code) = upper($3) AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), code.as_str()],
    )
    .await?;
    let nth = count - n(row, "coupon_from");
    let Some(coupon) = coupon.filter(|c| coupon_fits(c, &currency) && nth >= 0 && coupon_covers(c, nth)) else { return Ok(full) };
    let limited = arr(&coupon, "product_ids");
    if !limited.is_empty() && !limited.contains(get(price, "product_id")) {
        return Ok(full);
    }
    let part = if is_null(&coupon, "amount_off_micros") { None } else { opt_i64(row, "coupon_off_micros") };
    Ok(full
        - match part {
            None => coupon_off(&coupon, full, &currency)?,
            Some(part) => part.min(full),
        })
}

const COUPON_SET: &str = "coupon_off_micros = CASE WHEN coupon_code IS NOT DISTINCT FROM $6 THEN coupon_off_micros END, coupon_code = $6, coupon_from = $7";

struct Due {
    listed: i64,
    tax: LineTax,
    total: i64,
    basis: TaxBasis,
}

async fn charge_due(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, price: &Value, count: i64) -> Result<Due, Error> {
    let db = db_of(ctx)?;
    let currency = st(price, "currency");
    let listed = charge_amount(ctx, place, row, n(row, "quantity"), price, count).await?;
    let account_id = st(row, "payment_account_id");
    let book = tax_book(db, place, TaxBookOptions { deps: Some(deps), payment_account_id: Some(&account_id), ..TaxBookOptions::default() }).await?;
    let basis = charge_basis(db, place, &book, row, &st(price, "product_id"), &currency).await?;
    let tax = basis_tax(&basis, listed, &currency)?;
    let total = with_tax(listed, tax.amount_micros, tax.inclusive, &currency, "quantity")?;
    Ok(Due { listed, tax, total, basis })
}

fn next_charge(row: &Value) -> i64 {
    n(row, "renewals") + 1
}

pub async fn try_out(db: &Db, place: &Place, row: &Value) -> Result<bool, Error> {
    Ok(b(row, "retrying") || pending_charge(db, place, &st(row, "id")).await?.is_some())
}

pub async fn try_runner(db: &Db, place: &Place, payment: &Value) -> Result<Option<&'static str>, Error> {
    let Some(subscription_id) = s(payment, "subscription_id") else { return Ok(None) };
    if !subscription_charge(payment) {
        return Ok(None);
    }
    let Some(row) = subscription_row(db, place, &subscription_id, false, None).await? else { return Ok(None) };
    let status = st(&row, "status");
    if status == "paused" || cancelled_charge(&row) {
        return Ok(Some("none"));
    }
    Ok(if b(&row, "retrying") { Some("timers") } else { None })
}

async fn call_off_try(ctx: &Ctx, deps: &Deps, place: &Place, subscription_id: &str) -> Result<Option<Value>, Error> {
    let db = db_of(ctx)?;
    let Some(out) = pending_charge(db, place, subscription_id).await? else { return Ok(None) };
    let Some(account_id) = s(&out, "payment_account_id") else { return Ok(Some(out)) };
    let Some(account) = account_of(db, &ctx.tenant, &account_id, false).await? else { return Ok(Some(out)) };
    let mut held = out.clone();
    if get(&out, "provider_payment_id").is_null() {
        let provider = provider_of(deps, &st(&account, "provider")).await?;
        let Some(found) = provider_word(&provider, &account, &out, true).await.ok().flatten() else { return Ok(Some(out)) };
        let (status, reason) = match &found {
            FoundCharge::Succeeded { .. } => ("succeeded", None),
            FoundCharge::Failed { reason, .. } => ("failed", Some(reason.as_str())),
            _ => ("processing", None),
        };
        held = settle_charge(ctx, place, &out, Some(found.id()), status, reason).await?;
    }
    let settled = if st(&held, "status") == "processing" {
        call_off(ctx, deps, place, &account, &held, "The subscription was paused or cancelled before this payment was confirmed.").await?
    } else {
        Some(held.clone())
    };
    let Some(settled) = settled else { return Ok(Some(held)) };
    let outcome = if st(&settled, "status") == "succeeded" { "succeeded" } else { "failed" };
    subscription_payment_settled(ctx, deps, place, &settled, outcome).await?;
    Ok(Some(settled))
}

struct MoveCard {
    card_id: String,
    payment_account_id: String,
}

async fn move_card(db: &Db, place: &Place, row: &Value) -> Result<Option<MoveCard>, Error> {
    if stopped(row) {
        return Ok(None);
    }
    let link = sql_one(
        db,
        "SELECT card_id, payment_account_id FROM payments.card_links WHERE sub_account_id = $1 AND account_id = $2 AND subscription_id = $3 AND subscription_change = 'move'
        AND card_id IS NOT NULL AND deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(row, "id")],
    )
    .await?;
    Ok(link.map(|l| MoveCard { card_id: st(&l, "card_id"), payment_account_id: st(&l, "payment_account_id") }))
}

async fn move_when_free(ctx: &Ctx, place: &Place, row: &Value, card: &MoveCard, declined: bool) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    if stopped(row) {
        return Ok(false);
    }
    if !declined && try_out(db, place, row).await? {
        return Ok(false);
    }
    let id = madops_base::ids::new_id();
    let row_id = st(row, "id");
    let tax_basis = get(row, "tax_basis");
    db.query(
        "INSERT INTO payments.subscriptions (sub_account_id, account_id, id, contact_id, price_id, quantity, status, payment_account_id, payment_method_id, current_period_end, period_anchor, coupon_code, coupon_from, renewals,
       scheduled_price_id, scheduled_quantity, tax_basis, unit_amount_micros, coupon_off_micros, created_at)
     VALUES ($1, $2, $3, $4, $5, $6, 'active', $7, $8, $9, $10, $11, $12, $13, $14, $15, $16::jsonb, $17, $18, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            get(row, "contact_id"),
            get(row, "price_id"),
            get(row, "quantity"),
            card.payment_account_id.as_str(),
            card.card_id.as_str(),
            get(row, "current_period_end"),
            iso_ms(anchor_of(row)),
            get(row, "coupon_code"),
            get(row, "coupon_from"),
            get(row, "renewals"),
            get(row, "scheduled_price_id"),
            get(row, "scheduled_quantity"),
            if tax_basis.is_null() { Param::Null } else { Param::from(stringify(tax_basis)) },
            get(row, "unit_amount_micros"),
            get(row, "coupon_off_micros")
        ],
    )
    .await?;
    log_place(ctx, "subscription", place, &id, None).await?;
    keep_renewal(ctx, &id, at_of(row, "current_period_end")).await?;
    let unpaid = declined || st(row, "status") == "past-due";
    if unpaid {
        change(ctx, place, &row_id, "status = 'cancelled', cancel_at_period_end = false, retrying = false, moved_to_id = $4, move_token = NULL", vec![Param::from(id.as_str())], false).await?;
        record_event(
            ctx,
            "payments.subscription.moved-unpaid",
            None,
            "subscription",
            &row_id,
            json!({ "subscriptionId": row_id, "movedToId": id, "attentionResolved": failed_key(&row_id) }),
        );
    } else {
        change(
            ctx,
            place,
            &row_id,
            "status = CASE WHEN status = 'moving' THEN 'active' ELSE status END, cancel_at_period_end = true, moved_to_id = $4, move_token = NULL",
            vec![Param::from(id.as_str())],
            false,
        )
        .await?;
    }
    record_event(
        ctx,
        "payments.subscription.moved",
        None,
        "subscription",
        &row_id,
        json!({ "subscriptionId": row_id, "contactId": get(row, "contact_id"), "movedToId": id, "attentionResolved": moving_key(&row_id) }),
    );
    Ok(true)
}

pub async fn subscription_card_saved(ctx: &Ctx, deps: &Deps, place: &Place, link: &Value, card_id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let Some(row) = subscription_row(db, place, &st(link, "subscriptionId"), true, None).await? else { return Ok(()) };
    if st(&row, "status") == "cancelled" {
        return Ok(());
    }
    if st(link, "change") == "move" {
        move_when_free(ctx, place, &row, &MoveCard { card_id: card_id.to_owned(), payment_account_id: st(link, "paymentAccountId") }, false).await?;
        return Ok(());
    }
    let others = match s(&row, "checkout_id") {
        None => Vec::new(),
        Some(checkout_id) => {
            sql_rows(
                db,
                "SELECT * FROM payments.subscriptions WHERE sub_account_id = $1 AND account_id = $2 AND checkout_id = $3 AND id <> $4 AND deleted_at IS NULL
              AND status <> 'cancelled' AND payment_method_id IS NULL AND contact_id = $5 AND payment_account_id = $6 ORDER BY id FOR UPDATE",
                params![
                    place.sub_account_id.as_str(),
                    place.account_id.as_str(),
                    checkout_id.as_str(),
                    st(&row, "id"),
                    get(&row, "contact_id"),
                    get(&row, "payment_account_id")
                ],
            )
            .await?
        }
    };
    take_card(ctx, deps, place, &row, card_id).await?;
    for sub in &others {
        take_card(ctx, deps, place, sub, card_id).await?;
    }
    Ok(())
}

fn renewal_charge(place: &Place, account: &Value, row: &Value, card: &Value, due: &Due, currency: &str, description: String) -> ChargeInput {
    let contact_id = st(row, "contact_id");
    ChargeInput {
        amount_micros: due.total,
        tax_micros: due.tax.amount_micros,
        currency: currency.to_owned(),
        method: "card".into(),
        saved_token: s(card, "provider_token"),
        contact_id: Some(contact_id.clone()),
        customer: contact_id,
        description,
        subscription_id: s(row, "id"),
        path: "id".into(),
        ..ChargeInput::new(place, account)
    }
}

async fn take_card(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, card_id: &str) -> Result<(), Error> {
    if stopped(row) {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let changed = change(ctx, place, &st(row, "id"), "payment_method_id = $4", vec![Param::from(card_id)], true).await?;
    if st(row, "status") != "past-due" || try_out(db, place, row).await? {
        return Ok(());
    }
    let price = price_row(db, place, &st(row, "price_id")).await?;
    let card = any_card(db, place, card_id).await?;
    let account = account_of(db, &ctx.tenant, &st(row, "payment_account_id"), false).await?;
    let (Some(price), Some(card), Some(account)) = (price, card, account) else { return Ok(()) };
    if !can_take_payments(&account) {
        return Ok(());
    }
    let due = charge_due(ctx, deps, place, &changed, &price, next_charge(&changed)).await?;
    let tried = async {
        if due.total > 0 {
            let input = ChargeInput {
                idempotency_key: Some(format!("{}:card:{card_id}", renewal_key(&changed))),
                ..renewal_charge(place, &account, row, &card, &due, &st(&price, "currency"), "Subscription renewal".into())
            };
            let payment = charge(ctx, deps, &input).await?;
            if st(&payment, "status") != "succeeded" {
                await_answer(ctx, place, &changed, !unanswered(&payment)).await?;
                return Ok(true);
            }
        }
        Ok::<bool, Error>(false)
    }
    .await;
    match tried {
        Ok(true) => return Ok(()),
        Ok(false) => {}
        Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => return Ok(()),
        Err(error) => return Err(error),
    }
    paid(ctx, place, &changed, &price, Some(&due.basis)).await?;
    Ok(())
}

async fn switch_scheduled(ctx: &Ctx, place: &Place, row: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let price_id = st(row, "price_id");
    let scheduled_id = st(row, "scheduled_price_id");
    let prices = sql_rows(
        db,
        "SELECT * FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY($3::uuid[])",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), vec![price_id.clone(), scheduled_id.clone()]],
    )
    .await?;
    let from = prices.iter().find(|p| st(p, "id") == price_id);
    let to = prices.iter().find(|p| st(p, "id") == scheduled_id);
    let set = "scheduled_price_id = NULL, scheduled_quantity = NULL";
    let id = st(row, "id");
    let Some(to) = to else { return change(ctx, place, &id, set, Vec::new(), false).await };
    let same_cycle = from.is_some_and(|f| get(f, "interval") == get(to, "interval") && opt_i64(f, "every").unwrap_or(1) == opt_i64(to, "every").unwrap_or(1));
    let quantity = if is_null(row, "scheduled_quantity") { get(row, "quantity") } else { get(row, "scheduled_quantity") };
    change(
        ctx,
        place,
        &id,
        &format!(
            "unit_amount_micros = CASE WHEN price_id = $4 THEN unit_amount_micros END, price_id = $4, quantity = $5, {set}{}",
            if same_cycle { "" } else { ", period_anchor = current_period_end" }
        ),
        vec![Param::from(get(to, "id")), Param::from(quantity)],
        false,
    )
    .await
}

pub async fn end_unpaid_checkout(ctx: &Ctx, place: &Place, checkout_id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let started = sql_rows(
        db,
        "SELECT id FROM payments.subscriptions WHERE sub_account_id = $1 AND account_id = $2 AND checkout_id = $3 AND status <> 'cancelled' AND deleted_at IS NULL ORDER BY id FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id],
    )
    .await?;
    for sub in &started {
        change(ctx, place, &st(sub, "id"), "status = 'cancelled', cancel_at_period_end = false, retrying = false", Vec::new(), false).await?;
    }
    Ok(())
}

pub const SUBSCRIPTION_CREATED: &str = "payments.subscription.created";

pub async fn subscription_created(ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
    let told = sql_rows(
        db_of(ctx)?,
        "UPDATE payments.subscriptions SET created_told_at = clock_timestamp()
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND created_told_at IS NULL AND deleted_at IS NULL
      RETURNING contact_id, price_id",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    let Some(sub) = told.first() else { return Ok(()) };
    if get(sub, "contact_id").is_null() {
        return Ok(());
    }
    record_event(
        ctx,
        SUBSCRIPTION_CREATED,
        None,
        "subscription",
        id,
        json!({ "subscriptionId": id, "contactId": get(sub, "contact_id"), "priceId": get(sub, "price_id") }),
    );
    Ok(())
}

pub async fn end_unpaid_subscription(ctx: &Ctx, place: &Place, subscription_id: &str) -> Result<(), Error> {
    let Some(row) = subscription_row(db_of(ctx)?, place, subscription_id, true, None).await? else { return Ok(()) };
    if st(&row, "status") == "cancelled" {
        return Ok(());
    }
    change(ctx, place, &st(&row, "id"), "status = 'cancelled', cancel_at_period_end = false, retrying = false", Vec::new(), false).await?;
    Ok(())
}

pub async fn provider_subscription_event(ctx: &Ctx, place: &Place, payment_account_id: &str, type_: &str, data: &Map<String, Value>) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let row = match data.get("subscriptionId").and_then(Value::as_str) {
        None => None,
        Some(id) => subscription_row(db, place, id, true, None).await?,
    };
    let Some(row) = row.filter(|r| s(r, "payment_account_id").as_deref() == Some(payment_account_id)) else { return Ok(false) };
    if st(&row, "status") == "cancelled" || !get(&row, "moved_to_id").is_null() {
        return Ok(false);
    }
    if type_ == "subscription.renewed" {
        if b(&row, "cancel_at_period_end") {
            return Ok(false);
        }
        let Some(price) = price_row(db, place, &st(&row, "price_id")).await? else { return Ok(false) };
        paid(ctx, place, &row, &price, None).await?;
        return Ok(true);
    }
    let status = match data.get("status").and_then(Value::as_str) {
        Some("canceled" | "cancelled") => "cancelled",
        Some(status @ ("active" | "paused" | "past-due")) if !b(&row, "cancel_at_period_end") => status,
        _ => return Ok(false),
    };
    if st(&row, "status") == status {
        return Ok(false);
    }
    change(ctx, place, &st(&row, "id"), "status = $4", vec![Param::from(status)], false).await?;
    if status == "cancelled" && !b(&row, "cancel_at_period_end") {
        queue_cancellation(ctx, &st(&row, "id"), ctx.now()).await?;
    }
    Ok(true)
}

fn subscription_read() -> z::Schema {
    subscription().extend([
        ("productId", id().nullable()),
        ("productName", z::string().nullable()),
        ("unitAmount", money_schema().nullable()),
        ("recurring", recurring().nullable()),
        ("card", saved_card().nullable()),
        ("nextCharge", z::object([("at", instant()), ("listed", money_schema()), ("tax", money_schema()), ("total", money_schema())]).nullable()),
        ("payments", z::array(payment())),
        ("invoices", z::array(invoice())),
    ])
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let contact_id = st(&input, "contactId");
    take_referenced(&ctx, &place, &[Some(contact_id.clone())], &[]).await?;
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let price = recurring_price(&ctx, &place, &st(&input, "priceId")).await?;
    let card = live_card(db, &place, &st(&input, "paymentMethodId")).await?;
    let Some(card) = card.filter(|c| s(c, "contact_id").as_deref() == Some(contact_id.as_str()) && get(c, "removed_at").is_null()) else {
        return Err(invalid("paymentMethodId", "That is not this Contact's saved card.").into());
    };
    let account = account_of(db, &ctx.tenant, &st(&card, "payment_account_id"), false).await?;
    let Some(account) = account.filter(can_take_payments) else { return Err(invalid("paymentMethodId", "The Payment account holding that card cannot take payments.").into()) };
    let id = madops_base::ids::new_id();
    let coupon_code = subscription_coupon(&ctx, &place, s(&input, "couponCode").as_deref(), &contact_id, &price, &id).await?;
    let starts_on = s(&input, "startsOn");
    let starts = starts_on.as_deref().and_then(|on| madops_base::js::date_parse(&format!("{on}T00:00:00Z")));
    let now = ctx.now();
    if let (Some(at), Some(on)) = (starts, starts_on.as_deref()) {
        if at <= now {
            return Err(invalid("startsOn", format!("The bill start date {on} is not after today; leave it out to start now.")).into());
        }
    }
    let anchor = starts.unwrap_or(now);
    let period_end = starts.unwrap_or_else(|| period_end_after(anchor, &cycle_of(&price), anchor, false));
    let account_id = st(&account, "id");
    let currency = st(&price, "currency");
    let book = tax_book(db, &place, TaxBookOptions { deps: Some(&deps), payment_account_id: Some(&account_id), ..TaxBookOptions::default() }).await?;
    let basis = start_basis(db, &place, &book, Some(&contact_id), &st(&price, "product_id"), &currency, None).await?;
    let basis = serde_json::to_value(&basis)?;
    db.query(
        "INSERT INTO payments.subscriptions (sub_account_id, account_id, id, contact_id, price_id, quantity, status, payment_account_id, payment_method_id, current_period_end,
           period_anchor, coupon_code, tax_basis, coupon_from, starts_at, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, 'active', $7, $8, $9, $10, $11, $12::jsonb, $13, $14, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            contact_id.as_str(),
            get(&price, "id"),
            get(&input, "quantity"),
            account_id.as_str(),
            get(&card, "id"),
            iso_ms(period_end),
            iso_ms(anchor),
            coupon_code.clone(),
            stringify(&basis),
            i64::from(starts.is_some()),
            starts.map(iso_ms)
        ],
    )
    .await?;
    keep_renewal(&ctx, &id, period_end).await?;
    log_place(&ctx, "subscription", &place, &id, None).await?;
    let draft = json!({
        "contact_id": contact_id,
        "checkout_id": null,
        "tax_basis": basis,
        "quantity": get(&input, "quantity"),
        "coupon_code": coupon_code,
        "coupon_from": 0,
        "payment_account_id": account_id,
        "price_id": get(&price, "id"),
    });
    let due = charge_due(&ctx, &deps, &place, &draft, &price, 0).await?;
    let payment = if due.total > 0 && starts.is_none() {
        let asked = ChargeInput {
            amount_micros: due.total,
            tax_micros: due.tax.amount_micros,
            currency: currency.clone(),
            method: "card".into(),
            saved_token: s(&card, "provider_token"),
            contact_id: Some(contact_id.clone()),
            customer: contact_id.clone(),
            description: format!("Subscription to {}", crate::util::js_string(get(&price, "product_name"))),
            subscription_id: Some(id.clone()),
            path: "paymentMethodId".into(),
            key: Some(format!("charge:{}:{}", ctx.tenant.principal.kind.as_str(), ctx.tenant.principal.id)),
            ..ChargeInput::new(&place, &account)
        };
        Some(charge(&ctx, &deps, &asked).await?)
    } else {
        None
    };
    if payment.as_ref().is_some_and(|p| b(p, "again")) {
        return Err(ToolError::new(ErrorCode::OperationConflict, "That operation id already started a subscription. Send a new one.").into());
    }
    let row = subscription_row(db, &place, &id, false, None).await?.ok_or_else(not_found)?;
    subscription_created(&ctx, &place, &id).await?;
    Ok(json!({ "subscription": subscription_out(&row), "payment": payment.as_ref().map_or(Value::Null, payment_out) }))
}

async fn read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = subscription_row(db, &place, &st(&input, "id"), false, None).await?.ok_or_else(not_found)?;
    visible_contact_or_missing(&ctx, &place, &st(&row, "contact_id"), "contact", true).await?;
    let row_id = st(&row, "id");
    let price = sql_one(
        db,
        "SELECT p.*, pr.name AS product_name FROM payments.prices p
           LEFT JOIN payments.products pr ON pr.sub_account_id = p.sub_account_id AND pr.account_id = p.account_id AND pr.id = p.product_id
          WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), get(&row, "price_id")],
    )
    .await?;
    let card = match s(&row, "payment_method_id") {
        None => None,
        Some(card_id) => live_card(db, &place, &card_id).await?,
    };
    let payments = sql_rows(
        db,
        &format!(
            "SELECT p.*, {REFUNDING_SQL} AS refunding_micros FROM payments.payments p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.subscription_id = $3 AND p.deleted_at IS NULL ORDER BY p.created_at DESC, p.id DESC LIMIT 200"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
    )
    .await?;
    let invoices = sql_rows(
        db,
        &format!(
            "SELECT i.*, {} AS refunding_micros FROM payments.invoices i WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.deleted_at IS NULL AND i.subscription_id = $3
          ORDER BY i.created_at DESC, i.id DESC LIMIT 200",
            *INVOICE_REFUNDING_SQL
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
    )
    .await?;
    let status = st(&row, "status");
    let renews = price.is_some() && (status == "active" || status == "past-due") && !b(&row, "cancel_at_period_end");
    let due = match &price {
        Some(price) if renews => {
            let next_price = match s(&row, "scheduled_price_id") {
                None => price.clone(),
                Some(scheduled) => price_row(db, &place, &scheduled).await?.unwrap_or_else(|| price.clone()),
            };
            charge_due(&ctx, &deps, &place, &row, &next_price, next_charge(&row)).await.ok()
        }
        _ => None,
    };
    let settings = settings_of(db, &place, false).await?;
    let at = due_of(&row, arr(&settings, "retry_days"));
    let c = price.as_ref().map_or_else(|| "USD".to_owned(), |p| st(p, "currency"));
    let links = page_links(&deps, &place).await?;
    let now = ctx.now();
    let mut out = crate::util::object(subscription_out(&row));
    out.insert("productId".into(), price.as_ref().map_or(Value::Null, |p| get(p, "product_id").clone()));
    out.insert("productName".into(), price.as_ref().map_or(Value::Null, |p| get(p, "product_name").clone()));
    out.insert(
        "unitAmount".into(),
        price.as_ref().map_or(Value::Null, |p| {
            let unit = if is_null(&row, "unit_amount_micros") { n(p, "amount_micros") } else { n(&row, "unit_amount_micros") };
            json!({ "amountMicros": unit, "currency": get(p, "currency") })
        }),
    );
    out.insert(
        "recurring".into(),
        match &price {
            Some(p) if !get(p, "interval").is_null() => json!({ "interval": get(p, "interval"), "every": opt_i64(p, "every").unwrap_or(1) }),
            _ => Value::Null,
        },
    );
    out.insert("card".into(), card.as_ref().map_or(Value::Null, card_out));
    out.insert(
        "nextCharge".into(),
        match (&due, at) {
            (Some(due), Some(at)) => json!({
                "at": iso_ms(at),
                "listed": { "amountMicros": due.listed, "currency": c },
                "tax": { "amountMicros": due.tax.amount_micros, "currency": c },
                "total": { "amountMicros": due.total, "currency": c },
            }),
            _ => Value::Null,
        },
    );
    out.insert("payments".into(), Value::Array(payments.iter().map(payment_out).collect()));
    out.insert("invoices".into(), Value::Array(invoices.iter().map(|i| invoice_out(&links, i, now)).collect()));
    Ok(Value::Object(out))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = visible_subscription(&ctx, &place, &st(&input, "id"), None).await?;
    let row_id = st(&row, "id");
    require_running(&row)?;
    let old_price = price_row(db, &place, &st(&row, "price_id")).await?;
    let new_price = match s(&input, "priceId").filter(|p| !p.is_empty()) {
        Some(price_id) => Some(recurring_price(&ctx, &place, &price_id).await?),
        None => old_price.clone(),
    };
    let (Some(old_price), Some(new_price)) = (old_price, new_price) else { return Err(not_found().into()) };
    let currency = st(&new_price, "currency");
    let old_currency = st(&old_price, "currency");
    if currency != old_currency {
        return Err(invalid("priceId", format!("This subscription is in {old_currency}, and that price is in {currency}: cancel it and start a new one at that price instead.")).into());
    }
    let quantity = opt_i64(&input, "quantity").unwrap_or_else(|| n(&row, "quantity"));
    let row_coupon = s(&row, "coupon_code");
    let coupon = match input.get("couponCode") {
        None => row_coupon.clone(),
        Some(Value::Null) => None,
        Some(given) => {
            let given = given.as_str().unwrap_or_default();
            let same = match row_coupon.as_deref() {
                Some(code) => code == given || sql_one(db, "SELECT 1 WHERE upper($1::text) = upper($2::text)", params![code, given]).await?.is_some(),
                None => false,
            };
            if same { row_coupon.clone() } else { subscription_coupon(&ctx, &place, Some(given), &st(&row, "contact_id"), &new_price, &row_id).await? }
        }
    };
    let coupon_from = if coupon.is_some() && coupon != row_coupon { n(&row, "renewals") + 1 } else { n(&row, "coupon_from") };
    let new_price_id = st(&new_price, "id");
    let same_price = s(&new_price, "id") == s(&row, "price_id") && quantity == n(&row, "quantity");
    if s(&input, "at").as_deref() == Some("period-end") {
        let scheduled: (Option<String>, Option<i64>) = if same_price { (None, None) } else { (Some(new_price_id.clone()), Some(quantity)) };
        if scheduled.0 == s(&row, "scheduled_price_id") && scheduled.1 == opt_i64(&row, "scheduled_quantity") && coupon == row_coupon {
            return Ok(kept(&ctx, json!({ "subscription": subscription_out(&row), "proration": null })));
        }
        let changed = change(
            &ctx,
            &place,
            &row_id,
            &format!("scheduled_price_id = $4, scheduled_quantity = $5, {COUPON_SET}"),
            vec![Param::from(scheduled.0), Param::from(scheduled.1), Param::from(coupon.clone()), Param::from(coupon_from)],
            false,
        )
        .await?;
        return Ok(json!({ "subscription": subscription_out(&changed), "proration": null }));
    }
    if same_price && coupon == row_coupon {
        return Ok(kept(&ctx, json!({ "subscription": subscription_out(&row), "proration": null })));
    }
    let mut proration = Value::Null;
    let mut paid_level: Option<Value> = None;
    let now = ctx.now();
    let end = at_of(&row, "current_period_end");
    let same_cycle = get(&old_price, "interval") == get(&new_price, "interval") && opt_i64(&old_price, "every").unwrap_or(1) == opt_i64(&new_price, "every").unwrap_or(1);
    let unbilled = ms_of(get(&row, "starts_at")).is_some_and(|at| at > now);
    if currency == old_currency && !unbilled {
        let renewals = n(&row, "renewals");
        let before = charge_amount(&ctx, &place, &row, n(&row, "quantity"), &old_price, renewals).await?;
        let after = charge_amount(&ctx, &place, &row, quantity, &new_price, renewals).await?;
        let old_length = end - period_start(anchor_of(&row), &cycle_of(&old_price), end);
        let new_length = if same_cycle { old_length } else { end - period_start(end, &cycle_of(&new_price), end) };
        let left = 0.max(old_length.min(end - now));
        let paid_up_row = get(&row, "paid_up");
        let paid_up = if paid_up_row.is_object() && ms_of(get(paid_up_row, "periodEnd")) == Some(end) { before.max(n(paid_up_row, "amountMicros")) } else { before };
        let amount = if same_cycle {
            share(0.max(after - paid_up), left, old_length, &currency)?
        } else {
            0.max(share(after, left, new_length, &currency)? - share(paid_up, left, old_length, &currency)?)
        };
        if amount > 0 {
            paid_level = Some(json!({ "periodEnd": iso_ms(end), "amountMicros": after.max(paid_up) }));
        }
        if amount > 0 {
            let account_id = st(&row, "payment_account_id");
            let account = account_of(db, &ctx.tenant, &account_id, false).await?;
            let settings = settings_of(db, &place, false).await?;
            let issued_on = today(now);
            let book = tax_book(db, &place, TaxBookOptions { settings: Some(&settings), deps: Some(&deps), payment_account_id: Some(&account_id), ..TaxBookOptions::default() }).await?;
            let tax = basis_tax(&charge_basis(db, &place, &book, &row, &st(&new_price, "product_id"), &currency).await?, amount, &currency)?;
            let line = json!({
                "id": madops_base::ids::new_id(),
                "kind": "item",
                "productId": get(&new_price, "product_id"),
                "priceId": get(&new_price, "id"),
                "variantId": null,
                "description": "The difference for the rest of the period",
                "quantity": 1,
                "unitMicros": amount,
                "discountMicros": null,
                "taxRateBps": tax.rate_bps,
                "taxMicros": tax.amount_micros,
                "totalMicros": with_tax(amount, tax.amount_micros, tax.inclusive, &currency, "amount")?,
                "optional": false,
            });
            let priced = totals(&[line], &currency)?;
            let usable = methods_of(&deps, account.as_ref()).await?;
            let methods: Vec<String> = crate::util::strings(get(&settings, "methods"), "invoices").into_iter().filter(|m| usable.contains(m)).collect();
            let invoice = insert_invoice(
                &ctx,
                &place,
                &json!({
                    "contactId": get(&row, "contact_id"),
                    "priced": {
                        "lines": priced.lines,
                        "currency": priced.currency,
                        "subtotal": priced.subtotal,
                        "tax": priced.tax,
                        "total": priced.total,
                        "discount": priced.discount,
                    },
                    "issuedOn": issued_on,
                    "dueOn": issued_on,
                    "allowPartial": false,
                    "methods": methods,
                    "account": account,
                    "kind": "proration",
                    "state": "sent",
                    "subscriptionId": row_id,
                }),
            )
            .await?;
            let invoice_id = st(&invoice, "id");
            let links = page_links(&deps, &place).await?;
            let mut charged = false;
            if let Some(method_id) = s(&row, "payment_method_id") {
                if let Some(held) = invoice_row(db, &place, &invoice_id, true).await? {
                    match pay_invoice_row(&ctx, &deps, &place, &held, &json!({ "method": "card", "paymentMethodId": method_id })).await {
                        Ok(_) => charged = true,
                        Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            if !charged {
                let contact = contact_info(db, &place, Some(&st(&row, "contact_id"))).await?;
                let to = json!({
                    "row": invoice.clone(),
                    "name": contact.as_ref().map_or_else(String::new, |c| c.name.clone()),
                    "email": contact.as_ref().and_then(|c| c.email.clone()),
                    "phone": contact.as_ref().and_then(|c| c.phone.clone()),
                    "takes": null,
                });
                send_invoice(&ctx, &place, &links, &to, &["email"], None).await?;
            }
            let shown = invoice_row(db, &place, &invoice_id, false).await?.unwrap_or(invoice);
            proration = invoice_out(&links, &shown, ctx.now());
        }
    }
    let set = format!(
        "unit_amount_micros = CASE WHEN price_id = $4 THEN unit_amount_micros END, price_id = $4, quantity = $5, {COUPON_SET}, scheduled_price_id = NULL, scheduled_quantity = NULL, paid_up = coalesce($8::jsonb, paid_up)"
    );
    let values = vec![Param::from(new_price_id.as_str()), Param::from(quantity), Param::from(coupon.clone()), Param::from(coupon_from), paid_level.as_ref().map_or(Param::Null, |p| Param::from(stringify(p)))];
    let changed = if same_cycle { change(&ctx, &place, &row_id, &set, values, false).await? } else { change(&ctx, &place, &row_id, &format!("{set}, period_anchor = current_period_end"), values, false).await? };
    Ok(json!({ "subscription": subscription_out(&changed), "proration": proration }))
}

async fn pause(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = visible_subscription(&ctx, &place, &st(&input, "id"), None).await?;
    let row_id = st(&row, "id");
    let status = st(&row, "status");
    require_running(&row)?;
    if st(&input, "action") == "pause" {
        if status == "paused" {
            return Ok(kept(&ctx, subscription_out(&row)));
        }
        let out = pending_charge(db_of(&ctx)?, &place, &row_id).await?;
        let set = format!("status = 'paused', resumes_on = $4{}", if out.is_none() { ", retrying = false" } else { "" });
        let paused = change(&ctx, &place, &row_id, &set, vec![Param::from(s(&input, "resumesOn"))], false).await?;
        if out.is_none() {
            return Ok(subscription_out(&paused));
        }
        call_error(ctx.tools().call(CALL_OFF, json!({ "id": row_id })).await?)?;
        let latest = subscription_row(db_of(&ctx)?, &place, &row_id, false, None).await?.unwrap_or(paused);
        return Ok(subscription_out(&latest));
    }
    if status != "paused" {
        return Ok(kept(&ctx, subscription_out(&row)));
    }
    Ok(subscription_out(&resume(&ctx, &place, &row, ctx.now()).await?))
}

async fn queue_cancellation(ctx: &Ctx, id: &str, effective_at: i64) -> Result<(), Error> {
    let now = ctx.now();
    let input = ScheduledEventInput {
        record_kind: Some("subscription".into()),
        record_id: Some(id.into()),
        data: Some(Map::from_iter([("subscriptionId".into(), json!(id)), ("effectiveAt".into(), json!(iso_ms(effective_at)))])),
        now: Some(now),
        tool: Some(RENEW_TOOL.into()),
        ..ScheduledEventInput::new(format!("payments.subscription-cancellation:{id}"), CANCEL_NOTICE, now)
    };
    schedule_event(db_of(ctx)?, &input).await
}

async fn confirm_cancellation(ctx: &Ctx, place: &Place, row: &Value, effective_at: i64) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let id = st(row, "id");
    let cancelled = stopped(row);
    let last = sql_one(
        db,
        "SELECT after FROM activity_log_lines
          WHERE sub_account_id = $1 AND account_id = $2 AND record_kind = 'subscription-notice' AND record_id = $3
          ORDER BY version_after DESC LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
    )
    .await?;
    let previous_end = last.as_ref().map(|line| get(line, "after")).filter(|notice| b(notice, "cancelled")).map(|notice| at_of(notice, "effectiveAt"));
    if previous_end == cancelled.then_some(effective_at) {
        return Ok(waiting(ctx, row));
    }
    let product = sql_one(
        db,
        "SELECT pr.name FROM payments.prices p JOIN payments.products pr ON pr.sub_account_id = p.sub_account_id AND pr.account_id = p.account_id AND pr.id = p.product_id
          WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), get(&row, "price_id")],
    )
    .await?;
    let what = product.and_then(|p| s(&p, "name")).map_or(String::new(), |name| format!(" to {name}"));
    let (subject, body) = if cancelled {
        ("Your subscription cancellation", format!("Your subscription{what} is cancelled effective {} (UTC). It will not renew.", long_day_of_ms(effective_at)))
    } else {
        ("Your subscription continues", format!("The cancellation of your subscription{what} has been undone. Your subscription continues and will renew as before."))
    };
    let version = n(row, "version");
    let result = send_to_contact(
        ctx,
        Message {
            contact_id: st(row, "contact_id"),
            channel: "email".into(),
            to: None,
            subject: subject.into(),
            body,
            key: Some(format!("subscription-notice:{id}:{version}")),
            email: None,
            action: None,
        },
    )
    .await?;
    if result.sent {
        let notice = json!({ "cancelled": cancelled, "effectiveAt": iso_ms(effective_at), "messageId": result.message_id });
        ctx.activity.change(ChangeLine::new("subscription-notice", id, None, notice.as_object().cloned(), None, version));
    }
    let outcome = if st(row, "status") == "cancelled" { "ended" } else { "waiting" };
    let out = json!({ "outcome": outcome, "subscription": subscription_out(row) });
    Ok(if ctx.activity.recorded() { out } else { kept(ctx, out) })
}

async fn cancel_now(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = visible_subscription(&ctx, &place, &st(&input, "id"), None).await?;
    let row_id = st(&row, "id");
    if st(&row, "status") == "cancelled" {
        return Ok(kept(&ctx, subscription_out(&row)));
    }
    let ended = change(&ctx, &place, &row_id, "status = 'cancelled', cancel_at_period_end = false, retrying = false", Vec::new(), false).await?;
    queue_cancellation(&ctx, &row_id, ctx.now()).await?;
    if pending_charge(db_of(&ctx)?, &place, &row_id).await?.is_none() {
        return Ok(subscription_out(&ended));
    }
    call_error(ctx.tools().call(CALL_OFF, json!({ "id": row_id })).await?)?;
    Ok(subscription_out(&ended))
}

async fn call_off_payment(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = visible_subscription(&ctx, &place, &st(&input, "id"), None).await?;
    let settled = call_off_try(&ctx, &deps, &place, &st(&row, "id")).await?;
    let out = json!({ "payment": settled.as_ref().map_or(Value::Null, payment_out) });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = visible_subscription(&ctx, &place, &st(&input, "id"), None).await?;
    let row_id = st(&row, "id");
    if st(&row, "status") == "cancelled" {
        return Ok(kept(&ctx, subscription_out(&row)));
    }
    if st(&input, "at") == "now" {
        return call_error(ctx.tools().call(CANCEL_NOW, json!({ "id": row_id })).await?);
    }
    if b(&row, "cancel_at_period_end") {
        return Ok(kept(&ctx, subscription_out(&row)));
    }
    let ending = change(&ctx, &place, &row_id, "cancel_at_period_end = true", Vec::new(), false).await?;
    queue_cancellation(&ctx, &row_id, at_of(&ending, "current_period_end")).await?;
    Ok(subscription_out(&ending))
}

async fn move_subscription(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = visible_subscription(&ctx, &place, &st(&input, "id"), None).await?;
    let row_id = st(&row, "id");
    require_running(&row)?;
    let to_id = st(&input, "toPaymentAccountId");
    if s(&row, "payment_account_id").as_deref() == Some(to_id.as_str()) {
        return Err(invalid("toPaymentAccountId", "The subscription already runs on that Payment account.").into());
    }
    let to = account_of(db, &ctx.tenant, &to_id, false).await?.ok_or_else(not_found)?;
    if !can_take_payments(&to) {
        return Err(invalid("toPaymentAccountId", "That Payment account cannot take payments yet.").into());
    }
    let contact_id = st(&row, "contact_id");
    let link = make_card_link(&ctx, &deps, &place, CardLinkAsked { contact_id: &contact_id, account: &to, agreement: None, subscription: Some((&row_id, "move")), agreed: false }).await?;
    let card_url = st(&link, "url");
    let moved = change(&ctx, &place, &row_id, "status = 'moving', move_token = $4", vec![Param::from(get(&link, "token"))], false).await?;
    let contact = visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    if let Some(email) = s(&contact, "email").filter(|e| !e.is_empty()) {
        send_to_contact(
            &ctx,
            Message {
                contact_id: contact_id.clone(),
                channel: "email".into(),
                to: Some(email),
                subject: "Please add your card again".into(),
                body: format!("Your subscription moves to a new payment account. Add your card here to keep it running: {card_url}"),
                key: Some("move".into()),
                email: None,
                action: Some(("Add your card".into(), card_url.clone())),
            },
        )
        .await?;
    }
    Ok(json!({ "subscription": subscription_out(&moved), "cardUrl": card_url }))
}

async fn retry(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = visible_subscription(&ctx, &place, &st(&input, "id"), Some("A retry is already running for this subscription.")).await?;
    let status = st(&row, "status");
    require_running(&row)?;
    let outstanding = b(&row, "retrying") && (status == "active" || status == "moving");
    if status != "past-due" && !outstanding {
        return Err(invalid("id", "This subscription is not past due, so there is nothing to retry.").into());
    }
    let price = price_row(db, &place, &st(&row, "price_id")).await?;
    let card = match s(&row, "payment_method_id").filter(|p| !p.is_empty()) {
        Some(card_id) => any_card(db, &place, &card_id).await?,
        None => None,
    };
    let account = account_of(db, &ctx.tenant, &st(&row, "payment_account_id"), false).await?;
    let price = price.ok_or_else(not_found)?;
    let owed = charge_due(&ctx, &deps, &place, &row, &price, next_charge(&row)).await?;
    let settings = settings_of(db, &place, false).await?;
    let due = due_of(&row, arr(&settings, "retry_days"));
    let pending = b(&row, "retrying") && !past_asking(&ctx, due.unwrap_or_else(|| ctx.now()));
    let out = pending_charge(db, &place, &st(&row, "id")).await?;
    let mut payment: Option<Value> = None;
    if owed.total > 0 || out.is_some() {
        let (Some(card), Some(account)) = (card.filter(|c| get(c, "removed_at").is_null()), account) else {
            return Err(invalid("id", "This subscription has no saved card to charge.").into());
        };
        let key = match out.as_ref().and_then(|o| s(o, "provider_key")).filter(|k| !k.is_empty()) {
            Some(k) => Some(k),
            None => pending.then(|| renewal_key(&row)),
        };
        let asked = ChargeInput { idempotency_key: key, ..renewal_charge(&place, &account, &row, &card, &owed, &st(&price, "currency"), "Subscription renewal".into()) };
        let charged = charge(&ctx, &deps, &asked).await?;
        if st(&charged, "status") != "succeeded" {
            if b(&row, "retrying") && !ctx.activity.recorded() {
                return Ok(kept(&ctx, json!({ "subscription": subscription_out(&row), "payment": payment_out(&charged) })));
            }
            let marked = await_answer(&ctx, &place, &row, !unanswered(&charged)).await?;
            return Ok(json!({ "subscription": subscription_out(&marked), "payment": payment_out(&charged) }));
        }
        payment = Some(charged);
    }
    let changed = paid(&ctx, &place, &row, &price, Some(&owed.basis)).await?;
    Ok(json!({ "subscription": subscription_out(&changed), "payment": payment.as_ref().map_or(Value::Null, payment_out) }))
}

fn waiting(ctx: &Ctx, r: &Value) -> Value {
    let out = json!({ "outcome": "waiting", "subscription": subscription_out(r) });
    if ctx.activity.recorded() { out } else { kept(ctx, out) }
}

fn ends_at_period_end(r: &Value) -> bool {
    b(r, "cancel_at_period_end") || !get(r, "moved_to_id").is_null()
}

pub(super) fn stopped(row: &Value) -> bool {
    st(row, "status") == "cancelled" || ends_at_period_end(row)
}

fn cancelled_charge(row: &Value) -> bool {
    st(row, "status") == "cancelled" || (ends_at_period_end(row) && b(row, "retrying"))
}

fn require_running(row: &Value) -> Result<(), Error> {
    if stopped(row) {
        return Err(invalid("id", "This subscription is ending or has ended. Start a new subscription instead.").into());
    }
    Ok(())
}

async fn finish(ctx: &Ctx, deps: &Deps, place: &Place, r: &Value) -> Result<Value, Error> {
    let id = st(r, "id");
    let ended = change(ctx, place, &id, "status = 'cancelled', cancel_at_period_end = false, retrying = false", Vec::new(), false).await?;
    if b(r, "retrying") {
        call_off_try(ctx, deps, place, &id).await?;
    }
    let resolved = if get(r, "failed_at").is_null() { moving_key(&id) } else { failed_key(&id) };
    record_event(
        ctx,
        "payments.subscription.ended",
        None,
        "subscription",
        &id,
        json!({ "subscriptionId": id, "contactId": get(r, "contact_id"), "movedToId": get(r, "moved_to_id"), "attentionResolved": resolved }),
    );
    Ok(json!({ "outcome": "ended", "subscription": subscription_out(&ended) }))
}

async fn not_answered(ctx: &Ctx, place: &Place, r: &Value, owed: &str, product: &str, asked_at: i64, now: i64) -> Result<Value, Error> {
    let id = st(r, "id");
    let marked = if b(r, "retrying") { r.clone() } else { change(ctx, place, &id, "retrying = true", Vec::new(), false).await? };
    if !past_asking(ctx, asked_at) {
        keep_renewal(ctx, &id, now + ASK_AGAIN_MS).await?;
        return Ok(waiting(ctx, &marked));
    }
    cancel_events(db_of(ctx)?, &renew_key(&id)).await?;
    record_event(
        ctx,
        "payments.subscription.payment-unknown",
        None,
        "subscription",
        &id,
        json!({
            "subscriptionId": id,
            "attention": {
                "key": failed_key(&id),
                "kind": "subscription-payment-unknown",
                "title": format!("The payment provider has not said whether a subscription payment of {owed} for {product} went through"),
                "detail": "Check it in the Payment account before you retry, so it is not charged twice",
                "about": { "kind": "subscription", "id": id },
                "fix": { "label": "Retry the payment", "tool": "payments.subscriptions.retry", "input": { "id": id }, "url": null },
                "deadline": null,
                "right": { "module": "payments", "action": "edit" },
            },
        }),
    );
    Ok(json!({ "outcome": "waiting", "subscription": subscription_out(&marked) }))
}

async fn card_url_of(deps: &Deps, place: &Place, changed: &Value) -> Result<Option<String>, Error> {
    match s(changed, "card_token") {
        None => Ok(None),
        Some(token) => Ok(Some(page_links(deps, place).await?.card(&token))),
    }
}

enum Tried {
    Unanswered(Value),
    Answer(Value),
    Settled,
    Refused(String),
}

async fn renew(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = get(get(&input, "data"), "subscriptionId").as_str().map(str::to_owned);
    let at_place = &place;
    let (is_due, found) = due_under(&ctx, &place, &st(&input, "eventId"), "subscription", id.as_deref(), |sid| async move { subscription_row(db, at_place, &sid, true, None).await }).await?;
    if !is_due {
        return Ok(kept(&ctx, json!({ "outcome": "waiting", "subscription": null })));
    }
    let found = match found {
        None => return Ok(kept(&ctx, json!({ "outcome": "ended", "subscription": null }))),
        Some(f) if st(&input, "type") == FIRST_RECEIPT => {
            let payment_id = st(get(&input, "data"), "paymentId");
            if let Some(payment) = payment_row(db, &place, &payment_id, true).await?
                && subscription_charge(&payment)
                && get(&payment, "subscription_id") == get(&f, "id")
                && let Some(contact_id) = s(&payment, "contact_id")
                && get(&f, "contact_id") == &contact_id
                && st(&payment, "status") == "succeeded"
                && !b(&payment, "duplicate")
            {
                let words = receipt_words("your subscription", n(&payment, "amount_micros"), &st(&payment, "currency"), None, n(&payment, "fee_micros"));
                send_receipt(&ctx, ReceiptAbout { kind: "payment", id: &payment_id }, contact_id, None, words).await?;
            }
            return Ok(waiting(&ctx, &f));
        }
        Some(f) if st(&input, "type") == CANCEL_NOTICE => {
            let effective_at = ms_of(get(get(&input, "data"), "effectiveAt")).ok_or_else(|| Error::other("The cancellation has no effective date."))?;
            return confirm_cancellation(&ctx, &place, &f, effective_at).await;
        }
        Some(f) if st(&f, "status") == "cancelled" => return Ok(kept(&ctx, json!({ "outcome": "ended", "subscription": subscription_out(&f) }))),
        Some(f) => f,
    };
    let now = ctx.now();
    let mut row = found;
    if ends_at_period_end(&row) {
        let end = at_of(&row, "current_period_end");
        if end > now {
            keep_renewal(&ctx, &st(&row, "id"), end).await?;
            return Ok(waiting(&ctx, &row));
        }
        return finish(&ctx, &deps, &place, &row).await;
    }
    if st(&row, "status") == "paused" {
        let Some(at) = resume_at(&row) else { return Ok(kept(&ctx, json!({ "outcome": "waiting", "subscription": subscription_out(&row) }))) };
        if at > now {
            keep_renewal(&ctx, &st(&row, "id"), at).await?;
            return Ok(kept(&ctx, json!({ "outcome": "waiting", "subscription": subscription_out(&row) })));
        }
        row = resume(&ctx, &place, &row, at).await?;
    }
    let settings = settings_of(db, &place, false).await?;
    let days = arr(&settings, "retry_days").to_vec();
    let day_after = |i: i64| usize::try_from(i).ok().and_then(|i| days.get(i)).map(num);
    let out = pending_charge(db, &place, &st(&row, "id")).await?;
    if out.is_none() && st(&row, "status") == "past-due" {
        let (Some(failed), Some(after)) = (ms_of(get(&row, "failed_at")), day_after(n(&row, "retry_count"))) else { return Ok(waiting(&ctx, &row)) };
        let due = failed + after * DAY_MS;
        if due > now {
            keep_renewal(&ctx, &st(&row, "id"), due).await?;
            return Ok(waiting(&ctx, &row));
        }
    } else if out.is_none() {
        let end = at_of(&row, "current_period_end");
        if end > now {
            keep_renewal(&ctx, &st(&row, "id"), end).await?;
            return Ok(waiting(&ctx, &row));
        }
        if bought_with_pending(db, &place, &row).await? {
            keep_renewal(&ctx, &st(&row, "id"), now + CHECK_ASK_MS).await?;
            return Ok(waiting(&ctx, &row));
        }
        if !get(&row, "scheduled_price_id").is_null() {
            row = switch_scheduled(&ctx, &place, &row).await?;
        }
    }
    let row_id = st(&row, "id");
    let contact_id = st(&row, "contact_id");
    let price = price_row(db, &place, &st(&row, "price_id")).await?.ok_or_else(|| Error::other(format!("the subscription {row_id} has no price")))?;
    let currency = st(&price, "currency");
    let name = sql_one(
        db,
        "SELECT name FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), get(&price, "product_id")],
    )
    .await?
    .and_then(|p| s(&p, "name"))
    .unwrap_or_else(|| "your subscription".to_owned());
    let card = match s(&row, "payment_method_id").filter(|p| !p.is_empty()) {
        Some(card_id) => any_card(db, &place, &card_id).await?,
        None => None,
    };
    let account = account_of(db, &ctx.tenant, &st(&row, "payment_account_id"), false).await?;
    let due = charge_due(&ctx, &deps, &place, &row, &price, next_charge(&row)).await?;
    let amount = due.total;
    let mut settled = amount == 0 && out.is_none();
    let mut reason: Option<String> = None;
    let usable_card = card.as_ref().filter(|c| get(c, "removed_at").is_null());
    let usable_account = account.as_ref().filter(|a| can_take_payments(a));
    if !settled && (usable_card.is_none() || usable_account.is_none()) {
        reason = Some("There is no saved card to charge.".to_owned());
    }
    if let (false, true, Some(card), Some(account)) = (settled, reason.is_none(), &card, &account) {
        let tried = async {
            let key = out.as_ref().and_then(|o| s(o, "provider_key")).unwrap_or_else(|| renewal_key(&row));
            let asked = ChargeInput { idempotency_key: Some(key), ..renewal_charge(&place, account, &row, card, &due, &currency, format!("Subscription renewal: {name}")) };
            let payment = charge(&ctx, &deps, &asked).await?;
            if unanswered(&payment) {
                return Ok(Tried::Unanswered(payment));
            }
            if st(&payment, "status") == "succeeded" {
                return Ok(Tried::Settled);
            }
            if now - at_of(&payment, "created_at") < CHECK_WAIT_MS {
                return Ok(Tried::Answer(waiting(&ctx, &await_answer(&ctx, &place, &row, true).await?)));
            }
            let Some(off) = call_off(&ctx, &deps, &place, account, &payment, "Your bank asked you to confirm this payment, and it was not confirmed in time.").await? else {
                return Ok(Tried::Answer(waiting(&ctx, &await_answer(&ctx, &place, &row, true).await?)));
            };
            if st(&off, "status") == "succeeded" {
                return Ok(Tried::Settled);
            }
            Ok::<Tried, Error>(Tried::Refused(s(&off, "failure").unwrap_or_else(|| "The payment was not confirmed with the bank in time.".to_owned())))
        }
        .await;
        match tried {
            Ok(Tried::Unanswered(payment)) => {
                let asked_at = match &out {
                    Some(o) => at_of(o, "created_at"),
                    None => due_of(&row, &days).unwrap_or(now),
                };
                return not_answered(&ctx, &place, &row, &format(n(&payment, "amount_micros"), &st(&payment, "currency")), &name, asked_at, now).await;
            }
            Ok(Tried::Answer(answer)) => return Ok(answer),
            Ok(Tried::Settled) => settled = true,
            Ok(Tried::Refused(why)) => reason = Some(why),
            Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => {
                reason = Some(error.message);
            }
            Err(error) => return Err(error),
        }
    }
    if settled {
        let renewed = paid(&ctx, &place, &row, &price, Some(&due.basis)).await?;
        if let Some(moving) = move_card(db, &place, &renewed).await? {
            if move_when_free(&ctx, &place, &renewed, &moving, false).await? {
                let latest = subscription_row(db, &place, &row_id, false, None).await?.unwrap_or_else(|| renewed.clone());
                return Ok(json!({ "outcome": "renewed", "subscription": subscription_out(&latest) }));
            }
        }
        if st(&row, "status") == "moving" {
            record_event(
                &ctx,
                "payments.subscription.move-waiting",
                None,
                "subscription",
                &row_id,
                json!({
                    "subscriptionId": row_id,
                    "attention": {
                        "key": moving_key(&row_id),
                        "kind": "subscription-moving",
                        "title": format!("The move of a subscription to {name} is not finished"),
                        "detail": "Its Contact has not added a card there, so it renewed on the old Payment account",
                        "about": { "kind": "subscription", "id": row_id },
                        "fix": { "label": "Send the card link again", "tool": "payments.subscriptions.move", "input": { "id": row_id }, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "settings/payment-accounts") },
                        "deadline": null,
                        "right": { "module": "payments", "action": "manage-settings" },
                    },
                }),
            );
        }
        return Ok(json!({ "outcome": "renewed", "subscription": subscription_out(&renewed) }));
    }
    let why = reason.unwrap_or_else(|| "The payment was refused.".to_owned());
    if let Some(waiting_move) = move_card(db, &place, &row).await? {
        if move_when_free(&ctx, &place, &row, &waiting_move, true).await? {
            let ended = subscription_row(db, &place, &row_id, false, None).await?.unwrap_or_else(|| row.clone());
            return Ok(json!({ "outcome": "ended", "subscription": subscription_out(&ended) }));
        }
    }
    let past_due = st(&row, "status") == "past-due";
    let tries = if past_due { n(&row, "retry_count") + 1 } else { 0 };
    let failed_at = if past_due && !get(&row, "failed_at").is_null() { at_of(&row, "failed_at") } else { now };
    let next_after = day_after(tries);
    if card_link_of(db, &row_id).await?.is_none() {
        if let Some(account) = account.as_ref().filter(|a| can_take_payments(a)) {
            make_card_link(&ctx, &deps, &place, CardLinkAsked { contact_id: &contact_id, account, agreement: None, subscription: Some((&row_id, "card")), agreed: false }).await?;
        }
    }
    if next_after.is_none() && (past_due || days.is_empty()) && b(&settings, "retry_then_cancel") {
        let cancelled = change(&ctx, &place, &row_id, "status = 'cancelled', retry_count = $4, retrying = false", vec![Param::from(tries)], true).await?;
        let card_url = card_url_of(&deps, &place, &cancelled).await?;
        record_event(
            &ctx,
            "payments.subscription.cancelled-unpaid",
            None,
            "subscription",
            &row_id,
            json!({ "subscriptionId": row_id, "contactId": contact_id, "attentionResolved": failed_key(&row_id) }),
        );
        let again = match &card_url {
            None => "Reply to this email to start it again.".to_owned(),
            Some(url) => format!("To start it again, add your card here: {url}"),
        };
        send_to_contact(
            &ctx,
            Message {
                contact_id: contact_id.clone(),
                channel: "email".into(),
                to: None,
                subject: "Your subscription is cancelled".into(),
                body: format!("Your subscription to {name} is cancelled effective {} (UTC) because its payment did not go through after {} tries. {again}", long_day_of_ms(now), tries + 1),
                key: Some(format!("cancelled-{row_id}")),
                email: None,
                action: card_url.map(|url| ("Add your card".to_owned(), url)),
            },
        )
        .await?;
        return Ok(json!({ "outcome": "cancelled", "subscription": subscription_out(&cancelled) }));
    }
    let failed = change(&ctx, &place, &row_id, "status = 'past-due', retry_count = $4, failed_at = $5, retrying = false", vec![Param::from(tries), Param::from(iso_ms(failed_at))], true).await?;
    let card_url = card_url_of(&deps, &place, &failed).await?;
    let owed = format(amount, &currency);
    let retry_on = next_after.map(|after| iso_ms(failed_at + after * DAY_MS).chars().take(10).collect::<String>());
    let next_try = match &retry_on {
        None => "No retry is left.".to_owned(),
        Some(on) => format!("It is tried again on {on}."),
    };
    record_event(
        &ctx,
        "payments.subscription.payment-failed",
        None,
        "subscription",
        &row_id,
        json!({
            "subscriptionId": row_id,
            "contactId": contact_id,
            "reason": why,
            "attention": {
                "key": failed_key(&row_id),
                "kind": "subscription-payment-failed",
                "title": format!("A subscription payment of {owed} for {name} failed"),
                "detail": format!("{why} {next_try}"),
                "about": { "kind": "subscription", "id": row_id },
                "fix": { "label": "Retry the payment", "tool": "payments.subscriptions.retry", "input": { "id": row_id }, "url": null },
                "deadline": null,
                "right": { "module": "payments", "action": "edit" },
            },
        }),
    );
    let update_card = match &card_url {
        None => "Reply to this email to update your card.".to_owned(),
        Some(url) => format!("Update your card here and we will try again: {url}"),
    };
    send_to_contact(
        &ctx,
        Message {
            contact_id: contact_id.clone(),
            channel: "email".into(),
            to: None,
            subject: "Your payment did not go through".into(),
            body: format!("We could not take the payment of {owed} for your subscription to {name}. {why} {update_card}"),
            key: Some(format!("failed-{row_id}-{tries}")),
            email: None,
            action: card_url.map(|url| ("Update your card".to_owned(), url)),
        },
    )
    .await?;
    Ok(json!({ "outcome": "failed", "subscription": subscription_out(&failed) }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.subscriptions.create",
                title: "Start a subscription",
                description: "Starts a Contact's subscription to a recurring price, charged now and each period on their saved card, on the Payment account that holds the card. With a bill start date (startsOn, a day after today, UTC) nothing is charged now: it is active at once, its first charge is taken at the start of that day and its periods count from then (a change of its price before then is not prorated). One subscription is one price: for several prices, start one for each.",
                input: z::object([
                    ("contactId", id()),
                    ("priceId", id()),
                    ("quantity", z::whole_number_in(Some(1.0), None).default(json!(1))),
                    ("paymentMethodId", id()),
                    ("couponCode", z::string().optional()),
                    ("startsOn", local_date().optional()),
                ]),
                output: z::object([("subscription", subscription()), ("payment", payment().nullable())]),
                tables: vec!["payments.subscriptions", "payments.payments"],
                includes: vec![SEND_MESSAGE],
                action_class: ActionClass::Compensatable,
                examples: vec![json!({ "contactId": EXAMPLE_ID, "priceId": EXAMPLE_ID, "paymentMethodId": EXAMPLE_ID })],
                handler: handler(create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.subscriptions.get",
                title: "Read a subscription",
                description: "One subscription by its id: its status and period, the product and price it was sold at, its saved card, what its next charge comes to (its price for its quantity less its coupon, with its tax) and when, its charges newest first, and the invoices its changes of price made. A subscription of a Contact a Role limited to assigned Records may not see is not found.",
                input: z::object([("id", id())]),
                output: subscription_read(),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(read),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.subscriptions.update",
                title: "Change a subscription",
                description: "Changes the price, quantity or coupon of a running subscription. At once (the default), a dearer price is prorated: an invoice charges the difference for the rest of the period. At the period's end (at: 'period-end'), nothing is charged now: the subscription shows the switch as scheduled and renews on the new price and quantity when its period ends; asking at the period's end for its current price and quantity calls the switch off, as does a change made at once.",
                input: z::object([
                    ("id", id()),
                    ("priceId", id().optional()),
                    ("quantity", z::whole_number_in(Some(1.0), None).optional()),
                    ("couponCode", z::string().nullable().optional()),
                    ("at", z::enumeration(&["now", "period-end"]).optional()),
                ]),
                output: z::object([("subscription", subscription()), ("proration", invoice().nullable())]),
                tables: vec!["payments.subscriptions", "payments.invoices", "payments.sequences", "payments.payments"],
                action_class: ActionClass::Compensatable,
                includes: vec![SEND_MESSAGE],
                examples: vec![json!({ "id": EXAMPLE_ID, "quantity": 2 })],
                handler: handler(update),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.subscriptions.pause",
                title: "Pause or resume a subscription",
                description: "Pauses a subscription, optionally until a date: no renewal is charged while it is paused, and the periods that end meanwhile are not charged; a renewal payment still out (waiting for the payer's bank check) is called off, and a pause that called one off can only be corrected. Resuming (by hand, or on that date) charges nothing by itself; renewals start again at its next period end.",
                input: z::object([("id", id()), ("action", z::enumeration(&["pause", "resume"])), ("resumesOn", local_date().optional())]),
                output: subscription(),
                tables: vec!["payments.subscriptions"],
                action_class: ActionClass::Reversible,
                includes: vec![CALL_OFF],
                examples: vec![json!({ "id": EXAMPLE_ID, "action": "pause" })],
                handler: handler(pause),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.subscriptions.cancel",
                title: "Cancel a subscription",
                description: "Cancels a subscription now, or at the end of the period it is paid for (the default: it stays active until then and is not renewed). A cancel at the period's end can be undone until that end, which renews it again as before; a cancel now, or one whose period has ended, can only be corrected by starting a new subscription. A cancel now calls off a renewal payment still out (waiting for the payer's bank check), and refunds it if the payer passed the check first.",
                input: z::object([("id", id()), ("at", z::enumeration(&["now", "period-end"]).default(json!("period-end")))]),
                output: subscription(),
                tables: vec!["payments.subscriptions"],
                action_class: ActionClass::Reversible,
                includes: vec![CANCEL_NOW],
                examples: vec![json!({ "id": EXAMPLE_ID, "at": "now" }), json!({ "id": EXAMPLE_ID, "at": "period-end" })],
                handler: handler(cancel),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: CANCEL_NOW,
                title: "Cancel a subscription at once",
                description: "From inside payments.subscriptions.cancel only: ends a subscription at once, so it renews no more. It can only be corrected: start a new subscription.",
                input: z::object([("id", id())]),
                output: subscription(),
                tables: vec!["payments.subscriptions"],
                action_class: ActionClass::Compensatable,
                undo: UndoRule::none("A subscription cancelled at once renews no more: start a new subscription instead."),
                includes: vec![CALL_OFF],
                nested_in: Some(vec!["payments.subscriptions.cancel"]),
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(cancel_now),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: CALL_OFF,
                title: "Call off a subscription's payment still out",
                description: "From inside payments.subscriptions.pause and payments.subscriptions.cancel-now only: calls off at the payment provider a renewal payment of the subscription that is still out (held for the payer's bank check, or not answered), so nothing is taken for it. When the payer passed the check first, a cancelled subscription's payment is refunded and a paused one's pays its period. It can only be corrected.",
                input: z::object([("id", id())]),
                output: z::object([("payment", payment().nullable())]),
                tables: vec!["payments.payments", "payments.subscriptions", "payments.refunds"],
                includes: vec![SEND_MESSAGE],
                action_class: ActionClass::Compensatable,
                undo: UndoRule::none("A payment called off at the payment provider stays called off: charge the Contact again or refund them instead."),
                nested_in: Some(vec!["payments.subscriptions.pause", CANCEL_NOW]),
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(call_off_payment),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.subscriptions.move",
                title: "Move a subscription to another Payment account",
                description: "Moves a subscription to another Payment account of the Sub-account: the Contact is sent a link to save a card on the new account, where the new subscription starts at the period end once the provider confirms the card, and the old one ends then; until then it renews on its account.",
                input: z::object([("id", id()), ("toPaymentAccountId", id())]),
                output: z::object([("subscription", subscription()), ("cardUrl", z::string())]),
                tables: vec!["payments.subscriptions", "payments.card_links"],
                action_class: ActionClass::Compensatable,
                includes: vec![SEND_MESSAGE],
                sensitive: setting(),
                examples: vec![json!({ "id": EXAMPLE_ID, "toPaymentAccountId": EXAMPLE_ID })],
                handler: handler(move_subscription),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.subscriptions.retry",
                title: "Retry a failed renewal",
                description: "Charges a past-due subscription again by hand, on its saved card.",
                input: z::object([("id", id())]),
                output: z::object([("subscription", subscription()), ("payment", payment().nullable())]),
                tables: vec!["payments.subscriptions", "payments.payments"],
                includes: vec![SEND_MESSAGE],
                action_class: ActionClass::Compensatable,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(retry),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: RENEW_TOOL,
                title: "Renew a subscription",
                description: "The engine sends the first charge receipt. When a subscription's period ends, it charges its saved card on the Payment account that holds it, and retries a failed renewal on the Sub-account's retry days; after the last retry it is cancelled or left unpaid, as the payment settings say. The Contact is told each time a payment fails, with a link to update their card, and the effective date when the subscription is cancelled. Staff see a failed payment in Needs attention until it is paid.",
                input: due_event(),
                output: z::object([("outcome", z::enumeration(&["renewed", "failed", "cancelled", "ended", "waiting"])), ("subscription", subscription().nullable())]),
                tables: vec!["payments.subscriptions", "payments.payments", "payments.refunds"],
                action_class: ActionClass::Compensatable,
                principals: vec![PrincipalKind::System],
                platform_calls: vec!["conversations.send"],
                examples: vec![json!({
                    "eventId": EXAMPLE_ID,
                    "type": RENEW_EVENT,
                    "recordKind": "subscription",
                    "recordId": EXAMPLE_ID,
                    "data": { "subscriptionId": EXAMPLE_ID },
                    "activityId": null,
                    "occurredAt": "2027-02-04T00:00:00.000Z",
                })],
                handler: handler(renew),
                ..Tool::default()
            },
        ),
    ]
}
