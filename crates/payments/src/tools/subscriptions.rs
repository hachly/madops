// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::attention::fix_page;
use madops_base::context::{CallResult, ChangeLine, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::{iso_ms, stringify};
use madops_base::params;
use madops_base::record::country::place_language;
use madops_base::record::schemas::json_param;
use madops_base::record::{contact_news, Place, RecordUndoTarget, Restored, UndoItem, place_country, place_today, place_zone};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, due_event, schedule_event};
use madops_base::seams::payment_providers::{ACCESS_REVOKED, FoundCharge, IDEMPOTENCY_WINDOW_MS};
use madops_base::shared::wall_clock::{date_of, start_of_day};
use madops_base::shared::words::{counted, long_day, money_said, words};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::card_link_store::{CardLinkAsked, make_card_link};
use crate::common::{
    MODULE, Message, Payer, RowUndo, SEND_MESSAGE, Sent, account_of, business_event, call_error, can_take_payments, contact_info, db_of, due_under, invalid, is_uuid, lock_under, log_place, methods_of, not_found,
    page_links, pay_tool, payer, place_of, provider_name, provider_of, record_event, send_to_contact, settings_of, snap_place, sql_one, sql_rows, take_referenced, tell, way_to,
};
use crate::coupons::{CouponCustomer, coupon_fits, coupon_for, coupon_off, coupon_payments, redeem_coupon};
use crate::deps::{Deps, deps};
use crate::invoicing::message_text;
use crate::ledger::{ChargeInput, REFUND_WAITS, ReceiptAbout, as_taken, call_off, charge, provider_word, receipt_for, refund, send_receipt, settle_charge, took, unpaid_notice};
use crate::money::{format, money, share, times};
use crate::order_receipt::Receipt;
use crate::pricing::totals;
use crate::renewals::{CHARGE_RECEIPT, Cycle, DAY_MS, LOOK_TOOL, RENEW_EVENT, RENEW_TOOL, TOLD_AHEAD_MS, TRIAL_ENDING, anchor_of, is_planned, keep_renewal, kept_by_pause, look_again, look_key, period_after, period_end_after, period_start, remind_trial_again, remind_trial_at, renew_key};
use crate::schemas::{EXAMPLE_ID, id, instant, invoice, local_date, money_input_schema, money_schema, payment, payments_made_schema, recurring, saved_card, subscription};
use crate::store::{INVOICE_REFUNDING_SQL, REFUNDING_SQL, card_out, free_to_charge, invoice_out, invoice_row, payment_out, payment_row, payments_made, recurring_of, sold_at, starting_orders, subscription_charge, subscription_out, subscription_row, unanswered};
use crate::tax::{LineTax, TaxBasis, TaxBookOptions, basis_tax, charge_basis, start_basis, tax_book, with_tax};
use crate::tools::invoices::{insert_invoice, pay_invoice_row, send_invoice, visible_contact_or_missing};
use crate::tools::sales::{OFFER_TERMS, offer_terms};
use crate::tools::trial_pages::trial_link;
use crate::util::{arr, b, day, get, is_null, ms_of, n, num, opt_i64, s, st};

fn setting() -> Option<Sensitivity> {
    Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments))
}

const CANCEL_NOW: &str = "payments.subscriptions.cancel-now";
const CANCEL_NOTICE: &str = "payments.subscription.cancellation-due";
const CALL_OFF: &str = "payments.subscriptions.call-off";
pub(super) const OFFER_ACCESS: &str = "memberships.purchases.access";

pub(super) fn at_of(row: &Value, key: &str) -> i64 {
    ms_of(get(row, key)).unwrap_or(0)
}

async fn price_row(db: &Db, place: &Place, row: &Value, price_id: &str) -> Result<Option<Value>, Error> {
    let price = sql_one(db, "SELECT * FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), price_id]).await?;
    Ok(price.map(|price| sold_at(row, price)))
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

async fn usable_coupon(ctx: &Ctx, place: &Place, code: Option<&str>, lock: bool, contact_id: &str, price: &Value) -> Result<Option<Value>, Error> {
    let customer = CouponCustomer { email: None, contact_id: Some(contact_id.to_owned()) };
    let Some(coupon) = coupon_for(db_of(ctx)?, place, code, lock, Some(&customer), None, ctx.now()).await? else { return Ok(None) };
    let currency = st(price, "currency");
    if !coupon_fits(&coupon, &currency) {
        let other = s(&coupon, "currency").unwrap_or_else(|| "another currency".to_owned());
        return Err(invalid("couponCode", format!("The code {} takes an amount off in {other}, and this price is in {currency}.", st(&coupon, "code"))).into());
    }
    Ok(Some(coupon))
}

async fn redeem_for(ctx: &Ctx, place: &Place, coupon: Option<&Value>, contact_id: &str, price: &Value, subscription_id: &str) -> Result<Option<String>, Error> {
    let Some(coupon) = coupon else { return Ok(None) };
    redeem_coupon(ctx, place, coupon, &json!({ "subscriptionId": subscription_id, "contactId": contact_id, "productIds": [get(price, "product_id")] })).await?;
    Ok(s(coupon, "code"))
}

async fn recurring_price(ctx: &Ctx, place: &Place, id: &str, lock: bool) -> Result<Value, Error> {
    let price = sql_one(
        db_of(ctx)?,
        &format!("SELECT p.*, pr.name AS product_name FROM payments.prices p JOIN payments.products pr ON pr.sub_account_id = p.sub_account_id AND pr.account_id = p.account_id AND pr.id = p.product_id
      WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3 AND p.deleted_at IS NULL AND pr.deleted_at IS NULL AND pr.trashed_at IS NULL {}", if lock { "FOR SHARE OF p" } else { "" }),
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

async fn resume_at(db: &Db, place: &Place, row: &Value) -> Result<Option<i64>, Error> {
    let on = get(row, "resumes_on");
    if on.is_null() {
        return Ok(None);
    }
    Ok(first_charge_at(&day(on), &place_zone(db, place).await?))
}

fn ends_resumed(row: &Value, at: i64) -> i64 {
    kept_by_pause(row).map_or_else(|| at_of(row, "current_period_end").max(at), |left| at + left)
}

async fn charged_next(db: &Db, place: &Place, row: &Value, retry_days: &[Value]) -> Result<Option<i64>, Error> {
    if st(row, "status") == "paused" {
        return Ok(resume_at(db, place, row).await?.map(|on| ends_resumed(row, on.max(at_of(row, "paused_at")))));
    }
    due_of(db, place, row, retry_days).await
}

async fn due_of(db: &Db, place: &Place, row: &Value, retry_days: &[Value]) -> Result<Option<i64>, Error> {
    Ok(match st(row, "status").as_str() {
        "active" | "moving" => Some(at_of(row, "current_period_end")),
        "paused" => resume_at(db, place, row).await?,
        "past-due" if retry_days.is_empty() => None,
        "past-due" if !is_null(row, "next_try_at") => Some(at_of(row, "next_try_at")),
        "past-due" => {
            let after = usize::try_from(n(row, "retry_count")).ok().and_then(|i| retry_days.get(i));
            match (ms_of(get(row, "failed_at")), after) {
                (Some(failed), Some(after)) => Some(failed + num(after) * DAY_MS),
                _ => None,
            }
        }
        _ => None,
    })
}

async fn set_next_try(db: &Db, place: &Place, id: &str, at: Option<i64>) -> Result<(), Error> {
    db.query(
        "UPDATE payments.subscriptions SET next_try_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id, at.map(iso_ms)],
    )
    .await?;
    Ok(())
}

async fn keep_next_try(ctx: &Ctx, place: &Place, row: &Value, retry_days: &[Value], asked: bool) -> Result<Option<i64>, Error> {
    let db = db_of(ctx)?;
    let now = ctx.now();
    let mut due = due_of(db, place, row, retry_days).await?;
    if let Some(day) = due.filter(|_| st(row, "status") == "past-due" && is_null(row, "next_try_at")) {
        let at = if !asked && day <= now && now - day < TOLD_AHEAD_MS { now + DAY_MS } else { day };
        due = Some(at);
        set_next_try(db, place, &st(row, "id"), due).await?;
    }
    Ok(due)
}

pub(super) async fn look_at_past_due(ctx: &Ctx, place: &Place, were_off: bool) -> Result<(), Error> {
    if were_off {
        db_of(ctx)?
            .query(
                "UPDATE payments.subscriptions s
                    SET next_try_at = CASE WHEN p.retry_days[s.retry_count + 1] IS NOT NULL
                                           THEN greatest(s.failed_at + make_interval(days => p.retry_days[s.retry_count + 1]), $3::timestamptz + interval '1 day') END
                   FROM payments.settings p
                  WHERE p.sub_account_id = $1 AND p.account_id = $2 AND s.sub_account_id = $1 AND s.account_id = $2 AND s.status = 'past-due'
                    AND s.next_try_at <= $3::timestamptz AND (s.next_try_at > $3::timestamptz - interval '7 days' OR p.retry_days[s.retry_count + 1] IS NULL)",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), iso_ms(ctx.now())],
            )
            .await?;
    }
    db_of(ctx)?
        .query(
            "SELECT engine.schedule_event($3::text || s.id, 'payments.subscription.renewal-lost', 'subscription', s.id, jsonb_build_object('subscriptionId', s.id), now(), $5)
               FROM payments.subscriptions s
              WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.deleted_at IS NULL AND s.status = 'past-due' AND NOT s.retrying
                AND NOT EXISTS (SELECT 1 FROM engine.scheduled_event e WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.key = $4::text || s.id)
                AND NOT EXISTS (SELECT 1 FROM engine.restored_work w WHERE w.sub_account_id = $1 AND w.account_id = $2 AND w.row->>'key' IN ($3::text || s.id, $4::text || s.id))
              ORDER BY s.id",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), look_key(""), renew_key(""), LOOK_TOOL],
        )
        .await?;
    Ok(())
}

async fn wait_for_retries(ctx: &Ctx, place: &Place, row: &Value) -> Result<(), Error> {
    let id = st(row, "id");
    let now = ctx.now();
    if ms_of(get(row, "next_try_at")).is_some_and(|at| at <= now && now - at < TOLD_AHEAD_MS) {
        set_next_try(db_of(ctx)?, place, &id, None).await?;
    }
    look_again(ctx, &id, now + DAY_MS).await
}

pub(super) fn trial_runs(row: &Value, now: i64) -> bool {
    !stopped(row) && matches!(st(row, "status").as_str(), "active" | "moving") && at_of(row, "starts_at") > now
}

async fn keep_due(ctx: &Ctx, place: &Place, row: &Value) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let id = st(row, "id");
    if trial_runs(row, ctx.now()) {
        remind_trial_again(ctx, &id, at_of(row, "current_period_end")).await?;
    }
    if st(row, "status") != "cancelled" && ends_at_period_end(row) {
        return keep_renewal(ctx, &id, at_of(row, "current_period_end")).await;
    }
    let settings = settings_of(db, place, false).await?;
    let retry_days = arr(&settings, "retry_days");
    let due = keep_next_try(ctx, place, row, retry_days, false).await?;
    let past_due = st(row, "status") == "past-due";
    let trying = b(row, "retrying") && past_due;
    if past_due && !trying && retry_days.is_empty() {
        return wait_for_retries(ctx, place, row).await;
    }
    match if trying { Some(due.map_or(ctx.now(), |at| at.min(ctx.now()))) } else { due } {
        Some(at) if at <= ctx.now() && is_planned(ctx, &look_key(&id)).await? => Ok(()),
        Some(at) if past_due && !trying && ctx.now() - at >= TOLD_AHEAD_MS => look_again(ctx, &id, ctx.now()).await,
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

fn card_key(row: &Value, card_id: &str) -> String {
    format!("{}:card:{card_id}", renewal_key(row))
}

async fn due_key(db: &Db, place: &Place, row: &Value) -> Result<String, Error> {
    let moved = sql_one(
        db,
        "SELECT card_id FROM payments.card_links WHERE sub_account_id = $1 AND account_id = $2 AND subscription_id = $3 AND subscription_change = 'move' AND card_id = $4 LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(row, "id"), get(row, "payment_method_id")],
    )
    .await?;
    Ok(moved.map_or_else(|| renewal_key(row), |link| card_key(row, &st(&link, "card_id"))))
}

pub(super) async fn renewal_to_record(ctx: &Ctx, place: &Place, payment_account_id: &str, key: &str, charged_at: i64) -> Result<bool, Error> {
    let id = key.strip_prefix("renewal:").and_then(|rest| rest.split(':').next()).filter(|id| is_uuid(id));
    let Some(id) = id.filter(|_| !past_asking(ctx, charged_at)) else { return Ok(false) };
    let db = db_of(ctx)?;
    let Some(row) = subscription_row(db, place, id, false, None).await? else { return Ok(false) };
    Ok(!stopped(&row) && st(&row, "status") != "paused" && st(&row, "payment_account_id") == payment_account_id && due_key(db, place, &row).await? == key)
}

const ASK_AGAIN_MS: i64 = 60_000;
const CHECK_ASK_MS: i64 = 15 * 60_000;
const CHECK_WAIT_MS: i64 = 3 * 24 * 3_600_000;

fn past_asking(ctx: &Ctx, at: i64) -> bool {
    ctx.now() - at >= IDEMPOTENCY_WINDOW_MS
}

async fn pending_charge(db: &Db, place: &Place, subscription_id: &str) -> Result<Option<Value>, Error> {
    pending_payment(db, place, subscription_id, true).await
}

async fn pending_payment(db: &Db, place: &Place, subscription_id: &str, lock: bool) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        &format!(
            "SELECT * FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND subscription_id = $3 AND checkout_id IS NULL AND invoice_id IS NULL AND status = 'processing'
          AND (provider_payment_id IS NULL OR method IN ('card', 'apple-pay', 'google-pay')) AND provider_key IS NOT NULL AND deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1{}",
            if lock { " FOR UPDATE" } else { "" }
        ),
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
        let Some(price) = price_row(db, place, &row, &st(&row, "price_id")).await? else { return Ok(()) };
        let renewed = paid(ctx, place, &row, &price, None).await?;
        if let Some(card) = move_card(db, place, &renewed).await? {
            move_when_free(ctx, place, &renewed, &card, false).await?;
        }
        return Ok(());
    }
    if n(&row, "renewals") > 0 {
        return Ok(());
    }
    let first = sql_one(
        db,
        "SELECT id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND subscription_id = $3 AND invoice_id IS NULL AND deleted_at IS NULL ORDER BY created_at, id LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
    )
    .await?;
    if first.is_none_or(|f| s(&f, "id") != s(payment, "id")) {
        return Ok(());
    }
    match outcome {
        "succeeded" => subscription_created(ctx, place, &row_id).await,
        "failed" => never_paid(ctx, place, &row_id).await,
        _ => Ok(()),
    }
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
    match refund(ctx, deps, place, payment, left, Some("The subscription was cancelled before this payment went through."), false).await {
        Ok(_) => Ok(()),
        Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => {
            needs_attention(&format!("the provider refused its refund ({})", error.message));
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn ended_for_undo(row: &Value, now: i64, zone: &str) -> Option<String> {
    let end = at_of(row, "current_period_end");
    let on = date_of(end, zone).into_string();
    if st(row, "status") == "cancelled" {
        return Some(format!("The subscription has ended (its paid period ran to {on}), so it cannot be renewed again: start a new subscription instead."));
    }
    if b(row, "cancel_at_period_end") && end <= now {
        return Some(format!("The subscription's paid period ended on {on}, when it was set to end, so it cannot be renewed again: start a new subscription instead."));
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
        let db = db_of(ctx)?;
        let row = subscription_row(db, place, record_id, false, None).await?;
        let zone = place_zone(db, place).await?;
        match row.and_then(|r| ended_for_undo(&r, ctx.now(), &zone)) {
            Some(why) => Err(invalid("entryId", why).into()),
            None => Ok(()),
        }
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        for item in items {
            match subscription_row(db_of(ctx)?, place, &item.record_id, false, None).await? {
                Some(mut row) => {
                    let (was_paused, paused) = (item.was.as_ref().filter(|was| st(was, "status") == "paused"), st(&row, "status") == "paused");
                    if let Some(ran) = item.was.as_ref().filter(|was| paused && !matches!(st(was, "status").as_str(), "paused" | "cancelled")) {
                        let set = "paused_at = $4, keeps_days = true, current_period_end = $5, period_anchor = $6, starts_at = $7, paid_up = NULLIF($8::jsonb, 'null')";
                        let values = vec![iso_ms(ctx.now()).into(), s(ran, "current_period_end").into(), s(ran, "period_anchor").into(), s(ran, "starts_at").into(), stringify(get(ran, "paid_up")).into()];
                        row = change(ctx, place, &item.record_id, set, values, false).await?;
                    }
                    let took_time = |was: &&Value| ctx.now() - at_of(was, "paused_at") >= DAY_MS || at_of(&row, "current_period_end") <= ctx.now();
                    match was_paused.filter(|_| !paused && st(&row, "status") != "past-due").filter(took_time) {
                        Some(was) => {
                            let mut held = row.clone();
                            held["paused_at"] = get(was, "paused_at").clone();
                            held["keeps_days"] = get(was, "keeps_days").clone();
                            resume(ctx, place, &held).await?;
                        }
                        None => {
                            keep_due(ctx, place, &row).await?;
                            if was_paused.is_some() != paused {
                                tell_pause(ctx, &row, paused);
                            }
                        }
                    }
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

fn tell_pause(ctx: &Ctx, row: &Value, paused: bool) {
    let id = st(row, "id");
    let event = if paused { "payments.subscription.paused" } else { "payments.subscription.resumed" };
    record_event(ctx, event, None, "subscription", &id, json!({ "subscriptionId": id, "contactId": get(row, "contact_id") }));
}

async fn resume(ctx: &Ctx, place: &Place, row: &Value) -> Result<Value, Error> {
    let at = resume_at(db_of(ctx)?, place, row).await?.unwrap_or(i64::MAX).min(ctx.now()).max(at_of(row, "paused_at"));
    resume_from(ctx, place, row, at).await
}

async fn resume_from(ctx: &Ctx, place: &Place, row: &Value, at: i64) -> Result<Value, Error> {
    let id = st(row, "id");
    let end = at_of(row, "current_period_end");
    let next = ends_resumed(row, at);
    let mut set = "status = CASE WHEN move_token IS NULL THEN 'active' ELSE 'moving' END, resumes_on = NULL, paused_at = NULL, keeps_days = false, current_period_end = $4".to_owned();
    let mut values = vec![Param::from(iso_ms(next))];
    if next != end {
        let anchor = if next - end < DAY_MS { anchor_of(row) + next - end } else { next };
        set.push_str(", period_anchor = $5");
        values.push(Param::from(iso_ms(anchor)));
        if n(row, "renewals") == 0 && !is_null(row, "starts_at") {
            set.push_str(", starts_at = $4");
            if next > at && !is_null(row, "checkout_id") {
                remind_trial_at(ctx, &id, next).await?;
            }
        }
        let mut paid_up = get(row, "paid_up").clone();
        if ms_of(get(&paid_up, "periodEnd")) == Some(end) {
            paid_up["periodEnd"] = json!(iso_ms(next));
            set.push_str(", paid_up = $6::jsonb");
            values.push(Param::from(stringify(&paid_up)));
        }
    }
    let going = change(ctx, place, &id, &set, values, false).await?;
    tell_pause(ctx, &going, false);
    Ok(going)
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

fn trash_key(id: &str) -> String {
    format!("subscription-in-trash:{id}")
}

async fn paid(ctx: &Ctx, place: &Place, row: &Value, price: &Value, basis: Option<&TaxBasis>) -> Result<Value, Error> {
    let now = ctx.now();
    let owed = period_end_after(anchor_of(row), &cycle_of(price), at_of(row, "current_period_end"), false);
    let status = st(row, "status");
    let late = owed <= now && status != "paused";
    let next = if late { period_after(now, s(price, "interval").as_deref(), opt_i64(price, "every")) } else { owed };
    let kept_basis = match basis {
        None => Param::Null,
        Some(basis) => Param::from(stringify(&serde_json::to_value(basis)?)),
    };
    let id = st(row, "id");
    let last = opt_i64(price, "payments").is_some_and(|payments| payments_made(row) + 1 >= payments);
    let changed = change(
        ctx,
        place,
        &id,
        "status = CASE WHEN $7 THEN 'cancelled' WHEN status IN ('moving', 'paused') THEN status ELSE 'active' END, current_period_end = $4, renewals = renewals + 1, retry_count = 0, failed_at = NULL, retrying = false, tax_basis = coalesce($5::jsonb, tax_basis), period_anchor = coalesce($6::timestamptz, period_anchor)",
        vec![Param::from(iso_ms(next)), kept_basis, if late { Param::from(iso_ms(now)) } else { Param::Null }, Param::from(last)],
        false,
    )
    .await?;
    record_event(ctx, SUBSCRIPTION_RENEWED, None, "subscription", &id, json!({ "subscriptionId": id, "contactId": get(row, "contact_id"), "periodEnd": iso_ms(next) }));
    if !get(row, "failed_at").is_null() || b(row, "retrying") {
        record_event(
            ctx,
            "payments.subscription.recovered",
            None,
            "subscription",
            &id,
            json!({ "subscriptionId": id, "contactId": get(row, "contact_id"), "attentionResolved": [failed_key(&id), trash_key(&id)] }),
        );
    } else if !is_null(row, "notice_message_id") {
        renews_again(ctx, row);
    }
    if last {
        completed(ctx, &changed);
    }
    Ok(changed)
}

fn completed(ctx: &Ctx, row: &Value) {
    let id = st(row, "id");
    record_event(
        ctx,
        "payments.subscription.completed",
        None,
        "subscription",
        &id,
        json!({ "subscriptionId": id, "contactId": get(row, "contact_id"), "attentionResolved": moving_key(&id) }),
    );
}

fn full_amount(row: &Value, quantity: i64, price: &Value) -> Result<i64, ToolError> {
    let unit = if s(price, "id") == s(row, "price_id") && !is_null(row, "unit_amount_micros") { n(row, "unit_amount_micros") } else { n(price, "amount_micros") };
    times((unit, st(price, "currency").as_str()), quantity as f64, "quantity")
}

async fn period_refunded(db: &Db, place: &Place, id: &str) -> Result<bool, Error> {
    let last = sql_one(
        db,
        "SELECT refunded_micros >= amount_micros AS refunded FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND subscription_id = $3 AND invoice_id IS NULL AND status = 'succeeded' AND deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    Ok(last.is_some_and(|p| b(&p, "refunded")))
}

fn at_length(micros: i64, to: i64, from: i64) -> i64 {
    if from <= 0 {
        return micros;
    }
    let (whole, from) = (i128::from(micros) * i128::from(to), i128::from(from));
    i64::try_from((whole + from - 1) / from).unwrap_or(i64::MAX)
}

async fn charge_amount(ctx: &Ctx, place: &Place, row: &Value, quantity: i64, price: &Value, count: i64) -> Result<i64, Error> {
    let currency = st(price, "currency");
    let full = full_amount(row, quantity, price)?;
    let Some(code) = s(row, "coupon_code") else { return Ok(full) };
    let coupon = sql_one(
        db_of(ctx)?,
        "SELECT * FROM payments.coupons WHERE sub_account_id = $1 AND account_id = $2 AND upper(code) = upper($3) AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), code.as_str()],
    )
    .await?;
    let nth = count - n(row, "coupon_from");
    let Some(coupon) = coupon.filter(|c| coupon_fits(c, &currency) && nth >= 0 && coupon_payments(c).is_none_or(|covered| nth < covered)) else { return Ok(full) };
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

pub(super) struct Due {
    listed: i64,
    coupon: Option<String>,
    tax: LineTax,
    pub(super) total: i64,
    basis: TaxBasis,
    tax_missing: bool,
}

async fn charge_due(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, price: &Value, count: i64) -> Result<Due, Error> {
    let db = db_of(ctx)?;
    let currency = st(price, "currency");
    let full = full_amount(row, n(row, "quantity"), price)?;
    let listed = charge_amount(ctx, place, row, n(row, "quantity"), price, count).await?;
    let account_id = st(row, "payment_account_id");
    let book = tax_book(db, place, TaxBookOptions { deps: Some(deps), payment_account_id: Some(&account_id), ..TaxBookOptions::default() }).await?;
    let basis = charge_basis(db, place, &book, row, &st(price, "product_id"), &currency).await?;
    let tax = basis_tax(&basis, listed, &currency)?;
    let total = with_tax(listed, tax.amount_micros, tax.inclusive, &currency, "quantity")?;
    let coupon = s(row, "coupon_code").filter(|_| full > listed);
    let tax_missing = book.automatic.as_ref().is_some_and(|auto| auto.unanswered());
    Ok(Due { listed, coupon, tax, total, basis, tax_missing })
}

fn charge_out(due: &Due, at: Option<i64>, currency: &str) -> Value {
    let Some(at) = at else { return Value::Null };
    json!({
        "at": iso_ms(at),
        "listed": { "amountMicros": due.listed, "currency": currency },
        "couponCode": due.coupon,
        "tax": { "amountMicros": due.tax.amount_micros, "currency": currency },
        "total": { "amountMicros": due.total, "currency": currency },
        "taxMissing": due.tax_missing.then_some(if due.tax.inclusive { "included" } else { "on-top" }),
    })
}

async fn offer_access(ctx: &Ctx, row: &Value, price: &Value, at: i64, also: Option<&str>) -> Result<Value, Error> {
    let mut asked = json!({ "subscriptionId": get(row, "id"), "productId": get(price, "product_id"), "at": iso_ms(at) });
    if let Some(also) = also {
        asked[also] = json!(true);
    }
    match ctx.tools().call(OFFER_ACCESS, asked).await?.into_result() {
        Ok(access) => Ok(access),
        Err(error) if matches!(error.code, ErrorCode::UnknownTool | ErrorCode::Forbidden | ErrorCode::NotFound) => Ok(Value::Null),
        Err(error) => Err(error.into()),
    }
}

fn is_over(access: &Value) -> bool {
    !get(access, "over").is_null()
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
        let Some(found) = provider_word(&provider, &account, &out).await.ok().flatten() else { return Ok(Some(out)) };
        let (status, reason) = match &found {
            FoundCharge::Succeeded { .. } => ("succeeded", None),
            FoundCharge::Failed { reason, .. } => ("failed", Some(reason.as_str())),
            _ => ("processing", None),
        };
        held = settle_charge(ctx, place, &as_taken(&out, took(&found)), Some(found.id()), status, reason).await?;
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
        AND token = $4 AND card_id IS NOT NULL AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(row, "id"), get(row, "move_token")],
    )
    .await?;
    Ok(link.map(|l| MoveCard { card_id: st(&l, "card_id"), payment_account_id: st(&l, "payment_account_id") }))
}

async fn move_when_free(ctx: &Ctx, place: &Place, row: &Value, card: &MoveCard, declined: bool) -> Result<Option<Value>, Error> {
    let db = db_of(ctx)?;
    if stopped(row) || pending_charge(db, place, &st(row, "id")).await?.is_some() || (b(row, "retrying") && !declined) {
        return Ok(None);
    }
    let id = st(row, "id");
    let moved = change(
        ctx,
        place,
        &id,
        "status = CASE WHEN status = 'paused' THEN status ELSE 'active' END, retry_count = CASE WHEN status = 'paused' THEN retry_count ELSE 0 END,
         failed_at = CASE WHEN status = 'paused' THEN failed_at END, retrying = false, payment_account_id = $4, payment_method_id = $5, move_token = NULL",
        vec![Param::from(card.payment_account_id.as_str()), Param::from(card.card_id.as_str())],
        true,
    )
    .await?;
    if is_planned(ctx, &look_key(&id)).await? {
        look_again(ctx, &id, ctx.now()).await?;
    }
    record_event(
        ctx,
        "payments.subscription.moved",
        None,
        "subscription",
        &id,
        json!({ "subscriptionId": id, "contactId": get(row, "contact_id"), "movedToId": id, "attentionResolved": [moving_key(&id), failed_key(&id), trash_key(&id)] }),
    );
    Ok(Some(moved))
}

async fn bought_with(db: &Db, place: &Place, row: &Value, lock: bool) -> Result<Vec<Value>, Error> {
    let Some(checkout_id) = s(row, "checkout_id") else { return Ok(Vec::new()) };
    sql_rows(
        db,
        &format!(
            "SELECT * FROM payments.subscriptions WHERE sub_account_id = $1 AND account_id = $2 AND checkout_id = $3 AND id <> $4 AND deleted_at IS NULL
          AND status <> 'cancelled' AND payment_method_id IS NULL AND contact_id = $5 AND payment_account_id = $6 ORDER BY id{}",
            if lock { " FOR UPDATE" } else { "" }
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id.as_str(), st(row, "id"), get(row, "contact_id"), get(row, "payment_account_id")],
    )
    .await
}

pub(super) async fn charged_at_once(ctx: &Ctx, deps: &Deps, place: &Place, link: &Value) -> Result<Option<Value>, Error> {
    let db = db_of(ctx)?;
    let Some(id) = s(link, "subscription_id") else { return Ok(None) };
    let Some(row) = subscription_row(db, place, &id, false, None).await? else { return Ok(None) };
    let moves = st(link, "subscription_change") == "move";
    if (!moves && st(link, "payment_account_id") != st(&row, "payment_account_id")) || crate::common::plan_ended(db, place).await? {
        return Ok(None);
    }
    if moves && ctx.now() - at_of(&row, "current_period_end") >= TOLD_AHEAD_MS {
        return Ok(None);
    }
    let others = if moves { Vec::new() } else { bought_with(db, place, &row, false).await? };
    let (mut total, mut currency) = (0, String::new());
    let owes = |sub: &Value| if moves { st(sub, "status") != "paused" && at_of(sub, "current_period_end") <= ctx.now() } else { st(sub, "status") == "past-due" };
    for sub in std::iter::once(&row).chain(&others).filter(|sub| owes(sub) && !stopped(sub) && !b(sub, "retrying")) {
        if pending_payment(db, place, &st(sub, "id"), false).await?.is_some() {
            continue;
        }
        let mut sub = sub.clone();
        if moves {
            sub["status"] = json!("active");
            sub["payment_account_id"] = get(link, "payment_account_id").clone();
        }
        let Some((price, due)) = coming_charge(ctx, deps, place, &sub).await? else { continue };
        if !offer_access(ctx, &sub, &price, ctx.now(), None).await.is_ok_and(|access| is_over(&access)) {
            total += due.total.max(0);
            currency = st(&price, "currency");
        }
    }
    Ok((total > 0).then(|| json!({ "amountMicros": total, "currency": currency })))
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
    if st(link, "paymentAccountId") != st(&row, "payment_account_id") {
        return Ok(());
    }
    let others = bought_with(db, place, &row, true).await?;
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
        saved_card: Some(card.clone()),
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
    if st(row, "status") != "past-due" || try_out(db, place, row).await? || crate::common::plan_ended(db, place).await? {
        return Ok(());
    }
    let price = price_row(db, place, row, &st(row, "price_id")).await?;
    let card = any_card(db, place, card_id).await?;
    let account = account_of(db, &ctx.tenant, &st(row, "payment_account_id"), false).await?;
    let (Some(price), Some(card), Some(account)) = (price, card, account) else { return Ok(()) };
    if !can_take_payments(&account) {
        return Ok(());
    }
    if is_over(&offer_access(ctx, &changed, &price, ctx.now(), None).await?) {
        return keep_renewal(ctx, &st(row, "id"), ctx.now()).await;
    }
    let due = charge_due(ctx, deps, place, &changed, &price, next_charge(&changed)).await?;
    let tried = async {
        if due.total > 0 {
            let input = ChargeInput {
                idempotency_key: Some(card_key(&changed, card_id)),
                anew: true,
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
        Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput && error.reason.as_deref() != Some(REFUND_WAITS) => return Ok(()),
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
    let prices: Vec<Value> = prices.into_iter().map(|p| sold_at(row, p)).collect();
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
            "unit_amount_micros = CASE WHEN price_id = $4 THEN unit_amount_micros END, terms = CASE WHEN price_id = $4 THEN terms END, price_id = $4, quantity = $5, {set}{}",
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
        never_paid(ctx, place, &st(sub, "id")).await?;
    }
    Ok(())
}

pub const SUBSCRIPTION_CREATED: &str = "payments.subscription.created";
pub const SUBSCRIPTION_RENEWED: &str = "payments.subscription.renewed";
const SUBSCRIPTION_SWITCHED: &str = "payments.subscription.switched";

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
    never_paid(ctx, place, &st(&row, "id")).await
}

async fn never_paid(ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
    let after = change(ctx, place, id, "status = 'cancelled', cancel_at_period_end = false, retrying = false", Vec::new(), false).await?;
    over(ctx, "payments.subscription.cancelled", &after, Map::new());
    Ok(())
}

fn over(ctx: &Ctx, type_: &str, row: &Value, more: Map<String, Value>) {
    let id = st(row, "id");
    let mut data = Map::from_iter([("subscriptionId".to_owned(), json!(id)), ("contactId".to_owned(), get(row, "contact_id").clone()), ("attentionResolved".to_owned(), json!(trash_key(&id)))]);
    data.extend(more);
    record_event(ctx, type_, None, "subscription", &id, Value::Object(data));
}

async fn ended_news(ctx: &Ctx, place: &Place, row: &Value, last: i64) -> Result<Map<String, Value>, Error> {
    let db = db_of(ctx)?;
    let name = product_name(db, place, row).await?.unwrap_or_else(|| "their subscription".to_owned());
    let last_day = long_day("en", &place_today(db, place, last).await?, place_country(db, place).await?.as_deref());
    Ok(Map::from_iter([("attention".to_owned(), contact_news(MODULE, &st(row, "contact_id"), format!("{{about}} ended {name}"), format!("Last day {last_day}"), None))]))
}

pub(super) async fn product_name(db: &Db, place: &Place, row: &Value) -> Result<Option<String>, Error> {
    let product = sql_one(
        db,
        "SELECT pr.name FROM payments.prices p JOIN payments.products pr ON pr.sub_account_id = p.sub_account_id AND pr.account_id = p.account_id AND pr.id = p.product_id
          WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), get(row, "price_id")],
    )
    .await?;
    Ok(product.and_then(|p| s(&p, "name")))
}

fn charge_schema() -> z::Schema {
    z::object([("at", instant()), ("listed", money_schema()), ("couponCode", z::string().nullable().describe("The coupon that lowers this charge.")), ("tax", money_schema()), ("total", money_schema()), ("taxMissing", z::enumeration(&["on-top", "included"]).nullable().describe("Where the payment provider works tax out and gave no answer: how the tax goes with the price. null: the tax is known."))]).nullable()
}

fn subscription_read() -> z::Schema {
    subscription().extend([
        ("orderId", id().nullable().describe("The order that started it.")),
        ("productId", id().nullable()),
        ("productName", z::string().nullable()),
        ("unitAmount", money_schema().nullable()),
        ("recurring", recurring().nullable()),
        ("paymentsMade", payments_made_schema()),
        ("card", saved_card().nullable()),
        ("nextCharge", charge_schema().describe("While paused: the first charge once it resumes on its planned day; null with no day planned.")),
        ("resumeCharge", charge_schema().describe("While paused: the first charge if it resumes now.")),
        ("accessOver", z::boolean().describe("The Offer it pays for closes or was deleted, or the holder's access to it ended, before the next charge: the subscription ends then instead of charging.")),
        ("opensAccess", z::boolean().describe("While it runs or is paused: it pays for an Offer its holder has, whose courses, community and the rest a pause closes.")),
        ("bookedClasses", z::array(instant()).describe("When the classes to come start that are booked with its visits. A pause cancels none of them.")),
        ("payments", z::array(payment())),
        ("invoices", z::array(invoice())),
    ])
}

struct Start {
    price: Value,
    card: Value,
    account: Value,
    starts: Option<i64>,
    coupon: Option<Value>,
    draft: Value,
    due: Due,
}

fn first_charge_at(on: &str, zone: &str) -> Option<i64> {
    let utc = madops_base::js::date_parse(&format!("{on}T00:00:00Z"))?;
    let local = start_of_day(on, zone);
    Some(if local > utc { local + 3_600_000 } else { utc })
}

async fn start_of(ctx: &Ctx, deps: &Deps, place: &Place, zone: &str, input: &Value, lock: bool) -> Result<Start, Error> {
    let db = db_of(ctx)?;
    let contact_id = st(input, "contactId");
    let price = recurring_price(ctx, place, &st(input, "priceId"), lock).await?;
    let sold = json!({ "priceId": get(&price, "id") });
    if !arr(&offer_terms(ctx, std::iter::once(&sold), false, None).await?, "unsold").is_empty() {
        return Err(invalid("priceId", "That is not a recurring price in the catalogue.").into());
    }
    let card = live_card(db, place, &st(input, "paymentMethodId")).await?;
    let Some(card) = card.filter(|c| s(c, "contact_id").as_deref() == Some(contact_id.as_str()) && get(c, "removed_at").is_null()) else {
        return Err(invalid("paymentMethodId", "That is not this Contact's saved card.").into());
    };
    free_to_charge(db, &card).await?;
    let account = account_of(db, &ctx.tenant, &st(&card, "payment_account_id"), false).await?;
    let Some(account) = account.filter(can_take_payments) else { return Err(invalid("paymentMethodId", "The Payment account holding that card cannot take payments.").into()) };
    let coupon = usable_coupon(ctx, place, s(input, "couponCode").as_deref(), lock, &contact_id, &price).await?;
    let starts_on = s(input, "startsOn");
    if let Some(on) = starts_on.as_deref().filter(|on| *on <= &*date_of(ctx.now(), zone)) {
        return Err(invalid("startsOn", format!("The bill start date {on} is not after today; leave it out to start now.")).into());
    }
    let starts = starts_on.as_deref().and_then(|on| first_charge_at(on, zone));
    let account_id = st(&account, "id");
    let book = tax_book(db, place, TaxBookOptions { deps: Some(deps), payment_account_id: Some(&account_id), ..TaxBookOptions::default() }).await?;
    let basis = start_basis(db, place, &book, Some(&contact_id), &st(&price, "product_id"), &st(&price, "currency"), None).await?;
    let draft = json!({
        "contact_id": contact_id,
        "checkout_id": null,
        "tax_basis": serde_json::to_value(&basis)?,
        "quantity": get(input, "quantity"),
        "coupon_code": coupon.as_ref().and_then(|c| s(c, "code")),
        "coupon_from": 0,
        "payment_account_id": account_id,
        "price_id": get(&price, "id"),
    });
    let due = charge_due(ctx, deps, place, &draft, &price, 0).await?;
    Ok(Start { price, card, account, starts, coupon, draft, due })
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    visible_contact_or_missing(&ctx, &place, &st(&input, "contactId"), "contact", false).await?;
    let zone = place_zone(db_of(&ctx)?, &place).await?;
    let mut charges = Vec::new();
    for item in arr(&input, "items") {
        let mut asked = input.clone();
        asked["priceId"] = get(item, "priceId").clone();
        asked["quantity"] = get(item, "quantity").clone();
        let Start { price, due, .. } = start_of(&ctx, &deps, &place, &zone, &asked, false).await?;
        let c = st(&price, "currency");
        charges.push(json!({ "listed": money(due.listed, &c), "tax": money(due.tax.amount_micros, &c), "total": money(due.total, &c) }));
    }
    Ok(json!({ "charges": charges }))
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let contact_id = st(&input, "contactId");
    take_referenced(&ctx, &place, &[Some(contact_id.clone())], &[]).await?;
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let Start { price, card, account, starts, coupon, draft, due } = start_of(&ctx, &deps, &place, &place_zone(db, &place).await?, &input, true).await?;
    let currency = st(&price, "currency");
    if let Some(confirm) = input.get("confirmTotal").filter(|c| !c.is_null() && starts.is_none())
        && (st(confirm, "currency") != currency || n(confirm, "amountMicros") != due.total)
    {
        return Err(invalid("confirmTotal", format!("The first charge is now {}. Confirm the new amount.", format(due.total, &currency))).into());
    }
    let id = madops_base::ids::new_id();
    let coupon_code = redeem_for(&ctx, &place, coupon.as_ref(), &contact_id, &price, &id).await?;
    let anchor = starts.unwrap_or_else(|| ctx.now());
    let period_end = starts.unwrap_or_else(|| period_end_after(anchor, &cycle_of(&price), anchor, false));
    let account_id = st(&account, "id");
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
            coupon_code,
            stringify(get(&draft, "tax_basis")),
            i64::from(starts.is_some()),
            starts.map(iso_ms)
        ],
    )
    .await?;
    keep_renewal(&ctx, &id, period_end).await?;
    log_place(&ctx, "subscription", &place, &id, None).await?;
    let payment = if due.total > 0 && starts.is_none() {
        let asked = ChargeInput {
            amount_micros: due.total,
            tax_micros: due.tax.amount_micros,
            currency: currency.clone(),
            method: "card".into(),
            saved_card: Some(card.clone()),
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
    if payment.as_ref().is_none_or(|p| st(p, "status") == "succeeded") {
        subscription_created(&ctx, &place, &id).await?;
    }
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
    .await?
    .map(|price| sold_at(&row, price));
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
    let renews = (status == "active" || status == "past-due" || status == "paused") && !b(&row, "cancel_at_period_end");
    let settings = settings_of(db, &place, false).await?;
    let paused = status == "paused";
    let at = charged_next(db, &place, &row, arr(&settings, "retry_days")).await?;
    let resumed = paused.then(|| ends_resumed(&row, ctx.now()));
    let scheduled = match s(&row, "scheduled_price_id").filter(|_| status != "past-due") {
        None => None,
        Some(scheduled) => price_row(db, &place, &row, &scheduled).await?,
    };
    let access = match scheduled.as_ref().or(price.as_ref()) {
        Some(price) if renews => offer_access(&ctx, &row, price, resumed.or(at).unwrap_or_else(|| ctx.now()), Some("booked")).await?,
        _ => Value::Null,
    };
    let over = is_over(&access);
    let over_then = match (scheduled.as_ref().or(price.as_ref()), at) {
        (Some(price), Some(at)) if paused && renews => is_over(&offer_access(&ctx, &row, price, at, None).await?),
        _ => over,
    };
    let due = match &price {
        Some(price) if renews && !(over && over_then) => {
            let mut next = row.clone();
            if scheduled.is_some() && !is_null(&row, "scheduled_quantity") {
                next["quantity"] = get(&row, "scheduled_quantity").clone();
            }
            charge_due(&ctx, &deps, &place, &next, scheduled.as_ref().unwrap_or(price), next_charge(&row)).await.ok()
        }
        _ => None,
    };
    let c = price.as_ref().map_or_else(|| "USD".to_owned(), |p| st(p, "currency"));
    let links = page_links(&deps, &place).await?;
    let today = place_today(db, &place, ctx.now()).await?;
    let order = starting_orders(db, &place, std::slice::from_ref(&row_id)).await?.remove(&row_id);
    let mut out = crate::util::object(subscription_out(&row));
    out.insert("orderId".into(), order.unwrap_or(Value::Null));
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
        price.as_ref().map_or(Value::Null, recurring_of),
    );
    out.insert("paymentsMade".into(), json!(price.as_ref().and_then(|p| opt_i64(p, "payments")).map(|_| payments_made(&row))));
    out.insert("card".into(), card.as_ref().map_or(Value::Null, card_out));
    let charge = |at: Option<i64>| due.as_ref().map_or(Value::Null, |due| charge_out(due, at, &c));
    out.insert("nextCharge".into(), charge(at.filter(|_| !over_then)));
    out.insert("resumeCharge".into(), charge(resumed.filter(|_| !over)));
    if paused && out["scheduledChange"].is_object() {
        out["scheduledChange"]["at"] = at.map_or(Value::Null, |at| json!(iso_ms(at)));
    }
    out.insert("accessOver".into(), json!(over && !paused));
    out.insert("opensAccess".into(), json!(b(&access, "opens")));
    out.insert("bookedClasses".into(), json!(arr(&access, "booked")));
    out.insert("payments".into(), Value::Array(payments.iter().map(payment_out).collect()));
    out.insert("invoices".into(), Value::Array(invoices.iter().map(|i| invoice_out(&links, i, &today)).collect()));
    Ok(Value::Object(out))
}

async fn prices_of_change(ctx: &Ctx, place: &Place, row: &Value, input: &Value, lock: bool) -> Result<(Value, Value, i64), Error> {
    let old_price = price_row(db_of(ctx)?, place, row, &st(row, "price_id")).await?;
    let new_price = match s(input, "priceId").filter(|p| !p.is_empty()) {
        Some(price_id) => Some(sold_at(row, recurring_price(ctx, place, &price_id, lock).await?)),
        None => old_price.clone(),
    };
    let (Some(old_price), Some(new_price)) = (old_price, new_price) else { return Err(not_found().into()) };
    let (currency, old_currency) = (st(&new_price, "currency"), st(&old_price, "currency"));
    if currency != old_currency {
        return Err(invalid("priceId", format!("This subscription is in {old_currency}, and that price is in {currency}: cancel it and start a new one at that price instead.")).into());
    }
    let quantity = opt_i64(input, "quantity").unwrap_or_else(|| n(row, "quantity"));
    let same_price = s(&new_price, "id") == s(row, "price_id") && quantity == n(row, "quantity");
    if !same_price && !(is_null(&old_price, "payments") && is_null(&new_price, "payments")) {
        return Err(invalid("priceId", "A payment plan keeps its price and its number of payments: cancel this one and start another instead.").into());
    }
    Ok((old_price, new_price, quantity))
}

struct Switch {
    same_cycle: bool,
    unbilled: bool,
    paid_level: Option<Value>,
    charge: Option<(i64, LineTax, i64)>,
}

async fn switch_of(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, old_price: &Value, new_price: &Value, quantity: i64) -> Result<Switch, Error> {
    let db = db_of(ctx)?;
    let now = ctx.now();
    let currency = st(new_price, "currency");
    let end = at_of(row, "current_period_end");
    let same_cycle = get(old_price, "interval") == get(new_price, "interval") && opt_i64(old_price, "every").unwrap_or(1) == opt_i64(new_price, "every").unwrap_or(1);
    let unbilled = n(row, "renewals") == 0 && !is_null(row, "starts_at");
    let nothing = Switch { same_cycle, unbilled, paid_level: None, charge: None };
    if unbilled {
        return Ok(nothing);
    }
    let renewals = n(row, "renewals");
    let before = charge_amount(ctx, place, row, n(row, "quantity"), old_price, renewals).await?;
    let after = charge_amount(ctx, place, row, quantity, new_price, renewals).await?;
    let old_length = end - period_start(anchor_of(row), &cycle_of(old_price), end);
    let new_length = if same_cycle { old_length } else { end - period_start(end, &cycle_of(new_price), end) };
    let left = 0.max(old_length.min(if st(row, "status") == "paused" { ends_resumed(row, now) } else { end } - now));
    let paid_up_row = get(row, "paid_up");
    let paid_up = if paid_up_row.is_object() && ms_of(get(paid_up_row, "periodEnd")) == Some(end) { before.max(n(paid_up_row, "amountMicros")) } else { before };
    let amount = if same_cycle {
        share(0.max(after - paid_up), left, old_length, &currency)?
    } else {
        0.max(share(after, left, new_length, &currency)? - share(paid_up, left, old_length, &currency)?)
    };
    let paid_here = if same_cycle { paid_up } else { at_length(paid_up, new_length, old_length) };
    let level = |amount_micros: i64| Some(json!({ "periodEnd": iso_ms(end), "amountMicros": amount_micros }));
    if amount <= 0 {
        let paid_level = if period_refunded(db, place, &st(row, "id")).await? { None } else { level(paid_here) };
        return Ok(Switch { paid_level, ..nothing });
    }
    let account_id = st(row, "payment_account_id");
    let book = tax_book(db, place, TaxBookOptions { deps: Some(deps), payment_account_id: Some(&account_id), ..TaxBookOptions::default() }).await?;
    let tax = basis_tax(&charge_basis(db, place, &book, row, &st(new_price, "product_id"), &currency).await?, amount, &currency)?;
    let total = with_tax(amount, tax.amount_micros, tax.inclusive, &currency, "amount")?;
    Ok(Switch { paid_level: level(after.max(paid_here)), charge: Some((amount, tax, total)), ..nothing })
}

async fn preview_change(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = subscription_row(db, &place, &st(&input, "id"), false, None).await?.ok_or_else(not_found)?;
    visible_contact_or_missing(&ctx, &place, &st(&row, "contact_id"), "contact", true).await?;
    require_running(&row)?;
    let (old_price, new_price, quantity) = prices_of_change(&ctx, &place, &row, &input, false).await?;
    let currency = st(&new_price, "currency");
    let money = |micros: i64| json!({ "amountMicros": micros, "currency": currency });
    let waits = s(&input, "at").as_deref() == Some("period-end");
    let charge = if waits { None } else { switch_of(&ctx, &deps, &place, &row, &old_price, &new_price, quantity).await?.charge };
    let same = s(&new_price, "id") == s(&row, "price_id") && quantity == n(&row, "quantity");
    let kept = if waits { st(&row, "status") == "past-due" } else { same };
    let (price, due) = if kept {
        coming_charge(&ctx, &deps, &place, &row).await?.ok_or_else(not_found)?
    } else {
        let mut next = row.clone();
        next["quantity"] = json!(quantity);
        let due = charge_due(&ctx, &deps, &place, &next, &new_price, next_charge(&row)).await?;
        (new_price, due)
    };
    let settings = settings_of(db, &place, false).await?;
    let at = charged_next(db, &place, &row, arr(&settings, "retry_days")).await?;
    let ends = is_over(&offer_access(&ctx, &row, &price, at.unwrap_or_else(|| ctx.now()), None).await?);
    Ok(json!({
        "now": { "tax": money(charge.as_ref().map_or(0, |(_, tax, _)| tax.amount_micros)), "total": money(charge.as_ref().map_or(0, |(_, _, total)| *total)) },
        "next": if ends { Value::Null } else { charge_out(&due, at, &currency) },
    }))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = visible_subscription(&ctx, &place, &st(&input, "id"), None).await?;
    let row_id = st(&row, "id");
    require_running(&row)?;
    let (old_price, new_price, quantity) = prices_of_change(&ctx, &place, &row, &input, true).await?;
    let currency = st(&new_price, "currency");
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
            if same {
                row_coupon.clone()
            } else {
                let contact_id = st(&row, "contact_id");
                let coupon = usable_coupon(&ctx, &place, Some(given), true, &contact_id, &new_price).await?;
                redeem_for(&ctx, &place, coupon.as_ref(), &contact_id, &new_price, &row_id).await?
            }
        }
    };
    let coupon_from = if coupon.is_some() && coupon != row_coupon { n(&row, "renewals") + 1 } else { n(&row, "coupon_from") };
    let new_price_id = st(&new_price, "id");
    let same_price = s(&new_price, "id") == s(&row, "price_id") && quantity == n(&row, "quantity");
    if s(&input, "at").as_deref() == Some("period-end") {
        let scheduled: (Option<String>, Option<i64>) = if same_price { (None, None) } else { (Some(new_price_id.clone()), Some(quantity)) };
        let was = get(get(&row, "terms"), "plannedBy");
        let hers = is_null(&row, "scheduled_price_id") || get(&row, "scheduled_price_id") == get(&row, "price_id");
        let planned_by = match (ctx.tenant.principal.kind == PrincipalKind::Member, hers) {
            (false, _) => json!("business"),
            (true, true) => json!("member"),
            (true, false) => was.clone(),
        };
        if new_price_id == st(&row, "price_id") && !hers && planned_by == "business" && ctx.tenant.principal.kind == PrincipalKind::Member {
            return Err(invalid("id", "Only the business can call this change off.").into());
        }
        if scheduled.0 == s(&row, "scheduled_price_id") && scheduled.1 == opt_i64(&row, "scheduled_quantity") && coupon == row_coupon && (scheduled.0.is_none() || planned_by == *was) {
            return Ok(kept(&ctx, json!({ "subscription": subscription_out(&row), "proration": null })));
        }
        let changed = change(
            &ctx,
            &place,
            &row_id,
            &format!("terms = coalesce(terms, '{{}}') || $8::jsonb, scheduled_price_id = $4, scheduled_quantity = $5, {COUPON_SET}"),
            vec![Param::from(scheduled.0), Param::from(scheduled.1), Param::from(coupon.clone()), Param::from(coupon_from), Param::from(stringify(&json!({ "plannedBy": planned_by })))],
            false,
        )
        .await?;
        return Ok(json!({ "subscription": subscription_out(&changed), "proration": null }));
    }
    if same_price && coupon == row_coupon {
        return Ok(kept(&ctx, json!({ "subscription": subscription_out(&row), "proration": null })));
    }
    let mut proration = Value::Null;
    let now = ctx.now();
    let Switch { same_cycle, unbilled, paid_level, charge } = switch_of(&ctx, &deps, &place, &row, &old_price, &new_price, quantity).await?;
    if let Some((amount, tax, total)) = charge {
        let account_id = st(&row, "payment_account_id");
        let account = account_of(db, &ctx.tenant, &account_id, false).await?;
        let settings = settings_of(db, &place, false).await?;
        let issued_on = place_today(db, &place, now).await?;
        let mut line = json!({
            "id": madops_base::ids::new_id(),
            "kind": "item",
            "productId": get(&new_price, "product_id"),
            "priceId": get(&new_price, "id"),
            "variantId": null,
            "description": words(place_language(db, &place).await?, "server.line.difference", &[]),
            "quantity": 1,
            "unitMicros": amount,
            "discountMicros": null,
            "taxMicros": tax.amount_micros,
            "totalMicros": total,
            "optional": false,
        });
        tax.rate.on_line(&mut line);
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
            send_invoice(&ctx, &place, &links, &issued_on, &to, &["email"], None).await?;
        }
        let shown = invoice_row(db, &place, &invoice_id, false).await?.unwrap_or(invoice);
        proration = invoice_out(&links, &shown, &issued_on);
    }
    let set = format!(
        "unit_amount_micros = CASE WHEN price_id = $4 THEN unit_amount_micros END, terms = CASE WHEN price_id = $4 THEN terms END, price_id = $4, quantity = $5, {COUPON_SET}, scheduled_price_id = NULL, scheduled_quantity = NULL, paid_up = coalesce($8::jsonb, paid_up)"
    );
    let values = vec![Param::from(new_price_id.as_str()), Param::from(quantity), Param::from(coupon.clone()), Param::from(coupon_from), paid_level.as_ref().map_or(Param::Null, |p| Param::from(stringify(p)))];
    let changed = if same_cycle { change(&ctx, &place, &row_id, &set, values, false).await? } else { change(&ctx, &place, &row_id, &format!("{set}, period_anchor = current_period_end"), values, false).await? };
    if !same_price && !unbilled && proration.is_null() {
        record_event(&ctx, SUBSCRIPTION_SWITCHED, None, "subscription", &row_id, json!({ "subscriptionId": row_id, "contactId": get(&row, "contact_id") }));
    }
    Ok(json!({ "subscription": subscription_out(&changed), "proration": proration }))
}

async fn with_next_day(ctx: &Ctx, place: &Place, row: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let mut at = if stopped(row) { None } else { charged_next(db, place, row, &[]).await? };
    let price_id = s(row, "scheduled_price_id").unwrap_or_else(|| st(row, "price_id"));
    if let (Some(then), Some(price)) = (at, price_row(db, place, row, &price_id).await?)
        && is_over(&offer_access(ctx, row, &price, then, None).await?)
    {
        at = None;
    }
    let mut out = subscription_out(row);
    out["nextChargeOn"] = match at {
        Some(at) => json!(date_of(at, &place_zone(db, place).await?)),
        None => Value::Null,
    };
    Ok(out)
}

async fn pause(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = visible_subscription(&ctx, &place, &st(&input, "id"), None).await?;
    let row_id = st(&row, "id");
    let status = st(&row, "status");
    require_running(&row)?;
    if st(&input, "action") == "pause" {
        if status == "paused" {
            return Ok(kept(&ctx, with_next_day(&ctx, &place, &row).await?));
        }
        let out = pending_charge(db_of(&ctx)?, &place, &row_id).await?;
        let set = format!("status = 'paused', resumes_on = $4, paused_at = $5, keeps_days = true{}", if out.is_none() { ", retrying = false" } else { "" });
        let paused = change(&ctx, &place, &row_id, &set, vec![Param::from(s(&input, "resumesOn")), Param::from(iso_ms(ctx.now()))], false).await?;
        tell_pause(&ctx, &paused, true);
        if out.is_none() {
            return with_next_day(&ctx, &place, &paused).await;
        }
        call_error(ctx.tools().call(CALL_OFF, json!({ "id": row_id })).await?)?;
        let latest = subscription_row(db_of(&ctx)?, &place, &row_id, false, None).await?.unwrap_or(paused);
        return with_next_day(&ctx, &place, &latest).await;
    }
    if status != "paused" {
        return Ok(kept(&ctx, with_next_day(&ctx, &place, &row).await?));
    }
    with_next_day(&ctx, &place, &resume(&ctx, &place, &row).await?).await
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
    let name = product_name(db, place, row).await?.unwrap_or_default();
    let language = place_language(db, place).await?;
    let (subject, named, nameless) = if cancelled {
        ("server.subscription.endingSubject", "server.subscription.ending", "server.subscription.endingNoName")
    } else {
        ("server.subscription.continuesSubject", "server.subscription.continues", "server.subscription.continuesNoName")
    };
    let day = long_day(language, &date_of(effective_at, &place_zone(db, place).await?), place_country(db, place).await?.as_deref());
    let own = message_text(&settings_of(db, place, false).await?, "ending", &[("product", &name), ("date", &day)]);
    let ours = || words(language, if name.is_empty() { nameless } else { named }, &[("name", &name), ("day", &day)]);
    let on = own.is_some() || !cancelled;
    let body = own.flatten().filter(|_| cancelled).unwrap_or_else(ours);
    let version = n(row, "version");
    let mail = Message {
        contact_id: st(row, "contact_id"),
        channel: "email".into(),
        to: None,
        subject: words(language, subject, &[]),
        body: body.clone(),
        key: Some(format!("subscription-notice:{id}:{version}")),
        email: None,
        action: None,
    };
    let sent = match contact_info(db, place, Some(&mail.contact_id)).await?.as_ref().and_then(way_to).filter(|_| on) {
        Some(way) => Some(tell(ctx, way, mail, body).await?).filter(|result| result.sent),
        None => None,
    };
    if let Some(result) = sent {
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
    over(&ctx, "payments.subscription.cancelled", &row, ended_news(&ctx, &place, &row, ctx.now()).await?);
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
    Ok(subscription_out(&end_with_period(&ctx, &place, &row).await?))
}

pub(super) async fn end_with_period(ctx: &Ctx, place: &Place, row: &Value) -> Result<Value, Error> {
    let row_id = st(row, "id");
    if st(row, "status") == "paused" && b(row, "keeps_days") {
        resume(ctx, place, row).await?;
    }
    let ending = change(ctx, place, &row_id, "cancel_at_period_end = true", Vec::new(), false).await?;
    let last = at_of(&ending, "current_period_end");
    queue_cancellation(ctx, &row_id, last).await?;
    over(ctx, "payments.subscription.ending", &ending, ended_news(ctx, place, &ending, last).await?);
    Ok(ending)
}

async fn keep(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = visible_subscription(&ctx, &place, &st(&input, "id"), None).await?;
    if let Some(why) = ended_for_undo(&row, ctx.now(), &place_zone(db_of(&ctx)?, &place).await?) {
        return Err(invalid("id", why).into());
    }
    if !get(&row, "moved_to_id").is_null() {
        return Err(invalid("id", "It goes on as the subscription it was moved to.").into());
    }
    if !b(&row, "cancel_at_period_end") {
        return Ok(kept(&ctx, subscription_out(&row)));
    }
    let row_id = st(&row, "id");
    let going = change(&ctx, &place, &row_id, "cancel_at_period_end = false", Vec::new(), false).await?;
    queue_cancellation(&ctx, &row_id, at_of(&going, "current_period_end")).await?;
    Ok(subscription_out(&going))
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
    let link = make_card_link(&ctx, &deps, &place, CardLinkAsked { contact_id: &contact_id, account: &to, agreement: None, subscription: Some((&row_id, "move")), agreed: false, only_for: None }).await?;
    let card_url = st(&link, "url");
    let moved = change(&ctx, &place, &row_id, "status = CASE WHEN status IN ('paused', 'past-due') THEN status ELSE 'moving' END, move_token = $4", vec![Param::from(get(&link, "token"))], false).await?;
    let contact = visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    if let Some(email) = s(&contact, "email").filter(|e| !e.is_empty()) {
        let language = place_language(db, &place).await?;
        send_to_contact(
            &ctx,
            Message {
                contact_id: contact_id.clone(),
                channel: "email".into(),
                to: Some(email),
                subject: words(language, "server.subscription.moveCardSubject", &[]),
                body: words(language, "server.subscription.moveCard", &[("link", &card_url)]),
                key: Some("move".into()),
                email: None,
                action: Some((words(language, "server.card.addAction", &[]), card_url.clone())),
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
    let price = price_row(db, &place, &row, &st(&row, "price_id")).await?;
    let card = match s(&row, "payment_method_id").filter(|p| !p.is_empty()) {
        Some(card_id) => any_card(db, &place, &card_id).await?,
        None => None,
    };
    let account = account_of(db, &ctx.tenant, &st(&row, "payment_account_id"), false).await?;
    let price = price.ok_or_else(not_found)?;
    let owed = charge_due(&ctx, &deps, &place, &row, &price, next_charge(&row)).await?;
    let settings = settings_of(db, &place, false).await?;
    let due = due_of(db, &place, &row, arr(&settings, "retry_days")).await?;
    let pending = b(&row, "retrying") && !past_asking(&ctx, due.unwrap_or_else(|| ctx.now()));
    let out = pending_charge(db, &place, &st(&row, "id")).await?;
    if out.is_none() {
        let access = offer_access(&ctx, &row, &price, ctx.now(), None).await?;
        if is_over(&access) {
            let ended = finish(&ctx, &deps, &place, &row, get(&access, "over")).await?;
            return Ok(json!({ "subscription": get(&ended, "subscription"), "payment": null }));
        }
    }
    let mut payment: Option<Value> = None;
    if owed.total > 0 || out.is_some() {
        let (Some(card), Some(account)) = (card.filter(|c| get(c, "removed_at").is_null()), account) else {
            return Err(invalid("id", "This subscription has no saved card to charge.").into());
        };
        let key = match out.as_ref().and_then(|o| s(o, "provider_key")).filter(|k| !k.is_empty()) {
            Some(k) => Some(k),
            None if pending => Some(due_key(db, &place, &row).await?),
            None => {
                keep_due(&ctx, &place, &row).await?;
                None
            }
        };
        let asked = ChargeInput { idempotency_key: key, ..renewal_charge(&place, &account, &row, &card, &owed, &st(&price, "currency"), "Subscription renewal".into()) };
        let charged = charge(&ctx, &deps, &asked).await?;
        if st(&charged, "status") != "succeeded" {
            if b(&row, "retrying") && !ctx.activity.recorded() {
                if !is_planned(&ctx, &renew_key(&st(&row, "id"))).await? {
                    await_answer(&ctx, &place, &row, !unanswered(&charged)).await?;
                }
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

pub(super) async fn paid_in_full(db: &Db, place: &Place, row: &Value) -> Result<bool, Error> {
    let price = price_row(db, place, row, &st(row, "price_id")).await?;
    Ok(price.and_then(|p| opt_i64(&p, "payments")).is_some_and(|payments| payments_made(row) >= payments))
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

async fn finish(ctx: &Ctx, deps: &Deps, place: &Place, r: &Value, over: &Value) -> Result<Value, Error> {
    let id = st(r, "id");
    let contact_id = st(r, "contact_id");
    let ended = change(ctx, place, &id, "status = 'cancelled', cancel_at_period_end = false, retrying = false", Vec::new(), false).await?;
    if b(r, "retrying") {
        call_off_try(ctx, deps, place, &id).await?;
    }
    let resolved = if get(r, "failed_at").is_null() { moving_key(&id) } else { failed_key(&id) };
    let mut data = json!({ "subscriptionId": id, "contactId": contact_id, "movedToId": get(r, "moved_to_id"), "attentionResolved": [resolved, trash_key(&id)] });
    if !over.is_null() {
        let offer = st(over, "offer");
        let (theirs, ours) = if b(over, "closed") {
            ("server.subscription.overClosed", format!("{offer} has closed"))
        } else if b(over, "held") {
            ("server.subscription.overKept", format!("What they had bought was ended, and they still hold {offer}"))
        } else {
            ("server.subscription.over", format!("Their access to {offer} had ended"))
        };
        let contact = contact_info(db_of(ctx)?, place, Some(&contact_id)).await?;
        let way = contact.as_ref().and_then(way_to);
        let who = contact.and_then(|c| if c.name.is_empty() { c.email } else { Some(c.name) }).unwrap_or_else(|| "A Contact".to_owned());
        data["attention"] = json!({
            "key": format!("subscription-ended:{id}"),
            "kind": "subscription-ended",
            "title": format!("{who}'s subscription to {offer} has ended"),
            "detail": format!("{ours}, so they are not charged again."),
            "about": { "kind": "subscription", "id": id },
            "right": { "module": "payments", "action": "edit" },
            "news": true,
        });
        if let (Some(way), Some(own)) = (way, message_text(&settings_of(db_of(ctx)?, place, false).await?, "over", &[("product", &offer)])) {
            let language = place_language(db_of(ctx)?, place).await?;
            let body = own.filter(|_| theirs != "server.subscription.overKept").unwrap_or_else(|| words(language, theirs, &[("name", &offer)]));
            let mail = Message {
                contact_id,
                channel: "email".into(),
                to: None,
                subject: words(language, "server.subscription.overSubject", &[]),
                body: body.clone(),
                key: Some(format!("ended-{id}")),
                email: None,
                action: None,
            };
            tell(ctx, way, mail, body).await?;
        }
    }
    record_event(ctx, "payments.subscription.ended", None, "subscription", &id, data);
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

async fn never_known(ctx: &Ctx, deps: &Deps, place: &Place, r: &Value, account: &Value, payment: &Value, product: &str) -> Result<Value, Error> {
    let id = st(r, "id");
    let marked = if b(r, "retrying") { r.clone() } else { change(ctx, place, &id, "retrying = true", Vec::new(), false).await? };
    cancel_events(db_of(ctx)?, &renew_key(&id)).await?;
    let provider = provider_name(provider_of(deps, &st(account, "provider")).await?.as_ref());
    let who = contact_info(db_of(ctx)?, place, s(r, "contact_id").as_deref()).await?.and_then(|c| if c.name.is_empty() { c.email } else { Some(c.name) }).unwrap_or_else(|| "A Contact".to_owned());
    let amount = format(n(payment, "amount_micros"), &st(payment, "currency"));
    let day = |at: i64| iso_ms(at).chars().take(10).collect::<String>();
    let which = s(payment, "provider_payment_id").unwrap_or_else(|| format!("a payment of {amount} on {}", day(at_of(payment, "created_at"))));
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
                "title": format!("Check in {provider} whether {who} paid {amount} for {product}"),
                "detail": format!(
                    "The connection to your {provider} account ended before we heard how this payment ended, so it isn't charged again. Look for {which} in {provider}, and cancel it there if it still waits. Then cancel this subscription and start a new one on your new Payment account. If the payment went through, the period from {} is paid: let the new one start after it.",
                    day(at_of(r, "current_period_end"))
                ),
                "about": { "kind": "subscription", "id": id },
                "fix": { "label": "Open payment settings", "tool": null, "input": null, "url": fix_page(Some(&place.sub_account_id), "settings/payment-accounts") },
                "deadline": null,
                "right": { "module": "payments", "action": "manage-settings" },
            },
        }),
    );
    Ok(waiting(ctx, &marked))
}

enum Tried {
    Unanswered(Value),
    OutOfSight(Value),
    Answer(Value),
    Settled,
    Refused(String),
}

async fn remind_trial(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value) -> Result<(), Error> {
    let ends = at_of(row, "current_period_end");
    if !trial_runs(row, ctx.now()) {
        return if ends > ctx.now() { remind_trial_at(ctx, &st(row, "id"), ends).await } else { Ok(()) };
    }
    tell_charge(ctx, deps, place, row, ends).await.map(|_| ())
}

pub(super) async fn coming_charge(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value) -> Result<Option<(Value, Due)>, Error> {
    let late = st(row, "status") == "past-due";
    let price_id = s(row, "scheduled_price_id").filter(|_| !late).unwrap_or_else(|| st(row, "price_id"));
    let Some(price) = price_row(db_of(ctx)?, place, row, &price_id).await? else { return Ok(None) };
    let mut next = row.clone();
    if !late && !is_null(row, "scheduled_quantity") {
        next["quantity"] = get(row, "scheduled_quantity").clone();
    }
    let due = charge_due(ctx, deps, place, &next, &price, next_charge(row)).await?;
    Ok(Some((price, due)))
}

async fn tell_charge(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, ends: i64) -> Result<Option<Sent>, Error> {
    let db = db_of(ctx)?;
    let Some((price, due)) = coming_charge(ctx, deps, place, row).await? else { return Ok(None) };
    let access = offer_access(ctx, row, &price, ends, Some("link")).await?;
    if is_over(&access) || due.total == 0 {
        return Ok(None);
    }
    let contact_id = st(row, "contact_id");
    let Some(way) = contact_info(db, place, Some(&contact_id)).await?.as_ref().and_then(way_to) else {
        return Ok(Some(Sent { sent: false, reason: Some("They have no email address or phone number.".to_owned()), stored: false, message_id: None, goes_at: None }));
    };
    let trial = trial_runs(row, ctx.now()) && !is_null(row, "checkout_id");
    let cancel = if trial {
        Some(trial_link(ctx, deps, place, &st(row, "id"), ends).await?)
    } else {
        s(&access, "url").filter(|_| way.0 == "email" && is_null(&price, "payments"))
    };
    let name = priced_product(db, place, &price).await?;
    let language = place_language(db, place).await?;
    let day = long_day(language, &date_of(ends, &place_zone(db, place).await?), place_country(db, place).await?.as_deref());
    let values = [("name", name.as_str()), ("day", &day), ("amount", &money_said(language, due.total, &st(&price, "currency"))), ("link", cancel.as_deref().unwrap_or_default())];
    let (subject, body, key) = match (trial, cancel.is_some()) {
        (true, _) => ("server.subscription.trialEndsSubject", "server.subscription.trialEnds", "trial"),
        (false, true) => ("server.subscription.renewsSubject", "server.subscription.renews", "renews"),
        (false, false) => ("server.subscription.renewsSubject", "server.subscription.renewsOnly", "renews"),
    };
    let body = words(language, body, &values);
    let mail = Message {
        contact_id,
        channel: "email".into(),
        to: None,
        subject: words(language, subject, &values),
        body: body.clone(),
        key: Some(format!("{key}-{}", st(row, "id"))),
        email: None,
        action: cancel.clone().map(|url| (words(language, "server.subscription.cancelAction", &[]), url)),
    };
    tell(ctx, way, mail, body).await.map(Some)
}

async fn resume_late(ctx: &Ctx, place: &Place, row: &Value) -> Result<Value, Error> {
    let id = st(row, "id");
    let contact_id = st(row, "contact_id");
    let resumed = resume_from(ctx, place, row, ctx.now()).await?;
    let name = product_name(db_of(ctx)?, place, row).await?.unwrap_or_else(|| "a product".to_owned());
    let day = long_day("en", &st(row, "resumes_on"), place_country(db_of(ctx)?, place).await?.as_deref());
    record_event(
        ctx,
        "payments.subscription.resumed-late",
        None,
        "subscription",
        &id,
        json!({
            "subscriptionId": id,
            "contactId": contact_id,
            "attention": {
                "key": format!("subscription-resumed-late:{id}"),
                "kind": "subscription-resumed-late",
                "title": format!("A subscription to {name} stayed paused past {day}, the day it was to resume"),
                "detail": "It has resumed now, and nothing was charged for the days between",
                "about": { "kind": "subscription", "id": id },
                "fix": { "label": "Open the Contact", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("contacts/{contact_id}")) },
                "deadline": null,
                "right": { "module": "payments", "action": "edit" },
            },
        }),
    );
    Ok(resumed)
}

async fn plan_lost(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let now = ctx.now();
    let late = st(row, "status") == "paused" && !ends_at_period_end(row) && resume_at(db, place, row).await?.is_some_and(|at| at <= now);
    let resumed = if late { Some(resume_late(ctx, place, row).await?) } else { None };
    let row = resumed.as_ref().unwrap_or(row);
    let settings = settings_of(db, place, false).await?;
    let overdue = keep_next_try(ctx, place, row, arr(&settings, "retry_days"), false).await?.filter(|due| *due <= now);
    let Some(due) = overdue.filter(|_| !ends_at_period_end(row)) else { return keep_due(ctx, place, row).await };
    let id = st(row, "id");
    let who = payer(db, place, &st(row, "contact_id")).await?;
    if matches!(who, Payer::Purged) {
        return finish(ctx, deps, place, row, &Value::Null).await.map(|_| ());
    }
    if !matches!(who, Payer::Live) || !account_of(db, &ctx.tenant, &st(row, "payment_account_id"), false).await?.is_some_and(|a| can_take_payments(&a)) {
        return look_again(ctx, &id, now + DAY_MS).await;
    }
    let under_way = pending_charge(db, place, &id).await?.is_some();
    let notice = if under_way { Notice::Went } else { notice_of(ctx, row).await? };
    let held = match &notice {
        Notice::Unread => Some("We could not check yet whether that message arrived.".to_owned()),
        Notice::Lost { texted: Some(to) } if contact_info(db, place, Some(&st(row, "contact_id"))).await?.as_ref().and_then(way_to).is_some_and(|(_, now)| now == *to) => {
            Some(format!("The text to {to} did not arrive. Correct the number, or add an email address."))
        }
        _ => None,
    };
    if let Some(why) = held {
        let over = match price_row(db, place, row, &st(row, "price_id")).await? {
            Some(price) => is_over(&offer_access(ctx, row, &price, now, None).await?),
            None => false,
        };
        return if over { keep_renewal(ctx, &id, now).await } else { wait_untold(ctx, place, row, &why).await };
    }
    if under_way || (matches!(notice, Notice::Went) && now - due < TOLD_AHEAD_MS) {
        renews_again(ctx, row);
        return keep_renewal(ctx, &id, now).await;
    }
    let mut coming = row.clone();
    coming["next_try_at"] = Value::Null;
    let day = due_of(db, place, &coming, arr(&settings, "retry_days")).await?.unwrap_or(0).max(now + TOLD_AHEAD_MS);
    if st(row, "status") != "past-due" {
        coming["current_period_end"] = json!(iso_ms(day));
        if n(row, "renewals") == 0 && !is_null(row, "starts_at") {
            coming["starts_at"] = json!(iso_ms(day));
        }
    }
    let mut message = None;
    if let Some(told) = tell_charge(ctx, deps, place, &coming, day).await? {
        if let (true, Some(at), Some(message)) = (told.sent, told.goes_at.filter(|at| *at > now + DAY_MS), &told.message_id) {
            call_error(ctx.tools().call(CANCEL_MESSAGE, json!({ "messageId": message })).await?)?;
            let on = long_day("en", &date_of(at, &place_zone(db, place).await?), place_country(db, place).await?.as_deref());
            return wait_untold(ctx, place, row, &format!("That message did not go. It could only have gone on {on}.")).await;
        }
        if !told.sent {
            return wait_untold(ctx, place, row, &format!("That message did not go. {}", told.reason.as_deref().unwrap_or_default())).await;
        }
        message = told.message_id;
    }
    if matches!(notice, Notice::Lost { .. }) && message.is_some() {
        let on = long_day("en", &date_of(day, &place_zone(db, place).await?), place_country(db, place).await?.as_deref());
        untold(ctx, place, row, |name| format!("The renewal is late, and the last message about it did not reach {name}. They were told again, and are charged on {on} if this one arrives. Check their email address and phone number.")).await?;
    } else {
        renews_again(ctx, row);
    }
    let set = if st(row, "status") == "past-due" {
        "retrying = false, failed_at = failed_at + ($4::timestamptz - next_try_at), next_try_at = $4, notice_message_id = $5"
    } else {
        "retrying = false, current_period_end = $4, period_anchor = $4, starts_at = CASE WHEN renewals = 0 AND starts_at IS NOT NULL THEN $4 ELSE starts_at END, notice_message_id = $5"
    };
    change(ctx, place, &id, set, vec![Param::from(iso_ms(day)), Param::from(message)], false).await.map(|_| ())
}

const READ_MESSAGE: &str = "conversations.messages.get";

enum Notice {
    Went,
    Lost { texted: Option<String> },
    Unread,
}

async fn notice_of(ctx: &Ctx, row: &Value) -> Result<Notice, Error> {
    let Some(id) = s(row, "notice_message_id") else { return Ok(Notice::Went) };
    Ok(match ctx.tools().call(READ_MESSAGE, json!({ "id": id })).await? {
        CallResult::Ok { data, .. } => match st(&data, "status").as_str() {
            "sent" | "delivered" | "read" | "complained" => Notice::Went,
            status if matches!(status, "failed" | "undelivered" | "blocked" | "cancelled") || st(&data, "statusReason") == "outcome-unknown" => {
                let went = st(&data, "channel") == "sms" && arr(&data, "statusHistory").iter().any(|h| st(h, "status") == "sent");
                Notice::Lost { texted: arr(&data, "to").first().and_then(Value::as_str).filter(|_| went).map(str::to_owned) }
            }
            _ => Notice::Unread,
        },
        CallResult::Err(e) if e.code == ErrorCode::NotFound => Notice::Lost { texted: None },
        CallResult::Err(_) => Notice::Unread,
    })
}

const CANCEL_MESSAGE: &str = "conversations.scheduled.cancel";

async fn wait_untold(ctx: &Ctx, place: &Place, row: &Value, why: &str) -> Result<(), Error> {
    look_again(ctx, &st(row, "id"), ctx.now() + DAY_MS).await?;
    untold(ctx, place, row, |name| format!("The renewal is late, so {name} is told a week before the charge. {why} We look again each day, and charge nothing until they are told.")).await
}

fn renews_again(ctx: &Ctx, row: &Value) {
    let id = st(row, "id");
    record_event(ctx, "payments.subscription.renews-again", None, "subscription", &id, json!({ "subscriptionId": id, "contactId": get(row, "contact_id"), "attentionResolved": trash_key(&id) }));
}

async fn untold(ctx: &Ctx, place: &Place, row: &Value, detail: impl FnOnce(&str) -> String) -> Result<(), Error> {
    let (id, contact_id) = (st(row, "id"), st(row, "contact_id"));
    let name = contact_info(db_of(ctx)?, place, Some(&contact_id)).await?.and_then(|c| if c.name.is_empty() { c.email } else { Some(c.name) }).unwrap_or_else(|| "A Contact".to_owned());
    let product = product_name(db_of(ctx)?, place, row).await?.unwrap_or_else(|| "a product".to_owned());
    record_event(
        ctx,
        "payments.subscription.untold",
        None,
        "subscription",
        &id,
        json!({
            "subscriptionId": id,
            "contactId": contact_id,
            "attention": {
                "key": trash_key(&id),
                "kind": "subscription-untold",
                "title": format!("{name}'s subscription to {product} was not renewed"),
                "detail": detail(&name),
                "about": { "kind": "subscription", "id": id },
                "fix": { "label": "Open the Contact", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("contacts/{contact_id}")) },
                "deadline": null,
                "right": { "module": "payments", "action": "edit" },
            },
        }),
    );
    Ok(())
}

async fn replan(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let at_place = &place;
    let id = st(get(&input, "data"), "subscriptionId");
    let (_, found) = due_under(&ctx, &place, &st(&input, "eventId"), "subscription", Some(&id), |sid| async move { subscription_row(db, at_place, &sid, true, None).await }).await?;
    if let Some(row) = found.filter(|r| st(r, "status") != "cancelled")
        && !is_planned(&ctx, &renew_key(&id)).await?
    {
        plan_lost(&ctx, &deps, &place, &row).await?;
    }
    let out = json!({});
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn priced_product(db: &Db, place: &Place, price: &Value) -> Result<String, Error> {
    let product = sql_one(
        db,
        "SELECT name FROM payments.products WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), get(price, "product_id")],
    )
    .await?;
    Ok(product.and_then(|p| s(&p, "name")).unwrap_or_else(|| "your subscription".to_owned()))
}

async fn wait_in_trash(ctx: &Ctx, place: &Place, row: &Value, name: &str) -> Result<Value, Error> {
    let (id, contact_id) = (st(row, "id"), st(row, "contact_id"));
    look_again(ctx, &id, ctx.now() + DAY_MS).await?;
    let product = match price_row(db_of(ctx)?, place, row, &st(row, "price_id")).await? {
        Some(price) => priced_product(db_of(ctx)?, place, &price).await?,
        None => return Err(not_found().into()),
    };
    record_event(
        ctx,
        "payments.subscription.in-trash",
        None,
        "subscription",
        &id,
        json!({
            "subscriptionId": id,
            "contactId": contact_id,
            "attention": {
                "key": trash_key(&id),
                "kind": "subscription-in-trash",
                "title": format!("{name}'s subscription to {product} was not renewed"),
                "detail": format!("{name} is in the trash, so nothing is sent or charged. It renews again once you restore the Contact."),
                "about": { "kind": "subscription", "id": id },
                "fix": { "label": "Open deleted Contacts", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "contacts/trash") },
                "deadline": null,
                "right": { "module": "payments", "action": "edit" },
            },
        }),
    );
    Ok(json!({ "outcome": "waiting", "subscription": subscription_out(row) }))
}

fn tell_shut_out(ctx: &Ctx, place: &Place, payment_account_id: &str) {
    business_event(
        ctx,
        "payments.needs-attention",
        Some(&place.sub_account_id),
        json!({
            "paymentAccountId": payment_account_id,
            "attention": {
                "key": format!("payments:payment-account:{payment_account_id}"),
                "kind": "payments",
                "title": "A Payment account is no longer connected, so its subscriptions wait",
                "detail": "Nobody is charged meanwhile. Connect the payment provider again, then move the subscriptions to the new Payment account.",
                "about": { "kind": "payment-account", "id": payment_account_id },
                "fix": { "label": "Open payment settings", "tool": null, "input": null, "url": fix_page(Some(&place.sub_account_id), "settings/payment-accounts") },
                "right": { "module": "payments", "action": "manage-settings" },
            },
        }),
    );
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
        Some(f) if st(&input, "type") == CHARGE_RECEIPT => {
            let payment_id = st(get(&input, "data"), "paymentId");
            if let Some(payment) = payment_row(db, &place, &payment_id, true).await?
                && subscription_charge(&payment)
                && get(&payment, "subscription_id") == get(&f, "id")
                && let Some(contact_id) = s(&payment, "contact_id")
                && get(&f, "contact_id") == &contact_id
                && st(&payment, "status") == "succeeded"
                && !b(&payment, "duplicate")
            {
                let about = ReceiptAbout { kind: "payment", id: &payment_id };
                if let Receipt::Ready { words, .. } = receipt_for(db, &place, about).await? {
                    send_receipt(&ctx, about, contact_id, words).await?;
                }
            }
            return Ok(waiting(&ctx, &f));
        }
        Some(f) if st(&input, "type") == CANCEL_NOTICE => {
            let effective_at = ms_of(get(get(&input, "data"), "effectiveAt")).ok_or_else(|| Error::other("The cancellation has no effective date."))?;
            return confirm_cancellation(&ctx, &place, &f, effective_at).await;
        }
        Some(f) if st(&input, "type") == TRIAL_ENDING => {
            remind_trial(&ctx, &deps, &place, &f).await?;
            return Ok(waiting(&ctx, &f));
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
        return finish(&ctx, &deps, &place, &row, &Value::Null).await;
    }
    if st(&row, "status") != "paused" && b(&row, "keeps_days") {
        row = change(&ctx, &place, &st(&row, "id"), "keeps_days = false", Vec::new(), false).await?;
        tell_pause(&ctx, &row, false);
    }
    if st(&row, "status") == "paused" {
        let Some(at) = resume_at(db, &place, &row).await? else { return Ok(kept(&ctx, json!({ "outcome": "waiting", "subscription": subscription_out(&row) }))) };
        if at > now {
            keep_renewal(&ctx, &st(&row, "id"), at).await?;
            return Ok(kept(&ctx, json!({ "outcome": "waiting", "subscription": subscription_out(&row) })));
        }
        row = resume(&ctx, &place, &row).await?;
    }
    let settings = settings_of(db, &place, false).await?;
    let days = arr(&settings, "retry_days").to_vec();
    let day_after = |i: i64| usize::try_from(i).ok().and_then(|i| days.get(i)).map(num);
    let out = pending_charge(db, &place, &st(&row, "id")).await?;
    let late = st(&row, "status") == "past-due";
    let mut day = at_of(&row, "current_period_end");
    if out.is_none() && !late {
        if day > now {
            keep_renewal(&ctx, &st(&row, "id"), day).await?;
            return Ok(waiting(&ctx, &row));
        }
        if bought_with_pending(db, &place, &row).await? {
            keep_renewal(&ctx, &st(&row, "id"), now + CHECK_ASK_MS).await?;
            return Ok(waiting(&ctx, &row));
        }
    }
    if out.is_none() {
        let price_id = s(&row, "scheduled_price_id").filter(|_| !late).unwrap_or_else(|| st(&row, "price_id"));
        if let Some(price) = price_row(db, &place, &row, &price_id).await? {
            let access = offer_access(&ctx, &row, &price, now, None).await?;
            if is_over(&access) {
                return finish(&ctx, &deps, &place, &row, get(&access, "over")).await;
            }
        }
    }
    if out.is_none() && late {
        let Some(due) = keep_next_try(&ctx, &place, &row, &days, true).await? else {
            if days.is_empty() {
                wait_for_retries(&ctx, &place, &row).await?;
            }
            return Ok(waiting(&ctx, &row));
        };
        if due > now {
            keep_renewal(&ctx, &st(&row, "id"), due).await?;
            return Ok(waiting(&ctx, &row));
        }
        day = due;
    }
    if out.is_none() && !b(&row, "retrying") && now - day >= TOLD_AHEAD_MS {
        look_again(&ctx, &st(&row, "id"), now + CHECK_ASK_MS).await?;
        return Ok(waiting(&ctx, &row));
    }
    if out.is_none() && !b(&row, "retrying") && !matches!(notice_of(&ctx, &row).await?, Notice::Went) {
        look_again(&ctx, &st(&row, "id"), now + CHECK_ASK_MS).await?;
        return Ok(waiting(&ctx, &row));
    }
    if out.is_none() && !late && !get(&row, "scheduled_price_id").is_null() {
        row = switch_scheduled(&ctx, &place, &row).await?;
    }
    if out.is_none() {
        match payer(db, &place, &st(&row, "contact_id")).await? {
            Payer::Live => {}
            Payer::Purged => return finish(&ctx, &deps, &place, &row, &Value::Null).await,
            Payer::InTrash(name) => return wait_in_trash(&ctx, &place, &row, &name).await,
            Payer::PlanEnded => {
                look_again(&ctx, &st(&row, "id"), now + DAY_MS).await?;
                return Ok(waiting(&ctx, &row));
            }
        }
    }
    let row_id = st(&row, "id");
    let contact_id = st(&row, "contact_id");
    let price = price_row(db, &place, &row, &st(&row, "price_id")).await?.ok_or_else(|| Error::other(format!("the subscription {row_id} has no price")))?;
    if out.is_none() && opt_i64(&price, "payments").is_some_and(|payments| payments_made(&row) >= payments) {
        let ended = change(&ctx, &place, &row_id, "status = 'cancelled', retrying = false", Vec::new(), false).await?;
        completed(&ctx, &ended);
        return Ok(json!({ "outcome": "ended", "subscription": subscription_out(&ended) }));
    }
    let currency = st(&price, "currency");
    let name = priced_product(db, &place, &price).await?;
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
    let ready = account.as_ref().is_some_and(can_take_payments);
    let mut shut_out = false;
    if !settled && (usable_card.is_none() || (!ready && out.is_none())) {
        reason = Some("There is no saved card to charge.".to_owned());
    }
    if let (false, true, Some(card), Some(account)) = (settled, reason.is_none(), &card, &account) {
        let tried = async {
            let key = match out.as_ref().and_then(|o| s(o, "provider_key")) {
                Some(key) => key,
                None => due_key(db, &place, &row).await?,
            };
            let only_ask = out.is_some() && ((late && days.is_empty()) || crate::common::plan_ended(db, &place).await?);
            let asked = ChargeInput { only_ask, idempotency_key: Some(key), anew: true, ..renewal_charge(&place, account, &row, card, &due, &currency, format!("Subscription renewal: {name}")) };
            let payment = charge(&ctx, &deps, &asked).await?;
            if b(&payment, "outOfSight") {
                return Ok(Tried::OutOfSight(payment));
            }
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
                    None => now,
                };
                return not_answered(&ctx, &place, &row, &format(n(&payment, "amount_micros"), &st(&payment, "currency")), &name, asked_at, now).await;
            }
            Ok(Tried::OutOfSight(payment)) => return never_known(&ctx, &deps, &place, &row, account, &payment, &name).await,
            Ok(Tried::Answer(answer)) => return Ok(answer),
            Ok(Tried::Settled) => settled = true,
            Ok(Tried::Refused(why)) => reason = Some(why),
            Err(Error::Tool(error)) if error.reason.as_deref() == Some(REFUND_WAITS) => {
                keep_renewal(&ctx, &row_id, now + ASK_AGAIN_MS).await?;
                return Ok(waiting(&ctx, &row));
            }
            Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => {
                shut_out = error.reason.as_deref() == Some(ACCESS_REVOKED);
                reason = Some(error.message);
            }
            Err(error) => return Err(error),
        }
    }
    if settled {
        let renewed = paid(&ctx, &place, &row, &price, Some(&due.basis)).await?;
        if let Some(moving) = move_card(db, &place, &renewed).await? {
            if let Some(moved) = move_when_free(&ctx, &place, &renewed, &moving, false).await? {
                return Ok(json!({ "outcome": "renewed", "subscription": subscription_out(&moved) }));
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
        if let Some(moved) = move_when_free(&ctx, &place, &row, &waiting_move, true).await? {
            return Ok(json!({ "outcome": "waiting", "subscription": subscription_out(&moved) }));
        }
    }
    if shut_out || !ready {
        let row = if b(&row, "retrying") { change(&ctx, &place, &row_id, "retrying = false", Vec::new(), false).await? } else { row };
        if shut_out {
            tell_shut_out(&ctx, &place, &st(&row, "payment_account_id"));
            keep_renewal(&ctx, &row_id, now + DAY_MS).await?;
        } else {
            look_again(&ctx, &row_id, now + DAY_MS).await?;
        }
        return Ok(waiting(&ctx, &row));
    }
    if !is_null(&row, "notice_message_id") {
        renews_again(&ctx, &row);
    }
    let past_due = st(&row, "status") == "past-due";
    let tries = if past_due { n(&row, "retry_count") + 1 } else { 0 };
    let failed_at = if past_due && !get(&row, "failed_at").is_null() { at_of(&row, "failed_at") } else { now };
    let next_try = match (day_after(tries), due_of(db, &place, &row, &days).await?) {
        (Some(after), Some(due)) if past_due => {
            let wait = (after - day_after(tries - 1).unwrap_or(0)).max(1) * DAY_MS;
            Some(due.max(now) + wait)
        }
        (after, _) => after.map(|after| failed_at + after * DAY_MS),
    };
    let failed_at = next_try.map_or(failed_at, |at| at - day_after(tries).unwrap_or(0) * DAY_MS);
    let gives_up = next_try.is_none() && (past_due || days.is_empty()) && b(&settings, "retry_then_cancel");
    if !gives_up && card_link_of(db, &row_id).await?.is_none() {
        if let Some(account) = account.as_ref().filter(|a| can_take_payments(a)) {
            match make_card_link(&ctx, &deps, &place, CardLinkAsked { contact_id: &contact_id, account, agreement: None, subscription: Some((&row_id, "card")), agreed: false, only_for: None }).await {
                Ok(_) => {}
                Err(Error::Tool(refused)) if refused.code == ErrorCode::InvalidInput => {}
                Err(error) => return Err(error),
            }
        }
    }
    let way = contact_info(db, &place, Some(&contact_id)).await?.as_ref().and_then(way_to);
    if gives_up {
        let cancelled = change(&ctx, &place, &row_id, "status = 'cancelled', retry_count = $4, retrying = false", vec![Param::from(tries)], true).await?;
        record_event(
            &ctx,
            "payments.subscription.cancelled-unpaid",
            None,
            "subscription",
            &row_id,
            json!({
                "subscriptionId": row_id,
                "contactId": contact_id,
                "attentionResolved": failed_key(&row_id),
                "notify": unpaid_notice(db, &place, &contact_id, &[], format!("{{about}} lost {name}"), format!("The payment did not go through after {} tries", tries + 1)).await?,
            }),
        );
        let language = place_language(db, &place).await?;
        let day = long_day(language, &place_today(db, &place, now).await?, place_country(db, &place).await?.as_deref());
        let ended = counted(language, "server.subscription.ended", tries.unsigned_abs() + 1, &[("name", &name), ("day", &day)]);
        if let (Some(way), Some(own)) = (way, message_text(&settings, "cancelled", &[("product", &name), ("date", &day)])) {
            let body = own.clone().unwrap_or_else(|| format!("{ended} {}", words(language, "server.subscription.startAgainReply", &[])));
            let mail = Message {
                contact_id: contact_id.clone(),
                channel: "email".into(),
                to: None,
                subject: words(language, "server.subscription.endedSubject", &[]),
                body,
                key: Some(format!("cancelled-{row_id}")),
                email: None,
                action: None,
            };
            tell(&ctx, way, mail, own.unwrap_or(ended)).await?;
        }
        return Ok(json!({ "outcome": "cancelled", "subscription": subscription_out(&cancelled) }));
    }
    let failed = change(&ctx, &place, &row_id, "status = 'past-due', retry_count = $4, failed_at = $5, next_try_at = $6, retrying = false", vec![Param::from(tries), Param::from(iso_ms(failed_at)), Param::from(next_try.map(iso_ms))], true).await?;
    let card_url = card_url_of(&deps, &place, &failed).await?;
    let owed = format(amount, &currency);
    let zone = place_zone(db, &place).await?;
    let retry_on = next_try.map(|at| date_of(at, &zone).into_string());
    let next_try = match &retry_on {
        None => "No retry is left.".to_owned(),
        Some(on) => format!("It is tried again on {on}."),
    };
    let notify = if past_due { Value::Null } else { unpaid_notice(db, &place, &contact_id, &[], format!("{{about}}'s payment of {owed} failed"), format!("Subscription to {name}. {why} {next_try}")).await? };
    record_event(
        &ctx,
        "payments.subscription.payment-failed",
        None,
        "subscription",
        &row_id,
        json!({
            "notify": notify,
            "subscriptionId": row_id,
            "contactId": contact_id,
            "amount": amount,
            "currency": currency,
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
    if past_due && !is_null(&row, "move_token") {
        return Ok(json!({ "outcome": "failed", "subscription": subscription_out(&failed) }));
    }
    let language = place_language(db, &place).await?;
    let update_card = match &card_url {
        None => words(language, "server.subscription.updateCardReply", &[]),
        Some(url) => words(language, "server.subscription.updateCard", &[("link", url)]),
    };
    let refused = if language == "en" { why } else { words(language, "server.subscription.refused", &[]) };
    let said = money_said(language, amount, &currency);
    if let (Some(way), Some(own)) = (way, message_text(&settings, "failed", &[("product", &name), ("amount", &said)])) {
        let ours = own.is_none();
        let could_not = own.unwrap_or_else(|| words(language, "server.subscription.failed", &[("amount", &said), ("name", &name)]));
        let text = if card_url.is_some() { format!("{could_not} {update_card}") } else { could_not.clone() };
        let mail = Message {
            contact_id: contact_id.clone(),
            channel: "email".into(),
            to: None,
            subject: words(language, "server.subscription.failedSubject", &[]),
            body: if ours { format!("{could_not} {refused} {update_card}") } else { format!("{could_not}\n\n{update_card}") },
            key: Some(format!("failed-{row_id}-{tries}")),
            email: None,
            action: card_url.map(|url| (words(language, "server.card.updateAction", &[]), url)),
        };
        tell(&ctx, way, mail, text).await?;
    }
    Ok(json!({ "outcome": "failed", "subscription": subscription_out(&failed) }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.subscriptions.create",
                title: "Start a subscription",
                description: "Starts a Contact's subscription to a recurring price, charged now and each period on their saved card, on the Payment account that holds the card. With a bill start date (startsOn, a day after today in the business's time zone) nothing is charged now: it is active at once, its first charge is taken on that day and its periods count from then (a change of its price before then is not prorated). One subscription is one price: for several prices, start one for each.",
                input: z::object([
                    ("contactId", id()),
                    ("priceId", id()),
                    ("quantity", z::whole_number_in(Some(1.0), None).default(json!(1))),
                    ("paymentMethodId", id()),
                    ("couponCode", z::string().optional()),
                    ("startsOn", local_date().optional()),
                    ("confirmTotal", money_input_schema().optional().describe("What the first charge was shown as (payments.subscriptions.preview). If it comes to another amount, nothing is started or charged.")),
                ]),
                output: z::object([("subscription", subscription()), ("payment", payment().nullable())]),
                tables: vec!["payments.subscriptions", "payments.payments"],
                includes: vec![SEND_MESSAGE, OFFER_TERMS],
                action_class: ActionClass::Compensatable,
                examples: vec![json!({ "contactId": EXAMPLE_ID, "priceId": EXAMPLE_ID, "paymentMethodId": EXAMPLE_ID })],
                handler: handler(create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.subscriptions.preview",
                title: "Preview a subscription's first charge",
                description: "What payments.subscriptions.create would charge first for each price and quantity: listed (its price for its quantity less the coupon), its tax, and the total taken from the card. It starts and charges nothing.",
                input: z::object([
                    ("contactId", id()),
                    ("items", z::array(json_param(z::object([("priceId", id()), ("quantity", z::whole_number_in(Some(1.0), None).default(json!(1)))]))).min(1).max(50)),
                    ("paymentMethodId", id()),
                    ("couponCode", z::string().optional()),
                    ("startsOn", local_date().optional()),
                ]),
                output: z::object([("charges", z::array(z::object([("listed", money_schema()), ("tax", money_schema()), ("total", money_schema())])))]),
                tables: vec![],
                includes: vec![OFFER_TERMS],
                action_class: ActionClass::Read,
                examples: vec![json!({ "contactId": EXAMPLE_ID, "items": [{ "priceId": EXAMPLE_ID }], "paymentMethodId": EXAMPLE_ID })],
                handler: handler(preview),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.subscriptions.preview-change",
                title: "Preview a change of a subscription",
                description: "What payments.subscriptions.update would charge for another price or quantity, asked with the same at. now is taken at once for the rest of the period (0: nothing); next is the next whole charge, with its date: at the new price, or at the old one where a past-due subscription first pays what it owes and the change waits for the period's end. Asked at once for the price and quantity it has, a switch already scheduled stays and is what next shows. next is null while paused with no day to resume planned, or where the subscription ends instead. It keeps the coupon it has. It changes and charges nothing.",
                input: z::object([("id", id()), ("priceId", id().optional()), ("quantity", z::whole_number_in(Some(1.0), None).optional()), ("at", z::enumeration(&["now", "period-end"]).optional())]),
                output: z::object([("now", z::object([("tax", money_schema()), ("total", money_schema())])), ("next", charge_schema())]),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "id": EXAMPLE_ID, "priceId": EXAMPLE_ID })],
                includes: vec![OFFER_ACCESS],
                handler: handler(preview_change),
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
                includes: vec![OFFER_ACCESS],
                handler: handler(read),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.subscriptions.update",
                title: "Change a subscription",
                description: "Changes the price, quantity or coupon of a running subscription. At once (the default), a dearer price is prorated: an invoice charges the difference for the rest of the period, which for a price of another length (monthly to yearly) can be nothing; the date of the next charge stays, and the whole new price is charged then. Before saying what a change costs, read it from payments.subscriptions.preview-change, and never work it out yourself. At the period's end (at: 'period-end'), nothing is charged now: the subscription shows the switch as scheduled and renews on the new price and quantity when its period ends; asking at the period's end for its current price and quantity calls the switch off, as does a change made at once.",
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
                takes_away: TakesAway::when(|input| !input["priceId"].is_null() || !input["quantity"].is_null() || input.get("couponCode").is_some() || input["at"] == "period-end"),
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
                description: "Pauses a subscription, optionally until a date: nothing is charged and what it pays for (a membership's courses, community and class visits) is closed until it resumes, by hand or on that date. Classes booked already stay booked (bookedClasses of payments.subscriptions.get). The paid days left and the visits of that period are kept (paidDaysLeft), and the next charge comes when they end: nextChargeOn is that day, so tell it as it is and never count days yourself; with none left, resuming starts a new period and charges it the same day. What its holder bought otherwise stays open. A renewal payment still out (waiting for the payer's bank check) is called off, and a pause that called one off can only be corrected.",
                input: z::object([("id", id()), ("action", z::enumeration(&["pause", "resume"])), ("resumesOn", local_date().optional())]),
                output: subscription().extend([("nextChargeOn", local_date().nullable().describe("The day of the next charge, in the business's time zone; null with no day to resume planned, or where it ends before that charge."))]),
                tables: vec!["payments.subscriptions"],
                action_class: ActionClass::Reversible,
                takes_away: TakesAway::when(|input| input["action"] == "pause"),
                includes: vec![CALL_OFF, OFFER_ACCESS],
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
                description: "Cancels a subscription now, or at the end of the period it is paid for (the default: it stays active until then and is not renewed). A cancel at the period's end can be taken back until that end (payments.subscriptions.keep), which renews it again as before; a cancel now, or one whose period has ended, can only be corrected by starting a new subscription. A cancel now calls off a renewal payment still out (waiting for the payer's bank check), and refunds it if the payer passed the check first.",
                input: z::object([("id", id()), ("at", z::enumeration(&["now", "period-end"]).default(json!("period-end")))]),
                output: subscription(),
                tables: vec!["payments.subscriptions"],
                action_class: ActionClass::Reversible,
                takes_away: TakesAway::Yes,
                includes: vec![CANCEL_NOW],
                examples: vec![json!({ "id": EXAMPLE_ID, "at": "now" }), json!({ "id": EXAMPLE_ID, "at": "period-end" })],
                handler: handler(cancel),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.subscriptions.keep",
                title: "Keep a subscription set to end",
                description: "Takes back a cancel at the period's end, whoever made it, before that end: the subscription renews again as before, and nothing is charged now. One not set to end stays as it is; one that has ended is refused: start a new subscription; so is one moved to another Payment account, which goes on there.",
                input: z::object([("id", id())]),
                output: subscription(),
                tables: vec!["payments.subscriptions"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(keep),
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
                description: "Moves a subscription to another Payment account of the Sub-account: the Contact is sent a link to save a card on the new account, and once the provider confirms the card the same subscription is charged there from its next payment on (at once when it is past due); until then it renews on its account.",
                input: z::object([("id", id()), ("toPaymentAccountId", id())]),
                output: z::object([("subscription", subscription()), ("cardUrl", z::string())]),
                tables: vec!["payments.subscriptions", "payments.card_links"],
                action_class: ActionClass::Compensatable,
                takes_away: TakesAway::Yes,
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
                description: "Charges a past-due subscription again by hand, on its saved card. When the Offer it pays for has closed or was deleted, or the holder's access to it ended, the subscription ends instead and nothing is charged.",
                input: z::object([("id", id())]),
                output: z::object([("subscription", subscription()), ("payment", payment().nullable())]),
                tables: vec!["payments.subscriptions", "payments.payments"],
                includes: vec![SEND_MESSAGE, OFFER_ACCESS],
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
                description: "The engine sends the first charge receipt, and a reminder 7 days before a longer free trial turns into a charge. When a subscription's period ends, it charges its saved card on the Payment account that holds it (or ends the subscription, telling the Contact and staff once, when the Offer it pays for has closed or was deleted or the holder's access to it ended), and retries a failed renewal on the Sub-account's retry days; after the last retry it is cancelled or left unpaid, as the payment settings say. The Contact is told each time a payment fails, with a link to update their card, and the effective date when the subscription is cancelled. Staff see a failed payment in Needs attention until it is paid.",
                input: due_event(),
                output: z::object([("outcome", z::enumeration(&["renewed", "failed", "cancelled", "ended", "waiting"])), ("subscription", subscription().nullable())]),
                tables: vec!["payments.subscriptions", "payments.payments", "payments.refunds"],
                action_class: ActionClass::Compensatable,
                principals: vec![PrincipalKind::System],
                platform_calls: vec!["conversations.send", READ_MESSAGE, OFFER_ACCESS],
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
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: LOOK_TOOL,
                title: "Plan a lost renewal again",
                description: "The platform's own job, for a subscription whose renewal is no longer planned: plans it as ever. One whose day went by over a week ago is charged once, a week after its customer is told by email.",
                input: due_event(),
                output: z::object([]),
                tables: vec!["payments.subscriptions"],
                action_class: ActionClass::Compensatable,
                principals: vec![PrincipalKind::System],
                platform_calls: vec!["conversations.send", CANCEL_MESSAGE, READ_MESSAGE, OFFER_ACCESS],
                examples: vec![json!({
                    "eventId": EXAMPLE_ID,
                    "type": "payments.subscription.renewal-lost",
                    "recordKind": "subscription",
                    "recordId": EXAMPLE_ID,
                    "data": { "subscriptionId": EXAMPLE_ID },
                    "activityId": null,
                    "occurredAt": "2027-02-04T00:00:00.000Z",
                })],
                handler: handler(replan),
                ..Tool::default()
            },
        ),
    ]
}
