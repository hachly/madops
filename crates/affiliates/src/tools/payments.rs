// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::{Place, Taken, db_of, place_of, record_tool, rows, take_again, text};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler, WhenPaused};
use madops_base::z;
use serde_json::{Value, json};

use crate::earn::{Sale, earn, reverse, take_credited};
use crate::store::{MODULE, Take, take_referenced, with_place};
use crate::tools::commissions::{commission_reversed, commission_saved, load_commissions};

const SUCCEEDED: &str = "payments.payment.succeeded";
const REFUNDED: &str = "payments.refund.made";
const TAKEN_BACK: &str = "payments.payment.taken-back";
const REFUND_SETTLED: &str = "payments.refund.settled";
const DISPUTED: &str = "payments.dispute";
const PAYMENT_GET: &str = "payments.payments.get";

const MOVING: &str = "This payment's customer or the affiliate it credits kept changing (a Contact merge); nothing was earned or taken back. The job is tried again.";

#[derive(Clone, Debug)]
struct Payment {
    id: String,
    contact_id: Option<String>,
    amount_micros: i64,
    currency: String,
    refunded_micros: i64,
    product_ids: Vec<String>,
    coupon_code: Option<String>,
    paid_at: Option<String>,
    dispute_lost: bool,
}

fn safe_int(value: Option<&Value>) -> Option<i64> {
    let n = value?.as_f64()?;
    (n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0).then_some(n as i64)
}

fn nullable_text(value: Option<&Value>) -> Result<Option<String>, ()> {
    match value {
        Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        _ => Err(()),
    }
}

fn parse_payment(data: &Value) -> Result<Payment, Error> {
    let bad = || Error::other("payments.payments.get answered a payment of an unexpected shape");
    let amount = data.get("newMoney").filter(|a| a.is_object()).ok_or_else(bad)?;
    let refunded = data.get("refunded").filter(|a| a.is_object()).ok_or_else(bad)?;
    let amount_micros = safe_int(amount.get("amountMicros")).ok_or_else(bad)?;
    let currency = amount.get("currency").and_then(Value::as_str).ok_or_else(bad)?.to_owned();
    let refunded_micros = safe_int(refunded.get("amountMicros")).ok_or_else(bad)?;
    refunded.get("currency").and_then(Value::as_str).ok_or_else(bad)?;
    let product_ids = data.get("productIds").and_then(Value::as_array).ok_or_else(bad)?;
    if !product_ids.iter().all(Value::is_string) {
        return Err(bad());
    }
    let dispute_lost = match data.get("dispute") {
        Some(Value::Null) => false,
        Some(d @ Value::Object(_)) => {
            d.get("stage").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(bad)?;
            d.get("lost").and_then(Value::as_bool).ok_or_else(bad)?
        }
        _ => return Err(bad()),
    };
    Ok(Payment {
        id: data.get("id").and_then(Value::as_str).ok_or_else(bad)?.to_owned(),
        contact_id: nullable_text(data.get("contactId")).map_err(|()| bad())?,
        amount_micros,
        currency,
        refunded_micros,
        product_ids: product_ids.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        coupon_code: nullable_text(data.get("couponCode")).map_err(|()| bad())?,
        paid_at: nullable_text(data.get("paidAt")).map_err(|()| bad())?,
        dispute_lost,
    })
}

async fn read_payment(ctx: &Ctx, id: &str) -> Result<Option<Payment>, Error> {
    match ctx.tools().call(PAYMENT_GET, json!({ "id": id })).await? {
        CallResult::Ok { data, .. } => Ok(Some(parse_payment(&data)?)),
        CallResult::Err(error) if error.code.as_str() == "not_found" => Ok(None),
        CallResult::Err(error) => Err(Error::Tool(error)),
    }
}

async fn has_commissions(db: &Db, place: &Place, payment_id: &str) -> Result<bool, Error> {
    let found = rows(db, "SELECT id FROM affiliate_commissions WHERE sub_account_id = $1 AND account_id = $2 AND payment_id = $3 LIMIT 1", &with_place(place, vec![text(payment_id)])).await?;
    Ok(!found.is_empty())
}

fn sale_of(payment: &Payment) -> Result<Option<Sale>, Error> {
    let Some(paid_at) = &payment.paid_at else { return Ok(None) };
    if payment.amount_micros <= 0 {
        return Ok(None);
    }
    let at = date_parse(paid_at).ok_or_else(|| Error::other("Invalid time value"))?;
    Ok(Some(Sale {
        key: format!("payment:{}", payment.id),
        kind: "sale",
        payment_id: Some(payment.id.clone()),
        customer_contact_id: payment.contact_id.clone(),
        sale_micros: payment.amount_micros,
        currency: payment.currency.clone(),
        product_ids: Some(payment.product_ids.clone()),
        coupon_code: payment.coupon_code.clone(),
        at,
        description: None,
    }))
}

fn lost_of(payment: &Payment) -> i64 {
    payment.amount_micros.min(payment.refunded_micros + if payment.dispute_lost || payment.paid_at.is_none() { payment.amount_micros } else { 0 })
}

struct Taking {
    payment: Payment,
    sale: Option<Sale>,
    credited: Option<String>,
}

async fn take(ctx: &Ctx, db: &Db, place: &Place, record_id: &str, first_credit: bool) -> Result<Taken<Option<Taking>>, Error> {
    let Some(seen) = read_payment(ctx, record_id).await? else { return Ok(Taken::Done(None)) };
    let contacts: Vec<String> = seen.contact_id.iter().cloned().collect();
    take_referenced(db, place, Take { contacts: &contacts, ..Take::default() }).await?;
    let payment = read_payment(ctx, record_id).await?;
    let Some(payment) = payment.filter(|p| p.contact_id == seen.contact_id) else { return Ok(Taken::MovedSince) };
    if !first_credit || has_commissions(db, place, &payment.id).await? {
        return Ok(Taken::Done(Some(Taking { payment, sale: None, credited: None })));
    }
    let sale = sale_of(&payment)?;
    let credited = match &sale {
        None => None,
        Some(sale) => match take_credited(db, place, sale).await? {
            Taken::MovedSince => return Ok(Taken::MovedSince),
            Taken::Done(credited) => credited,
        },
    };
    if credited.is_some() && has_commissions(db, place, &payment.id).await? {
        return Ok(Taken::MovedSince);
    }
    Ok(Taken::Done(Some(Taking { payment, sale, credited })))
}

async fn apply(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(record_id) = input.get("recordId").and_then(Value::as_str).map(str::to_owned) else { return Ok(kept(&ctx, json!({ "earned": 0, "reversed": 0 }))) };
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let first_credit = input.get("type").and_then(Value::as_str) == Some(SUCCEEDED);
    let taken = take_again(db, MOVING, || take(&ctx, db, &place, &record_id, first_credit), None).await?;
    let Some(Taking { payment, sale, credited }) = taken else { return Ok(kept(&ctx, json!({ "earned": 0, "reversed": 0 }))) };
    let mut earned = 0;
    if let (Some(sale), Some(credited)) = (&sale, &credited) {
        let made = earn(&ctx, &place, sale, credited).await?;
        let fresh: Vec<String> = made.iter().filter(|e| e.made).map(|e| e.id.clone()).collect();
        let saved = load_commissions(db, &place, &fresh).await?;
        for c in &saved {
            commission_saved(&ctx, c, None);
        }
        earned = saved.len();
    }
    let mut reversed = 0;
    if !first_credit || lost_of(&payment) > 0 {
        db.query(
            "SELECT 1 FROM affiliates WHERE sub_account_id = $1 AND account_id = $2
        AND id IN (SELECT affiliate_id FROM affiliate_commissions WHERE sub_account_id = $1 AND account_id = $2 AND payment_id = $3) ORDER BY id FOR KEY SHARE",
            &with_place(&place, vec![text(&payment.id)]),
        )
        .await?;
        let of_payment = rows(
            db,
            "SELECT id FROM affiliate_commissions WHERE sub_account_id = $1 AND account_id = $2 AND payment_id = $3 ORDER BY id FOR UPDATE",
            &with_place(&place, vec![text(&payment.id)]),
        )
        .await?;
        let ids: Vec<String> = of_payment.iter().map(|r| r.string("id")).collect();
        let before: HashMap<String, _> = load_commissions(db, &place, &ids).await?.into_iter().map(|c| (c.id.clone(), c)).collect();
        let lost = if ids.is_empty() { 0 } else { lost_of(read_payment(&ctx, &payment.id).await?.as_ref().unwrap_or(&payment)) };
        let at = iso_ms(ctx.now());
        let changed_ids = reverse(db, &place, &payment.id, lost, &at).await?;
        let after = load_commissions(db, &place, &changed_ids).await?;
        for c in &after {
            let was = before.get(&c.id);
            commission_saved(&ctx, c, was);
            if let Some(was) = was {
                commission_reversed(&ctx, c, was, &at);
            }
        }
        reversed = after.len();
    }
    let answer = json!({ "earned": earned, "reversed": reversed });
    Ok(if ctx.activity.recorded() { answer } else { kept(&ctx, answer) })
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "affiliates.payments.apply",
        title: "Apply a payment to affiliate commissions",
        description: "The platform's own job on each payment that succeeded or was taken back, refund and dispute: credits the affiliate who referred the customer (or whose coupon they used) with their commission once, and takes back each commission's share of what the payment lost to refunds, a lost dispute or being taken back, and gives it back when the refund fails: on the same commission, or, where a payout already withheld it, as a commission of its own.",
        input: madops_base::event_jobs::event_job_input(),
        output: z::object([("earned", z::number().int()), ("reversed", z::number().int())]),
        tables: vec!["affiliate_commissions", "affiliate_referrals"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A commission is money owed; a refund or a lost dispute corrects it, never undo."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        on_events: vec![SUCCEEDED, REFUNDED, REFUND_SETTLED, TAKEN_BACK, DISPUTED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![PAYMENT_GET],
        examples: vec![json!({ "eventId": "00000000-0000-7000-8000-000000000000", "type": SUCCEEDED, "recordKind": "payment", "recordId": "00000000-0000-7000-8000-000000000000" })],
        handler: handler(apply),
        ..Tool::default()
    })]
}
