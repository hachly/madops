// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::seams::engine::{ScheduledEventInput, schedule_event};
use madops_base::shared::wall_clock::months_after;
use serde_json::{Map, Value, json};

use crate::common::db_of;
use crate::util::{get, ms_of};

pub const RENEW_TOOL: &str = "payments.subscriptions.renew";
pub const RENEW_EVENT: &str = "payments.subscription-due";
pub const FIRST_RECEIPT: &str = "payments.subscription.receipt-due";
pub const DAY_MS: i64 = 86_400_000;

pub fn renew_key(subscription_id: &str) -> String {
    format!("payments.subscription-renew:{subscription_id}")
}

pub async fn keep_renewal(ctx: &Ctx, subscription_id: &str, at: i64) -> Result<(), Error> {
    schedule_subscription(ctx, subscription_id, ScheduledEventInput::new(renew_key(subscription_id), RENEW_EVENT, at), Map::new()).await
}

pub async fn queue_first_receipt(ctx: &Ctx, subscription_id: &str, payment_id: &str) -> Result<(), Error> {
    let event = ScheduledEventInput::new(format!("payments.subscription-receipt:{subscription_id}"), FIRST_RECEIPT, ctx.now());
    schedule_subscription(ctx, subscription_id, event, Map::from_iter([("paymentId".into(), json!(payment_id))])).await
}

async fn schedule_subscription(ctx: &Ctx, subscription_id: &str, event: ScheduledEventInput, mut data: Map<String, Value>) -> Result<(), Error> {
    data.insert("subscriptionId".into(), json!(subscription_id));
    let input = ScheduledEventInput {
        record_kind: Some("subscription".into()),
        record_id: Some(subscription_id.to_owned()),
        data: Some(data),
        now: Some(ctx.now()),
        tool: Some(RENEW_TOOL.into()),
        ..event
    };
    schedule_event(db_of(ctx)?, &input).await
}

#[derive(Clone, Debug)]
pub struct Cycle {
    pub interval: Option<String>,
    pub every: Option<i64>,
}

pub fn period_end(anchor: i64, cycle: &Cycle, k: i64) -> i64 {
    let n = cycle.every.unwrap_or(1) * k;
    match cycle.interval.as_deref() {
        Some("year") => months_after(anchor, 12 * n),
        Some("week") => anchor + 7 * n * DAY_MS,
        Some("day") => anchor + n * DAY_MS,
        _ => months_after(anchor, n),
    }
}

fn average_days(interval: &str) -> f64 {
    match interval {
        "day" => 1.0,
        "week" => 7.0,
        "year" => 365.25,
        _ => 30.44,
    }
}

fn end_at_or_before(anchor: i64, cycle: &Cycle, at: i64) -> i64 {
    let length = average_days(cycle.interval.as_deref().unwrap_or("month")) * cycle.every.unwrap_or(1) as f64 * DAY_MS as f64;
    let mut k = ((at - anchor) as f64 / length).floor() as i64;
    while period_end(anchor, cycle, k) > at {
        k -= 1;
    }
    while period_end(anchor, cycle, k + 1) <= at {
        k += 1;
    }
    k
}

pub fn period_end_after(anchor: i64, cycle: &Cycle, at: i64, or_at: bool) -> i64 {
    let k = end_at_or_before(anchor, cycle, at);
    if or_at && period_end(anchor, cycle, k) == at { at } else { period_end(anchor, cycle, k + 1) }
}

pub fn period_start(anchor: i64, cycle: &Cycle, end: i64) -> i64 {
    let k = end_at_or_before(anchor, cycle, end);
    let at = period_end(anchor, cycle, k);
    if at < end { at } else { period_end(anchor, cycle, k - 1) }
}

pub fn period_after(from: i64, interval: Option<&str>, every: Option<i64>) -> i64 {
    period_end(from, &Cycle { interval: interval.map(str::to_owned), every }, 1)
}

pub fn anchor_of(row: &Value) -> i64 {
    let anchor = get(row, "period_anchor");
    ms_of(if anchor.is_null() { get(row, "current_period_end") } else { anchor }).unwrap_or(0)
}
