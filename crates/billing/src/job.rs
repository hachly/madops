// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::iso_ms;
use madops_base::record::{one, rows};
use madops_base::seams::payment_providers::IDEMPOTENCY_WINDOW_MS;

use crate::activity::{lines_of, work_out};
use crate::core::{
    ChargeAsk, ChargeOutcome, InvoiceRow, InvoiceSpec, PLATFORM_ACCOUNT, Period, PlanEnd, Row, StepRow,
    DAY, END_MAIL_ID, END_NOTICE_DAYS, TRIAL_MAIL_ID, TRIAL_NOTICE_DAYS, charge_invoice, issue_invoice, keep_tax_rate, lock_row,
    mail_plan_end, mail_suspended, mail_trial_ending, next_interval_of, on_plan, past_due, return_quote, save_row, settled,
};
use crate::deps::Deps;
use crate::periods::{month_from, months_from_anchor, period_end_from};
use crate::plans::interval_months;
use crate::start_charge::settle_stale_moves;

#[derive(Clone, Debug, PartialEq, Eq)]
enum StepKind {
    TrialEnd,
    PeriodEnd,
    Retry(String),
    Suspend,
    Reopened,
}

impl StepKind {
    fn order(&self) -> i32 {
        match self {
            Self::TrialEnd | Self::PeriodEnd => 0,
            Self::Retry(_) => 1,
            Self::Suspend => 2,
            Self::Reopened => 3,
        }
    }
}

struct Step {
    kind: StepKind,
    at: i64,
}

async fn next_step(db: &Db, row: &Row, now: i64) -> Result<Option<Step>, Error> {
    let mut steps: Vec<Step> = Vec::new();
    if row.status == "trialing"
        && let Some(at) = row.trial_ends_at
    {
        steps.push(Step {
            kind: StepKind::TrialEnd,
            at,
        });
    }
    let paused = row.status == "past_due"
        && row.suspended_for.as_deref() == Some("unpaid")
        && row.cancel_at.is_none();
    if (row.status == "active" || row.status == "past_due")
        && let Some(at) = row.period_end
        && !paused
    {
        steps.push(Step {
            kind: StepKind::PeriodEnd,
            at,
        });
    }
    let retry = one(
        db,
        "SELECT id, next_attempt_at FROM billing.invoices WHERE account_id = $1 AND status = 'open' AND next_attempt_at IS NOT NULL ORDER BY next_attempt_at, id LIMIT 1",
        &[Param::from(row.account_id.as_str())],
    )
    .await?;
    if let Some(retry) = retry {
        steps.push(Step {
            kind: StepKind::Retry(retry.string("id")),
            at: retry.ms("next_attempt_at").unwrap_or(0),
        });
    }
    if row.status == "past_due"
        && row.suspended_for.is_none()
        && let Some(at) = row.suspends_at
    {
        steps.push(Step {
            kind: StepKind::Suspend,
            at,
        });
    }
    if row.status == "ended" && !row.closed && row.suspended_for.is_none() {
        steps.push(Step {
            kind: StepKind::Reopened,
            at: now,
        });
    }
    let mut due: Vec<Step> = steps.into_iter().filter(|s| s.at <= now).collect();
    due.sort_by(|a, b| a.at.cmp(&b.at).then(a.kind.order().cmp(&b.kind.order())));
    Ok(due.into_iter().next())
}

fn end(row: &mut Row, at: i64) {
    row.status = "ended".to_owned();
    row.cancel_at = None;
    row.suspended_for = if row.closed {
        None
    } else {
        Some("ended".to_owned())
    };
    row.suspended_at = if row.closed { None } else { Some(at) };
    row.past_due_since = None;
    row.suspends_at = None;
    row.version += 1;
}

pub const UNANSWERED_RETRY_MS: i64 = 3_600_000;

async fn charge_or_wait(
    deps: &Deps,
    db: &Db,
    row: &Row,
    invoice: &InvoiceRow,
    at: i64,
    now: i64,
    scheduled: bool,
) -> Result<Option<ChargeOutcome>, Error> {
    let key = format!("billing:{}:{}", invoice.id, invoice.attempts.len());
    match charge_invoice(
        deps,
        db,
        row,
        invoice,
        ChargeAsk {
            attempt_at: at,
            idempotency_key: key,
            scheduled,
            costs: None,
            given: None,
        },
    )
    .await
    {
        Ok(outcome) => Ok(Some(outcome)),
        Err(Error::Tool(error)) if error.code == ErrorCode::OperationInProgress => {
            let asked = deps.sql("SELECT asked_at FROM billing.open_charge_attempts WHERE account_id = $1 AND invoice_id = $2", &[Param::from(row.account_id.as_str()), Param::from(invoice.id.as_str())]).await?;
            let age = now - asked.first().and_then(|a| a.ms("asked_at")).unwrap_or(now);
            db.query(
                "UPDATE billing.invoices SET next_attempt_at = $3 WHERE account_id = $1 AND id = $2",
                &[Param::from(row.account_id.as_str()), Param::from(invoice.id.as_str()), Param::from(iso_ms(now + if age < IDEMPOTENCY_WINDOW_MS { 1 } else { UNANSWERED_RETRY_MS }))],
            )
            .await?;
            if age >= IDEMPOTENCY_WINDOW_MS {
                deps.on_error(
                    "billing.job",
                    &format!(
                        "Invoice {} of Account {}: its charge, asked {}, still has no answer past the provider's idempotency window ({}); it is asked again hourly. Check it at the provider.",
                        invoice.number,
                        row.account_id,
                        iso_ms(now - age),
                        error.message
                    ),
                );
            }
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

async fn collect(
    deps: &Deps,
    db: &Db,
    row: &mut Row,
    invoice: &InvoiceRow,
    at: i64,
    now: i64,
) -> Result<(), Error> {
    if invoice.status != "open" {
        return Ok(());
    }
    let waiting = deps
        .sql(
            "SELECT 1 FROM billing.open_charge_attempts WHERE account_id = $1 AND invoice_id = $2",
            &[
                Param::from(row.account_id.as_str()),
                Param::from(invoice.id.as_str()),
            ],
        )
        .await?;
    let older: Vec<InvoiceRow> = if !waiting.is_empty() || row.suspended_for.is_some() {
        Vec::new()
    } else {
        rows(
            db,
            "SELECT * FROM billing.invoices WHERE account_id = $1 AND status = 'open' AND (issued_at, id) < ($2, $3) ORDER BY issued_at, id FOR UPDATE",
            &[Param::from(row.account_id.as_str()), Param::from(iso_ms(invoice.issued_at)), Param::from(invoice.id.as_str())],
        )
        .await?
        .iter()
        .map(InvoiceRow::of)
        .collect()
    };
    let mut declined: Option<(InvoiceRow, String)> = None;
    let count = older.len();
    for (index, owed) in older.iter().chain(std::iter::once(invoice)).enumerate() {
        let outcome = charge_or_wait(deps, db, row, owed, at, now, index == count).await?;
        if let Some(ChargeOutcome::Declined(updated, reason)) = outcome
            && declined.is_none()
        {
            declined = Some((updated, reason));
        }
    }
    match declined {
        None => settled(db, row, now).await,
        Some((invoice, reason)) => past_due(deps, db, row, &invoice, &reason).await,
    }
}

async fn step(deps: &Deps, db: &Db, row: &mut Row, s: Step, now: i64) -> Result<(), Error> {
    let plan = deps.plan_of(row.plan_id.as_deref()).cloned();
    match s.kind {
        StepKind::TrialEnd => {
            let Some(plan) = plan.filter(|_| row.cancel_at.is_none() && !row.closed) else {
                end(row, s.at);
                return Ok(());
            };
            let w = work_out(
                deps,
                db,
                row,
                Period {
                    start: row.trial_started_at.unwrap_or(s.at),
                    end: s.at,
                    trial: true,
                },
                false,
            )
            .await?;
            row.status = "active".to_owned();
            row.anchor = Some(s.at);
            row.period_start = Some(s.at);
            let period_end = month_from(s.at, interval_months(row.interval));
            row.period_end = Some(period_end);
            row.allowance = plan.included_sub_accounts.unwrap_or(0);
            row.period_billed_micros = Some(w.plan_price);
            let lines = lines_of(&w, Some((s.at, period_end)));
            if lines.is_empty() {
                return Ok(());
            }
            let spec = InvoiceSpec {
                kind: "renewal",
                period_key: Some(format!("renewal:{}", iso_ms(s.at))),
                period_start: s.at,
                period_end,
                lines,
                at: s.at,
            };
            let (invoice, _) = issue_invoice(deps, db, row, spec).await?;
            row.credit_micros -= w.credit;
            collect(deps, db, row, &invoice, s.at, now).await
        }
        StepKind::PeriodEnd => {
            let start = row.period_start.unwrap_or(s.at);
            let Some(plan) = plan.filter(|_| !row.closed) else {
                end(row, s.at);
                return Ok(());
            };
            let ending = row.cancel_at.is_some();
            let w = work_out(
                deps,
                db,
                row,
                Period {
                    start,
                    end: s.at,
                    trial: false,
                },
                ending,
            )
            .await?;
            let credited = w.credit;
            if ending {
                if w.extras_total > 0 {
                    let spec = InvoiceSpec {
                        kind: "last",
                        period_key: Some(format!("last:{}", iso_ms(start))),
                        period_start: start,
                        period_end: s.at,
                        lines: lines_of(&w, None),
                        at: s.at,
                    };
                    let (invoice, _) = issue_invoice(deps, db, row, spec).await?;
                    row.credit_micros -= credited;
                    end(row, s.at);
                    let outcome = charge_or_wait(deps, db, row, &invoice, s.at, now, true).await?;
                    if matches!(outcome, Some(ChargeOutcome::Declined(..))) {
                        row.past_due_since = Some(s.at);
                    }
                    return Ok(());
                }
                end(row, s.at);
                return Ok(());
            }
            let anchor = row.anchor.unwrap_or(start);
            let next_start = s.at.max(anchor);
            let interval = next_interval_of(row);
            let next_end = period_end_from(anchor, next_start, interval_months(interval));
            let lines = lines_of(&w, Some((next_start, next_end)));
            let roll = |row: &mut Row| {
                row.credit_micros -= credited;
                row.period_start = Some(next_start);
                row.period_end = Some(next_end);
                if interval != row.interval {
                    row.interval_steps.push(StepRow {
                        month: months_from_anchor(anchor, next_start),
                        interval,
                    });
                }
                row.interval = interval;
                row.next_interval = None;
                row.period_billed_micros = Some(w.plan_price);
                row.allowance = plan.included_sub_accounts.unwrap_or(0);
            };
            if lines.is_empty() {
                roll(row);
                return Ok(());
            }
            let spec = InvoiceSpec {
                kind: "renewal",
                period_key: Some(format!("renewal:{}", iso_ms(next_start))),
                period_start: next_start,
                period_end: next_end,
                lines,
                at: next_start,
            };
            let (invoice, _) = issue_invoice(deps, db, row, spec).await?;
            roll(row);
            collect(deps, db, row, &invoice, next_start, now).await
        }
        StepKind::Retry(invoice_id) => {
            let found = one(
                db,
                "SELECT * FROM billing.invoices WHERE account_id = $1 AND id = $2 FOR UPDATE",
                &[
                    Param::from(row.account_id.as_str()),
                    Param::from(invoice_id.as_str()),
                ],
            )
            .await?;
            let Some(invoice) = found
                .as_ref()
                .map(InvoiceRow::of)
                .filter(|i| i.status == "open")
            else {
                return Ok(());
            };
            if row.closed {
                db.query("UPDATE billing.invoices SET next_attempt_at = NULL WHERE account_id = $1 AND id = $2", &[Param::from(row.account_id.as_str()), Param::from(invoice_id.as_str())]).await?;
                return Ok(());
            }
            collect(deps, db, row, &invoice, s.at, now).await
        }
        StepKind::Reopened => {
            row.suspended_for = Some("ended".to_owned());
            row.suspended_at = Some(s.at);
            Ok(())
        }
        StepKind::Suspend => {
            if row.closed {
                row.suspends_at = Some(now + DAY);
                return Ok(());
            }
            if on_plan(row) && row.suspended_for.is_none() {
                row.suspended_for = Some("unpaid".to_owned());
                row.suspended_at = Some(s.at);
                db.query(
                    "SELECT billing.return_unpaid_places($1, NULL)",
                    &[Param::from(row.account_id.as_str())],
                )
                .await?;
                mail_suspended(db, row).await?;
            }
            row.suspends_at = Some(row.suspends_at.unwrap_or(s.at));
            if row.suspended_for.as_deref() == Some("unpaid") {
                return Ok(());
            }
            row.suspends_at = None;
            Ok(())
        }
    }
}

pub async fn run_due(deps: &Deps, now: i64) -> Result<(), Error> {
    if deps.plans.is_none() {
        return Ok(());
    }
    let due = deps
        .sql(
            "(SELECT account_id FROM billing.accounts WHERE due_at <= $1 ORDER BY due_at, account_id LIMIT 500)
     UNION
     (SELECT b.account_id FROM billing.accounts b JOIN public.accounts a ON a.id = b.account_id
       WHERE b.status = 'ended' AND a.closed_at IS NULL AND a.suspended_for IS NULL LIMIT 500)",
            &[Param::from(iso_ms(now))],
        )
        .await?;
    for found in &due {
        let account_id = found.string("account_id");
        let mut outcome: Result<(), Error> = Ok(());
        for _ in 0..100 {
            let account_id = account_id.clone();
            let moved = deps
                .platform
                .database
                .system(|db| async move {
                    let mut row = lock_row(&db, &account_id, now).await?;
                    let Some(next) = next_step(&db, &row, now).await? else {
                        save_row(&db, &row, true).await?;
                        return Ok(false);
                    };
                    let before = row.clone();
                    let at = next.at;
                    step(deps, &db, &mut row, next, now).await?;
                    save_row(&db, &row, true).await?;
                    if on_plan(&before) && row.suspended_for.as_deref() == Some("ended") {
                        let quote = if keep_tax_rate(deps, &before).await.is_ok() { return_quote(deps, &db, &before).await } else { None };
                        mail_plan_end(deps, &db, &before, at, quote, PlanEnd::Ended).await?;
                    }
                    Ok(true)
                })
                .await;
            match moved {
                Ok(true) => continue,
                Ok(false) => break,
                Err(error) => {
                    outcome = Err(error);
                    break;
                }
            }
        }
        if let Err(error) = outcome {
            let in_progress =
                matches!(&error, Error::Tool(tool) if tool.code == ErrorCode::OperationInProgress);
            if !in_progress {
                deps.on_error("billing.job", &error.to_string());
            }
        }
    }
    settle_stale_moves(deps, PLATFORM_ACCOUNT).await
}

pub async fn remind_trials(deps: &Deps, now: i64) -> Result<(), Error> {
    if deps.plans.is_none() {
        return Ok(());
    }
    let due = deps
        .sql(
            &format!(
                "SELECT b.account_id::text AS account_id FROM billing.accounts b JOIN public.accounts a ON a.id = b.account_id
          WHERE b.status = 'trialing' AND b.cancel_at IS NULL AND a.closed_at IS NULL AND b.trial_ends_at > $1 AND b.trial_ends_at <= $2
            AND NOT EXISTS (SELECT 1 FROM billing.mail m WHERE m.account_id = b.account_id AND m.id = {TRIAL_MAIL_ID})
          ORDER BY b.trial_ends_at, b.account_id LIMIT 200"
            ),
            &[Param::from(iso_ms(now)), Param::from(iso_ms(now + TRIAL_NOTICE_DAYS * DAY))],
        )
        .await?;
    for found in &due {
        let account_id = found.string("account_id");
        let told = deps
            .platform
            .database
            .system(|db| async move {
                let row = lock_row(&db, &account_id, now).await?;
                mail_trial_ending(deps, &db, &row, now).await
            })
            .await;
        if let Err(error) = told {
            deps.on_error("billing.job", &error.to_string());
        }
    }
    Ok(())
}

pub async fn remind_endings(deps: &Deps, now: i64) -> Result<(), Error> {
    if deps.plans.is_none() {
        return Ok(());
    }
    let due = deps
        .sql(
            &format!(
                "SELECT b.account_id::text AS account_id FROM billing.accounts b JOIN public.accounts a ON a.id = b.account_id
          WHERE b.status IN ('trialing', 'active', 'past_due') AND a.closed_at IS NULL AND b.cancel_at > $1 AND b.cancel_at <= $2
            AND NOT EXISTS (SELECT 1 FROM billing.mail m WHERE m.account_id = b.account_id AND m.id = {END_MAIL_ID})
          ORDER BY b.cancel_at, b.account_id LIMIT 200"
            ),
            &[Param::from(iso_ms(now)), Param::from(iso_ms(now + END_NOTICE_DAYS * DAY))],
        )
        .await?;
    for found in &due {
        let account_id = found.string("account_id");
        let told = deps
            .platform
            .database
            .system(|db| async move {
                let row = lock_row(&db, &account_id, now).await?;
                let Some(end) = row.cancel_at.filter(|end| *end > now) else { return Ok(()) };
                let quote = if keep_tax_rate(deps, &row).await.is_ok() { return_quote(deps, &db, &row).await } else { None };
                mail_plan_end(deps, &db, &row, end, quote, PlanEnd::Soon).await
            })
            .await;
        if let Err(error) = told {
            deps.on_error("billing.job", &error.to_string());
        }
    }
    Ok(())
}
