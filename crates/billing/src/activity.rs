// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};

use madops_base::Platform;
use madops_base::collate::locale_compare;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::{one, rows};
use madops_base::shared::money::{format, round_minor};
use serde_json::{Value, json};

use crate::core::{
    Holding, Period, Row, interval_from, money, number, period_coming, period_holding,
    period_price_of, plan_price_of, read_row, tax_on,
};
use crate::deps::Deps;
use crate::plans::{Interval, PlanConfig};

const CONSUMER: &str = "billing.activity";

pub async fn track(platform: &Platform, as_of: i64) -> Result<(), Error> {
    platform
        .database
        .system(|db| async move { track_in(&db, as_of).await })
        .await
}

fn texts(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

async fn track_in(db: &Db, as_of: i64) -> Result<(), Error> {
    let locked = one(
        db,
        "SELECT pg_try_advisory_xact_lock(hashtextextended('billing.track', 0)) AS ok",
        &[],
    )
    .await?;
    if locked.and_then(|l| l.bool("ok")) != Some(true) {
        return Ok(());
    }
    let cursor = one(db, "SELECT coalesce((SELECT at FROM billing.cursor WHERE id = 1), clock_timestamp() - interval '10 minutes') AS at", &[]).await?;
    let since = cursor.and_then(|c| c.str("at"));
    let entries = rows(
        db,
        "SELECT e.account_id, e.id, e.action, e.principal_kind, e.sub_account_id, e.at, coalesce(e.caused_at, e.at) AS caused,
              (extract(epoch FROM clock_timestamp() - coalesce(e.caused_at, e.at)) * 1000)::bigint::text AS ago_ms,
              public.activity_subs(e.account_id, e.id, e.sub_account_id) AS line_subs,
              public.activity_counts(e.action, e.principal_kind, e.on_behalf_of IS NOT NULL) AS counts,
              EXISTS (SELECT 1 FROM activity_log_lines l WHERE l.account_id = e.account_id AND l.entry_id = e.id AND l.record_kind = 'message' AND l.before IS NULL) AS message
         FROM activity_log e
        WHERE e.at >= $1::timestamptz - interval '1 minute'
          AND NOT EXISTS (SELECT 1 FROM outbox_receipts r WHERE r.consumer = $2 AND r.event_id = e.id)
        ORDER BY e.at, e.id
        LIMIT 5000",
        &[since.map_or(Param::Null, Param::from), Param::from(CONSUMER)],
    )
    .await?;
    if entries.is_empty() {
        return Ok(());
    }
    let mut accounts: HashMap<String, Option<Row>> = HashMap::new();
    for e in &entries {
        let account_id = e.string("account_id");
        let sub_account_id = e.str("sub_account_id");
        db.query(
            "INSERT INTO outbox_receipts (consumer, event_id, account_id, sub_account_id) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            &[Param::from(CONSUMER), Param::from(e.string("id")), Param::from(account_id.as_str()), sub_account_id.clone().map_or(Param::Null, Param::from)],
        )
        .await?;
        let action = e.string("action");
        let principal_kind = e.string("principal_kind");
        if e.bool("counts") != Some(true) {
            continue;
        }
        let subs = texts(&e.value("line_subs"));
        if subs.is_empty() {
            continue;
        }
        if !accounts.contains_key(&account_id) {
            let row = read_row(db, &account_id).await?;
            accounts.insert(
                account_id.clone(),
                if row.exists { Some(row) } else { None },
            );
        }
        let Some(Some(row)) = accounts.get(&account_id) else {
            continue;
        };
        let ago = number(&Value::String(e.string("ago_ms"))).unwrap_or(0);
        let when = as_of - ago.max(0);
        let period = match period_holding(row, when) {
            Holding::After => period_coming(row, when),
            Holding::In(period) => Some(period),
            Holding::Before => None,
        };
        let Some(period) = period else { continue };
        let what = if principal_kind == "provider" && e.bool("message") == Some(true) {
            "message.received".to_owned()
        } else {
            action
        };
        let caused = e.string("caused");
        for sub in &subs {
            db.query(
                "INSERT INTO billing.activity (account_id, period_start, sub_account_id, first_at, first_activity)
           SELECT $1, $2, $3, $4, $5 WHERE EXISTS (
             SELECT 1 FROM public.sub_accounts s
              WHERE s.id = $3 AND s.account_id = $1
                AND (s.deleted_at IS NULL OR s.deleted_at > $6) AND (s.paused_at IS NULL OR s.paused_at > $6)
                AND NOT EXISTS (SELECT 1 FROM billing.sub_account_off o
                                 WHERE o.sub_account_id = $3 AND o.since <= $6 AND (o.until IS NULL OR o.until > $6)))
           ON CONFLICT DO NOTHING",
                &[
                    Param::from(account_id.as_str()),
                    Param::from(iso_ms(period.start)),
                    Param::from(sub.as_str()),
                    Param::from(iso_ms(when)),
                    Param::from(what.as_str()),
                    Param::from(caused.as_str()),
                ],
            )
            .await?;
        }
    }
    if let Some(last) = entries.last().and_then(|e| e.str("at")) {
        db.query("INSERT INTO billing.cursor (id, at) VALUES (1, $1) ON CONFLICT (id) DO UPDATE SET at = greatest(billing.cursor.at, $1)", &[Param::from(last)]).await?;
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Active {
    pub sub_account_id: String,
    pub name: String,
    pub first_active_at: i64,
    pub first_activity: String,
    pub usage_micros: i64,
}

async fn usage_in(
    deps: &Deps,
    account_id: &str,
    period: &Period,
) -> Result<BTreeMap<String, (i64, i64)>, Error> {
    let wallet = deps
        .sql(
            "SELECT to_regclass('wallet.usage_event') IS NOT NULL AS ok",
            &[],
        )
        .await?;
    if wallet.first().and_then(|w| w.bool("ok")) != Some(true) {
        return Ok(BTreeMap::new());
    }
    let found = deps
        .sql(
            "WITH c AS (
       SELECT l.sub_account_id, l.op_id, sum(l.amount) AS charge
         FROM wallet.line l
        WHERE l.account_id = $1 AND l.ledger = 'USD' AND l.kind IN ('settle', 'charge')
        GROUP BY l.sub_account_id, l.op_id)
     SELECT u.sub_account_id, coalesce(sum(c.charge), 0)::text AS micros, min(u.happened_at) AS first
       FROM wallet.usage_event u LEFT JOIN c ON c.sub_account_id = u.sub_account_id AND c.op_id = u.op_id
      WHERE u.account_id = $1 AND u.happened_at >= $2 AND u.happened_at < $3 AND u.outcome NOT IN ('own_key', 'released', 'rejected')
      GROUP BY u.sub_account_id",
            &[Param::from(account_id), Param::from(iso_ms(period.start)), Param::from(iso_ms(period.end))],
        )
        .await?;
    Ok(found
        .iter()
        .map(|r| {
            (
                r.string("sub_account_id"),
                (
                    number(&Value::String(r.string("micros"))).unwrap_or(0),
                    r.ms("first").unwrap_or(0),
                ),
            )
        })
        .collect())
}

pub async fn active_in(
    deps: &Deps,
    account_id: &str,
    period: &Period,
) -> Result<Vec<Active>, Error> {
    let marked = deps
        .sql(
            "SELECT a.sub_account_id, s.name, a.first_at, a.first_activity
       FROM billing.activity a JOIN public.sub_accounts s ON s.id = a.sub_account_id
      WHERE a.account_id = $1 AND a.period_start = $2",
            &[Param::from(account_id), Param::from(iso_ms(period.start))],
        )
        .await?;
    let usage = usage_in(deps, account_id, period).await?;
    let mut active: Vec<Active> = Vec::new();
    for m in &marked {
        let id = m.string("sub_account_id");
        let micros = usage.get(&id).map_or(0, |u| u.0);
        let made = Active {
            sub_account_id: id.clone(),
            name: m.string("name"),
            first_active_at: m.ms("first_at").unwrap_or(0),
            first_activity: m.string("first_activity"),
            usage_micros: micros,
        };
        match active.iter_mut().find(|a| a.sub_account_id == id) {
            Some(slot) => *slot = made,
            None => active.push(made),
        }
    }
    let unmarked: Vec<String> = usage
        .keys()
        .filter(|id| !active.iter().any(|a| &a.sub_account_id == *id))
        .cloned()
        .collect();
    if !unmarked.is_empty() {
        let names = deps
            .sql(
                "SELECT id, name FROM public.sub_accounts WHERE id = ANY($1::uuid[])",
                &[Param::array(&unmarked)],
            )
            .await?;
        for n in &names {
            let id = n.string("id");
            if let Some((micros, first)) = usage.get(&id) {
                active.push(Active {
                    sub_account_id: id,
                    name: n.string("name"),
                    first_active_at: *first,
                    first_activity: "usage".to_owned(),
                    usage_micros: *micros,
                });
            }
        }
    }
    active.sort_by(|a, b| {
        a.first_active_at
            .cmp(&b.first_active_at)
            .then_with(|| locale_compare(&a.name, &b.name))
    });
    Ok(active)
}

#[derive(Clone, Debug)]
pub struct Extra {
    pub sub_account_id: String,
    pub name: String,
    pub usage: i64,
    pub owed: i64,
}

#[derive(Clone, Debug)]
pub struct Workout {
    pub plan: PlanConfig,
    pub currency: String,
    pub plan_price: i64,
    pub active: Vec<Active>,
    pub included: i64,
    pub extras: Vec<Extra>,
    pub extras_total: i64,
    pub credit: i64,
    pub subtotal: i64,
    pub tax: i64,
    pub total: i64,
    pub workings: Vec<String>,
}

fn day(t: i64) -> String {
    iso_ms(t)[..10].to_owned()
}

pub async fn work_out(
    deps: &Deps,
    db: &Db,
    row: &Row,
    period: Period,
    ending: bool,
) -> Result<Workout, Error> {
    let Some(plan) = deps.plan_of(row.plan_id.as_deref()).cloned() else {
        return Err(Error::other(format!(
            "billing: the Account's Plan \"{}\" is not configured",
            row.plan_id.clone().unwrap_or_default()
        )));
    };
    let currency = row.currency.clone();
    let active = active_in(deps, &row.account_id, &period).await?;
    let count = active.len() as i64;
    let allowance = if period.trial {
        count
    } else if row.period_start == Some(period.start) {
        row.allowance
    } else {
        plan.included_sub_accounts.unwrap_or(0)
    };
    let minimum = plan.extra_minimum_micros;
    let mut by_usage = active.clone();
    by_usage.sort_by(|a, b| {
        a.usage_micros
            .cmp(&b.usage_micros)
            .then(a.first_active_at.cmp(&b.first_active_at))
    });
    let bills_extras = !period.trial && minimum.is_some();
    let included = if bills_extras { allowance } else { count };
    let skip = count.min(included).max(0) as usize;
    let extras: Vec<Extra> = by_usage
        .iter()
        .skip(skip)
        .map(|a| Extra {
            sub_account_id: a.sub_account_id.clone(),
            name: a.name.clone(),
            usage: a.usage_micros,
            owed: round_minor(minimum.unwrap_or(0) - a.usage_micros, &currency).max(0),
        })
        .collect();
    let extras_total: i64 = extras.iter().map(|e| e.owed).sum();
    let interval = interval_from(row, period.end);
    let plan_price = if ending {
        0
    } else {
        period_price_of(db, &plan, row, interval).await?
    };
    let founding = plan_price_of(&plan, row) < plan.price_micros;
    let before = plan_price + extras_total;
    let credit = row.credit_micros.min(before);
    let subtotal = before - credit;
    let tax = tax_on(deps, row, subtotal, &currency).await?;
    let total = subtotal + tax;
    let f = |x: i64| format(x, &currency);
    let owing = extras.iter().filter(|e| e.owed > 0).count();
    let full = crate::plans::period_price(&plan, plan_price_of(&plan, row), interval);
    let first = if ending {
        format!(
            "The {} Plan ends with this period, so nothing is charged for a next one.",
            plan.name
        )
    } else if plan_price < full {
        format!("The {} Plan: {} for the next period after {} off the subscription price.", plan.name, f(plan_price), f(full - plan_price))
    } else {
        let yearly = if interval == Interval::Year {
            format!(
                ", a year at {} months of {}",
                plan.annual_months.unwrap_or(12),
                f(plan_price_of(&plan, row))
            )
        } else {
            String::new()
        };
        let held = if founding {
            format!(
                ", its founding price on the {} Plan, kept while the Account stays on a paid Plan (its price is {})",
                plan.name,
                f(plan.price_micros)
            )
        } else {
            String::new()
        };
        format!(
            "The {} Plan: {} for the next period{yearly}{held}.",
            plan.name,
            f(plan_price)
        )
    };
    let third = if period.trial {
        "The trial bills no extra Sub-accounts.".to_owned()
    } else {
        match minimum {
            None => format!("The {} Plan has no extra Sub-accounts.", plan.name),
            Some(minimum) => format!(
                "{allowance} included, those with the least usage; {} extra, each owing {} less its usage through us, never below zero: {owing} owe {} in all.",
                extras.len(),
                f(minimum),
                f(extras_total)
            ),
        }
    };
    let workings = vec![
        first,
        format!(
            "{count} active Sub-account{} in the period from {} to {}.",
            if count == 1 { "" } else { "s" },
            day(period.start),
            day(period.end)
        ),
        third,
        format!("Credit taken off: {}.", f(credit)),
        format!(
            "Before tax: {}. Tax from the billing address: {}. Total: {}.",
            f(subtotal),
            f(tax),
            f(total)
        ),
    ];
    Ok(Workout {
        plan,
        currency,
        plan_price,
        active,
        included,
        extras,
        extras_total,
        credit,
        subtotal,
        tax,
        total,
        workings,
    })
}

pub fn lines_of(w: &Workout, next: Option<(i64, i64)>) -> Vec<Value> {
    let mut lines = Vec::new();
    if w.plan.price_micros > 0
        && let Some((start, end)) = next
    {
        lines.push(json!({ "kind": "plan", "description": format!("{} Plan, {} to {}", w.plan.name, day(start), day(end)), "amount": money(w.plan_price, &w.currency), "subAccountId": null, "usage": null }));
    }
    for e in &w.extras {
        lines.push(json!({ "kind": "extra", "description": format!("Extra active Sub-account {}", e.name), "amount": money(e.owed, &w.currency), "subAccountId": e.sub_account_id, "usage": money(e.usage, &w.currency) }));
    }
    if w.credit > 0 {
        lines.push(json!({ "kind": "credit", "description": "Credit from a change of Plan", "amount": money(-w.credit, &w.currency), "subAccountId": null, "usage": null }));
    }
    lines
}
