// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;

use madops_base::attention::fix_page;
use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::Place;
use madops_base::record::state::{Taken, take_again};
use madops_base::seams::engine::due_event;
use madops_base::seams::payment_providers::{CancelChargeRequest, FoundCharge, IDEMPOTENCY_WINDOW_MS, NOTHING_IS_FINAL_MS, OptionalMethod, RefundStatus};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Tool, VisitorEntry, WhenPaused, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::{GAVE_WAY, Named, SEND_MESSAGE, account_of, business_event, call_error, db_of, invalid, not_found, page_links, pay_tool, place_of, provider_of, records_named, retake_under, sql_one, sql_rows, staff_and_visitors, take_referenced, to_payer, visitor_on};
use crate::deps::{Deps, deps};
use crate::ledger::{CARD_METHODS, PAID_BY_HAND, Paid, ReceiptAbout, as_taken, ask_refund_again, lock_provider_key, payment_key, provider_word, receipt, refund_word, settle_charge, settle_refund, stands_alone, took, took_payment};
use crate::manual_methods::awaits_by_hand;
use crate::money::format;
use crate::references::{REPORT_TOOLS, report_paid, report_takes};
use crate::renewals::keep_renewal;
use crate::schemas::{EXAMPLE_ID, bank_check, checkout, id, payment};
use crate::store::{page_closed, payment_out, payment_row, subscription_charge, unanswered};
use crate::tools::sales::{CLOSED_WAITING, PRICED_WITH, checkout_out, checkout_row, checkout_settled, reported_checkout, seen};
use crate::tools::subscriptions::{subscription_payment_settled, try_runner};
use crate::util::{arr, b, get, ms_of, n, s, st, unique};

struct Settling {
    records: Vec<String>,
    changes: Vec<String>,
}

fn strings_of(value: &Value, key: &str) -> Vec<Option<String>> {
    arr(value, key).iter().map(|v| v.as_str().map(str::to_owned)).collect()
}

async fn settle_records(ctx: &Ctx, place: &Place, payment_ids: &[String], also: &[Option<String>]) -> Result<Settling, Error> {
    let db = db_of(ctx)?;
    let found = sql_rows(
        db,
        "SELECT checkout_id, subscription_id, invoice_id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), crate::util::ids(&unique(payment_ids.iter().cloned()))],
    )
    .await?;
    let ids = |key: &str| unique(found.iter().filter_map(|r| s(r, key)));
    let checkouts = ids("checkout_id");
    let mut records: Vec<String> = Vec::new();
    for named in [
        records_named(db, place, "payment", payment_ids).await?,
        records_named(db, place, "checkout", &checkouts).await?,
        records_named(db, place, "subscription", &ids("subscription_id")).await?,
        records_named(db, place, "invoice", &ids("invoice_id")).await?,
        also.iter().flatten().filter(|id| !id.is_empty()).cloned().collect(),
    ] {
        records = unique(records.into_iter().chain(named));
    }
    let mut reported: Vec<Value> = Vec::new();
    for checkout_id in &checkouts {
        if let Some(checkout) = reported_checkout(db, place, Some(checkout_id), None).await? {
            reported.push(checkout);
        }
    }
    let named = report_takes(ctx, &reported).await?;
    records = unique(records.into_iter().chain(named.records));
    Ok(Settling { records, changes: unique(named.changes) })
}

pub async fn take_for_settle<F, Fut>(ctx: &Ctx, place: &Place, read: F) -> Result<(), Error>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<Value, Error>>,
{
    let db = db_of(ctx)?;
    take_again(
        db,
        GAVE_WAY,
        || async {
            let asked = read().await?;
            let first = settle_records(ctx, place, &unique(strings_of(&asked, "paymentIds").into_iter().flatten()), &strings_of(&asked, "also")).await?;
            let taken: Vec<Option<String>> = first.records.iter().cloned().map(Some).collect();
            take_referenced(ctx, place, &taken, &first.changes).await?;
            let again = read().await?;
            let now = settle_records(ctx, place, &unique(strings_of(&again, "paymentIds").into_iter().flatten()), &strings_of(&again, "also")).await?;
            let same = now.records.iter().all(|id| first.records.contains(id)) && now.changes.iter().all(|id| first.changes.contains(id));
            Ok(if same { Taken::Done(()) } else { Taken::MovedSince })
        },
        None,
    )
    .await
}

pub async fn settle_payment(ctx: &Ctx, deps: &Deps, place: &Place, payment: &Value, provider_payment_id: Option<&str>, succeeded: bool, reason: Option<&str>) -> Result<Option<Value>, Error> {
    let db = db_of(ctx)?;
    if st(payment, "status") != "processing" {
        return Ok(None);
    }
    let outcome = if succeeded { "succeeded" } else { "failed" };
    let settled = settle_charge(ctx, place, payment, provider_payment_id, outcome, if succeeded { None } else { Some(reason.unwrap_or("The payment failed.")) }).await?;
    if let Some(checkout_id) = s(&settled, "checkout_id").filter(|c| !c.is_empty()) {
        if succeeded {
            let checkout = sql_one(
                db,
                "SELECT id, items, reference, order_id AS \"orderId\" FROM payments.checkouts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND payment_id = $4",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), checkout_id.as_str(), st(&settled, "id")],
            )
            .await?;
            if let Some(checkout) = checkout {
                report_paid(ctx, deps, place, &checkout, Some(&settled), None).await?;
            }
        }
        checkout_settled(ctx, deps, place, &settled, outcome, reason).await?;
    }
    subscription_payment_settled(ctx, deps, place, &settled, outcome).await?;
    if succeeded && get(&settled, "checkout_id").is_null() && !subscription_charge(&settled) && !b(&settled, "duplicate") {
        let id = st(&settled, "id");
        receipt(ctx, db, place, ReceiptAbout { kind: "payment", id: &id }, s(&settled, "contact_id").as_deref(), Paid::Payment, n(&settled, "amount_micros"), &st(&settled, "currency"), None, None).await?;
    }
    Ok(Some(settled))
}

fn check_of(found: &FoundCharge) -> Value {
    match found {
        FoundCharge::ActionRequired { check, .. } => json!({ "url": check.url }),
        _ => Value::Null,
    }
}

pub async fn settle_from_provider(ctx: &Ctx, deps: &Deps, place: &Place, payment: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let (Some(payment_account_id), Some(key)) = (s(payment, "payment_account_id"), s(payment, "provider_key")) else {
        return Ok(json!({ "payment": payment, "check": null }));
    };
    if st(payment, "status") != "processing" {
        return Ok(json!({ "payment": payment, "check": null }));
    }
    let Some(account) = account_of(db, &ctx.tenant, &payment_account_id, false).await? else { return Ok(json!({ "payment": payment, "check": null })) };
    lock_provider_key(db, &st(&account, "id"), &key).await?;
    let now = payment_row(db, place, &st(payment, "id"), true).await?;
    let Some(now) = now.filter(|p| st(p, "status") == "processing") else {
        return Ok(json!({ "payment": payment_row(db, place, &st(payment, "id"), false).await?.unwrap_or_else(|| payment.clone()), "check": null }));
    };
    let provider = provider_of(deps, &st(&account, "provider")).await?;
    let found = provider_word(&provider, &account, &now).await.ok().flatten();
    let Some(found) = found else { return Ok(json!({ "payment": now, "check": null })) };
    let settled = match &found {
        FoundCharge::Processing { .. } => return Ok(json!({ "payment": now, "check": null })),
        FoundCharge::ActionRequired { .. } => return Ok(json!({ "payment": now, "check": check_of(&found) })),
        FoundCharge::Succeeded { id, .. } => settle_payment(ctx, deps, place, &as_taken(&now, took(&found)), Some(id), true, None).await?,
        FoundCharge::Failed { id, reason } => settle_payment(ctx, deps, place, &now, Some(id), false, Some(reason)).await?,
    };
    Ok(json!({ "payment": settled.unwrap_or(now), "check": null }))
}

pub async fn call_off_open(ctx: &Ctx, deps: &Deps, place: &Place, payment_id: &str, given_away: bool) -> Result<(), Error> {
    let (next, why) = if given_away { ("give the appointment to someone else", GIVEN_AWAY) } else { ("take the money another way", PAID_BY_HAND) };
    let db = db_of(ctx)?;
    take_for_settle(ctx, place, || async { Ok(json!({ "paymentIds": [payment_id] })) }).await?;
    let Some(seen) = payment_row(db, place, payment_id, false).await? else { return Ok(()) };
    let amount = format(n(&seen, "amount_micros"), &st(&seen, "currency"));
    let how = if CARD_METHODS.contains(&st(&seen, "method").as_str()) { "by card" } else { "online" };
    let refused = |message: String| Err(invalid("id", message).into());
    let no_answer = || refused(format!("The payment provider has not said whether the {amount} they paid {how} went through. Try again in a few minutes, before you {next}."));
    let (Some(account_id), Some(key)) = (s(&seen, "payment_account_id"), s(&seen, "provider_key")) else { return Ok(()) };
    let Some(account) = account_of(db, &ctx.tenant, &account_id, false).await? else { return no_answer() };
    lock_provider_key(db, &account_id, &key).await?;
    let Some(payment) = payment_row(db, place, payment_id, true).await? else { return Ok(()) };
    let paid = || if given_away { Ok(()) } else { refused(format!("They have already paid {amount} {how}, so do not take it again.")) };
    match st(&payment, "status").as_str() {
        "processing" => {}
        "succeeded" => return paid(),
        _ => return Ok(()),
    }
    let provider = provider_of(deps, &st(&account, "provider")).await?;
    let Ok(Some(mut found)) = provider_word(&provider, &account, &payment).await else { return no_answer() };
    if !matches!(found, FoundCharge::Succeeded { .. } | FoundCharge::Failed { .. }) {
        let asked = CancelChargeRequest { provider_account_id: st(&account, "provider_account_id"), payment_id: found.id().to_owned() };
        found = provider.cancel_charge(asked).await.and_then(Result::ok).unwrap_or(found);
    }
    match found {
        FoundCharge::Succeeded { .. } => paid(),
        FoundCharge::Failed { id, .. } => settle_payment(ctx, deps, place, &payment, Some(&id), false, Some(why)).await.map(|_| ()),
        _ => refused(format!("The {amount} they paid {how} is still with their bank and cannot be stopped. Wait for the bank's answer before you {next}.")),
    }
}

pub async fn end_awaited_cash(ctx: &Ctx, deps: &Deps, place: &Place, payment_id: &str, given_away: bool) -> Result<(), Error> {
    take_for_settle(ctx, place, || async { Ok(json!({ "paymentIds": [payment_id] })) }).await?;
    if let Some(cash) = payment_row(db_of(ctx)?, place, payment_id, true).await?.filter(awaits_by_hand) {
        settle_payment(ctx, deps, place, &cash, None, false, Some(if given_away { GIVEN_AWAY } else { CANCELLED })).await?;
    }
    Ok(())
}

const CANCELLED: &str = "What it was for was cancelled before it was paid.";
const GIVEN_AWAY: &str = "What it was for went to someone else before it was paid.";
const CALLED_OFF: &str = "What it was for was cancelled before the bank confirmed this payment.";
const NEVER_ASKED: &str = "The bank wanted this payment confirmed, and the payer could not be asked. Nothing was taken.";
pub const LOOK_TOOL: &str = "payments.charges.look";
const LOOK_BATCH: i64 = 50;
const NEVER_RECEIVED_MS: f64 = 60.0 * 60_000.0;
const CHECK_WAIT_MS: f64 = 24.0 * 3_600_000.0;
const ON_ITS_WAY_MS: f64 = 14.0 * 24.0 * 3_600_000.0;

fn attention(ctx: &Ctx, place: &Place, payment: &Value, message: &str) {
    let id = st(payment, "id");
    let item = json!({
        "key": payment_key(&id),
        "kind": "payments",
        "title": "A payment is not confirmed",
        "detail": message,
        "about": { "kind": "payment", "id": id },
        "fix": { "label": "Open payment settings", "tool": null, "input": null, "url": fix_page(Some(&place.sub_account_id), "settings/payment-accounts") },
        "right": { "module": "payments", "action": "manage-settings" },
    });
    business_event(ctx, "payments.needs-attention", Some(&place.sub_account_id), json!({ "paymentId": id, "message": message, "attention": item }));
}

async fn renew_now(ctx: &Ctx, subscription_id: Option<&str>) -> Result<(), Error> {
    match subscription_id {
        Some(id) => keep_renewal(ctx, id, ctx.now()).await,
        None => Ok(()),
    }
}

async fn look_at(ctx: &Ctx, deps: &Deps, place: &Place, seen_row: &Value, pending_ms: f64, gap_ms: f64) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let (Some(payment_account_id), Some(key)) = (s(seen_row, "payment_account_id"), s(seen_row, "provider_key")) else { return Ok(()) };
    let Some(account) = account_of(db, &ctx.tenant, &payment_account_id, false).await? else { return Ok(()) };
    lock_provider_key(db, &st(&account, "id"), &key).await?;
    let Some(payment) = payment_row(db, place, &st(seen_row, "id"), true).await?.filter(|p| st(p, "status") == "processing") else { return Ok(()) };
    let provider = provider_of(deps, &st(&account, "provider")).await?;
    let crossed = |limit: f64| pending_ms >= limit && pending_ms < limit + gap_ms;
    let amount = format(n(&payment, "amount_micros"), &st(&payment, "currency"));
    let runner = try_runner(db, place, &payment).await?;
    if !provider.offers(OptionalMethod::FindCharge) {
        if runner != Some("timers") && unanswered(&payment) && crossed(IDEMPOTENCY_WINDOW_MS as f64) {
            attention(ctx, place, &payment, &format!("The payment provider never said whether a payment of {amount} went through, and it cannot be asked: check it in the Payment account."));
        }
        return Ok(());
    }
    let Ok(found) = provider_word(&provider, &account, &payment).await else {
        if runner != Some("timers") && crossed(ON_ITS_WAY_MS) {
            attention(ctx, place, &payment, &format!("Two weeks after a payment of {amount} began, the payment provider still does not tell us whether it went through: check it in the Payment account."));
        }
        return Ok(());
    };
    let renewing = s(&payment, "subscription_id").filter(|_| runner == Some("timers"));
    let Some(found) = found else {
        let over = match (&renewing, ms_of(get(&payment, "created_at"))) {
            (Some(_), asked) => asked.is_some_and(|at| ctx.now() - at >= NOTHING_IS_FINAL_MS),
            (None, _) => pending_ms >= NEVER_RECEIVED_MS,
        };
        if over && unanswered(&payment) {
            settle_payment(ctx, deps, place, &payment, None, false, Some("The payment provider never received this payment, so nothing was taken.")).await?;
            renew_now(ctx, renewing.as_deref()).await?;
        }
        return Ok(());
    };
    match &found {
        FoundCharge::Succeeded { id, .. } => {
            settle_payment(ctx, deps, place, &as_taken(&payment, took(&found)), Some(id), true, None).await?;
            return Ok(());
        }
        FoundCharge::Failed { id, reason } => {
            settle_payment(ctx, deps, place, &payment, Some(id), false, Some(reason)).await?;
            renew_now(ctx, renewing.as_deref()).await?;
            return Ok(());
        }
        FoundCharge::Processing { .. } if runner == Some("timers") && unanswered(&payment) => return Ok(()),
        _ => {}
    }
    let unheard = unanswered(&payment) && stands_alone(&payment);
    let now = if unanswered(&payment) && !unheard { settle_charge(ctx, place, &payment, Some(found.id()), "processing", None).await? } else { payment.clone() };
    let closed = page_closed(db, place, &payment).await?;
    let waits = matches!(found, FoundCharge::ActionRequired { .. });
    let over = waits && (unheard || (runner != Some("timers") && (runner == Some("none") || pending_ms >= CHECK_WAIT_MS)));
    if (closed || over) && provider.offers(OptionalMethod::CancelCharge) {
        let off = provider.cancel_charge(CancelChargeRequest { provider_account_id: st(&account, "provider_account_id"), payment_id: found.id().to_owned() }).await.and_then(Result::ok);
        match off {
            Some(off @ FoundCharge::Succeeded { .. }) => {
                settle_payment(ctx, deps, place, &as_taken(&now, took(&off)), Some(off.id()), true, None).await?;
                return Ok(());
            }
            Some(FoundCharge::Failed { id, .. }) => {
                let why = match (closed, unheard) {
                    (true, _) => CALLED_OFF,
                    (_, true) => NEVER_ASKED,
                    _ => "Your bank asked you to confirm this payment, and it was not confirmed in time.",
                };
                settle_payment(ctx, deps, place, &now, Some(&id), false, Some(why)).await?;
                return Ok(());
            }
            _ => {}
        }
    }
    if waits {
        return Ok(());
    }
    if crossed(ON_ITS_WAY_MS) {
        attention(ctx, place, &now, &format!("A payment of {amount} is still on its way at the payment provider after two weeks: check it in the Payment account."));
    }
    Ok(())
}

pub const REFUND_LOOK_TOOL: &str = "payments.refunds.look";

fn refund_attention(ctx: &Ctx, place: &Place, payment: &Value, refunded: &Value, title: &str, detail: &str) {
    let refund_id = st(refunded, "id");
    business_event(
        ctx,
        "payments.needs-attention",
        Some(&place.sub_account_id),
        json!({
            "paymentId": get(payment, "id"),
            "refundId": refund_id,
            "message": detail,
            "attention": {
                "key": format!("refund-unknown:{refund_id}"),
                "kind": "refund-unknown",
                "title": title,
                "detail": detail,
                "about": { "kind": "payment", "id": get(payment, "id") },
                "fix": { "label": "Open payment settings", "tool": null, "input": null, "url": fix_page(Some(&place.sub_account_id), "settings/payment-accounts") },
                "deadline": null,
                "right": { "module": "payments", "action": "refund" },
            },
        }),
    );
}

async fn look_at_refund(ctx: &Ctx, deps: &Deps, place: &Place, seen_row: &Value, pending_ms: f64, before_ms: Option<f64>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let (Some(payment_account_id), Some(key)) = (s(seen_row, "payment_account_id"), s(seen_row, "provider_key")) else { return Ok(()) };
    let Some(account) = took_payment(db, place, &payment_account_id).await? else { return Ok(()) };
    lock_provider_key(db, &st(&account, "id"), &key).await?;
    let Some(payment) = payment_row(db, place, &st(seen_row, "payment_id"), true).await? else { return Ok(()) };
    let refunded = sql_one(
        db,
        "SELECT * FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'pending' AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(seen_row, "id")],
    )
    .await?;
    let Some(refunded) = refunded else { return Ok(()) };
    let provider = deps.provider(&st(&account, "provider")).await?;
    let age = pending_ms.max((ctx.now() - ms_of(get(&refunded, "created_at")).unwrap_or(0)) as f64);
    let before = before_ms.map(|b| age - (pending_ms - b));
    let first_past = |limit: f64| age >= limit && before.is_none_or(|b| b < limit);
    let amount = format(n(&refunded, "amount_micros"), &st(&refunded, "currency"));
    let word = match &provider {
        None => None,
        Some(p) => refund_word(p, &account, &payment, &refunded).await.ok(),
    };
    if let Some(Some(found)) = &word {
        if found.status != RefundStatus::Pending {
            let (status, reason) = if found.status == RefundStatus::Failed { ("failed", Some("The payment provider could not make the refund.")) } else { ("succeeded", None) };
            settle_refund(ctx, place, &payment, &refunded, status, Some(&found.id), reason).await?;
            return Ok(());
        }
        settle_refund(ctx, place, &payment, &refunded, "pending", Some(&found.id), None).await?;
        if first_past(ON_ITS_WAY_MS) {
            refund_attention(
                ctx,
                place,
                &payment,
                &refunded,
                &format!("A refund of {amount} is still on its way"),
                &format!("A refund of {amount} is still on its way at the payment provider after two weeks: check it in the Payment account."),
            );
        }
        return Ok(());
    }
    if let Some(provider) = &provider {
        if age < IDEMPOTENCY_WINDOW_MS as f64 {
            ask_refund_again(ctx, provider, place, &account, &payment, &refunded).await?;
            return Ok(());
        }
        if word.is_some() && provider.offers(OptionalMethod::FindRefund) && age >= NOTHING_IS_FINAL_MS as f64 && get(&refunded, "provider_refund_id").is_null() {
            settle_refund(ctx, place, &payment, &refunded, "failed", None, Some("The payment provider never received this refund, so nothing was given back.")).await?;
            return Ok(());
        }
    }
    if first_past(NOTHING_IS_FINAL_MS as f64) {
        refund_attention(
            ctx,
            place,
            &payment,
            &refunded,
            &format!("A refund of {amount} has no answer from the payment provider"),
            &format!("The payment provider never said whether it made a refund of {amount}, and it cannot be asked again now without the risk of refunding twice: check in the Payment account whether it was made. Until the provider says, the amount stays held off the payment."),
        );
    }
    Ok(())
}

fn number_of(row: &Value, key: &str) -> f64 {
    s(row, key).and_then(|t| t.trim().parse::<f64>().ok()).unwrap_or(0.0)
}

async fn look(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let due = sql_rows(
        db,
        &format!(
            "SELECT p.*, (extract(epoch FROM now() - l.first_seen) * 1000)::bigint::text AS pending_ms, (extract(epoch FROM l.next_at - now()) * 1000)::bigint::text AS gap_ms
           FROM payments.payments p LEFT JOIN payments.charge_looks l ON l.sub_account_id = p.sub_account_id AND l.account_id = p.account_id AND l.payment_id = p.id
           LEFT JOIN payments.checkouts c ON c.sub_account_id = p.sub_account_id AND c.account_id = p.account_id AND c.id = p.checkout_id AND c.payment_id = p.id
          WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.status = 'processing' AND p.provider_key IS NOT NULL AND p.deleted_at IS NULL
            AND (l.raised_at > now() - interval '10 minutes' OR c.status = 'closed')
          ORDER BY l.first_seen LIMIT {LOOK_BATCH}"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?;
    if !due.is_empty() {
        let ids: Vec<Value> = due.iter().map(|p| get(p, "id").clone()).collect();
        take_for_settle(&ctx, &place, || {
            let ids = ids.clone();
            async move { Ok(json!({ "paymentIds": ids })) }
        })
        .await?;
    }
    for payment in &due {
        look_at(&ctx, &deps, &place, payment, number_of(payment, "pending_ms"), number_of(payment, "gap_ms").max(60_000.0)).await?;
    }
    let out = json!({ "looked": due.len() });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn look_now(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let due = json!({ "eventId": get(&input, "eventId"), "type": get(&input, "type"), "recordKind": null, "recordId": null, "data": {}, "activityId": null, "occurredAt": iso_ms(ctx.now()) });
    call_error(ctx.tools().call(LOOK_TOOL, due).await?)
}

async fn refund_look(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let due = sql_rows(
        db,
        &format!(
            "SELECT r.*, (extract(epoch FROM now() - l.first_seen) * 1000)::bigint::text AS pending_ms, (extract(epoch FROM l.pending_before) * 1000)::bigint::text AS before_ms
           FROM payments.refunds r JOIN payments.refund_looks l ON l.sub_account_id = r.sub_account_id AND l.account_id = r.account_id AND l.refund_id = r.id
          WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.status = 'pending' AND r.provider_key IS NOT NULL AND r.deleted_at IS NULL
            AND l.raised_at > now() - interval '10 minutes'
          ORDER BY l.first_seen LIMIT {LOOK_BATCH}"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?;
    if !due.is_empty() {
        let ids: Vec<Value> = due.iter().map(|r| get(r, "payment_id").clone()).collect();
        take_for_settle(&ctx, &place, || {
            let ids = ids.clone();
            async move { Ok(json!({ "paymentIds": ids })) }
        })
        .await?;
    }
    for refunded in &due {
        let before = if get(refunded, "before_ms").is_null() { None } else { Some(number_of(refunded, "before_ms")) };
        look_at_refund(&ctx, &deps, &place, refunded, number_of(refunded, "pending_ms"), before).await?;
    }
    let out = json!({ "looked": due.len() });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn checked(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let checkout_id = st(&input, "checkoutId");
    let Some(peek) = checkout_row(db, &place, &checkout_id, false).await? else { return Err(not_found().into()) };
    let row = retake_under(
        &ctx,
        &place,
        "checkout",
        std::slice::from_ref(&checkout_id),
        || checkout_row(db, &place, &checkout_id, true),
        || async {
            let named = report_takes(&ctx, std::slice::from_ref(&peek)).await?;
            Ok(Named { also: named.records.into_iter().map(Some).collect(), changes: named.changes })
        },
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    if ctx.tenant.principal.kind != PrincipalKind::Visitor {
        if let Some(contact_id) = s(&row, "contact_id") {
            if !seen(&ctx, &place, &[Some(contact_id.clone())]).await?.has(&contact_id) {
                return Err(not_found().into());
            }
        }
    }
    let asked_payment = s(&input, "paymentId");
    let payment_id = asked_payment.clone().or_else(|| s(&row, "payment_id"));
    let payment = match &payment_id {
        None => None,
        Some(id) => payment_row(db, &place, id, false).await?,
    };
    if asked_payment.is_some() && payment.as_ref().and_then(|p| s(p, "checkout_id")) != s(&row, "id") {
        return Err(not_found().into());
    }
    let now = match &payment {
        None => None,
        Some(p) => Some(settle_from_provider(&ctx, &deps, &place, p).await?),
    };
    let Some(after) = checkout_row(db, &place, &st(&row, "id"), false).await? else { return Err(not_found().into()) };
    let links = page_links(&deps, &place).await?;
    let out = json!({
        "checkout": checkout_out(&ctx, &deps, &place, &after, &links, None, &json!({})).await?,
        "payment": now.as_ref().map_or(Value::Null, |n| payment_out(get(n, "payment"))),
        "check": now.as_ref().map_or(Value::Null, |n| get(n, "check").clone()),
    });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

pub fn tools() -> Vec<Tool> {
    let due_example = |event: &str, kind: &str| json!({ "eventId": event, "type": kind, "recordKind": null, "recordId": null, "data": {}, "activityId": null, "occurredAt": "2027-02-04T00:00:00.000Z" });
    let mut includes = [&[SEND_MESSAGE][..], &PRICED_WITH[..]].concat();
    includes.extend(REPORT_TOOLS);
    vec![
        to_payer(pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.checkout-pages.checked",
                visitor: Some(VisitorEntry { may_call: [&PRICED_WITH[..], &REPORT_TOOLS[..]].concat(), ..visitor_on("payments.checkout", "checkoutId") }),
                title: "Finish a checkout's bank check",
                description: "After the payer's own bank check (3D Secure) on a checkout's pay page, which payments.checkouts.complete answered (checks), or that an upsell bought there answered (payments.upsells.accept's payment check; paymentId names that payment): asks the payment provider how the payment stands now and settles it as the provider's signed event would. Paid, its order is paid and its receipt goes; failed, the checkout fails, its order gives back what it took, and it can be paid again with another card, while an order placed before to be paid by hand stands and waits for that again (a failed upsell ends its own order and subscription, the checkout stands); still waiting, it answers the check again. The page's own word never settles it, only the provider's.",
                input: z::object([("checkoutId", id()), ("paymentId", id().optional())]),
                output: z::object([("checkout", checkout()), ("payment", payment().nullable()), ("check", bank_check().nullable())]),
                tables: vec!["payments.checkouts", "payments.orders", "payments.payments", "payments.variants", "payments.gift_cards", "payments.coupons", "payments.subscriptions", "payments.refunds", "payments.card_links"],
                action_class: ActionClass::Compensatable,
                includes,
                principals: staff_and_visitors(),
                examples: vec![json!({ "checkoutId": EXAMPLE_ID })],
                handler: handler(checked),
                ..Tool::default()
            },
        )),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: LOOK_TOOL,
                title: "Look again at pending charges",
                description: "For the platform's timers only: looks again, 50 a run, at this Sub-account's charges kept pending whose provider has not said how they ended: settles each on the provider's word as its signed event would (what it paid for following once), marks one the provider never received failed (its checkout's order lets go of what it took), calls off a payment whose payer never passed their bank's check in a day, or at once when what it was for was cancelled (its checkout closed), and shows staff in Needs attention one still unknown when the provider's key window ends.",
                input: due_event(),
                output: z::object([("looked", z::number().int().nonnegative())]),
                tables: vec!["payments.payments", "payments.checkouts", "payments.orders", "payments.invoices", "payments.variants", "payments.coupons", "payments.gift_cards", "payments.subscriptions", "payments.refunds", "payments.card_links"],
                action_class: ActionClass::Compensatable,
                principals: vec![PrincipalKind::System],
                settles: true,
                platform_calls: vec![SEND_MESSAGE],
                examples: vec![due_example("0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "payments.charges-look")],
                handler: handler(look),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.checkouts.call-off",
                title: "Call off a closed checkout's waiting payment",
                description: "The platform's own job: once a checkout closes because what it was for was cancelled while its payment still waits for the payer's bank, payments.charges.look calls that payment off at the payment provider at once, so it can no longer be taken. One that went through first stays paid, and staff are told what it was for was cancelled.",
                input: madops_base::kit::event_job_input(),
                output: z::object([("looked", z::number().int().nonnegative())]),
                tables: vec!["payments.payments"],
                action_class: ActionClass::Compensatable,
                includes: vec![LOOK_TOOL],
                principals: vec![PrincipalKind::System],
                on_events: vec![CLOSED_WAITING],
                when_paused: Some(WhenPaused::Hold),
                examples: vec![json!({ "eventId": EXAMPLE_ID, "type": CLOSED_WAITING, "recordKind": "payment", "recordId": EXAMPLE_ID })],
                handler: handler(look_now),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: REFUND_LOOK_TOOL,
                title: "Look again at pending refunds",
                description: "For the platform's timers only: looks again, 50 a run, at this Sub-account's refunds kept pending whose provider has not said how they ended: reads each by the key it was asked under and settles it on the provider's word as its signed event would (a failed one gives its amount back to the payment); one the provider holds none of is asked again under the same key with the same request while the provider keeps that key, so it answers the refund it made or makes it once; past that, staff see it in Needs attention once.",
                input: due_event(),
                output: z::object([("looked", z::number().int().nonnegative())]),
                tables: vec!["payments.refunds", "payments.payments", "payments.invoices"],
                action_class: ActionClass::Compensatable,
                principals: vec![PrincipalKind::System],
                settles: true,
                platform_calls: vec![SEND_MESSAGE],
                examples: vec![due_example("0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c", "payments.refunds-look")],
                handler: handler(refund_look),
                ..Tool::default()
            },
        ),
    ]
}
