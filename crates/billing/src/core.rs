// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::LazyLock;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row as SqlRow};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::js::truthy;
use madops_base::json::iso_ms;
use madops_base::record::{CallReach, account_zone, derived_id, one, rows};
use madops_base::seams::declared::platform::{MailAttachment, OutgoingEmail};
use madops_base::seams::payment_providers::{
    ChargeRequest, PaymentMethodKind, ProviderError, RecordTaxRequest, ReverseTaxRequest,
    TaxAddress, TaxRequest, tax_rate_at,
};
use madops_base::shared::EmailBrand;
use madops_base::shared::js::trim;
use madops_base::shared::money::format;
use madops_base::shared::wall_clock::offset_at;
use madops_base::seams::declared::billing::TrialTerms;
use madops_base::tool::CostEstimate;
use regex::Regex;
use serde_json::{Value, json};

use crate::deps::{Deps, opt_int};
use crate::emails::billing_email;
use crate::periods::{IntervalStep, month_from, months_from_anchor, period_at_steps};
use crate::plans::{
    AccountKind, Interval, PlanConfig, interval_months, is_free, plan_allowing,
    plan_for_kind, price_for,
};
use crate::start_charge::{
    Attempt, AttemptKind, Charged, answered_open, ask_invoice_charge, pending_open, release_lapsed,
};

pub const DAY: i64 = 86_400_000;
pub const RETRY_DAYS: [i64; 3] = [1, 3, 5];
pub const SUSPEND_DAYS: i64 = 14;
pub const PLATFORM_ACCOUNT: &str = "platform";
pub const SUBSCRIPTION_KIND: &str = "billing-subscription";
pub const DETAILS_KIND: &str = "billing-details";
pub const INVOICE_KIND: &str = "billing-invoice";

pub fn no_details() -> Value {
    json!({ "name": null, "email": null, "address": null, "taxId": null })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoundingHeld {
    pub place: i64,
    pub price_micros: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepRow {
    pub month: i64,
    pub interval: Interval,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub account_id: String,
    pub account_name: String,
    pub account_kind: AccountKind,
    pub operator_trial_days: Option<i64>,
    pub closed: bool,
    pub suspended_at: Option<i64>,
    pub suspended_for: Option<String>,
    pub exists: bool,
    pub subscription_id: String,
    pub status: String,
    pub plan_id: Option<String>,
    pub started_at: Option<i64>,
    pub trial_started_at: Option<i64>,
    pub trial_ends_at: Option<i64>,
    pub trial_used: bool,
    pub anchor: Option<i64>,
    pub period_start: Option<i64>,
    pub period_end: Option<i64>,
    pub interval: Interval,
    pub next_interval: Option<Interval>,
    pub interval_steps: Vec<StepRow>,
    pub period_billed_micros: Option<i64>,
    pub allowance: i64,
    pub cancel_at: Option<i64>,
    pub card: Option<Value>,
    pub card_ref: Option<String>,
    pub card_changed_at: Option<i64>,
    pub details: Value,
    pub credit_micros: i64,
    pub currency: String,
    pub past_due_since: Option<i64>,
    pub suspends_at: Option<i64>,
    pub next_number: i64,
    pub invoice_prefix: Option<String>,
    pub founding: Option<FoundingHeld>,
    pub version: i64,
    pub details_version: i64,
    pub open_invoice_id: Option<String>,
}

const ROW_SQL: &str = "
  SELECT a.id AS account_id, a.name AS account_name, a.kind::text AS account_kind, a.operator_trial_days, (a.closed_at IS NOT NULL) AS closed, a.suspended_at, a.suspended_for,
         b.subscription_id, b.status, b.plan_id, b.started_at, b.trial_started_at, b.trial_ends_at, b.trial_used, b.anchor,
         b.period_start, b.period_end, b.billing_interval, b.next_interval, b.interval_steps, b.period_billed_micros::text AS period_billed_micros, b.allowance, b.cancel_at, b.card, b.card_ref, b.card_changed_at, b.details, b.credit_micros::text AS credit_micros,
         b.currency, b.suspends_at,
         CASE WHEN b.status = 'past_due' AND b.past_due_since IS NOT NULL AND a.suspended_for IS NULL
              THEN greatest(b.past_due_since, (SELECT min(coalesce(i.first_failed_at, i.issued_at)) FROM billing.invoices i WHERE i.account_id = a.id AND i.status = 'open'))
              ELSE b.past_due_since END AS past_due_since,
         b.next_number, b.invoice_prefix, b.version::text AS version, b.details_version::text AS details_version,
         (SELECT jsonb_build_object('place', f.place, 'priceMicros', f.price_micros) FROM billing.founding_places f
           WHERE f.account_id = a.id AND f.plan_id = b.plan_id AND f.left_at IS NULL) AS founding,
         (SELECT i.id FROM billing.invoices i WHERE i.account_id = a.id AND i.status = 'open' ORDER BY i.issued_at, i.id LIMIT 1) AS open_invoice_id
    FROM public.accounts a LEFT JOIN billing.accounts b ON b.account_id = a.id
   WHERE a.id = $1";

pub fn number(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<f64>().ok().map(|f| f as i64),
        _ => None,
    }
}

fn opt_value(value: Value) -> Option<Value> {
    if value.is_null() { None } else { Some(value) }
}

fn to_row(r: &SqlRow) -> Row {
    let account_id = r.string("account_id");
    let subscription_id = r.str("subscription_id");
    let mut details = opt_value(r.value("details")).unwrap_or_else(no_details);
    if let Some(fields) = details.as_object_mut() {
        fields.entry("taxId").or_insert(Value::Null);
    }
    let steps = match r.value("interval_steps") {
        Value::Array(items) => items
            .iter()
            .map(|s| StepRow {
                month: s.get("month").and_then(number).unwrap_or(0),
                interval: if s.get("interval").and_then(Value::as_str) == Some("year") {
                    Interval::Year
                } else {
                    Interval::Month
                },
            })
            .collect(),
        _ => Vec::new(),
    };
    let founding = opt_value(r.value("founding")).map(|f| FoundingHeld {
        place: f.get("place").and_then(number).unwrap_or(0),
        price_micros: f.get("priceMicros").and_then(number).unwrap_or(0),
    });
    Row {
        account_name: r.string("account_name"),
        account_kind: if r.str("account_kind").as_deref() == Some("single-business") {
            AccountKind::SingleBusiness
        } else {
            AccountKind::Agency
        },
        operator_trial_days: r.i64("operator_trial_days"),
        closed: r.bool("closed") == Some(true),
        suspended_at: r.ms("suspended_at"),
        suspended_for: r
            .str("suspended_for")
            .filter(|s| s == "unpaid" || s == "ended"),
        exists: subscription_id.is_some(),
        subscription_id: subscription_id
            .unwrap_or_else(|| derived_id(&["billing-subscription", &account_id])),
        status: r.str("status").unwrap_or_else(|| "none".to_owned()),
        plan_id: r.str("plan_id"),
        started_at: r.ms("started_at"),
        trial_started_at: r.ms("trial_started_at"),
        trial_ends_at: r.ms("trial_ends_at"),
        trial_used: r.bool("trial_used").unwrap_or(false),
        anchor: r.ms("anchor"),
        period_start: r.ms("period_start"),
        period_end: r.ms("period_end"),
        interval: if r.str("billing_interval").as_deref() == Some("year") {
            Interval::Year
        } else {
            Interval::Month
        },
        next_interval: r.str("next_interval").as_deref().and_then(Interval::parse),
        interval_steps: steps,
        period_billed_micros: r
            .str("period_billed_micros")
            .and_then(|v| number(&Value::String(v))),
        allowance: r.i64("allowance").unwrap_or(0),
        cancel_at: r.ms("cancel_at"),
        card: opt_value(r.value("card")),
        card_ref: r.str("card_ref"),
        card_changed_at: r.ms("card_changed_at"),
        details,
        credit_micros: r
            .str("credit_micros")
            .and_then(|v| number(&Value::String(v)))
            .unwrap_or(0),
        currency: r.str("currency").unwrap_or_else(|| "USD".to_owned()),
        past_due_since: r.ms("past_due_since"),
        suspends_at: r.ms("suspends_at").map(|at| {
            let since = r.ms("past_due_since").filter(|_| r.str("suspended_for").is_none());
            since.map_or(at, |since| at.max(since + SUSPEND_DAYS * DAY))
        }),
        next_number: r.i64("next_number").unwrap_or(1),
        invoice_prefix: r.str("invoice_prefix"),
        founding,
        version: r
            .str("version")
            .and_then(|v| number(&Value::String(v)))
            .unwrap_or(1),
        details_version: r
            .str("details_version")
            .and_then(|v| number(&Value::String(v)))
            .unwrap_or(1),
        open_invoice_id: r.str("open_invoice_id"),
        account_id,
    }
}

pub async fn read_row(db: &Db, account_id: &str) -> Result<Row, Error> {
    let found = one(db, ROW_SQL, &[Param::from(account_id)]).await?;
    match found {
        Some(found) => Ok(to_row(&found)),
        None => Err(Error::other(format!("no Account {account_id}"))),
    }
}

pub async fn lock_row(db: &Db, account_id: &str, now: i64) -> Result<Row, Error> {
    db.query(
        "INSERT INTO billing.accounts (account_id, subscription_id, created_at) VALUES ($1, $2, $3) ON CONFLICT (account_id) DO NOTHING",
        &[Param::from(account_id), Param::from(derived_id(&["billing-subscription", account_id])), Param::from(iso_ms(now))],
    )
    .await?;
    db.query(
        "SELECT 1 FROM billing.accounts WHERE account_id = $1 FOR UPDATE",
        &[Param::from(account_id)],
    )
    .await?;
    read_row(db, account_id).await
}

pub fn ts(t: Option<i64>) -> Param {
    t.map_or(Param::Null, |t| Param::from(iso_ms(t)))
}

fn steps_json(steps: &[StepRow]) -> Value {
    Value::Array(
        steps
            .iter()
            .map(|s| json!({ "month": s.month, "interval": s.interval.as_str() }))
            .collect(),
    )
}

pub fn js_json(value: &Value) -> Param {
    Param::Text(madops_base::json::stringify(value))
}

pub async fn save_row(db: &Db, row: &Row, by_job: bool) -> Result<(), Error> {
    let stored = one(
        db,
        "SELECT suspended_at, suspended_for FROM public.accounts WHERE id = $1",
        &[Param::from(row.account_id.as_str())],
    )
    .await?;
    let stored_for = stored.as_ref().and_then(|s| s.str("suspended_for"));
    let stored_at = stored.as_ref().and_then(|s| s.ms("suspended_at"));
    match &row.suspended_for {
        None => {
            if stored_for.is_some() {
                db.query(
                    "SELECT billing.lift_suspension($1)",
                    &[Param::from(row.account_id.as_str())],
                )
                .await?;
                if stored_for.as_deref() == Some("unpaid") {
                    mail_active_again(db, &row.account_id, stored_at).await?;
                }
            }
        }
        Some(suspended_for) => {
            if stored_for.as_deref() != Some(suspended_for.as_str())
                || stored.is_none()
                || stored_at != row.suspended_at
            {
                db.query(
                    "UPDATE public.accounts SET suspended_at = $2, suspended_for = $3 WHERE id = $1",
                    &[Param::from(row.account_id.as_str()), ts(row.suspended_at), Param::from(suspended_for.as_str())],
                )
                .await?;
            }
        }
    }
    if by_job {
        db.query(
            "UPDATE billing.accounts SET status = $2, plan_id = $3, started_at = $4, trial_started_at = $5, trial_ends_at = $6, trial_used = $7,
              anchor = $8, period_start = $9, period_end = $10, allowance = $11, credit_micros = $12, currency = $13, past_due_since = $14, suspends_at = $15,
              next_number = $16, billing_interval = $17, next_interval = $18, interval_steps = $19::jsonb, period_billed_micros = $20
        WHERE account_id = $1",
            &[
                Param::from(row.account_id.as_str()),
                Param::from(row.status.as_str()),
                row.plan_id.as_deref().map_or(Param::Null, Param::from),
                ts(row.started_at),
                ts(row.trial_started_at),
                ts(row.trial_ends_at),
                Param::from(row.trial_used),
                ts(row.anchor),
                ts(row.period_start),
                ts(row.period_end),
                Param::from(row.allowance),
                Param::from(row.credit_micros),
                Param::from(row.currency.as_str()),
                ts(row.past_due_since),
                ts(row.suspends_at),
                Param::from(row.next_number),
                Param::from(row.interval.as_str()),
                row.next_interval.map_or(Param::Null, |i| Param::from(i.as_str())),
                js_json(&steps_json(&row.interval_steps)),
                opt_int(row.period_billed_micros),
            ],
        )
        .await?;
    }
    db.query(
        "UPDATE billing.accounts SET cancel_at = $2, card = $3, card_ref = $4, card_changed_at = $5, details = $6, version = $7, details_version = $8
      WHERE account_id = $1",
        &[
            Param::from(row.account_id.as_str()),
            ts(row.cancel_at),
            row.card.as_ref().map_or(Param::Null, js_json),
            row.card_ref.as_deref().map_or(Param::Null, Param::from),
            ts(row.card_changed_at),
            js_json(&row.details),
            Param::from(row.version),
            Param::from(row.details_version),
        ],
    )
    .await?;
    Ok(())
}

pub fn money(micros: i64, currency: &str) -> Value {
    json!({ "amountMicros": micros, "currency": currency })
}

pub fn plan_out(plan: &PlanConfig, founding_micros: Option<i64>, trial_days: Option<i64>) -> Value {
    json!({
        "id": plan.id,
        "name": plan.name,
        "price": money(plan.price_micros, &plan.currency),
        "launchPrice": match founding_micros { Some(f) if f < plan.price_micros => money(f, &plan.currency), _ => Value::Null },
        "includedSubAccounts": plan.included_sub_accounts,
        "subAccountLimit": plan.sub_account_limit,
        "extraMinimum": plan.extra_minimum_micros.map_or(Value::Null, |m| money(m, &plan.currency)),
        "trialDays": trial_days.unwrap_or(plan.trial_days),
        "limits": {
            "contacts": plan.limits.contacts,
            "activeWorkflows": plan.limits.active_workflows,
            "sites": plan.limits.sites,
            "calendars": plan.limits.calendars,
        },
        "branding": plan.branding,
        "rebilling": plan.rebilling,
        "ownCarrier": plan.own_carrier,
        "annualMonths": plan.annual_months,
    })
}

pub fn trial_days_of(plan: &PlanConfig, row: &Row) -> i64 {
    if is_free(plan) {
        0
    } else {
        row.operator_trial_days.unwrap_or(plan.trial_days)
    }
}

pub fn plan_price_of(plan: &PlanConfig, row: &Row) -> i64 {
    price_for(
        plan,
        if row.plan_id.as_deref() == Some(plan.id.as_str()) {
            row.founding.map(|f| f.price_micros)
        } else {
            None
        },
    )
}

fn steps_of(row: &Row) -> Vec<IntervalStep> {
    row.interval_steps
        .iter()
        .map(|s| IntervalStep {
            month: s.month,
            months: interval_months(s.interval),
        })
        .collect()
}

pub fn next_interval_of(row: &Row) -> Interval {
    row.next_interval.unwrap_or(row.interval)
}

pub fn interval_from(row: &Row, t: i64) -> Interval {
    if row.status == "trialing" {
        return row.interval;
    }
    let (Some(anchor), Some(period_end)) = (row.anchor, row.period_end) else {
        return next_interval_of(row);
    };
    if t >= period_end {
        return next_interval_of(row);
    }
    let mut steps = row.interval_steps.clone();
    steps.sort_by_key(|s| s.month);
    let mut found = Interval::Month;
    for s in steps {
        if month_from(anchor, s.month) <= t {
            found = s.interval;
        }
    }
    found
}

pub async fn period_price_of(db: &Db, plan: &PlanConfig, row: &Row, interval: Interval) -> Result<i64, Error> {
    let result = one(
        db,
        "SELECT billing.partner_period_price($1, $2, $3)::text AS price",
        &[
            Param::from(row.account_id.as_str()),
            Param::from(plan.id.as_str()),
            Param::from(interval.as_str()),
        ],
    )
    .await?;
    result
        .and_then(|r| r.str("price"))
        .and_then(|price| price.parse().ok())
        .ok_or_else(|| Error::other("No subscription price for the current Plan."))
}

pub fn founding_of(row: &Row) -> Option<i64> {
    row.founding.map(|f| f.price_micros)
}

pub fn off_billing() -> Value {
    json!({
        "enabled": false,
        "status": "none",
        "suspended": false,
        "subscriptionId": null,
        "plan": null,
        "trialEndsAt": null,
        "trialUsed": false,
        "currentPeriodStart": null,
        "currentPeriodEnd": null,
        "cancelAt": null,
        "card": null,
        "details": no_details(),
        "credit": money(0, "USD"),
        "openInvoiceId": null,
        "pastDueSince": null,
        "suspendsAt": null,
        "suspendedAt": null,
        "suggestedPlanId": null,
        "interval": "month",
        "nextInterval": null,
    })
}

pub fn card_out(card: Option<&Value>) -> Value {
    let Some(card) = card else { return Value::Null };
    let mut out = serde_json::Map::new();
    for key in ["brand", "last4", "expMonth", "expYear"] {
        if let Some(v) = card.get(key) {
            out.insert(key.to_owned(), v.clone());
        }
    }
    Value::Object(out)
}

pub fn at(t: Option<i64>) -> Value {
    t.map_or(Value::Null, |t| Value::String(iso_ms(t)))
}

pub fn billing_out(deps: &Deps, row: &Row) -> Value {
    let Some(plans) = deps.plans.as_deref() else {
        return off_billing();
    };
    let plan = deps.plan_of(row.plan_id.as_deref());
    let trialing = row.status == "trialing";
    let choosable: Vec<&PlanConfig> = if row.operator_trial_days.is_none() {
        plans.iter().collect()
    } else {
        plans.iter().filter(|p| !is_free(p)).collect()
    };
    json!({
        "enabled": true,
        "status": row.status,
        "suspended": row.suspended_for.is_some(),
        "subscriptionId": if row.exists { Value::String(row.subscription_id.clone()) } else { Value::Null },
        "plan": plan.map_or(Value::Null, |p| plan_out(p, founding_of(row), Some(trial_days_of(p, row)))),
        "trialEndsAt": if trialing { at(row.trial_ends_at) } else { Value::Null },
        "trialUsed": row.trial_used,
        "currentPeriodStart": at(if trialing { row.trial_started_at } else { row.period_start }),
        "currentPeriodEnd": at(if trialing { row.trial_ends_at } else { row.period_end }),
        "cancelAt": at(row.cancel_at),
        "card": card_out(row.card.as_ref()),
        "details": row.details,
        "credit": money(row.credit_micros, &row.currency),
        "openInvoiceId": row.open_invoice_id,
        "pastDueSince": at(row.past_due_since),
        "suspendsAt": if row.status == "past_due" { at(row.suspends_at) } else { Value::Null },
        "suspendedAt": if row.suspended_for.is_none() { Value::Null } else { at(row.suspended_at) },
        "suggestedPlanId": plan_for_kind(&choosable, row.account_kind).map(|p| p.id.clone()),
        "interval": row.interval.as_str(),
        "nextInterval": row.next_interval.map(Interval::as_str),
    })
}

pub fn subscription_snapshot(deps: &Deps, row: &Row) -> Value {
    let b = billing_out(deps, row);
    let pick = |key: &str| b.get(key).cloned().unwrap_or(Value::Null);
    json!({
        "status": pick("status"),
        "planId": row.plan_id,
        "interval": pick("interval"),
        "nextInterval": pick("nextInterval"),
        "trialEndsAt": pick("trialEndsAt"),
        "currentPeriodEnd": pick("currentPeriodEnd"),
        "cancelAt": pick("cancelAt"),
        "card": pick("card"),
        "credit": pick("credit"),
        "openInvoiceId": pick("openInvoiceId"),
        "suspended": pick("suspended"),
    })
}

pub fn on_plan(row: &Row) -> bool {
    row.status == "trialing" || row.status == "active" || row.status == "past_due"
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Period {
    pub start: i64,
    pub end: i64,
    pub trial: bool,
}

pub enum Holding {
    In(Period),
    Before,
    After,
}

pub fn current_period(row: &Row) -> Option<Period> {
    if row.status == "trialing"
        && let (Some(start), Some(end)) = (row.trial_started_at, row.trial_ends_at)
    {
        return Some(Period {
            start,
            end,
            trial: true,
        });
    }
    if on_plan(row)
        && let (Some(start), Some(end)) = (row.period_start, row.period_end)
    {
        return Some(Period {
            start,
            end,
            trial: false,
        });
    }
    None
}

pub fn period_holding(row: &Row, t: i64) -> Holding {
    let current = current_period(row);
    if let Some(current) = current {
        if t >= current.end {
            return Holding::After;
        }
        if t >= current.start {
            return Holding::In(current);
        }
    }
    if let (Some(start), Some(end)) = (row.trial_started_at, row.trial_ends_at)
        && t >= start
        && t < end
    {
        return Holding::In(Period {
            start,
            end,
            trial: true,
        });
    }
    if let Some(anchor) = row.anchor
        && t >= anchor
    {
        let (start, end) = period_at_steps(anchor, t, &steps_of(row));
        if row.period_end.is_some_and(|period_end| start >= period_end) {
            return Holding::After;
        }
        return Holding::In(Period {
            start,
            end,
            trial: false,
        });
    }
    Holding::Before
}

pub fn period_coming(row: &Row, t: i64) -> Option<Period> {
    if row.closed || row.cancel_at.is_some() || row.plan_id.is_none() {
        return None;
    }
    let anchor = if row.status == "trialing" {
        row.trial_ends_at
    } else if on_plan(row) {
        row.anchor
    } else {
        None
    };
    let anchor = anchor?;
    if t < anchor {
        return None;
    }
    if row.status == "trialing" {
        let steps = if row.interval == Interval::Year {
            vec![IntervalStep {
                month: 0,
                months: 12,
            }]
        } else {
            Vec::new()
        };
        let (start, end) = period_at_steps(anchor, t, &steps);
        return Some(Period {
            start,
            end,
            trial: false,
        });
    }
    let mut steps = steps_of(row);
    if let (Some(next), Some(period_end)) = (row.next_interval, row.period_end) {
        steps.push(IntervalStep {
            month: months_from_anchor(anchor, period_end),
            months: interval_months(next),
        });
    }
    let (start, end) = period_at_steps(anchor, t, &steps);
    Some(Period {
        start,
        end,
        trial: false,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct InvoiceRow {
    pub account_id: String,
    pub id: String,
    pub number: String,
    pub kind: String,
    pub status: String,
    pub period_start: i64,
    pub period_end: i64,
    pub issued_at: i64,
    pub lines: Value,
    pub currency: String,
    pub subtotal_micros: i64,
    pub tax_micros: i64,
    pub total_micros: i64,
    pub billed_to: Value,
    pub attempts: Vec<Value>,
    pub first_failed_at: Option<i64>,
    pub next_attempt_at: Option<i64>,
    pub paid_at: Option<i64>,
    pub payment_id: Option<String>,
    pub paid_with: Option<Value>,
    pub receipt_id: Option<String>,
    pub quote: Option<String>,
}

impl InvoiceRow {
    pub fn of(r: &SqlRow) -> Self {
        let micros = |column: &str| {
            r.str(column)
                .and_then(|v| number(&Value::String(v)))
                .unwrap_or(0)
        };
        Self {
            account_id: r.string("account_id"),
            id: r.string("id"),
            number: r.string("number"),
            kind: r.string("kind"),
            status: r.string("status"),
            period_start: r.ms("period_start").unwrap_or(0),
            period_end: r.ms("period_end").unwrap_or(0),
            issued_at: r.ms("issued_at").unwrap_or(0),
            lines: r.value("lines"),
            currency: r.string("currency"),
            subtotal_micros: micros("subtotal_micros"),
            tax_micros: micros("tax_micros"),
            total_micros: micros("total_micros"),
            billed_to: r.value("billed_to"),
            attempts: r.value("attempts").as_array().cloned().unwrap_or_default(),
            first_failed_at: r.ms("first_failed_at"),
            next_attempt_at: r.ms("next_attempt_at"),
            paid_at: r.ms("paid_at"),
            payment_id: r.str("payment_id"),
            paid_with: opt_value(r.value("paid_with")),
            receipt_id: r.str("receipt_id"),
            quote: if r.has("quote") { r.str("quote") } else { None },
        }
    }
}

pub fn invoice_out(r: &InvoiceRow) -> Value {
    let m = |v: i64| money(v, &r.currency);
    json!({
        "id": r.id,
        "number": r.number,
        "status": r.status,
        "periodStart": iso_ms(r.period_start),
        "periodEnd": iso_ms(r.period_end),
        "issuedAt": iso_ms(r.issued_at),
        "lines": r.lines,
        "subtotal": m(r.subtotal_micros),
        "tax": m(r.tax_micros),
        "total": m(r.total_micros),
        "billedTo": r.billed_to,
        "attempts": r.attempts.iter().map(|a| json!({ "at": a.get("at").cloned().unwrap_or(Value::Null), "outcome": a.get("outcome").cloned().unwrap_or(Value::Null), "reason": a.get("reason").cloned().unwrap_or(Value::Null) })).collect::<Vec<_>>(),
        "nextAttemptAt": at(r.next_attempt_at),
        "paidAt": at(r.paid_at),
        "paymentId": r.payment_id,
        "paidWith": r.paid_with,
        "receiptId": r.receipt_id,
    })
}

pub fn invoice_seen(invoice: Value, reach: &CallReach) -> Value {
    if reach.whole {
        return invoice;
    }
    let mut invoice = invoice;
    if let Some(Value::Array(lines)) = invoice.get_mut("lines") {
        for line in lines.iter_mut() {
            let sub = line
                .get("subAccountId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let Some(sub) = sub else { continue };
            if reach.has(&sub) {
                continue;
            }
            let extra = line.get("kind").and_then(Value::as_str) == Some("extra");
            if let Value::Object(map) = line {
                map.insert("subAccountId".into(), Value::Null);
                map.insert("usage".into(), Value::Null);
                if extra {
                    map.insert(
                        "description".into(),
                        Value::String("Extra active Sub-account outside your reach".into()),
                    );
                }
            }
        }
    }
    invoice
}

pub async fn find_invoice(
    db: &Db,
    account_id: &str,
    id: &str,
    lock: bool,
) -> Result<Option<InvoiceRow>, Error> {
    let sql = format!(
        "SELECT * FROM billing.invoices WHERE account_id = $1 AND id = $2{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, &[Param::from(account_id), Param::from(id)])
        .await?
        .as_ref()
        .map(InvoiceRow::of))
}

fn tax_address(details: &Value) -> Option<TaxAddress> {
    let a = details.get("address").filter(|a| !a.is_null())?;
    Some(TaxAddress {
        country: a
            .get("country")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        region: a.get("region").and_then(Value::as_str).map(str::to_owned),
        postal_code: a
            .get("postalCode")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

pub fn provider_error(error: ProviderError) -> Error {
    match error {
        ProviderError::Refusal(refusal) => Error::other(refusal.message),
        ProviderError::Failed(error) => error,
    }
}

pub async fn tax_on(
    deps: &Deps,
    row: &Row,
    subtotal_micros: i64,
    currency: &str,
) -> Result<i64, Error> {
    if subtotal_micros <= 0 {
        return Ok(0);
    }
    match deps
        .provider
        .tax(TaxRequest {
            amount_micros: subtotal_micros,
            delivery: false,
            currency: currency.to_owned(),
            address: tax_address(&row.details),
            provider_account_id: None,
        })
        .await
    {
        None => Ok(0),
        Some(answer) => Ok(answer.map_err(provider_error)?.amount_micros),
    }
}

pub struct InvoiceSpec {
    pub kind: &'static str,
    pub period_key: Option<String>,
    pub period_start: i64,
    pub period_end: i64,
    pub lines: Vec<Value>,
    pub at: i64,
}

pub async fn issue_invoice(
    deps: &Deps,
    db: &Db,
    row: &mut Row,
    spec: InvoiceSpec,
) -> Result<(InvoiceRow, bool), Error> {
    if let Some(key) = &spec.period_key {
        let existing = one(
            db,
            "SELECT * FROM billing.invoices WHERE account_id = $1 AND period_key = $2",
            &[
                Param::from(row.account_id.as_str()),
                Param::from(key.as_str()),
            ],
        )
        .await?;
        if let Some(existing) = existing {
            return Ok((InvoiceRow::of(&existing), false));
        }
    }
    let mut subtotal: i64 = 0;
    for line in &spec.lines {
        subtotal += line
            .get("amount")
            .and_then(|a| a.get("amountMicros"))
            .and_then(number)
            .unwrap_or(0);
    }
    let tax = tax_on(deps, row, subtotal, &row.currency.clone()).await?;
    let total = subtotal + tax;
    let id = match &spec.period_key {
        None => new_id(),
        Some(key) => derived_id(&["billing-invoice", &row.account_id, key]),
    };
    let Some(prefix) = row.invoice_prefix.clone() else {
        return Err(Error::other(
            "billing: an invoice is issued only on a locked billing row",
        ));
    };
    let number = format!("{prefix}-{:0>4}", row.next_number);
    row.next_number += 1;
    let found = one(
        db,
        "INSERT INTO billing.invoices (account_id, id, number, kind, period_key, period_start, period_end, issued_at, lines, currency,
                                   subtotal_micros, tax_micros, total_micros, billed_to, plan_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) RETURNING *",
        &[
            Param::from(row.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(number.as_str()),
            Param::from(spec.kind),
            spec.period_key.as_deref().map_or(Param::Null, Param::from),
            Param::from(iso_ms(spec.period_start)),
            Param::from(iso_ms(spec.period_end)),
            Param::from(iso_ms(spec.at)),
            js_json(&Value::Array(spec.lines.clone())),
            Param::from(row.currency.as_str()),
            Param::from(subtotal),
            Param::from(tax),
            Param::from(total),
            js_json(&row.details),
            row.plan_id.as_deref().map_or(Param::Null, Param::from),
        ],
    )
    .await?;
    let Some(found) = found else {
        return Err(Error::other("the invoice was not written"));
    };
    let invoice = InvoiceRow::of(&found);
    mail_invoice(deps, db, row, &invoice).await?;
    Ok((invoice, true))
}

pub async fn mail_invoice(
    deps: &Deps,
    db: &Db,
    row: &Row,
    invoice: &InvoiceRow,
) -> Result<(), Error> {
    let recipients = billing_recipients(db, row).await?;
    mail_to(
        db,
        row,
        &recipients,
        &format!("Invoice {} from {}", invoice.number, product_label(deps)),
        &invoice_text(invoice),
    )
    .await
}

pub async fn keep_tax_rate(deps: &Deps, row: &Row) -> Result<(), Error> {
    let rate = tax_rate_at(
        deps.provider.as_ref(),
        &row.currency,
        tax_address(&row.details),
        None,
    )
    .await
    .map_err(provider_error)?;
    let address = row.details.get("address").cloned().unwrap_or(Value::Null);
    deps.sql(
        "INSERT INTO billing.tax_rates (account_id, address, rate_bps) VALUES ($1, $2::jsonb, $3)
     ON CONFLICT (account_id, address) DO UPDATE SET rate_bps = EXCLUDED.rate_bps, answered_at = now()",
        &[Param::from(row.account_id.as_str()), js_json(&address), Param::from(rate)],
    )
    .await?;
    Ok(())
}

pub const CHECK_NEEDED: &str = "authentication_required";
pub const CHECK_NEEDED_WORDS: &str = "Your bank asks you to confirm payments on this card. Add the card again in billing to confirm it with your bank, then try again.";

async fn record_tax(deps: &Deps, paid: &InvoiceRow) {
    let Some(address) = tax_address(&paid.billed_to) else {
        return;
    };
    if paid.tax_micros <= 0 {
        return;
    }
    let asked = RecordTaxRequest {
        amount_micros: paid.subtotal_micros,
        currency: paid.currency.clone(),
        address,
        reference: format!("billing-invoice:{}", paid.id),
        payment_id: paid.payment_id.clone(),
    };
    if let Some(Err(error)) = deps.provider.record_tax(asked).await {
        deps.on_error(
            "billing: recording an invoice's tax at the provider",
            &error.to_string(),
        );
    }
}

pub struct RefundSeen {
    pub payment_id: String,
    pub refund_id: String,
    pub amount_micros: i64,
    pub currency: String,
}

pub async fn reverse_tax_of_refund(
    deps: &Deps,
    account_id: &str,
    refund: RefundSeen,
) -> Result<bool, Error> {
    let found = deps.sql("SELECT invoice_id::text FROM billing.payments WHERE payment_id = $1 AND account_id = $2", &[Param::from(refund.payment_id.as_str()), Param::from(account_id)]).await?;
    if found.is_empty() {
        return Ok(false);
    }
    let asked = ReverseTaxRequest {
        payment_id: refund.payment_id,
        refund_id: refund.refund_id,
        amount_micros: refund.amount_micros,
        currency: refund.currency,
    };
    match deps.provider.reverse_tax(asked).await {
        None => Ok(false),
        Some(Ok(())) => Ok(true),
        Some(Err(ProviderError::Refusal(refusal))) => {
            deps.on_error(
                "billing: reversing a refunded invoice's tax at the provider",
                &refusal.message,
            );
            Ok(true)
        }
        Some(Err(ProviderError::Failed(error))) => Err(error),
    }
}

pub enum ChargeOutcome {
    Paid(InvoiceRow),
    Declined(InvoiceRow, String),
}

impl ChargeOutcome {
    pub fn invoice(&self) -> &InvoiceRow {
        match self {
            Self::Paid(invoice) | Self::Declined(invoice, _) => invoice,
        }
    }
}

pub struct ChargeAsk<'a> {
    pub attempt_at: i64,
    pub idempotency_key: String,
    pub scheduled: bool,
    pub costs: Option<&'a Ctx>,
    pub given: Option<Attempt>,
}

pub async fn charge_invoice(
    deps: &Deps,
    db: &Db,
    row: &Row,
    invoice: &InvoiceRow,
    ask: ChargeAsk<'_>,
) -> Result<ChargeOutcome, Error> {
    let total = invoice.total_micros;
    let confirmation = if total > 0 {
        deps.sql(
            "SELECT payment_id, paid_with FROM billing.payments WHERE account_id = $1 AND invoice_id = $2 AND amount_micros = $3 AND currency = $4 ORDER BY confirmed_at, payment_id LIMIT 1",
            &[Param::from(row.account_id.as_str()), Param::from(invoice.id.as_str()), Param::from(total), Param::from(invoice.currency.as_str())],
        )
        .await?
        .into_iter()
        .next()
    } else {
        None
    };
    let mut payment_id = confirmation.as_ref().and_then(|c| c.str("payment_id"));
    let mut paid_with = confirmation
        .as_ref()
        .and_then(|c| opt_value(c.value("paid_with")));
    if total > 0 && confirmation.is_none() {
        let given = match ask.given {
            Some(given) => given,
            None => Attempt {
                kind: AttemptKind::Open,
                quote: madops_base::json::stringify(
                    &json!({ "id": invoice.id, "number": invoice.number, "total_micros": total, "currency": invoice.currency }),
                ),
                pending: pending_open(deps, &row.account_id, &invoice.id).await?,
            },
        };
        let attempt = release_lapsed(deps, &row.account_id, PLATFORM_ACCOUNT, given).await?;
        let saved_token = attempt
            .pending
            .as_ref()
            .map(|p| p.card_ref.clone())
            .or_else(|| row.card_ref.clone());
        let Some(saved_token) = saved_token else {
            return declined(
                db,
                row,
                invoice,
                deps.now(),
                "There is no card on file to charge. Add one in billing.",
                ask.scheduled,
            )
            .await;
        };
        let description = format!(
            "Invoice {}",
            attempt
                .pending
                .as_ref()
                .map_or(invoice.number.as_str(), |p| p.number.as_str())
        );
        if let Some(ctx) = ask.costs {
            ctx.services
                .costs(CostEstimate {
                    amount_micros: total,
                    currency: invoice.currency.clone(),
                    description: description.clone(),
                })
                .await?;
        }
        let request = ChargeRequest {
            provider_account_id: PLATFORM_ACCOUNT.to_owned(),
            amount_micros: total,
            currency: invoice.currency.clone(),
            method: PaymentMethodKind::Card,
            card: None,
            saved_token: Some(saved_token),
            customer: row.account_id.clone(),
            description,
            sub_account_id: None,
            idempotency_key: attempt
                .pending
                .as_ref()
                .map_or(ask.idempotency_key.clone(), |p| p.charge_key.clone()),
            keep_card: None,
            wallet_top_up: false,
            invoice_id: None,
        };
        let id = match ask_invoice_charge(deps, row, &attempt, &request).await? {
            Charged::Declined(refusal) => {
                return declined(
                    db,
                    row,
                    invoice,
                    deps.now(),
                    &refusal.message,
                    ask.scheduled,
                )
                .await;
            }
            Charged::Unknown => return Err(charge_unknown().into()),
            Charged::ActionRequired => {
                return declined(
                    db,
                    row,
                    invoice,
                    deps.now(),
                    CHECK_NEEDED_WORDS,
                    ask.scheduled,
                )
                .await;
            }
            Charged::Done(id) => id,
        };
        let card = match &attempt.pending {
            Some(pending) => pending.card.clone(),
            None => row.card.clone(),
        };
        paid_with = card.map(|card| json!({ "brand": card.get("brand").cloned().unwrap_or(Value::Null), "last4": card.get("last4").cloned().unwrap_or(Value::Null) }));
        deps.sql(
            "INSERT INTO billing.payments (payment_id, account_id, invoice_id, amount_micros, currency, confirmed_at, paid_with) VALUES ($1, $2, $3, $4, $5, $6, $7)
       ON CONFLICT (payment_id) DO NOTHING",
            &[
                Param::from(id.as_str()),
                Param::from(row.account_id.as_str()),
                Param::from(invoice.id.as_str()),
                Param::from(total),
                Param::from(invoice.currency.as_str()),
                Param::from(iso_ms(ask.attempt_at)),
                paid_with.as_ref().map_or(Param::Null, js_json),
            ],
        )
        .await?;
        if attempt.kind == AttemptKind::Open {
            answered_open(deps, &row.account_id, &request.idempotency_key).await?;
        }
        payment_id = Some(id);
    }
    let paid = finish_payment(db, row, invoice, payment_id.as_deref(), paid_with.as_ref()).await?;
    record_tax(deps, &paid).await;
    Ok(ChargeOutcome::Paid(paid))
}

pub async fn finish_payment(
    db: &Db,
    row: &Row,
    invoice: &InvoiceRow,
    payment_id: Option<&str>,
    paid_with: Option<&Value>,
) -> Result<InvoiceRow, Error> {
    let paid = one(
        db,
        "SELECT * FROM billing.invoice_paid($1, $2, $3, $4, $5)",
        &[
            Param::from(row.account_id.as_str()),
            Param::from(invoice.id.as_str()),
            payment_id.map_or(Param::Null, Param::from),
            paid_with.map_or(Param::Null, js_json),
            if payment_id.is_some_and(|p| !p.is_empty()) {
                Param::from(new_id())
            } else {
                Param::Null
            },
        ],
    )
    .await?;
    let Some(paid) = paid else {
        return Err(Error::other("the paid invoice was not written"));
    };
    let paid = InvoiceRow::of(&paid);
    if payment_id.is_some_and(|p| !p.is_empty()) {
        let recipients = billing_recipients(db, row).await?;
        mail_to(
            db,
            row,
            &recipients,
            &format!("Receipt for invoice {}", paid.number),
            &receipt_text(&paid),
        )
        .await?;
    }
    Ok(paid)
}

pub fn awaiting_answer(message: String, retry_after_seconds: Option<u64>) -> ToolError {
    let mut error = ToolError::new(ErrorCode::OperationInProgress, message);
    error.retry_after_seconds = retry_after_seconds;
    error
}

pub fn charge_unknown() -> ToolError {
    awaiting_answer("The payment provider has not answered yet. Trying again asks about the same payment, never a second one.".into(), Some(60))
}

async fn declined(
    db: &Db,
    row: &Row,
    invoice: &InvoiceRow,
    attempt_at: i64,
    reason: &str,
    scheduled: bool,
) -> Result<ChargeOutcome, Error> {
    let updated = record_decline(
        db,
        &row.account_id,
        &invoice.id,
        attempt_at,
        reason,
        scheduled,
    )
    .await?;
    if invoice.first_failed_at.is_none() && updated.first_failed_at.is_some() {
        first_refused(db, row, &updated, reason).await?;
    }
    Ok(ChargeOutcome::Declined(updated, reason.to_owned()))
}

async fn first_refused(db: &Db, row: &Row, invoice: &InvoiceRow, reason: &str) -> Result<(), Error> {
    let others: Vec<InvoiceRow> = rows(
        db,
        "SELECT * FROM billing.invoices WHERE account_id = $1 AND status = 'open' AND id <> $2 ORDER BY issued_at, id",
        &[Param::from(row.account_id.as_str()), Param::from(invoice.id.as_str())],
    )
    .await?
    .iter()
    .map(InvoiceRow::of)
    .collect();
    if row.past_due_since.is_none() && invoice.kind != "last" && others.iter().all(|i| i.first_failed_at.is_none()) {
        return Ok(());
    }
    let numbers: Vec<&str> = others.iter().map(|i| i.number.as_str()).collect();
    let (also, unpaid, paid) = match numbers.as_slice() {
        [] => (String::new(), "it is", "it is"),
        [one] => (format!("Invoice {one} is also unpaid. "), "they are", "both are"),
        [rest @ .., last] => (format!("Invoices {} and {last} are also unpaid. ", rest.join(", ")), "they are", "all are"),
    };
    let name = &row.account_name;
    let then = if row.suspended_for.as_deref() == Some("unpaid") {
        format!("{name} is suspended until {paid} paid.")
    } else if on_plan(row) {
        let oldest = others.iter().chain([invoice]).map(|i| i.first_failed_at.unwrap_or(i.issued_at)).min().unwrap_or(invoice.issued_at);
        let suspends_at = (oldest + SUSPEND_DAYS * DAY).max(row.suspends_at.unwrap_or(0));
        format!("If {unpaid} not paid by {}, {name} is suspended until {paid} paid.", day(suspends_at, &account_zone(db, &row.account_id).await?))
    } else {
        String::new()
    };
    mail_refused(db, row, invoice, reason, &format!("{also}{then}")).await
}

async fn mail_refused(db: &Db, row: &Row, invoice: &InvoiceRow, reason: &str, then: &str) -> Result<(), Error> {
    let staff = owners_and_admins(db, &row.account_id).await?;
    let body = format!("We could not take the payment of {} for invoice {}: {reason}\n\n{then}", format(invoice.total_micros, &invoice.currency), invoice.number);
    let subject = format!("Payment failed for {}: update your card", row.account_name);
    mail_once(db, &row.account_id, &["payment-failed", &invoice.id], &staff, &subject, trim(&body)).await
}

pub async fn record_decline(
    db: &Db,
    account_id: &str,
    invoice_id: &str,
    attempt_at: i64,
    reason: &str,
    scheduled: bool,
) -> Result<InvoiceRow, Error> {
    let Some(current) = find_invoice(db, account_id, invoice_id, true).await? else {
        return Err(Error::other("no such invoice"));
    };
    let first_failed = current
        .first_failed_at
        .or(if scheduled { Some(attempt_at) } else { None });
    let failures = current
        .attempts
        .iter()
        .filter(|a| {
            a.get("outcome").and_then(Value::as_str) == Some("declined")
                && a.get("manual") != Some(&Value::Bool(true))
        })
        .count()
        + 1;
    let retry = RETRY_DAYS.get(failures - 1).copied();
    let next = if !scheduled {
        current.next_attempt_at
    } else {
        match (retry, first_failed) {
            (Some(retry), Some(first)) => Some(first + retry * DAY),
            _ => None,
        }
    };
    let updated = one(
        db,
        "UPDATE billing.invoices SET first_failed_at = $3, next_attempt_at = $4,
            attempts = attempts || jsonb_build_array(jsonb_build_object('at', $5::text, 'outcome', 'declined', 'reason', $6::text, 'manual', $7::boolean))
      WHERE account_id = $1 AND id = $2 RETURNING *",
        &[Param::from(account_id), Param::from(invoice_id), ts(first_failed), ts(next), Param::from(iso_ms(attempt_at)), Param::from(reason), Param::from(!scheduled)],
    )
    .await?;
    let Some(updated) = updated else {
        return Err(Error::other("the declined attempt was not written"));
    };
    if scheduled {
        db.query(
            "UPDATE billing.accounts SET version = version WHERE account_id = $1",
            &[Param::from(account_id)],
        )
        .await?;
    }
    Ok(InvoiceRow::of(&updated))
}

pub struct OpenCharged {
    pub last: Option<InvoiceRow>,
    pub declined: Option<String>,
}

pub async fn charge_open(
    deps: &Deps,
    db: &Db,
    row: &Row,
    at_ms: i64,
    key: &str,
    ctx: &Ctx,
) -> Result<OpenCharged, Error> {
    let open: Vec<InvoiceRow> = rows(db, "SELECT * FROM billing.invoices WHERE account_id = $1 AND status = 'open' ORDER BY issued_at, id FOR UPDATE", &[Param::from(row.account_id.as_str())])
        .await?
        .iter()
        .map(InvoiceRow::of)
        .collect();
    let owed: i64 = open.iter().map(|i| i.total_micros.max(0)).sum();
    if let Some(first) = open.first()
        && owed > 0
    {
        ctx.services
            .costs(CostEstimate {
                amount_micros: owed,
                currency: first.currency.clone(),
                description: "The open invoices".to_owned(),
            })
            .await?;
    }
    let mut last: Option<InvoiceRow> = None;
    for invoice in &open {
        let outcome = charge_invoice(
            deps,
            db,
            row,
            invoice,
            ChargeAsk {
                attempt_at: at_ms,
                idempotency_key: format!("{key}:{}", invoice.id),
                scheduled: false,
                costs: None,
                given: None,
            },
        )
        .await?;
        last = Some(outcome.invoice().clone());
        let paid = match outcome {
            ChargeOutcome::Declined(_, reason) => {
                return Ok(OpenCharged {
                    last,
                    declined: Some(reason),
                });
            }
            ChargeOutcome::Paid(paid) => paid,
        };
        if paid.payment_id.as_deref().is_some_and(|p| !p.is_empty()) {
            let account_id = row.account_id.clone();
            ctx.keep(Box::new(move |kept: Db| {
                Box::pin(async move {
                    let current = lock_row(&kept, &account_id, at_ms).await?;
                    let still_open = find_invoice(&kept, &account_id, &paid.id, true).await?;
                    let Some(still_open) = still_open.filter(|i| i.status == "open") else {
                        return Ok(());
                    };
                    finish_payment(
                        &kept,
                        &current,
                        &still_open,
                        paid.payment_id.as_deref(),
                        paid.paid_with.as_ref(),
                    )
                    .await?;
                    settle_up(&kept, &account_id).await?;
                    Ok(())
                })
            }));
        }
    }
    if last.is_some() {
        settle_up(db, &row.account_id).await?;
    }
    Ok(OpenCharged {
        last,
        declined: None,
    })
}

async fn suspended_unpaid(db: &Db, account_id: &str) -> Result<Option<Option<i64>>, Error> {
    let found = one(db, "SELECT suspended_at FROM public.accounts WHERE id = $1 AND suspended_for = 'unpaid'", &[Param::from(account_id)]).await?;
    Ok(found.map(|f| f.ms("suspended_at")))
}

pub async fn settle_up(db: &Db, account_id: &str) -> Result<(), Error> {
    let before = suspended_unpaid(db, account_id).await?;
    db.query("SELECT billing.settle_up($1)", &[Param::from(account_id)]).await?;
    if let Some(suspended_at) = before
        && suspended_unpaid(db, account_id).await?.is_none()
    {
        mail_active_again(db, account_id, suspended_at).await?;
    }
    Ok(())
}

async fn mail_active_again(db: &Db, account_id: &str, suspended_at: Option<i64>) -> Result<(), Error> {
    let found = one(db, "SELECT name, kind::text AS kind FROM public.accounts WHERE id = $1", &[Param::from(account_id)]).await?;
    let agency = found.as_ref().is_some_and(|f| f.string("kind") == "agency");
    let name = found.map(|f| f.string("name")).unwrap_or_default();
    let clients = if agency { " your clients can sign in again," } else { "" };
    let body = format!("Your team can work again,{clients} and workflows and AI agents run again.");
    let staff = owners_and_admins(db, account_id).await?;
    let at = suspended_at.map(iso_ms).unwrap_or_default();
    mail_once(db, account_id, &["active-again", &at], &staff, &format!("{name} is active again"), &body).await
}

pub async fn settled(db: &Db, row: &mut Row, paid_at: i64) -> Result<(), Error> {
    let open = one(db, "SELECT id FROM billing.invoices WHERE account_id = $1 AND status = 'open' ORDER BY issued_at, id LIMIT 1", &[Param::from(row.account_id.as_str())]).await?;
    row.open_invoice_id = open.as_ref().and_then(|o| o.str("id"));
    if open.is_some() {
        return Ok(());
    }
    if row.status == "past_due" {
        row.status = "active".to_owned();
    }
    row.past_due_since = None;
    row.suspends_at = None;
    if row.suspended_for.as_deref() == Some("unpaid") {
        row.suspended_for = None;
        row.suspended_at = None;
        if on_plan(row) && row.period_end.is_some_and(|end| end <= paid_at) {
            anchor_on_return(row, paid_at);
        }
    }
    Ok(())
}

fn anchor_on_return(row: &mut Row, paid_at: i64) {
    let interval = next_interval_of(row);
    row.anchor = Some(paid_at);
    row.interval = interval;
    row.next_interval = None;
    row.interval_steps = if interval == Interval::Year {
        vec![StepRow {
            month: 0,
            interval: Interval::Year,
        }]
    } else {
        Vec::new()
    };
}

pub async fn past_due(
    deps: &Deps,
    db: &Db,
    row: &mut Row,
    invoice: &InvoiceRow,
    reason: &str,
) -> Result<(), Error> {
    let first_failed = invoice.first_failed_at.unwrap_or_else(|| deps.now());
    if row.status == "active" {
        row.status = "past_due".to_owned();
    }
    if row.past_due_since.is_none() {
        row.past_due_since = Some(first_failed);
        let suspends_at = first_failed + SUSPEND_DAYS * DAY;
        row.suspends_at = Some(suspends_at);
        let on = day(suspends_at, &account_zone(db, &row.account_id).await?);
        let then = format!("If it is still unpaid on {on}, {} is suspended until it is paid.", row.account_name);
        mail_refused(db, row, invoice, reason, &then).await?;
    }
    Ok(())
}

pub async fn mail_suspended(db: &Db, row: &Row) -> Result<(), Error> {
    let open: Vec<InvoiceRow> = rows(
        db,
        "SELECT * FROM billing.invoices WHERE account_id = $1 AND status = 'open' ORDER BY issued_at, id",
        &[Param::from(row.account_id.as_str())],
    )
    .await?
    .iter()
    .map(InvoiceRow::of)
    .collect();
    let Some(first) = open.first() else {
        return Ok(());
    };
    let owed: i64 = open.iter().map(|i| i.total_micros.max(0)).sum();
    let numbers: Vec<&str> = open.iter().map(|i| i.number.as_str()).collect();
    let which = match numbers.as_slice() {
        [one] => format!("invoice {one} for {} is", format(owed, &first.currency)),
        [rest @ .., last] => format!(
            "invoices {} and {last}, {} in all, are",
            rest.join(", "),
            format(owed, &first.currency)
        ),
        [] => String::new(),
    };
    let since = row.past_due_since.or(first.first_failed_at).unwrap_or(first.issued_at);
    let reason = open
        .iter()
        .flat_map(|i| i.attempts.iter())
        .filter(|a| a.get("outcome").and_then(Value::as_str) == Some("declined"))
        .max_by(|a, b| text_of(a.get("at").unwrap_or(&Value::Null)).cmp(&text_of(b.get("at").unwrap_or(&Value::Null))))
        .and_then(|a| a.get("reason").and_then(Value::as_str).map(str::to_owned))
        .filter(|r| !trim(r).is_empty());
    let declined = match reason {
        Some(reason) => format!("The payment provider said: {}\n\n", sentence(trim(&reason))),
        None => String::new(),
    };
    let name = &row.account_name;
    let clients = if row.account_kind == AccountKind::Agency { " your clients can't sign in," } else { "" };
    let body = format!(
        "{declined}Until {which} paid, your team can only open billing,{clients} and workflows and AI agents stop. Appointment reminders and invoices to your customers still go out, and nothing is deleted."
    );
    let unpaid = if numbers.len() == 1 {
        format!("invoice {} is unpaid", first.number)
    } else {
        format!("{} invoices are unpaid", numbers.len())
    };
    let staff = owners_and_admins(db, &row.account_id).await?;
    let at = iso_ms(row.suspended_at.unwrap_or(since));
    mail_once(db, &row.account_id, &["suspended", &at], &staff, &format!("{name} is suspended: {unpaid}"), &body).await
}

pub async fn start_quote(deps: &Deps, db: &Db, account_id: &str, plan: &PlanConfig, interval: Interval, back_at: Option<i64>) -> Result<InvoiceRow, Error> {
    db.batch("SAVEPOINT start_quote").await?;
    let made = async {
        db.batch("SET LOCAL lock_timeout = '2s'").await?;
        let row = lock_row(db, account_id, deps.now()).await?;
        if row.status == "past_due" && row.plan_id.as_deref() != Some(plan.id.as_str()) {
            db.query("SELECT billing.void_unpaid($1)", &[Param::from(account_id)]).await?;
        } else {
            db.query("UPDATE billing.accounts SET status = 'ended' WHERE account_id = $1", &[Param::from(account_id)]).await?;
            db.query("SELECT billing.settle_founding_places($1)", &[Param::from(account_id)]).await?;
        }
        if back_at.is_some() {
            db.query("UPDATE billing.accounts SET credit_micros = 0 WHERE account_id = $1", &[Param::from(account_id)]).await?;
        }
        db.query("SELECT billing.set_interval($1, $2, $3)", &[Param::from(account_id), Param::from(plan.id.as_str()), Param::from(interval.as_str())]).await?;
        let then = if let Some(at) = back_at {
            db.query("SELECT billing.take_founding_place($1, $2)", &[Param::from(account_id), Param::from(plan.id.as_str())]).await?;
            one(
                db,
                "SELECT q.price, billing.share(q.price, billing.tax_bps($1, a.details), 10000, p.currency) AS tax,
                        $4::timestamptz + make_interval(months => billing.interval_months($3)) AS period_end
                   FROM billing.accounts a, billing.plans p, billing.discounted_price($1, $2, $3, $4::timestamptz) AS q(price) WHERE a.account_id = $1 AND p.id = $2",
                &[Param::from(account_id), Param::from(plan.id.as_str()), Param::from(interval.as_str()), Param::from(iso_ms(at))],
            )
            .await?
        } else {
            None
        };
        let Some(mut quote) = one(db, "SELECT * FROM billing.issue_start($1, $2)", &[Param::from(account_id), Param::from(plan.id.as_str())]).await?.as_ref().map(InvoiceRow::of) else {
            return Err(Error::other("billing: the start invoice was not quoted"));
        };
        if back_at.is_some() {
            quote.period_start = back_at.unwrap_or(quote.period_start);
            quote.period_end = then.as_ref().and_then(|r| r.ms("period_end")).unwrap_or(quote.period_end);
            let micros = |column: &str| then.as_ref().and_then(|r| r.i64(column)).ok_or_else(|| Error::other("billing: the return price was not quoted"));
            quote.subtotal_micros = micros("price")?;
            quote.tax_micros = micros("tax")?;
            quote.total_micros = quote.subtotal_micros + quote.tax_micros;
        }
        Ok(quote)
    }
    .await;
    db.batch("ROLLBACK TO SAVEPOINT start_quote").await?;
    made
}

pub async fn return_quote(deps: &Deps, db: &Db, row: &Row) -> Option<InvoiceRow> {
    let plan = deps.plan_of(row.plan_id.as_deref())?;
    start_quote(deps, db, &row.account_id, plan, next_interval_of(row), Some(plan_ends_at(row).unwrap_or_else(|| deps.now()))).await.ok()
}

pub fn plan_ends_at(row: &Row) -> Option<i64> {
    row.cancel_at.or(if row.status == "trialing" { row.trial_ends_at } else { row.period_end })
}

pub const END_NOTICE_DAYS: i64 = 7;
pub const END_MAIL_ID: &str = "md5(concat_ws(':', 'billing-plan-ending', b.account_id, (extract(epoch FROM b.cancel_at) * 1000)::bigint))::uuid";

pub enum PlanEnd {
    Cancelled,
    Soon,
    Ended,
}

pub async fn mail_plan_end(deps: &Deps, db: &Db, row: &Row, end: i64, quote: Option<InvoiceRow>, told: PlanEnd) -> Result<(), Error> {
    let staff = owners_and_admins(db, &row.account_id).await?;
    if staff.is_empty() {
        return Ok(());
    }
    let name = &row.account_name;
    let on = day(end, &account_zone(db, &row.account_id).await?);
    let ended = matches!(told, PlanEnd::Ended);
    let mut parts = vec![if ended {
        "Your team can only open billing now, until a Plan is started again. Nothing was deleted.".to_owned()
    } else {
        "After that your team can only open billing, until a Plan is started again. Nothing is deleted.".to_owned()
    }];
    let clients: Vec<(String, bool)> = if row.account_kind == AccountKind::Agency {
        rows(
            db,
            "SELECT s.name, (s.paused_at IS NOT NULL) AS paused FROM public.sub_accounts s JOIN public.accounts a ON a.id = s.account_id
              WHERE s.account_id = $1 AND s.deleted_at IS NULL AND s.id IS DISTINCT FROM a.operating_business_id ORDER BY s.name, s.id",
            &[Param::from(row.account_id.as_str())],
        )
        .await?
        .iter()
        .map(|r| (r.string("name"), r.bool("paused") == Some(true)))
        .collect()
    } else {
        Vec::new()
    };
    let open: Vec<&str> = clients.iter().filter(|(_, paused)| !paused).map(|(name, _)| name.as_str()).collect();
    if !open.is_empty() {
        let are = if ended { "are" } else { "will be" };
        parts.push(format!("Your clients {are} locked out too. We don't tell them, so let them know:\n{}", open.join("\n")));
    }
    if !clients.is_empty() {
        parts.push(if ended {
            "Client plans they pay you for are still charged. Stop those at your payment provider.".to_owned()
        } else {
            "Client plans they pay you for are still charged after that. Cancel those before then.".to_owned()
        });
    }
    if let Some(quote) = quote {
        let m = |micros: i64| format(micros, &quote.currency);
        let tax = if quote.tax_micros > 0 { format!(", including {} tax", m(quote.tax_micros)) } else { String::new() };
        let founding = if row.founding.is_some() && row.status != "trialing" { " Your founding price ends with the Plan." } else { "" };
        parts.push(format!("Starting again costs {} a {}{tax}.{founding}", m(quote.total_micros), next_interval_of(row).as_str()));
    }
    if !ended {
        parts.push("To stay, an Owner keeps the Plan in billing before then.".to_owned());
    }
    let body = parts.join("\n\n");
    let subject = match told {
        PlanEnd::Cancelled => format!("{name}'s Plan ends on {on}"),
        PlanEnd::Soon => format!("Reminder: {name}'s Plan ends on {on}"),
        PlanEnd::Ended => format!("{name}'s Plan has ended"),
    };
    if !ended && end - deps.now() <= END_NOTICE_DAYS * DAY {
        let sent = db
            .execute(
                &format!(
                    "INSERT INTO billing.mail (account_id, id, recipients, subject, body, created_at)
                     SELECT b.account_id, {END_MAIL_ID}, $3, $4, $5, now() FROM (SELECT $1::uuid AS account_id, $2::timestamptz AS cancel_at) b
                     ON CONFLICT (account_id, id) DO NOTHING"
                ),
                &[Param::from(row.account_id.as_str()), Param::from(iso_ms(end)), Param::array(&staff), Param::from(subject.as_str()), Param::from(body.as_str())],
            )
            .await?;
        if sent > 0 || matches!(told, PlanEnd::Soon) {
            return Ok(());
        }
    }
    mail_to(db, row, &staff, &subject, &body).await
}

pub const TRIAL_NOTICE_DAYS: i64 = 7;
pub const TRIAL_MAIL_ID: &str = "md5(concat_ws(':', 'billing-trial-ending', b.account_id, (extract(epoch FROM b.trial_ends_at) * 1000)::bigint))::uuid";

pub async fn trial_terms_of(deps: &Deps, db: &Db, row: &Row, now: i64) -> Result<Option<TrialTerms>, Error> {
    let Some(ends) = row.trial_ends_at.filter(|ends| *ends > now) else { return Ok(None) };
    if row.status != "trialing" || row.cancel_at.is_some() || row.closed {
        return Ok(None);
    }
    let Some(plan) = deps.plan_of(row.plan_id.as_deref()).filter(|p| !is_free(p)) else { return Ok(None) };
    let price = period_price_of(db, plan, row, row.interval).await?;
    Ok(Some(TrialTerms { ends_at: ends, price_micros: price, currency: row.currency.as_str().to_owned(), every: row.interval.as_str().to_owned() }))
}

pub async fn mail_trial_ending(deps: &Deps, db: &Db, row: &Row, now: i64) -> Result<(), Error> {
    let Some(ends) = row.trial_ends_at.filter(|ends| *ends > now) else {
        return Ok(());
    };
    if row.status != "trialing" || row.cancel_at.is_some() || row.closed {
        return Ok(());
    }
    let Some(plan) = deps.plan_of(row.plan_id.as_deref()).filter(|p| !is_free(p)).cloned() else {
        return Ok(());
    };
    let price = period_price_of(db, &plan, row, row.interval).await?;
    let credit = row.credit_micros.clamp(0, price);
    let subtotal = price - credit;
    if subtotal <= 0 {
        return Ok(());
    }
    let currency = row.currency.as_str();
    let tax = tax_on(deps, row, subtotal, currency).await.ok();
    let every = row.interval.as_str();
    let card = match &row.card {
        Some(c) => {
            let brand = card_brand(&text_of(c.get("brand").unwrap_or(&Value::Null)));
            let last4 = text_of(c.get("last4").unwrap_or(&Value::Null));
            format!("{brand} card ending {last4}")
        }
        None => "card on file".to_owned(),
    };
    let charge = match tax {
        Some(tax) => format(subtotal + tax, currency),
        None => format!("{} plus tax", format(subtotal, currency)),
    };
    let mut rows = vec![format!("  Plan: {}, {} a {every}", plan.name, format(price, currency))];
    if credit > 0 {
        rows.push(format!("  Credit: -{}", format(credit, currency)));
    }
    rows.push(match tax {
        Some(tax) => format!("  Tax: {}", format(tax, currency)),
        None => "  Tax: worked out when we charge".to_owned(),
    });
    let name = &row.account_name;
    let ends_on = day(ends, &account_zone(db, &row.account_id).await?);
    let body = format!(
        "From {} we charge {charge} to the {card} each {every} until the Plan is cancelled.\n\n{}\n\nTo stop before anything is charged, the Owner cancels the Plan in billing before the trial ends.",
        ends_on,
        rows.join("\n")
    );
    let recipients = billing_recipients(db, row).await?;
    if recipients.is_empty() {
        return Ok(());
    }
    db.query(
        &format!(
            "INSERT INTO billing.mail (account_id, id, recipients, subject, body, created_at)
             SELECT b.account_id, {TRIAL_MAIL_ID}, $2, $3, $4, now() FROM billing.accounts b WHERE b.account_id = $1 AND b.status = 'trialing'
             ON CONFLICT (account_id, id) DO NOTHING"
        ),
        &[
            Param::from(row.account_id.as_str()),
            Param::array(&recipients),
            Param::from(format!("{name}'s free trial of the {} Plan ends on {}", plan.name, ends_on)),
            Param::from(body),
        ],
    )
    .await?;
    Ok(())
}

async fn owners_and_admins(db: &Db, account_id: &str) -> Result<Vec<String>, Error> {
    let staff = rows(
        db,
        "SELECT u.email FROM public.users u JOIN public.account_user_roles r ON r.account_id = u.account_id AND r.user_id = u.id
        WHERE u.account_id = $1 AND u.deactivated_at IS NULL AND r.built_in IN ('owner', 'admin') ORDER BY u.email",
        &[Param::from(account_id)],
    )
    .await?;
    Ok(staff.iter().map(|s| s.string("email")).collect())
}

static FROM_ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s*<.*$").expect("address pattern"));
static BILLING_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+billing$").expect("billing pattern"));

pub fn product_label(deps: &Deps) -> String {
    let label = trim(&FROM_ADDRESS.replace(&deps.from, "")).to_owned();
    if label.is_empty() {
        "us".to_owned()
    } else {
        label
    }
}

async fn billing_recipients(db: &Db, row: &Row) -> Result<Vec<String>, Error> {
    if let Some(email) = row.details.get("email").filter(|e| truthy(e)) {
        return Ok(vec![
            email
                .as_str()
                .map_or_else(|| email.to_string(), str::to_owned),
        ]);
    }
    let owners = rows(
        db,
        "SELECT u.email FROM public.users u JOIN public.account_user_roles r ON r.account_id = u.account_id AND r.user_id = u.id
      WHERE u.account_id = $1 AND u.deactivated_at IS NULL AND r.built_in = 'owner' ORDER BY u.email",
        &[Param::from(row.account_id.as_str())],
    )
    .await?;
    Ok(owners.iter().map(|o| o.string("email")).collect())
}

async fn mail_to(
    db: &Db,
    row: &Row,
    recipients: &[String],
    subject: &str,
    body: &str,
) -> Result<(), Error> {
    if recipients.is_empty() {
        return Ok(());
    }
    db.query(
        "INSERT INTO billing.mail (account_id, id, recipients, subject, body, created_at) VALUES ($1, $2, $3, $4, $5, now())",
        &[Param::from(row.account_id.as_str()), Param::from(new_id()), Param::array(recipients), Param::from(subject), Param::from(body)],
    )
    .await?;
    Ok(())
}

async fn mail_once(
    db: &Db,
    account_id: &str,
    key: &[&str],
    recipients: &[String],
    subject: &str,
    body: &str,
) -> Result<(), Error> {
    if recipients.is_empty() {
        return Ok(());
    }
    let mut parts = vec!["billing-mail", account_id];
    parts.extend_from_slice(key);
    db.query(
        "INSERT INTO billing.mail (account_id, id, recipients, subject, body, created_at) VALUES ($1, $2, $3, $4, $5, now()) ON CONFLICT (account_id, id) DO NOTHING",
        &[Param::from(account_id), Param::from(derived_id(&parts)), Param::array(recipients), Param::from(subject), Param::from(body)],
    )
    .await?;
    Ok(())
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_owned(),
        other => other.to_string(),
    }
}

fn lines_text(invoice: &InvoiceRow) -> String {
    let m = |v: i64| format(v, &invoice.currency);
    let mut lines: Vec<String> = invoice
        .lines
        .as_array()
        .map(|ls| {
            ls.iter()
                .map(|l| {
                    format!(
                        "  {}: {}",
                        text_of(l.get("description").unwrap_or(&Value::Null)),
                        m(l.get("amount")
                            .and_then(|a| a.get("amountMicros"))
                            .and_then(number)
                            .unwrap_or(0))
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    lines.push(format!("  Subtotal: {}", m(invoice.subtotal_micros)));
    lines.push(format!("  Tax: {}", m(invoice.tax_micros)));
    lines.push(format!("  Total: {}", m(invoice.total_micros)));
    lines.join("\n")
}

fn addressed(invoice: &InvoiceRow) -> String {
    let b = &invoice.billed_to;
    let mut parts: Vec<String> = Vec::new();
    if let Some(name) = b.get("name").filter(|n| truthy(n)) {
        parts.push(text_of(name));
    }
    if let Some(a) = b.get("address").filter(|a| truthy(a)) {
        let mut pieces: Vec<String> = a
            .get("lines")
            .and_then(Value::as_array)
            .map(|ls| ls.iter().map(text_of).collect())
            .unwrap_or_default();
        let place: Vec<String> = ["city", "region", "postalCode"]
            .iter()
            .filter_map(|k| a.get(*k).filter(|v| truthy(v)).map(text_of))
            .collect();
        pieces.push(place.join(" "));
        if let Some(country) = a.get("country").filter(|c| truthy(c)) {
            pieces.push(text_of(country));
        }
        let joined = pieces.into_iter().filter(|p| !trim(p).is_empty()).collect::<Vec<_>>().join(", ");
        if !joined.is_empty() {
            parts.push(joined);
        }
    }
    if let Some(tax_id) = b.get("taxId").filter(|t| truthy(t)) {
        parts.push(format!("Tax id {}", text_of(tax_id)));
    }
    parts.join("\n")
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn day(t: i64, zone: &str) -> String {
    let Some(at) = chrono::DateTime::from_timestamp_millis(t + offset_at(t, zone)) else { return iso_ms(t)[..10].to_owned() };
    let date = at.date_naive();
    format!("{} {} {}", chrono::Datelike::day(&date), MONTHS[chrono::Datelike::month0(&date) as usize], chrono::Datelike::year(&date))
}

fn invoice_text(invoice: &InvoiceRow) -> String {
    format!(
        "Issued {}, for {} to {}.\n{}\n\n{}",
        day(invoice.issued_at, "UTC"),
        day(invoice.period_start, "UTC"),
        day(invoice.period_end, "UTC"),
        addressed(invoice),
        lines_text(invoice)
    )
}

fn card_brand(brand: &str) -> String {
    match brand {
        "visa" => "Visa".to_owned(),
        "mastercard" => "Mastercard".to_owned(),
        "amex" | "american_express" => "American Express".to_owned(),
        "discover" => "Discover".to_owned(),
        "diners" => "Diners Club".to_owned(),
        "jcb" => "JCB".to_owned(),
        "unionpay" => "UnionPay".to_owned(),
        other => other.to_owned(),
    }
}

fn sentence(text: &str) -> String {
    if text.ends_with(['.', '!', '?']) { text.to_owned() } else { format!("{text}.") }
}

fn receipt_text(invoice: &InvoiceRow) -> String {
    let card = invoice
        .paid_with
        .as_ref()
        .map(|p| {
            format!(
                " with the {} card ending {}",
                card_brand(&text_of(p.get("brand").unwrap_or(&Value::Null))),
                text_of(p.get("last4").unwrap_or(&Value::Null))
            )
        })
        .unwrap_or_default();
    format!(
        "{} paid{card} on {}.\n\n{}",
        format(invoice.total_micros, &invoice.currency),
        invoice.paid_at.map(|at| day(at, "UTC")).unwrap_or_default(),
        lines_text(invoice)
    )
}

pub const MAIL_TRIES: i64 = 8;

pub fn mail_retry_ms(attempts: i64) -> i64 {
    let doubled = 30_000f64 * 2f64.powi((attempts - 1).max(0) as i32);
    doubled.min(6.0 * 3_600_000.0) as i64
}

pub const MAIL_CLAIM_MS: i64 = 10 * 60_000;
pub const MAIL_LEFT_MS: i64 = 60 * 60_000;
const MAIL_LEFT_WITHIN_MS: i64 = 7 * 24 * 3_600_000;
const UNRESOLVED: &str = "unresolved: the billing job stopped between taking this send and the email provider's answer, so it may or may not have gone";

struct Mail {
    account_id: String,
    id: String,
    recipients: Vec<String>,
    subject: String,
    body: String,
    page: Option<String>,
    action: Option<String>,
    attachments: Vec<MailAttachment>,
}

fn mail_of(r: &SqlRow) -> Mail {
    Mail {
        account_id: r.string("account_id"),
        id: r.string("id"),
        recipients: r
            .value("recipients")
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        subject: r.string("subject"),
        body: r.string("body"),
        page: r.str("page").filter(|p| !p.is_empty()),
        action: r.str("action").filter(|a| !a.is_empty()),
        attachments: r
            .value("attachments")
            .as_array()
            .map(|files| {
                files
                    .iter()
                    .filter_map(|f| {
                        Some(MailAttachment {
                            file_name: f["fileName"].as_str()?.to_owned(),
                            content_type: f["contentType"].as_str()?.to_owned(),
                            content_base64: f["contentBase64"].as_str()?.to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

pub async fn flush_mail(deps: &Deps) -> Result<(), Error> {
    let job = new_id();
    let at_ms = deps.now();
    let lease = |deps: &Deps| Param::from(iso_ms(deps.now() + MAIL_CLAIM_MS));
    let fresh = deps
        .sql(
            "WITH taken AS (
       UPDATE billing.mail SET sent_at = $1
        WHERE (account_id, id) IN (
          SELECT m.account_id, m.id FROM billing.mail m
           WHERE m.sent_at IS NULL
             AND NOT EXISTS (SELECT 1 FROM billing.mail_sends s WHERE s.account_id = m.account_id AND s.mail_id = m.id AND s.state = 'waiting' AND s.retry_at > $1)
           ORDER BY m.created_at LIMIT 200 FOR UPDATE OF m SKIP LOCKED)
        RETURNING account_id, id, recipients, subject, body, page, action, attachments, created_at),
     held AS (
       INSERT INTO billing.mail_claims (account_id, mail_id, holder, until, due) SELECT account_id, id, $2, $3, NULL FROM taken
       ON CONFLICT (account_id, mail_id) DO UPDATE SET holder = EXCLUDED.holder, until = EXCLUDED.until, due = NULL)
     SELECT account_id, id, recipients, subject, body, page, action, attachments FROM taken ORDER BY created_at",
            &[Param::from(iso_ms(at_ms)), Param::from(job.as_str()), lease(deps)],
        )
        .await?;
    let again = deps
        .sql(
            "WITH taken AS (
       UPDATE billing.mail_claims c SET holder = $2, until = $3, due = NULL
        WHERE (c.account_id, c.mail_id) IN (
          SELECT account_id, mail_id FROM billing.mail_claims
           WHERE until <= $1 OR (until IS NULL AND due <= $1)
           ORDER BY coalesce(until, due) LIMIT 200 FOR UPDATE SKIP LOCKED)
        RETURNING c.account_id, c.mail_id)
     SELECT m.account_id, m.id, m.recipients, m.subject, m.body, m.page, m.action, m.attachments FROM billing.mail m JOIN taken t ON t.account_id = m.account_id AND t.mail_id = m.id ORDER BY m.created_at",
            &[Param::from(iso_ms(at_ms)), Param::from(job.as_str()), lease(deps)],
        )
        .await?;
    let left = deps
        .sql(
            "WITH taken AS (
       INSERT INTO billing.mail_claims (account_id, mail_id, holder, until, due)
       SELECT m.account_id, m.id, $2, $3, NULL FROM billing.mail m
        WHERE m.sent_at <= $1 AND m.sent_at > $4
          AND NOT EXISTS (SELECT 1 FROM billing.mail_claims c WHERE c.account_id = m.account_id AND c.mail_id = m.id)
          AND EXISTS (
            SELECT 1 FROM unnest(m.recipients) r(recipient)
             WHERE NOT EXISTS (
               SELECT 1 FROM billing.mail_sends s
                WHERE s.account_id = m.account_id AND s.mail_id = m.id AND s.recipient = r.recipient AND s.state IN ('sent', 'failed', 'unresolved')))
        ORDER BY m.sent_at LIMIT 200
       ON CONFLICT (account_id, mail_id) DO NOTHING
       RETURNING account_id, mail_id)
     SELECT m.account_id, m.id, m.recipients, m.subject, m.body, m.page, m.action, m.attachments FROM billing.mail m JOIN taken t ON t.account_id = m.account_id AND t.mail_id = m.id ORDER BY m.created_at",
            &[Param::from(iso_ms(at_ms - MAIL_LEFT_MS)), Param::from(job.as_str()), lease(deps), Param::from(iso_ms(at_ms - MAIL_LEFT_WITHIN_MS))],
        )
        .await?;
    let mail = madops_base::seams::declared::platform::require_platform_mail(&deps.platform.seams)?;
    for found in fresh.iter().chain(again.iter()).chain(left.iter()) {
        send_mail(deps, mail.as_ref(), &job, &mail_of(found)).await?;
    }
    Ok(())
}

async fn billing_link(deps: &Deps, account_id: &str, page: &str) -> Option<String> {
    let brands = madops_base::seams::declared::brands::brands(&deps.platform.seams)?;
    let host = brands.app_host(account_id, None, true).await.ok().flatten().filter(|h| madops_base::shared::domain_name::routable(h))?;
    let path = if page.starts_with('/') { page.to_owned() } else { madops_base::kit::fix_page(None, page) };
    madops_base::kit::app_link(&host, &path).ok()
}

async fn send_mail(
    deps: &Deps,
    send: &dyn madops_base::seams::declared::platform::PlatformMail,
    job: &str,
    mail: &Mail,
) -> Result<(), Error> {
    let lease = || Param::from(iso_ms(deps.now() + MAIL_CLAIM_MS));
    let held = deps
        .sql_count("UPDATE billing.mail_claims SET until = $4 WHERE account_id = $1 AND mail_id = $2 AND holder = $3", &[Param::from(mail.account_id.as_str()), Param::from(mail.id.as_str()), Param::from(job), lease()])
        .await?;
    if held != 1 {
        return Ok(());
    }
    let stopped = deps
        .sql_count(
            "UPDATE billing.mail_sends SET state = 'unresolved', error = $3 WHERE account_id = $1 AND mail_id = $2 AND state = 'sending' RETURNING recipient",
            &[Param::from(mail.account_id.as_str()), Param::from(mail.id.as_str()), Param::from(UNRESOLVED)],
        )
        .await?;
    for _ in 0..stopped {
        deps.on_error(
            "billing.mail",
            &format!(
                "The billing email \"{}\" ({}) to one of Account {}'s recipients may not have gone: the billing job stopped while sending it. It is not sent again; check with the email provider and send it by hand if it did not arrive.",
                mail.subject, mail.id, mail.account_id
            ),
        );
    }
    let label = product_label(deps);
    let page = billing_link(deps, &mail.account_id, mail.page.as_deref().unwrap_or("settings/billing")).await;
    let action = match (&mail.page, &mail.action) {
        (Some(_), Some(action)) => action.as_str(),
        _ => "Open billing",
    };
    let brand_name = BILLING_WORD.replace(&label, "").into_owned();
    let laid = billing_email(
        EmailBrand {
            name: brand_name.clone(),
            logo_url: None,
            colour: None,
        },
        &mail.subject,
        mail.page.as_ref().map(|_| mail.subject.as_str()),
        &mail.body,
        page.as_deref().map(|url| (action, url)),
    );
    let from = match (&mail.page, deps.from.find('<')) {
        (Some(_), Some(at)) => format!("{brand_name} {}", &deps.from[at..]),
        _ => deps.from.clone(),
    };
    let mut seen = BTreeSet::new();
    for to in &mail.recipients {
        if !seen.insert(to.clone()) {
            continue;
        }
        let now = deps.now();
        let taken = deps
            .sql(
                "WITH holds AS (UPDATE billing.mail_claims SET until = $6 WHERE account_id = $1 AND mail_id = $2 AND holder = $5 RETURNING 1),
            taken AS (
              INSERT INTO billing.mail_sends (account_id, mail_id, recipient, state, attempts, at)
              SELECT $1, $2, $3, 'sending', 1, $4 WHERE EXISTS (SELECT 1 FROM holds)
              ON CONFLICT (account_id, mail_id, recipient) DO UPDATE SET state = 'sending', attempts = billing.mail_sends.attempts + 1, retry_at = NULL, at = EXCLUDED.at
                WHERE billing.mail_sends.state = 'waiting' AND billing.mail_sends.retry_at <= EXCLUDED.at
              RETURNING attempts)
       SELECT EXISTS (SELECT 1 FROM holds) AS held, (SELECT attempts FROM taken) AS attempts",
                &[Param::from(mail.account_id.as_str()), Param::from(mail.id.as_str()), Param::from(to.as_str()), Param::from(iso_ms(now)), Param::from(job), lease()],
            )
            .await?;
        let first = taken.first();
        if first.and_then(|r| r.bool("held")) != Some(true) {
            return Ok(());
        }
        let Some(attempts) = first.and_then(|r| r.i64("attempts")) else {
            continue;
        };
        let outgoing = OutgoingEmail {
            from: from.clone(),
            to: vec![to.clone()],
            subject: mail.subject.clone(),
            text: laid.text.clone(),
            html: laid.html.clone(),
            key: Some(format!("billing-mail:{}", mail.id)),
            attachments: (!mail.attachments.is_empty()).then(|| mail.attachments.clone()),
            ..OutgoingEmail::default()
        };
        let sent = send.send(&outgoing).await;
        let ids = [
            Param::from(mail.account_id.as_str()),
            Param::from(mail.id.as_str()),
            Param::from(to.as_str()),
        ];
        match sent {
            Ok(answer) => {
                let unconfirmed = answer.unconfirmed.iter().any(|u| u == to).then_some(
                    "unconfirmed: the email provider gave no answer, so it may not have arrived",
                );
                let mut params = ids.to_vec();
                params.push(unconfirmed.map_or(Param::Null, Param::from));
                deps.sql("UPDATE billing.mail_sends SET state = 'sent', error = $4 WHERE account_id = $1 AND mail_id = $2 AND recipient = $3", &params).await?;
            }
            Err(error) => {
                let failure: String = error
                    .to_string()
                    .encode_utf16()
                    .take(500)
                    .collect::<Vec<u16>>()
                    .pipe_string();
                if attempts >= MAIL_TRIES {
                    let mut params = ids.to_vec();
                    params.push(Param::from(failure.as_str()));
                    deps.sql("UPDATE billing.mail_sends SET state = 'failed', error = $4 WHERE account_id = $1 AND mail_id = $2 AND recipient = $3", &params).await?;
                    deps.on_error("billing.mail", &format!("Gave up on the billing email \"{}\" ({}) to one of Account {}'s recipients after {attempts} tries: {failure}", mail.subject, mail.id, mail.account_id));
                } else {
                    let retry_at = deps.now() + mail_retry_ms(attempts);
                    let mut params = ids.to_vec();
                    params.push(Param::from(iso_ms(retry_at)));
                    params.push(Param::from(failure.as_str()));
                    deps.sql(
                        "WITH waiting AS (
           UPDATE billing.mail_sends SET state = 'waiting', retry_at = $4, error = $5 WHERE account_id = $1 AND mail_id = $2 AND recipient = $3 RETURNING account_id, mail_id)
         UPDATE billing.mail_claims c SET due = least(c.due, $4) FROM waiting w WHERE c.account_id = w.account_id AND c.mail_id = w.mail_id",
                        &params,
                    )
                    .await?;
                }
            }
        }
    }
    deps.sql(
        "UPDATE billing.mail_claims c
        SET holder = NULL, until = NULL,
            due = least(c.due, (SELECT min(s.retry_at) FROM billing.mail_sends s WHERE s.account_id = c.account_id AND s.mail_id = c.mail_id AND s.state = 'waiting'))
      WHERE c.account_id = $1 AND c.mail_id = $2 AND c.holder = $3
        AND NOT EXISTS (
          SELECT 1 FROM unnest($4::text[]) r(recipient)
           WHERE NOT EXISTS (
             SELECT 1 FROM billing.mail_sends s
              WHERE s.account_id = c.account_id AND s.mail_id = c.mail_id AND s.recipient = r.recipient AND s.state IN ('sent', 'failed', 'unresolved', 'waiting')))",
        &[Param::from(mail.account_id.as_str()), Param::from(mail.id.as_str()), Param::from(job), Param::array(&mail.recipients)],
    )
    .await?;
    Ok(())
}

trait PipeString {
    fn pipe_string(self) -> String;
}

impl PipeString for Vec<u16> {
    fn pipe_string(self) -> String {
        String::from_utf16_lossy(&self)
    }
}

pub async fn open_sub_accounts(db: &Db) -> Result<i64, Error> {
    let found = one(db, "SELECT open FROM tenancy.sub_account_counts()", &[]).await?;
    Ok(found.and_then(|f| f.i64("open")).unwrap_or(0))
}

pub fn over_limit(deps: &Deps, plan: &PlanConfig, count: i64, adding: bool) -> Option<String> {
    let limit = plan.sub_account_limit?;
    if count <= limit {
        return None;
    }
    let more = plan_allowing(deps.plans(), count);
    let next = more.filter(|m| m.id != plan.id);
    let allows = |p: &PlanConfig| match p.sub_account_limit {
        None => "any number of Sub-accounts".to_owned(),
        Some(l) => format!("up to {l} Sub-account{}", if l == 1 { "" } else { "s" }),
    };
    let holds = format!(
        "The {} Plan allows {limit} Sub-account{} open and not paused",
        plan.name,
        if limit == 1 { "" } else { "s" }
    );
    if adding {
        let already = count - 1;
        let then = match next {
            Some(next) => format!(
                "Upgrade to the {} Plan, which allows {}, to add more.",
                next.name,
                allows(next)
            ),
            None => "Pause or delete one first to add another.".to_owned(),
        };
        return Some(format!(
            "{holds}, and there {} {already} already. {then}",
            if already == 1 { "is" } else { "are" }
        ));
    }
    let over = count - limit;
    let then = next
        .map(|next| format!(" The {} Plan allows {}.", next.name, allows(next)))
        .unwrap_or_default();
    Some(format!(
        "{holds}, and there are {count}: pause or delete {over} Sub-account{} first.{then}",
        if over == 1 { "" } else { "s" }
    ))
}
