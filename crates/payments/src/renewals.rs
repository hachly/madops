// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::seams::engine::{ScheduledEventInput, due_events, schedule_event};
use madops_base::shared::wall_clock::months_after;
use serde_json::{Map, Value, json};

use crate::common::db_of;
use crate::util::{b, get, is_null, ms_of, n};

pub const RENEW_TOOL: &str = "payments.subscriptions.renew";
pub const RENEW_EVENT: &str = "payments.subscription-due";
pub const CHARGE_RECEIPT: &str = "payments.subscription.receipt-due";
pub const TRIAL_ENDING: &str = "payments.subscription.trial-ending";
pub const LOOK_TOOL: &str = "payments.subscriptions.replan";
pub const DAY_MS: i64 = 86_400_000;
pub const TOLD_AHEAD_MS: i64 = 7 * DAY_MS;

pub fn renew_key(subscription_id: &str) -> String {
    format!("payments.subscription-renew:{subscription_id}")
}

pub async fn keep_renewal(ctx: &Ctx, subscription_id: &str, at: i64) -> Result<(), Error> {
    schedule_subscription(ctx, subscription_id, ScheduledEventInput::new(renew_key(subscription_id), RENEW_EVENT, at), Map::new()).await
}

pub fn look_key(subscription_id: &str) -> String {
    format!("payments.subscription-lost:{subscription_id}")
}

pub async fn look_again(ctx: &Ctx, subscription_id: &str, at: i64) -> Result<(), Error> {
    let look = ScheduledEventInput { tool: Some(LOOK_TOOL.into()), ..ScheduledEventInput::new(look_key(subscription_id), "payments.subscription.renewal-lost", at) };
    schedule_subscription(ctx, subscription_id, look, Map::new()).await
}

pub async fn is_planned(ctx: &Ctx, key: &str) -> Result<bool, Error> {
    Ok(!due_events(db_of(ctx)?, key).await?.is_empty())
}

pub async fn queue_receipt(ctx: &Ctx, subscription_id: &str, payment_id: &str) -> Result<(), Error> {
    let event = ScheduledEventInput::new(format!("payments.subscription-receipt:{payment_id}"), CHARGE_RECEIPT, ctx.now());
    schedule_subscription(ctx, subscription_id, event, Map::from_iter([("paymentId".into(), json!(payment_id))])).await
}

fn trial_key(subscription_id: &str) -> String {
    format!("payments.subscription-trial:{subscription_id}")
}

pub async fn queue_trial_reminder(ctx: &Ctx, subscription_id: &str, ends: i64) -> Result<(), Error> {
    if ends - TOLD_AHEAD_MS < ctx.now() + DAY_MS {
        return Ok(());
    }
    remind_trial_at(ctx, subscription_id, ends - TOLD_AHEAD_MS).await
}

pub async fn remind_trial_at(ctx: &Ctx, subscription_id: &str, at: i64) -> Result<(), Error> {
    schedule_subscription(ctx, subscription_id, ScheduledEventInput::new(trial_key(subscription_id), TRIAL_ENDING, at), Map::new()).await
}

pub async fn remind_trial_again(ctx: &Ctx, subscription_id: &str, ends: i64) -> Result<(), Error> {
    if !is_planned(ctx, &trial_key(subscription_id)).await? {
        return Ok(());
    }
    remind_trial_at(ctx, subscription_id, ends - TOLD_AHEAD_MS).await
}

async fn schedule_subscription(ctx: &Ctx, subscription_id: &str, event: ScheduledEventInput, mut data: Map<String, Value>) -> Result<(), Error> {
    data.insert("subscriptionId".into(), json!(subscription_id));
    let input = ScheduledEventInput {
        record_kind: Some("subscription".into()),
        record_id: Some(subscription_id.to_owned()),
        data: Some(data),
        now: Some(ctx.now()),
        tool: event.tool.or_else(|| Some(RENEW_TOOL.into())),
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

pub fn kept_by_pause(row: &Value) -> Option<i64> {
    let begins = n(row, "renewals") == 0 && !is_null(row, "starts_at") && is_null(row, "checkout_id");
    let from = ms_of(get(row, "paused_at")).filter(|_| b(row, "keeps_days") && !begins)?;
    Some((ms_of(get(row, "current_period_end"))? - from).max(0))
}

pub fn anchor_of(row: &Value) -> i64 {
    let anchor = get(row, "period_anchor");
    ms_of(if anchor.is_null() { get(row, "current_period_end") } else { anchor }).unwrap_or(0)
}
