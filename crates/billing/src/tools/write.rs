// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::runtime::operations::operation_token;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, same_value};
use madops_base::kit::not_a_guess;
use madops_base::record::running_ads;
use madops_base::record::{
    EXAMPLE_ID, db_of, holds_owner_role, invalid, json_object, kept, not_found, one,
};
use madops_base::seams::payment_providers::{
    CardRequest, ProviderError, SaveCardAnswer,
};
use madops_base::shared::money::format;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, TakesAway, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::{
    Move, SavedCard, StartInput, bill_by, billing_tool, connect_provider, day, give_plan_code,
    input_interval, input_text, log_subscription, may_move, no_proration, pause_for, plan_named,
    require_on, runs_free, save_card, seen_by, sensitive, start_paid,
    start_plan, voids_unpaid,
};
use crate::core::{
    ChargeAsk, ChargeOutcome, DETAILS_KIND, INVOICE_KIND, InvoiceRow, PlanEnd, RefundSeen,
    Row, billing_out, charge_invoice, charge_open, find_invoice, invoice_out, keep_tax_rate,
    lock_row, mail_invoice, mail_plan_end, money, next_interval_of, on_plan, read_row, record_decline, return_quote,
    reverse_tax_of_refund, save_row, settle_up,
};
use crate::deps::{Deps, deps};
use crate::plans::{Interval, PlanConfig, is_free, offered, price_for};
use crate::shapes;
use crate::start_charge::{Attempt, AttemptKind, pending_resale};

pub fn invoices_pay() -> Tool {
    billing_tool(
        "billing.invoices.pay",
        "Pay a billing invoice",
        "Charges an open invoice to the card on file. Paid, the Account is in good standing again at once, and a suspension for it is lifted; a Plan whose period ran out while it was suspended (when nothing is renewed) starts a new period then, billed at once. A declined card leaves it open, with the attempt recorded.",
        z::object([("id", shapes::id())]),
        z::object([
            ("invoice", shapes::invoice()),
            ("billing", shapes::billing()),
        ]),
        ActionClass::Irreversible,
        vec![json!({ "id": EXAMPLE_ID })],
        handler(pay),
    )
}

async fn pay(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let row = lock_row(db, &account_id, deps.now()).await?;
    let before = row.clone();
    let id = input_text(&input, "id").unwrap_or_default();
    let Some(invoice) = find_invoice(db, &account_id, id, true).await? else {
        return Err(not_found().into());
    };
    if invoice.status != "open" {
        let was = if invoice.status == "paid" {
            format!("paid on {}", day(invoice.paid_at.unwrap_or(0)))
        } else {
            "voided".to_owned()
        };
        return Err(invalid(
            "id",
            format!("Invoice {} is not open: it was {was}.", invoice.number),
        )
        .into());
    }
    let t = deps.now();
    let key = format!(
        "billing:{}",
        ctx.operation_id.as_deref().map_or_else(|| invoice.id.clone(), |id| operation_token(&ctx.tenant, id))
    );
    let outcome = charge_invoice(
        &deps,
        db,
        &row,
        &invoice,
        ChargeAsk {
            attempt_at: t,
            idempotency_key: key,
            scheduled: false,
            costs: Some(&ctx),
            given: None,
        },
    )
    .await?;
    let paid = match outcome {
        ChargeOutcome::Declined(_, reason) => {
            let (account_id, invoice_id, why) =
                (account_id.clone(), invoice.id.clone(), reason.clone());
            ctx.keep(Box::new(move |kept_db: Db| {
                Box::pin(async move {
                    record_decline(&kept_db, &account_id, &invoice_id, t, &why, false).await?;
                    Ok(())
                })
            }));
            return Err(invalid("id", reason).into());
        }
        ChargeOutcome::Paid(paid) => paid,
    };
    settle_up(db, &account_id).await?;
    let mut after = read_row(db, &account_id).await?;
    let mut line = ChangeLine::new(
        INVOICE_KIND,
        invoice.id.clone(),
        Some(json_object(&invoice_out(&invoice))),
        Some(json_object(&invoice_out(&paid))),
        Some(invoice.attempts.len() as i64),
        paid.attempts.len() as i64,
    );
    line.sub_account = LinePlace::Account;
    ctx.activity.change(line);
    log_subscription(&deps, &ctx, &before, &mut after);
    save_row(db, &after, false).await?;
    Ok(
        json!({ "invoice": seen_by(&ctx, &paid).await?, "billing": billing_out(&deps, &read_row(db, &account_id).await?) }),
    )
}

fn start_input() -> z::Schema {
    z::object([
        ("planId", z::string().min(1)),
        ("paymentMethodToken", not_a_guess(z::string().min(1)).optional()),
        ("code", z::string().trim().min(1).max(100).optional()),
        ("keepActive", z::array(shapes::id()).max(1000).optional()),
        ("runningAds", running_ads::choice()),
        ("interval", shapes::interval().optional()),
    ])
}

pub fn start() -> Tool {
    Tool {
        sensitive: sensitive(),
        includes: vec!["clients.pause", running_ads::RUNNING, running_ads::PAUSE[0], running_ads::PAUSE[1], running_ads::PAUSE[2]],
        ..billing_tool(
            "billing.subscription.start",
            "Start a Plan",
            "Starts a Plan on an Account with no Plan, an ended one, or one that costs nothing (Free, which a paid Plan replaces; past due on Free, refused until what it owes is paid with billing.invoices.pay). A Plan that costs nothing starts at once with no card and no trial. A paid Plan needs a card from our payment provider's hosted fields (paymentMethodToken; absent, the card on file): an Account's first paid Plan starts with the Plan's free trial (on an Account our Operator made paid, the days it gave, and with 0 none), once per Account, and nothing is charged until it ends; a later start is charged at once, and lifts a suspension for an ended Plan. Each Plan with founding cohorts counts its own founding places: an Account starting it takes the next place there (one an unpaid trial gave back first), while one is left, and pays that place's founding price whenever it is on that Plan, until the Plan ends or it moves to Free; a trial that ends without paying gives its place back. It is billed by the month, or by the year with interval year (a year costs the Plan's annualMonths months of its price, founding or not: two months free), on a paid Plan that has a yearly price. Refused on an install with no billing set up. When the card's bank asks for its own check (3D Secure), nothing starts yet: `check` is its page, to show in a frame (it answers the CARD_FIELDS_CHECKED message), and starting again with the same token once it passed starts the Plan.",
            start_input(),
            z::object([
                ("billing", shapes::billing()),
                ("invoice", shapes::invoice().nullable()),
                ("check", shapes::bank_check().optional()),
            ]),
            ActionClass::Irreversible,
            vec![
                json!({ "planId": "agency", "paymentMethodToken": "fake_pm_visa_4242" }),
                json!({ "planId": "free" }),
            ],
            handler(start_subscription),
        )
    }
}

async fn start_subscription(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let plan = plan_named(
        &deps,
        input_text(&input, "planId").unwrap_or_default(),
        input_text(&input, "code"),
    )?
    .clone();
    deps.ready().await?;
    let db = db_of(&ctx)?;
    let t = deps.now();
    let mut row = lock_row(db, &ctx.tenant.account_id, t).await?;
    if on_plan(&row) && row.plan_id.as_deref() == Some(plan.id.as_str()) && row.cancel_at.is_none()
    {
        return Ok(kept(
            &ctx,
            json!({ "billing": billing_out(&deps, &row), "invoice": null }),
        ));
    }
    let current = deps
        .plan_of(row.plan_id.as_deref())
        .map(|p| p.name.clone())
        .or_else(|| row.plan_id.clone())
        .unwrap_or_default();
    if on_plan(&row) && !(runs_free(&deps, &row) && !is_free(&plan)) {
        return Err(invalid(
            "planId",
            format!(
                "{} is already on the {current} Plan: change it with billing.plan.change instead.",
                row.account_name
            ),
        )
        .into());
    }
    let start = StartInput::of(&input);
    let allowed = may_move(&deps, db, &row, &plan, start.keep_active.as_deref()).await?;
    let started = start_plan(&deps, &ctx, db, &mut row, &plan, &start, t, allowed).await?;
    Ok(started.out())
}

pub fn change() -> Tool {
    Tool {
        sensitive: sensitive(),
        includes: vec!["clients.pause", running_ads::RUNNING, running_ads::PAUSE[0], running_ads::PAUSE[1], running_ads::PAUSE[2]],
        ..billing_tool(
            "billing.plan.change",
            "Change the Plan",
            "Moves the Account to another Plan at once, each at what the Account pays for it: the new Plan at the founding price of the place the Account holds on it, else of the next founding place left on it (its cohort open now, never a price it holds on another Plan), else its price. Founding places paid for on other Plans are kept for a move back, and one never paid for (a trial's) goes back to its Plan; moving to a Plan that costs nothing (Free) gives them all up. With interval (month or year; a year costs the Plan's annualMonths months of what the Account pays by the month), the same Plan or another is billed that way from the next period (at once during a trial or for a start); a move keeps the interval running, prorated by it, and a Plan billed by the month only is billed by the month from the next period. From a Plan that costs nothing (Free) to a paid one it is a start, as billing.subscription.start: a card is needed, and the paid Plan's free trial runs first, once per Account. A dearer Plan charges the difference for the rest of the period now, prorated to the second, with tax, as its own paid invoice; a declined card leaves the old Plan. A cheaper Plan credits the difference for the rest of the period to the next invoice; nothing is refunded to the card. A trial moved to a Plan that costs nothing ends there. A Plan that holds fewer Sub-accounts than are open keeps those named in keepActive and pauses the others in the same call (each keeps everything and resumes once the Plan has room; runningAds says what becomes of their ads that still run); with none named, or more named than it allows, it is refused. Past due (a payment failed, suspended or not) on a paid Plan, to another paid Plan: the unpaid invoices of the Plan it leaves, on which nothing was taken, are voided and never charged (the credit they took off given back), and the new Plan starts at once from today, charged to the card on file: only the new Plan is billed, and paying it lifts a suspension. A resale invoice is never voided, nor one whose payment awaits our provider's answer: either refuses the move until it is paid. Past due, to a Plan that costs nothing (Free): nothing is voided or credited; the unpaid invoices stay owed and are tried again as before, the Account stays past due (suspended, or suspended on the same date) until they are paid, and a move from Free to a paid Plan is refused until they are paid (billing.invoices.pay).",
            z::object([
                ("planId", z::string().min(1)),
                ("code", z::string().trim().min(1).max(100).optional()),
                ("keepActive", z::array(shapes::id()).max(1000).optional()),
        ("runningAds", running_ads::choice()),
                ("paymentMethodToken", not_a_guess(z::string().min(1)).optional()),
                ("interval", shapes::interval().optional()),
            ]),
            z::object([
                ("billing", shapes::billing()),
                ("proration", shapes::proration()),
                ("invoice", shapes::invoice().nullable()),
                ("check", shapes::bank_check().optional()),
            ]),
            ActionClass::Compensatable,
            vec![
                json!({ "planId": "agency" }),
                json!({ "planId": "studio", "keepActive": [EXAMPLE_ID] }),
                json!({ "planId": "agency", "interval": "year" }),
            ],
            handler(change_plan),
        )
    }
}

fn changed_out(billing: Value, proration: Value, invoice: Value, check: Option<Value>) -> Value {
    let mut out = Map::new();
    out.insert("billing".into(), billing);
    out.insert("proration".into(), proration);
    out.insert("invoice".into(), invoice);
    if let Some(check) = check {
        out.insert("check".into(), check);
    }
    Value::Object(out)
}

async fn change_plan(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let plan = plan_named(
        &deps,
        input_text(&input, "planId").unwrap_or_default(),
        input_text(&input, "code"),
    )?
    .clone();
    deps.ready().await?;
    let db = db_of(&ctx)?;
    let t = deps.now();
    let mut row = lock_row(db, &ctx.tenant.account_id, t).await?;
    let before = row.clone();
    let start = StartInput::of(&input);
    let Some(old) = deps
        .plan_of(row.plan_id.as_deref())
        .cloned()
        .filter(|_| on_plan(&row))
    else {
        return Err(invalid(
            "planId",
            format!(
                "{} is not on a Plan yet: start one with billing.subscription.start.",
                row.account_name
            ),
        )
        .into());
    };
    if old.id == plan.id {
        let running = if row.status == "trialing" {
            row.interval
        } else {
            row.next_interval.unwrap_or(row.interval)
        };
        let Some(interval) = start.interval.filter(|i| *i != running) else {
            return Ok(kept(
                &ctx,
                changed_out(billing_out(&deps, &row), no_proration(), Value::Null, None),
            ));
        };
        bill_by(db, &row.account_id, &plan, interval).await?;
        let mut after = read_row(db, &row.account_id).await?;
        after.version = row.version;
        log_subscription(&deps, &ctx, &before, &mut after);
        save_row(db, &after, false).await?;
        return Ok(changed_out(
            billing_out(&deps, &read_row(db, &row.account_id).await?),
            no_proration(),
            Value::Null,
            None,
        ));
    }
    if start.interval == Some(Interval::Year) && plan.annual_months.is_none() {
        return Err(invalid(
            "interval",
            format!("The {} Plan is billed by the month only.", plan.name),
        )
        .into());
    }
    let allowed = may_move(&deps, db, &row, &plan, start.keep_active.as_deref()).await?;
    if runs_free(&deps, &row) && !is_free(&plan) {
        let started = start_plan(&deps, &ctx, db, &mut row, &plan, &start, t, allowed).await?;
        return Ok(changed_out(
            started.billing,
            no_proration(),
            started.invoice,
            started.check,
        ));
    }
    if let Some(token) = &start.payment_method_token {
        match save_card(&deps, &ctx, token, "paymentMethodToken").await? {
            SavedCard::Check(check) => {
                return Ok(kept(
                    &ctx,
                    changed_out(
                        billing_out(&deps, &row),
                        no_proration(),
                        Value::Null,
                        Some(check),
                    ),
                ));
            }
            SavedCard::Saved { reference, card } => {
                row.card = Some(card);
                row.card_ref = Some(reference);
                row.card_changed_at = Some(t);
            }
        }
    }
    let Move { start: pending, change: pending_move, .. } = pause_for(&deps, &ctx, db, &plan, &start, allowed).await?;
    if start.payment_method_token.is_some() {
        save_row(db, &row, false).await?;
    }
    if voids_unpaid(&deps, &row, &plan, pending.is_some()) {
        give_plan_code(db, start.code.as_deref()).await?;
        db.query(
            "SELECT billing.void_unpaid($1)",
            &[Param::from(row.account_id.as_str())],
        )
        .await?;
        if pending.is_none() {
            let interval = start.interval.unwrap_or(if plan.annual_months.is_none() {
                Interval::Month
            } else {
                row.interval
            });
            bill_by(db, &row.account_id, &plan, interval).await?;
        }
        let ended = Row {
            status: "ended".to_owned(),
            ..row.clone()
        };
        let field = if start.payment_method_token.is_none() {
            "planId"
        } else {
            "paymentMethodToken"
        };
        let started = start_paid(&deps, &ctx, db, &ended, &plan, t, field, pending).await?;
        let mut restarted = read_row(db, &row.account_id).await?;
        restarted.version = row.version;
        restarted.suspended_for = None;
        log_subscription(&deps, &ctx, &before, &mut restarted);
        save_row(db, &restarted, false).await?;
        return Ok(changed_out(
            billing_out(&deps, &read_row(db, &row.account_id).await?),
            no_proration(),
            seen_by(&ctx, &started).await?,
            None,
        ));
    }
    let mut invoice: Option<InvoiceRow> = None;
    give_plan_code(db, start.code.as_deref()).await?;
    if pending_move.is_none() {
        keep_tax_rate(&deps, &row).await?;
    }
    let issued = one(
        db,
        "SELECT i.*, to_jsonb(i)::text AS quote FROM billing.issue_proration($1, $2) i",
        &[
            Param::from(row.account_id.as_str()),
            Param::from(plan.id.as_str()),
        ],
    )
    .await?;
    if let Some(issued) = issued.as_ref().map(InvoiceRow::of) {
        mail_invoice(&deps, db, &row, &issued).await?;
        let given = Attempt {
            kind: AttemptKind::Proration,
            quote: issued.quote.clone().unwrap_or_default(),
            pending: pending_move,
        };
        let key = format!("billing:{}", issued.id);
        let outcome = charge_invoice(
            &deps,
            db,
            &row,
            &issued,
            ChargeAsk {
                attempt_at: t,
                idempotency_key: key,
                scheduled: false,
                costs: Some(&ctx),
                given: Some(given),
            },
        )
        .await?;
        match outcome {
            ChargeOutcome::Declined(_, reason) => return Err(invalid("planId", reason).into()),
            ChargeOutcome::Paid(paid) => invoice = Some(paid),
        }
    }
    let changed = one(
        db,
        "SELECT billing.change_plan($1, $2, $3)::text AS credited",
        &[
            Param::from(row.account_id.as_str()),
            Param::from(plan.id.as_str()),
            invoice
                .as_ref()
                .map_or(Param::Null, |i| Param::from(i.id.as_str())),
        ],
    )
    .await?;
    if let Some(interval) = start.interval {
        bill_by(db, &row.account_id, &plan, interval).await?;
    }
    let credit = changed
        .and_then(|c| c.str("credited"))
        .and_then(|c| crate::core::number(&Value::String(c)))
        .unwrap_or(0);
    let charged = invoice.as_ref().map(|i| i.subtotal_micros);
    let credited = (credit > 0).then_some(credit);
    let mut after = read_row(db, &row.account_id).await?;
    after.version = row.version;
    log_subscription(&deps, &ctx, &before, &mut after);
    save_row(db, &after, false).await?;
    let proration = json!({
        "charged": charged.map_or(Value::Null, |c| money(c, &row.currency)),
        "credited": credited.map_or(Value::Null, |c| money(c, &row.currency)),
    });
    let shown = match &invoice {
        Some(invoice) => seen_by(&ctx, invoice).await?,
        None => Value::Null,
    };
    Ok(changed_out(
        billing_out(&deps, &read_row(db, &row.account_id).await?),
        proration,
        shown,
        None,
    ))
}

pub fn cancel() -> Tool {
    Tool {
        sensitive: sensitive(),
        takes_away: TakesAway::Yes,
        ..billing_tool(
            "billing.subscription.cancel",
            "Cancel the Plan",
            "Cancels the Plan at the end of the period (a trial's end during a trial); nothing is refunded and the Account works until then. At the end a last invoice bills the period's extra Sub-accounts, and the Account reaches only billing until a Plan is started again. Its Owner only; take it back before the end with billing.subscription.keep.",
            z::object([]),
            shapes::billing(),
            ActionClass::Reversible,
            vec![json!({})],
            handler(cancel_plan),
        )
    }
}

async fn require_owner(ctx: &Ctx, what: &str) -> Result<(), Error> {
    if holds_owner_role(db_of(ctx)?, &ctx.tenant, None).await? {
        return Ok(());
    }
    Err(ToolError::new(
        ErrorCode::Forbidden,
        format!("Only an Owner of the Account can {what} its Plan, whatever their Role allows."),
    )
    .into())
}

async fn cancel_plan(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    require_on(&deps, "planId")?;
    let db = db_of(&ctx)?;
    require_owner(&ctx, "cancel").await?;
    let shown = read_row(db, &ctx.tenant.account_id).await?;
    let quote = if keep_tax_rate(&deps, &shown).await.is_ok() {
        deps.platform.database.system(|db| { let (deps, shown) = (&deps, &shown); async move { Ok(return_quote(deps, &db, shown).await) } }).await?
    } else {
        None
    };
    let mut row = lock_row(db, &ctx.tenant.account_id, deps.now()).await?;
    let quote = quote.filter(|_| row.plan_id == shown.plan_id && next_interval_of(&row) == next_interval_of(&shown));
    let before = row.clone();
    if !on_plan(&row) {
        return Err(ToolError::new(
            ErrorCode::InvalidInput,
            format!("{} has no Plan to cancel.", row.account_name),
        )
        .into());
    }
    if runs_free(&deps, &row)
        && let Some(running) = deps.plan_of(row.plan_id.as_deref())
    {
        return Err(ToolError::new(
            ErrorCode::InvalidInput,
            format!(
                "{} is on the {} Plan, which costs nothing, so there is nothing to cancel.",
                row.account_name, running.name
            ),
        )
        .into());
    }
    if row.cancel_at.is_some() {
        return Ok(kept(&ctx, billing_out(&deps, &row)));
    }
    row.cancel_at = if row.status == "trialing" {
        row.trial_ends_at
    } else {
        row.period_end
    };
    log_subscription(&deps, &ctx, &before, &mut row);
    save_row(db, &row, false).await?;
    if let Some(end) = row.cancel_at {
        mail_plan_end(&deps, db, &row, end, quote, PlanEnd::Cancelled).await?;
    }
    Ok(billing_out(&deps, &read_row(db, &row.account_id).await?))
}

pub fn keep() -> Tool {
    Tool {
        sensitive: sensitive(),
        ..billing_tool(
            "billing.subscription.keep",
            "Keep the Plan",
            "Takes back a cancel before the Plan ends, whichever Owner made it: the Plan goes on and renews as before, and nothing is charged now. A Plan not set to end stays as it is; one that has ended is refused: start it again with billing.subscription.start. An Owner of the Account only.",
            z::object([]),
            shapes::billing(),
            ActionClass::Reversible,
            vec![json!({})],
            handler(keep_plan),
        )
    }
}

async fn keep_plan(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    require_on(&deps, "planId")?;
    let db = db_of(&ctx)?;
    require_owner(&ctx, "keep").await?;
    let mut row = lock_row(db, &ctx.tenant.account_id, deps.now()).await?;
    let before = row.clone();
    if !on_plan(&row) || row.cancel_at.is_some_and(|at| at <= deps.now()) {
        return Err(ToolError::new(
            ErrorCode::InvalidInput,
            format!("{} has no Plan to keep: start one again.", row.account_name),
        )
        .into());
    }
    if row.cancel_at.take().is_none() {
        return Ok(kept(&ctx, billing_out(&deps, &row)));
    }
    log_subscription(&deps, &ctx, &before, &mut row);
    save_row(db, &row, false).await?;
    Ok(billing_out(&deps, &read_row(db, &row.account_id).await?))
}

pub fn payment_methods() -> Tool {
    Tool {
        sensitive: sensitive(),
        ..billing_tool(
            "billing.payment-methods.set",
            "Replace the card",
            "Replaces the card on file with one from our payment provider's hosted fields (a token; the card number never reaches us). We keep only the provider's reference, the brand, last four digits and expiry. An open invoice is tried on the new card at once. A card the provider refuses changes nothing. When the card's bank asks for its own check (3D Secure), nothing changes yet: `check` is its page, to show in a frame (it answers the CARD_FIELDS_CHECKED message), and setting the same token again once it passed saves the card.",
            z::object([("token", not_a_guess(z::string().min(1)))]),
            z::object([
                ("billing", shapes::billing()),
                ("invoice", shapes::invoice().nullable()),
                ("check", shapes::bank_check().optional()),
            ]),
            ActionClass::Compensatable,
            vec![json!({ "token": "fake_pm_mastercard_1881" })],
            handler(set_card),
        )
    }
}

async fn set_card(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    require_on(&deps, "token")?;
    let db = db_of(&ctx)?;
    let t = deps.now();
    let saved = save_card(
        &deps,
        &ctx,
        input_text(&input, "token").unwrap_or_default(),
        "token",
    )
    .await?;
    let mut row = lock_row(db, &ctx.tenant.account_id, t).await?;
    let (reference, card) = match saved {
        SavedCard::Check(check) => {
            return Ok(kept(
                &ctx,
                json!({ "billing": billing_out(&deps, &row), "invoice": null, "check": check }),
            ));
        }
        SavedCard::Saved { reference, card } => (reference, card),
    };
    let before = row.clone();
    row.card = Some(card);
    row.card_ref = Some(reference);
    row.card_changed_at = Some(t);
    let key = format!(
        "billing:{}",
        ctx.operation_id.as_deref().map_or_else(new_id, |id| operation_token(&ctx.tenant, id))
    );
    let invoice = charge_open(&deps, db, &row, t, &key, &ctx).await?.last;
    let read = read_row(db, &row.account_id).await?;
    let mut row = Row {
        card: row.card,
        card_ref: row.card_ref,
        card_changed_at: Some(t),
        next_number: row.next_number,
        version: row.version,
        details: row.details,
        ..read
    };
    log_subscription(&deps, &ctx, &before, &mut row);
    save_row(db, &row, false).await?;
    let shown = match &invoice {
        Some(invoice) => seen_by(&ctx, invoice).await?,
        None => Value::Null,
    };
    Ok(
        json!({ "billing": billing_out(&deps, &read_row(db, &row.account_id).await?), "invoice": shown }),
    )
}

pub fn details() -> Tool {
    Tool {
        tables: vec!["billing.accounts"],
        ..billing_tool(
            "billing.details.update",
            "Set billing details",
            "Sets the name, email, address and tax id invoices are addressed to (null clears one). Our payment provider works out tax from the address; the tax id is printed as given and not checked. Changes apply from the next invoice; an issued invoice never changes.",
            z::object([
                ("name", z::string().trim().min(1).nullable().optional()),
                ("email", z::email().nullable().optional()),
                ("address", shapes::postal_address().nullable().optional()),
                ("taxId", z::string().trim().min(1).nullable().optional()),
            ]),
            shapes::billing(),
            ActionClass::Reversible,
            vec![
                json!({ "name": "Harbor Digital LLC", "email": "billing@harbor.example", "address": { "lines": ["1 Harbor Way"], "city": "Boston", "region": "MA", "postalCode": "02110", "country": "US" }, "taxId": "12-3456789" }),
            ],
            handler(update_details),
        )
    }
}

fn next_details(input: &Value, details: &Value) -> Value {
    let current = |key: &str| details.get(key).cloned().unwrap_or(Value::Null);
    let given = |key: &str| input.get(key).cloned();
    let email = match given("email") {
        None => current("email"),
        Some(Value::String(email)) => Value::String(email.to_lowercase()),
        Some(other) => other,
    };
    json!({
        "name": given("name").unwrap_or_else(|| current("name")),
        "email": email,
        "address": given("address").unwrap_or_else(|| current("address")),
        "taxId": given("taxId").unwrap_or_else(|| current("taxId")),
    })
}

async fn update_details(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    require_on(&deps, "name")?;
    let db = db_of(&ctx)?;
    let unchanged = |row: &Row| same_value(&next_details(&input, &row.details), &row.details);
    let seen = read_row(db, &ctx.tenant.account_id).await?;
    if unchanged(&seen) {
        return Ok(kept(&ctx, billing_out(&deps, &seen)));
    }
    let mut row = lock_row(db, &ctx.tenant.account_id, deps.now()).await?;
    let next = next_details(&input, &row.details);
    if unchanged(&row) {
        return Ok(kept(&ctx, billing_out(&deps, &row)));
    }
    let mut line = ChangeLine::new(
        DETAILS_KIND,
        row.subscription_id.clone(),
        Some(json_object(&row.details)),
        Some(json_object(&next)),
        Some(row.details_version),
        row.details_version + 1,
    );
    line.sub_account = LinePlace::Account;
    ctx.activity.change(line);
    row.details = next;
    row.details_version += 1;
    save_row(db, &row, false).await?;
    Ok(billing_out(&deps, &read_row(db, &row.account_id).await?))
}

pub fn signup_start() -> Tool {
    Tool {
        undo: UndoRule::none("A trial is once per Account; change or cancel the Plan instead."),
        principals: vec![PrincipalKind::Visitor],
        nested_in: Some(vec!["accounts.signup.create"]),
        ..billing_tool(
            "billing.signup.start",
            "Start a sign-up's Plan",
            "Part of signing up (accounts.signup.create): the Account it just made starts the Plan it chose (planId, one on offer) with the card billing.signup.card saved on file, billed by `interval`: Free at once with nothing charged and no card needed (the card, if given, is kept on file), a paid Plan's trial (taking its founding place); a paid Plan with no trial, or one not on offer, is refused, and so is a paid Plan's trial with no card. When the Account would pay more per period than acceptedPriceMicros (the price the page showed, by the month or the year), it is refused on acceptedPriceMicros with the price now, and nothing starts. Nothing starts on an install with no billing set up.",
            z::object([
                ("planId", z::string().min(1).max(100).optional()),
                ("interval", shapes::interval().optional()),
                (
                    "card",
                    z::object([
                        ("ref", z::string().min(1).max(500)),
                        ("brand", z::string().max(50)),
                        ("last4", z::string().max(4)),
                        ("expMonth", z::number().int()),
                        ("expYear", z::number().int()),
                    ])
                    .optional(),
                ),
                (
                    "acceptedPriceMicros",
                    z::number().int().nonnegative().optional(),
                ),
            ]),
            z::object([
                ("started", z::boolean()),
                ("planId", z::string().nullable()),
                ("trialEndsAt", shapes::instant().nullable()),
            ]),
            ActionClass::Irreversible,
            vec![
                json!({ "planId": "free", "card": { "ref": "cus_1:pm_1", "brand": "visa", "last4": "4242", "expMonth": 12, "expYear": 2030 } }),
            ],
            handler(start_signup),
        )
    }
}

async fn start_signup(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    if deps.plans.is_none() {
        return Ok(kept(
            &ctx,
            json!({ "started": false, "planId": null, "trialEndsAt": null }),
        ));
    }
    deps.ready().await?;
    let db = db_of(&ctx)?;
    let t = deps.now();
    let row = lock_row(db, &ctx.tenant.account_id, t).await?;
    start_with_card(&deps, &ctx, db, row, &input, t).await
}

async fn start_with_card(
    deps: &Deps,
    ctx: &Ctx,
    db: &Db,
    row: Row,
    input: &Value,
    t: i64,
) -> Result<Value, Error> {
    let plans = require_on(deps, "planId")?;
    let plan_id = input_text(input, "planId");
    let Some(plan) = plans
        .iter()
        .find(|p| Some(p.id.as_str()) == plan_id && offered(p))
    else {
        let ids: Vec<&str> = plans
            .iter()
            .filter(|p| offered(p))
            .map(|p| p.id.as_str())
            .collect();
        return Err(invalid(
            "planId",
            format!(
                "There is no Plan \"{}\". The Plans on offer are: {}.",
                plan_id.unwrap_or_default(),
                ids.join(", ")
            ),
        )
        .into());
    };
    let plan: &PlanConfig = plan;
    let card = input.get("card").filter(|c| c.is_object());
    let free = is_free(plan);
    let interval = if free {
        Interval::Month
    } else {
        input_interval(input).unwrap_or(Interval::Month)
    };
    if interval == Interval::Year && plan.annual_months.is_none() {
        return Err(invalid(
            "interval",
            format!("The {} Plan is billed by the month only.", plan.name),
        )
        .into());
    }
    if !free && card.is_none() {
        return Err(invalid(
            "paymentMethodToken",
            format!(
                "Add a card to start the {} Plan's trial: nothing is charged today.",
                plan.name
            ),
        )
        .into());
    }
    if !free && plan.trial_days == 0 {
        return Err(invalid(
            "planId",
            format!(
                "The {} Plan has no free trial: start it from billing once you are in.",
                plan.name
            ),
        )
        .into());
    }
    if row.status != "none" || row.trial_used {
        return Err(invalid(
            "planId",
            format!("{} has started a Plan already.", row.account_name),
        )
        .into());
    }
    let before = row.clone();
    connect_provider(deps, ctx).await?;
    if free {
        db.query(
            "SELECT billing.signup_free($1)",
            &[Param::from(plan.id.as_str())],
        )
        .await?;
    } else {
        bill_by(db, &row.account_id, plan, interval).await?;
        db.query(
            "SELECT billing.start_trial($1, $2)",
            &[
                Param::from(row.account_id.as_str()),
                Param::from(plan.id.as_str()),
            ],
        )
        .await?;
    }
    let place = one(db, "SELECT price_micros::text AS price FROM billing.founding_places WHERE account_id = tenancy.account_id() AND plan_id = $1 AND left_at IS NULL", &[Param::from(plan.id.as_str())]).await?;
    let monthly = price_for(
        plan,
        place
            .and_then(|p| p.str("price"))
            .and_then(|p| crate::core::number(&Value::String(p))),
    );
    let per_period = match (interval, plan.annual_months) {
        (Interval::Year, Some(months)) => monthly * months,
        _ => monthly,
    };
    if let Some(accepted) = input.get("acceptedPriceMicros").and_then(Value::as_i64)
        && per_period > accepted
    {
        return Err(invalid(
            "acceptedPriceMicros",
            format!(
                "The {} Plan now costs {} a {}, as the founding places at the price shown were taken. Confirm the new price to start your trial.",
                plan.name,
                format(per_period, &plan.currency),
                interval.as_str()
            ),
        )
        .into());
    }
    let read = read_row(db, &row.account_id).await?;
    let mut after = match card {
        None => Row {
            version: row.version,
            ..read
        },
        Some(card) => {
            let text = |key: &str| {
                card.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let int = |key: &str| card.get(key).and_then(Value::as_i64).unwrap_or(0);
            Row {
                card: Some(super::card_value(
                    &text("brand"),
                    &text("last4"),
                    int("expMonth"),
                    int("expYear"),
                )),
                card_ref: Some(text("ref")),
                card_changed_at: Some(t),
                version: row.version,
                ..read
            }
        }
    };
    log_subscription(deps, ctx, &before, &mut after);
    save_row(db, &after, false).await?;
    let trial_ends_at = match after.trial_ends_at {
        Some(at) if after.status == "trialing" => Value::String(iso_ms(at)),
        _ => Value::Null,
    };
    Ok(json!({ "started": true, "planId": plan.id, "trialEndsAt": trial_ends_at }))
}

pub fn signup_card() -> Tool {
    Tool {
        tables: vec!["activity_log"],
        undo: UndoRule::none(
            "A card set up at our payment provider stays there; no Account holds it until the sign-up makes one.",
        ),
        principals: vec![PrincipalKind::Visitor],
        nested_in: Some(vec!["accounts.signup.create", "accounts.signup.card"]),
        ..billing_tool(
            "billing.signup.card",
            "Save a sign-up's card",
            "Part of signing up (accounts.signup.card, or accounts.signup.create in one call), before any Account is made: saves the card our payment provider's fields gave (paymentMethodToken) on our own payment account for later charges, and answers it (card), or the bank's own check to pass first (check), with nothing saved. A declined card is refused at paymentMethodToken. Null card on an install with no billing set up.",
            z::object([("paymentMethodToken", not_a_guess(z::string().min(1).max(200)))]),
            z::object([
                (
                    "card",
                    z::object([
                        ("ref", z::string()),
                        ("brand", z::string()),
                        ("last4", z::string()),
                        ("expMonth", z::number().int()),
                        ("expYear", z::number().int()),
                    ])
                    .nullable(),
                ),
                ("check", shapes::bank_check().optional()),
            ]),
            ActionClass::Irreversible,
            vec![json!({ "paymentMethodToken": "fake_pm_visa_4242" })],
            handler(save_signup_card),
        )
    }
}

async fn save_signup_card(input: Value, ctx: Ctx) -> Result<Value, Error> {
    ctx.activity.keep();
    let deps = deps(&ctx)?;
    if deps.plans.is_none() {
        return Ok(json!({ "card": null }));
    }
    deps.ready().await?;
    let token = input_text(&input, "paymentMethodToken")
        .unwrap_or_default()
        .to_owned();
    match deps
        .provider
        .save_card(CardRequest {
            provider_account_id: "platform".to_owned(),
            card: token,
        })
        .await
    {
        Err(ProviderError::Refusal(refusal)) => {
            Err(invalid("paymentMethodToken", refusal.message).into())
        }
        Err(ProviderError::Failed(error)) => Err(error),
        Ok(SaveCardAnswer::ActionRequired { check }) => {
            Ok(json!({ "card": null, "check": { "url": check.url } }))
        }
        Ok(SaveCardAnswer::Saved { card }) => Ok(
            json!({ "card": { "ref": card.token, "brand": card.brand, "last4": card.last4, "expMonth": card.exp_month, "expYear": card.exp_year } }),
        ),
    }
}

pub fn resale() -> Tool {
    Tool {
        principals: vec![PrincipalKind::Provider],
        ..billing_tool(
            "billing.resale.charge",
            "Charge the Account our price for a resold product",
            "For the payment provider's signed events only, handed on when a client pays the Account for a product it resells (client-plans.provider-events.apply): charges the Account our price for it on its card, as an invoice of its own, once per provider event. Nothing is charged on an install with billing off.",
            z::object([
                ("provider", z::string().min(1)),
                ("eventId", z::string().min(1)),
                ("subAccountId", shapes::id()),
                ("product", z::string().min(1)),
                (
                    "price",
                    z::object([
                        ("amountMicros", z::number().int().positive()),
                        ("currency", z::string().regex("^[A-Z]{3}$", None)),
                    ]),
                ),
                ("interval", z::enumeration(&["month", "year"])),
            ]),
            z::object([("invoice", shapes::invoice().nullable())]),
            ActionClass::Irreversible,
            vec![
                json!({ "provider": "fake", "eventId": "evt_1", "subAccountId": EXAMPLE_ID, "product": "AI review replies", "price": { "amountMicros": 49_000_000, "currency": "USD" }, "interval": "month" }),
            ],
            handler(charge_resale),
        )
    }
}

async fn charge_resale(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    if deps.plans.is_none() {
        return Ok(kept(&ctx, json!({ "invoice": null })));
    }
    let db = db_of(&ctx)?;
    let t = deps.now();
    let row = lock_row(db, &ctx.tenant.account_id, t).await?;
    let text = |key: &str| input_text(&input, key).unwrap_or_default().to_owned();
    let key = format!("billing:resale:{}:{}", text("provider"), text("eventId"));
    let pending = pending_resale(&deps, &row.account_id, &key).await?;
    if pending.is_none() {
        keep_tax_rate(&deps, &row).await?;
    }
    let price = input.get("price").cloned().unwrap_or(Value::Null);
    let issued = one(
        db,
        "SELECT i.*, to_jsonb(i)::text AS quote FROM billing.issue_resale($1, $2, $3, $4, $5, $6, $7, $8, true) i",
        &[
            Param::from(row.account_id.as_str()),
            Param::from(text("provider")),
            Param::from(text("eventId")),
            Param::from(text("subAccountId")),
            Param::from(format!("{}, resold", text("product"))),
            Param::from(price.get("amountMicros").and_then(Value::as_i64).unwrap_or(0)),
            Param::from(price.get("currency").and_then(Value::as_str).unwrap_or_default()),
            Param::from(if text("interval") == "year" { 12 } else { 1 }),
        ],
    )
    .await?;
    let Some(issued) = issued.as_ref().map(InvoiceRow::of) else {
        return Ok(kept(&ctx, json!({ "invoice": null })));
    };
    mail_invoice(&deps, db, &row, &issued).await?;
    let given = Attempt {
        kind: AttemptKind::Resale,
        quote: issued.quote.clone().unwrap_or_default(),
        pending,
    };
    let outcome = charge_invoice(
        &deps,
        db,
        &row,
        &issued,
        ChargeAsk {
            attempt_at: t,
            idempotency_key: key,
            scheduled: true,
            costs: None,
            given: Some(given),
        },
    )
    .await?;
    let paid = matches!(outcome, ChargeOutcome::Paid(_));
    let mut data = Map::new();
    data.insert("invoiceId".into(), Value::String(issued.id.clone()));
    data.insert("subAccountId".into(), Value::String(text("subAccountId")));
    data.insert("paid".into(), Value::Bool(paid));
    ctx.activity
        .event(BusinessEventInput::new("billing.resale.charged", data));
    Ok(json!({ "invoice": invoice_out(outcome.invoice()) }))
}

pub fn provider_events() -> Tool {
    Tool {
        principals: vec![PrincipalKind::Provider],
        nested_in: Some(vec!["payments.events.receive"]),
        ..billing_tool(
            "billing.provider-events.apply",
            "Apply our payment provider's event to billing",
            "For our own payment provider's signed events only, handed on by payments.events.receive: refunds adjust provider tax. Refunds and lost disputes also adjust referral commissions once per provider reference.",
            z::object([
                ("provider", z::string().min(1)),
                ("eventId", z::string().min(1)),
                ("type", z::string().min(1)),
                ("data", z::record(z::string(), z::unknown())),
            ]),
            z::object([("applied", z::boolean())]),
            ActionClass::Irreversible,
            vec![
                json!({ "provider": "fake", "eventId": "evt_1", "type": "refund.succeeded", "data": { "paymentId": "pay_1", "refundId": "re_1", "amountMicros": 49_000_000, "currency": "USD" } }),
            ],
            handler(apply_event),
        )
    }
}

fn safe_integer(value: Option<&Value>) -> Option<i64> {
    let n = value?.as_number()?;
    if let Some(i) = n.as_i64() {
        return (i.unsigned_abs() <= 9_007_199_254_740_991).then_some(i);
    }
    let f = n.as_f64()?;
    (f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_991.0).then_some(f as i64)
}

async fn apply_event(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let data = input.get("data").cloned().unwrap_or(Value::Null);
    let text = |key: &str| {
        data.get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let payment_id = text("paymentId");
    let refund = match input_text(&input, "type") {
        Some("refund.succeeded") => true,
        Some("dispute.lost") => false,
        _ => return Ok(kept(&ctx, json!({ "applied": false }))),
    };
    let refund_id = if refund { text("refundId").or_else(|| text("reference")) } else { text("disputeId") };
    let currency = text("currency");
    let amount = safe_integer(data.get("amountMicros"));
    let (Some(payment_id), Some(refund_id), Some(currency), Some(amount_micros)) =
        (payment_id, refund_id, currency, amount)
    else {
        return Ok(kept(&ctx, json!({ "applied": false })));
    };
    if amount_micros <= 0 {
        return Ok(kept(&ctx, json!({ "applied": false })));
    }
    let kind = if refund { "refund" } else { "dispute" };
    let adjusted = deps.sql(
        "SELECT partners.record_adjustment($1, $2, $3, $4, $5) AS applied",
        &[
            Param::from(ctx.tenant.account_id.as_str()),
            Param::from(payment_id.as_str()),
            Param::from(format!("{kind}:{refund_id}")),
            Param::from(currency.as_str()),
            Param::from(amount_micros),
        ],
    ).await?.first().and_then(|r| r.bool("applied")).unwrap_or(false);
    if !refund {
        return Ok(kept(&ctx, json!({ "applied": adjusted })));
    }
    let reversed = reverse_tax_of_refund(
        &deps,
        &ctx.tenant.account_id,
        RefundSeen {
            payment_id,
            refund_id,
            amount_micros,
            currency,
        },
    )
    .await?;
    Ok(kept(&ctx, json!({ "applied": reversed || adjusted })))
}
