// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::record::{db_of, one};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, schedule_event};
use madops_base::shared::money::format;
use serde_json::{Map, Value, json};

use crate::plan_store::SubscriptionRow;
use crate::store::event;
use crate::tools::plan_events::account_event;

pub const SEAT_RECOVERY_TABLE: &str = "client_plan_pending_seat_renewals";
const MINUTE: i64 = 60_000;
const PENDING_WHERE: &str = "account_id = tenancy.account_id() AND sub_account_id = $1 AND subscription_id = $2";

fn warning_key(id: &str) -> String {
    format!("client-plans:seat-renewal:{id}")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub period_end_ms: i64,
    pub desired_seats: i64,
    pub payment_account_id: String,
    pub failure: String,
    pub attempts: i64,
}

pub async fn pending_seat_renewal(db: &Db, sub: &SubscriptionRow) -> Result<Option<Pending>, Error> {
    let row = one(
        db,
        &format!("SELECT period_end, desired_seats, payment_account_id, failure, attempts FROM client_plan_pending_seat_renewals WHERE {PENDING_WHERE}"),
        &[Param::from(sub.sub_account_id.as_str()), Param::from(sub.id.as_str())],
    )
    .await?;
    Ok(row.map(|r| Pending {
        period_end_ms: r.ms("period_end").unwrap_or(0),
        desired_seats: r.i64("desired_seats").unwrap_or(0),
        payment_account_id: r.string("payment_account_id"),
        failure: r.string("failure"),
        attempts: r.i64("attempts").unwrap_or(0),
    }))
}

pub async fn clear_seat_renewal(ctx: &Ctx, sub: &SubscriptionRow) -> Result<(), Error> {
    db_of(ctx)?
        .query(&format!("DELETE FROM client_plan_pending_seat_renewals WHERE {PENDING_WHERE}"), &[Param::from(sub.sub_account_id.as_str()), Param::from(sub.id.as_str())])
        .await?;
    ctx.activity.event(event(
        "client-plans.seat-renewal.closed",
        Some(&sub.sub_account_id),
        None,
        json!({ "subscriptionId": sub.id, "attentionResolved": warning_key(&sub.id) }),
    ));
    Ok(())
}

pub async fn retry_seat_renewal(ctx: &Ctx, sub: &SubscriptionRow, delay_ms: i64) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("recovering".into(), Value::Bool(true));
    schedule_event(
        db_of(ctx)?,
        &ScheduledEventInput {
            tool: Some("client-plans.seats.renew".into()),
            record_kind: Some("plan-subscription".into()),
            record_id: Some(sub.id.clone()),
            data: Some(data),
            now: Some(ctx.now()),
            ..ScheduledEventInput::new(format!("client-plans.seats-recover:{}", sub.id), "client-plans.seats-renew-due", EventAt::Ms(ctx.now() + delay_ms))
        },
    )
    .await
}

pub async fn record_seat_renewal_failure(ctx: &Ctx, sub: &SubscriptionRow, client_name: &str, wanted: i64, pending: Option<&Pending>, failure: &str, detail: &str) -> Result<(), Error> {
    let attempts = match pending {
        Some(p) if p.failure == failure => p.attempts + 1,
        _ => 1,
    };
    db_of(ctx)?
        .query(
            "INSERT INTO client_plan_pending_seat_renewals (sub_account_id, account_id, subscription_id, payment_account_id, period_end, desired_seats, failure, attempts)
     VALUES ($1, tenancy.account_id(), $2, $3, $4, $5, $6, $7) ON CONFLICT (sub_account_id, account_id, subscription_id)
     DO UPDATE SET payment_account_id = EXCLUDED.payment_account_id, desired_seats = EXCLUDED.desired_seats, failure = EXCLUDED.failure, attempts = EXCLUDED.attempts",
            &[
                Param::from(sub.sub_account_id.as_str()),
                Param::from(sub.id.as_str()),
                Param::from(sub.payment_account_id.as_str()),
                Param::from(sub.current_period_end.clone()),
                Param::from(wanted),
                Param::from(failure),
                Param::from(attempts),
            ],
        )
        .await?;
    let changed = match pending {
        None => true,
        Some(p) => p.desired_seats != wanted || p.failure != failure,
    };
    if changed {
        ctx.activity.event(event(
            "client-plans.seat-renewal.blocked",
            Some(&sub.sub_account_id),
            None,
            json!({
                "subscriptionId": sub.id,
                "attention": {
                    "key": warning_key(&sub.id),
                    "kind": "client-plans",
                    "title": format!("Check the renewal seat count for {client_name}"),
                    "detail": format!("The payment provider has not confirmed the change to {wanted} seats. {detail}"),
                    "about": { "kind": "plan-subscription", "id": sub.id },
                    "right": { "module": "client-plans", "action": "edit" },
                },
            }),
        ));
    }
    if failure == "unavailable" || (failure == "refused" && attempts < 3) {
        let minutes = (24 * 60).min(5 * 2_i64.pow((attempts - 1).clamp(0, 9) as u32));
        retry_seat_renewal(ctx, sub, minutes * MINUTE).await?;
    }
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    Ok(())
}

pub async fn report_unconfirmed_seat_payment(ctx: &Ctx, sub: &SubscriptionRow, client_name: &str, payment_id: &str, amount_micros: i64, currency: &str) -> Result<(), Error> {
    let Some(pending) = pending_seat_renewal(db_of(ctx)?, sub).await? else { return Ok(()) };
    let Some(end) = &sub.current_period_end else { return Ok(()) };
    if pending.payment_account_id != sub.payment_account_id || date_parse(end).is_some_and(|end| pending.period_end_ms > end) {
        return Ok(());
    }
    let amount = format(amount_micros, currency);
    ctx.activity.event(account_event(
        "client-plans.seat-renewal.payment-review",
        json!({
            "subscriptionId": sub.id,
            "paymentId": payment_id,
            "attention": {
                "key": format!("client-plans:seat-payment:{}:{payment_id}", sub.id),
                "kind": "client-plans",
                "news": true,
                "title": "Review a collected payment after an unconfirmed seat change",
                "detail": format!("The provider took {amount} from {client_name} before confirming {} seats. Decide whether they need a credit.", pending.desired_seats),
                "about": { "kind": "plan-subscription", "id": sub.id },
                "right": { "module": "client-plans", "action": "edit" },
            },
        }),
    ));
    Ok(())
}
