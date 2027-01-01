// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod read;
mod write;

use std::collections::BTreeMap;

use madops_base::runtime::operations::operation_token;
use madops_base::context::{ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::db::{ConnectionGate, NewProviderConnection, ensure_provider_connection};
use madops_base::record::running_ads::{self, Whose};
use madops_base::record::{call_reach, db_of, invalid, json_object, kept, lock_key, one, rows};
use madops_base::seams::payment_providers::{CardRequest, ProviderError, SaveCardAnswer};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{
    ActionClass, CopyRule, Exposure, Handler, Permission, RoleAction, SensitiveKind, Sensitivity,
    Tool, ToolScope, UndoRule,
};
use madops_base::z::Schema;
use serde_json::{Value, json};

use crate::core::{
    ChargeAsk, ChargeOutcome, Holding, InvoiceRow, PLATFORM_ACCOUNT, Period, Row, SUBSCRIPTION_KIND, awaiting_answer,
    billing_out, charge_invoice, charge_open, current_period, find_invoice, invoice_out,
    invoice_seen, keep_tax_rate, mail_invoice, on_plan, open_sub_accounts, over_limit, period_holding,
    lock_row, read_row, record_decline, save_row, subscription_snapshot, trial_days_of,
};
use crate::deps::Deps;
use crate::plans::{Interval, PlanConfig, is_free, offered};
use crate::start_charge::{Attempt, AttemptKind, PendingCharge, pending_proration, pending_start};

pub const MODULE: &str = "billing";
pub const PRINCIPALS: [PrincipalKind; 5] = [
    PrincipalKind::User,
    PrincipalKind::ConnectedAssistant,
    PrincipalKind::InAppAssistant,
    PrincipalKind::Routine,
    PrincipalKind::App,
];

pub fn all() -> Vec<Tool> {
    vec![
        read::plans_list(),
        read::keep_active_list(),
        read::card_fields(),
        read::get(),
        read::estimate(),
        read::active_list(),
        read::invoices_list(),
        read::invoices_get(),
        write::invoices_pay(),
        write::start(),
        write::change(),
        write::cancel(),
        write::keep(),
        write::payment_methods(),
        write::details(),
        read::room(),
        write::signup_start(),
        write::signup_card(),
        read::signup_plans(),
        write::resale(),
        write::provider_events(),
        read::limits(),
    ]
}

fn sensitive() -> Option<Sensitivity> {
    Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments))
}

#[allow(clippy::too_many_arguments)]
fn billing_tool(
    name: &'static str,
    title: &'static str,
    description: &'static str,
    input: Schema,
    output: Schema,
    action_class: ActionClass,
    examples: Vec<Value>,
    handler: Handler,
) -> Tool {
    let read = action_class == ActionClass::Read;
    let undo = match action_class {
        ActionClass::Reversible => UndoRule::by("activity-log.undo"),
        ActionClass::Read => UndoRule::none("Reads change nothing."),
        _ => UndoRule::none(
            "Money that moved is not taken back: change the Plan, the card or the details again instead.",
        ),
    };
    Tool {
        name,
        title,
        description,
        input,
        output,
        scope: ToolScope::Account,
        caps: BTreeMap::new(),
        spends: None,
        principals: PRINCIPALS.to_vec(),
        consent: false,
        exposure: Exposure::All,
        sensitive: None,
        copy: CopyRule::not_applicable(
            "What an Account pays us is its own, never part of a Snapshot or a Shared item.",
        ),
        tables: if read {
            Vec::new()
        } else {
            vec![
                "billing.accounts",
                "billing.invoices",
                "billing.mail",
                "accounts",
            ]
        },
        permission: Permission {
            module: MODULE,
            action: if read {
                RoleAction::View
            } else {
                RoleAction::Edit
            },
        },
        undo,
        action_class,
        examples,
        handler,
        ..Tool::default()
    }
}

fn input_text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

fn input_interval(input: &Value) -> Option<Interval> {
    input_text(input, "interval").and_then(Interval::parse)
}

async fn seen_by(ctx: &Ctx, invoice: &InvoiceRow) -> Result<Value, Error> {
    Ok(invoice_seen(
        invoice_out(invoice),
        &call_reach(db_of(ctx)?).await?,
    ))
}

fn require_on<'a>(deps: &'a Deps, path: &str) -> Result<&'a [PlanConfig], Error> {
    match deps.plans.as_deref() {
        None => Err(invalid(
            path,
            "Billing is off on this install: it has no Plans, and nothing is charged.",
        )
        .into()),
        Some(plans) => Ok(plans.as_slice()),
    }
}

async fn give_plan_code(db: &Db, code: Option<&str>) -> Result<(), Error> {
    if let Some(code) = code {
        db.query(
            "SELECT set_config('billing.plan_code', $1, true)",
            &[Param::from(code)],
        )
        .await?;
    }
    Ok(())
}

async fn bill_by(
    db: &Db,
    account_id: &str,
    plan: &PlanConfig,
    interval: Interval,
) -> Result<(), Error> {
    if interval == Interval::Year && plan.annual_months.is_none() {
        return Err(invalid(
            "interval",
            format!("The {} Plan is billed by the month only.", plan.name),
        )
        .into());
    }
    db.query(
        "SELECT billing.set_interval($1, $2, $3)",
        &[
            Param::from(account_id),
            Param::from(plan.id.as_str()),
            Param::from(interval.as_str()),
        ],
    )
    .await?;
    Ok(())
}

async fn hold_founding_place(deps: &Deps, account_id: &str, plan_id: &str) -> Result<(), Error> {
    let (account_id, plan_id) = (account_id.to_owned(), plan_id.to_owned());
    let held = deps
        .platform
        .database
        .system(|db| async move {
            db.query("SET LOCAL lock_timeout = '2s'", &[]).await?;
            db.query(
                "SELECT billing.take_founding_place($1, $2)",
                &[
                    Param::from(account_id.as_str()),
                    Param::from(plan_id.as_str()),
                ],
            )
            .await?;
            Ok(())
        })
        .await;
    match held {
        Err(error) if error.pg_code() == Some("55P03") => Err(awaiting_answer(
            "The founding place could not be reserved yet. Retry with the same operation id."
                .to_owned(),
            Some(1),
        )
        .into()),
        other => other,
    }
}

fn plan_named<'a>(deps: &'a Deps, id: &str, code: Option<&str>) -> Result<&'a PlanConfig, Error> {
    let plans = require_on(deps, "planId")?;
    let found = plans.iter().find(|p| {
        p.id == id
            && (offered(p)
                || code
                    .is_some_and(|c| Some(madops_base::shared::js::trim(c)) == p.code.as_deref()))
    });
    match found {
        Some(plan) => Ok(plan),
        None => {
            let ids: Vec<&str> = plans
                .iter()
                .filter(|p| offered(p))
                .map(|p| p.id.as_str())
                .collect();
            Err(invalid(
                "planId",
                format!(
                    "There is no Plan \"{id}\". The Plans on offer are: {}.",
                    ids.join(", ")
                ),
            )
            .into())
        }
    }
}

fn log_subscription(deps: &Deps, ctx: &Ctx, before: &Row, after: &mut Row) {
    after.version = if after.cancel_at == before.cancel_at {
        before.version
    } else {
        before.version + 1
    };
    let mut line = ChangeLine::new(
        SUBSCRIPTION_KIND,
        after.subscription_id.clone(),
        before
            .exists
            .then(|| json_object(&subscription_snapshot(deps, before))),
        Some(json_object(&subscription_snapshot(deps, after))),
        before.exists.then_some(before.version),
        after.version,
    );
    line.sub_account = LinePlace::Account;
    ctx.activity.change(line);
}

async fn connect_provider(deps: &Deps, ctx: &Ctx) -> Result<(), Error> {
    let connection = NewProviderConnection {
        id: None,
        provider: deps.provider.id().to_owned(),
        reference: format!("platform:{}", ctx.tenant.account_id),
        secrets: vec![deps.provider.signing_secret(None)],
    };
    let gate = ConnectionGate {
        add: "public.wallet_connection_add".to_owned(),
        change: "public.wallet_connection_change".to_owned(),
    };
    ensure_provider_connection(db_of(ctx)?, &connection, Some(&gate)).await
}

enum SavedCard {
    Saved { reference: String, card: Value },
    Check(Value),
}

fn card_value(brand: &str, last4: &str, exp_month: i64, exp_year: i64) -> Value {
    json!({ "brand": brand, "last4": last4, "expMonth": exp_month, "expYear": exp_year })
}

async fn save_card(deps: &Deps, ctx: &Ctx, token: &str, path: &str) -> Result<SavedCard, Error> {
    match deps
        .provider
        .save_card(CardRequest {
            provider_account_id: "platform".to_owned(),
            card: token.to_owned(),
        })
        .await
    {
        Err(ProviderError::Refusal(refusal)) => Err(invalid(path, refusal.message).into()),
        Err(ProviderError::Failed(error)) => Err(error),
        Ok(SaveCardAnswer::ActionRequired { check }) => {
            Ok(SavedCard::Check(json!({ "url": check.url })))
        }
        Ok(SaveCardAnswer::Saved { card }) => {
            connect_provider(deps, ctx).await?;
            Ok(SavedCard::Saved {
                reference: card.token.clone(),
                card: card_value(&card.brand, &card.last4, card.exp_month, card.exp_year),
            })
        }
    }
}

fn day(t: i64) -> String {
    iso_ms(t)[..10].to_owned()
}

fn period_for(row: &Row, at_text: Option<&str>, now: i64) -> Result<Period, Error> {
    let t = match at_text {
        None => now,
        Some(text) => madops_base::js::date_parse(text).unwrap_or(i64::MIN),
    };
    let paused = current_period(row);
    if at_text.is_none()
        && row.suspended_for.as_deref() == Some("unpaid")
        && let Some(paused) = paused
        && t >= paused.end
    {
        return Ok(paused);
    }
    match period_holding(row, t) {
        Holding::After => Err(invalid(
            "at",
            format!(
                "That billing period has not begun yet: {}'s current one ends {}.",
                row.account_name,
                day(current_period(row).map_or(now, |p| p.end))
            ),
        )
        .into()),
        Holding::Before => Err(invalid(
            "at",
            match row.started_at {
                None => format!(
                    "{} has had no billing period: it has not started a Plan.",
                    row.account_name
                ),
                Some(started) => format!(
                    "{} had no billing period then: its first began {}.",
                    row.account_name,
                    day(started)
                ),
            },
        )
        .into()),
        Holding::In(period) => Ok(period),
    }
}

async fn paid_signup_reservations(db: &Db) -> Result<i64, Error> {
    Ok(one(
        db,
        "SELECT billing.reserved_workspaces_here() AS reserved",
        &[],
    )
    .await?
    .and_then(|r| r.i64("reserved"))
    .unwrap_or(0))
}

fn plural(n: i64) -> &'static str {
    if n == 1 { "" } else { "s" }
}

struct Move {
    paused: Vec<String>,
    start: Option<PendingCharge>,
    change: Option<PendingCharge>,
}

impl Move {
    fn is_still(&self, now: &Move) -> bool {
        let key = |charge: &Option<PendingCharge>| charge.as_ref().map(|c| c.charge_key.clone());
        self.paused == now.paused && key(&self.start) == key(&now.start) && key(&self.change) == key(&now.change)
    }
}

async fn may_move(deps: &Deps, db: &Db, row: &Row, plan: &PlanConfig, keep: Option<&[String]>) -> Result<Move, Error> {
    let start = pending_start(deps, &row.account_id, &plan.id, PLATFORM_ACCOUNT).await?;
    let restarts = !on_plan(row) || (runs_free(deps, row) && !is_free(plan));
    if start.is_some() && !restarts && row.status != "past_due" {
        return Err(ToolError::new(ErrorCode::OperationInProgress, "The previous Plan start is awaiting a payment and the Account’s Plan has changed. Its original payment must be reconciled first.").into());
    }
    let paused = to_pause(deps, db, row, plan, keep).await?;
    let change = if restarts {
        None
    } else if voids_unpaid(deps, row, plan, start.is_some()) {
        refuse_unvoidable(deps, db, row).await?;
        None
    } else {
        pending_proration(deps, &row.account_id, &plan.id, PLATFORM_ACCOUNT).await?
    };
    Ok(Move { paused, start, change })
}

fn voids_unpaid(deps: &Deps, row: &Row, plan: &PlanConfig, awaited: bool) -> bool {
    row.status == "past_due" && (awaited || !is_free(plan)) && !deps.plan_of(row.plan_id.as_deref()).is_some_and(is_free)
}

async fn to_pause(deps: &Deps, db: &Db, row: &Row, plan: &PlanConfig, keep: Option<&[String]>) -> Result<Vec<String>, Error> {
    lock_key(db, &["billing.room", &row.account_id]).await?;
    let reserved = paid_signup_reservations(db).await?;
    let limit = plan.sub_account_limit.map(|l| l - reserved);
    if reserved > 0
        && (limit.is_some_and(|l| l < 0)
            || (plan.id == "free" && plan.price_micros == 0 && plan.sub_account_limit == Some(1)))
    {
        return Err(invalid(
            "planId",
            "This Plan cannot hold the workspaces reserved for paid sign-ups.",
        )
        .into());
    }
    let open_count = open_sub_accounts(db).await?;
    let over = over_limit(deps, plan, open_count + reserved, false);
    let (Some(limit), Some(over)) = (limit, over) else {
        return Ok(Vec::new());
    };
    let kept_ids: Option<Vec<&String>> = keep.map(|ids| {
        let mut unique: Vec<&String> = Vec::new();
        for id in ids {
            if !unique.contains(&id) {
                unique.push(id);
            }
        }
        unique
    });
    if reserved > 0 && kept_ids.as_ref().is_none_or(|k| k.len() as i64 > limit) {
        let path = if kept_ids.is_none() {
            "planId"
        } else {
            "keepActive"
        };
        return Err(invalid(
            path,
            format!(
                "{reserved} {} reserved for paid sign-ups. Choose at most {limit} existing workspaces to keep active on the {} Plan.",
                if reserved == 1 { "workspace is" } else { "workspaces are" },
                plan.name
            ),
        )
        .into());
    }
    let Some(kept_ids) = kept_ids else {
        return Err(invalid(
            "planId",
            format!(
                "{over} Or name the {limit} to keep active (keepActive), and the others are paused."
            ),
        )
        .into());
    };
    if kept_ids.len() as i64 > limit {
        return Err(invalid("keepActive", format!("The {} Plan allows {limit} Sub-account{} open and not paused: name at most {limit} to keep active.", plan.name, plural(limit))).into());
    }
    let open: Vec<String> = rows(db, "SELECT id::text AS id FROM sub_accounts WHERE account_id = tenancy.account_id() AND deleted_at IS NULL AND paused_at IS NULL ORDER BY created_at", &[])
        .await?
        .iter()
        .map(|r| r.string("id"))
        .collect();
    let unknown: Vec<&str> = kept_ids
        .iter()
        .filter(|id| !open.contains(id))
        .map(|id| id.as_str())
        .collect();
    if !unknown.is_empty() {
        return Err(invalid(
            "keepActive",
            format!(
                "Not an open Sub-account of this Account: {}.",
                unknown.join(", ")
            ),
        )
        .into());
    }
    let paused: Vec<String> = open.into_iter().filter(|id| !kept_ids.contains(&id)).collect();
    if let Some(still) = over_limit(deps, plan, open_count + reserved - paused.len() as i64, false) {
        return Err(invalid("keepActive", still).into());
    }
    let own = rows(db, "SELECT operating_business_id::text AS id FROM accounts WHERE id = tenancy.account_id() AND operating_business_id IS NOT NULL", &[]).await?;
    if own.iter().any(|r| paused.contains(&r.string("id"))) {
        return Err(invalid("keepActive", "The agency’s own business stays active with its Account: keep it too.").into());
    }
    Ok(paused)
}

async fn pause_for(deps: &Deps, ctx: &Ctx, db: &Db, plan: &PlanConfig, input: &StartInput, allowed: Move) -> Result<Move, Error> {
    if allowed.paused.is_empty() {
        return Ok(allowed);
    }
    let before = read_row(db, &ctx.tenant.account_id).await?;
    running_ads::settle(ctx, Whose::SubAccounts(&allowed.paused), &input.running_ads, "changed").await?;
    let row = lock_row(db, &ctx.tenant.account_id, deps.now()).await?;
    let changed = || invalid("planId", "The Plan, its billing or its Sub-accounts changed while the ads were being paused. The ads are paused; look at the Plan and try again.");
    if row != before {
        return Err(changed().into());
    }
    let now = may_move(deps, db, &row, plan, input.keep_active.as_deref()).await?;
    if !allowed.is_still(&now) {
        return Err(changed().into());
    }
    let keeps = input.running_ads["runningAds"] == "keep";
    for id in &now.paused {
        let asked = if keeps { json!({ "id": id, "runningAds": "keep" }) } else { json!({ "id": id }) };
        ctx.tools().call("clients.pause", asked).await?.into_result()?;
    }
    Ok(now)
}

async fn start_paid(
    deps: &Deps,
    ctx: &Ctx,
    db: &Db,
    row: &Row,
    plan: &PlanConfig,
    t: i64,
    field: &str,
    pending: Option<PendingCharge>,
) -> Result<InvoiceRow, Error> {
    madops_base::outside::my_turn().await;
    hold_founding_place(deps, &row.account_id, &plan.id).await?;
    let settle = deps.clone();
    let account_id = row.account_id.clone();
    ctx.keep(Box::new(move |_kept: Db| {
        Box::pin(async move {
            settle
                .sql(
                    "SELECT billing.settle_founding_places($1)",
                    &[Param::from(account_id.as_str())],
                )
                .await?;
            Ok(())
        })
    }));
    if pending.is_none() {
        keep_tax_rate(deps, row).await?;
    }
    let issued = one(
        db,
        "SELECT i.*, to_jsonb(i)::text AS quote FROM billing.issue_start($1, $2) i",
        &[
            Param::from(row.account_id.as_str()),
            Param::from(plan.id.as_str()),
        ],
    )
    .await?;
    let Some(issued) = issued.as_ref().map(InvoiceRow::of) else {
        return Err(Error::other("billing: the start invoice was not issued"));
    };
    mail_invoice(deps, db, row, &issued).await?;
    let key = format!(
        "billing:{}",
        ctx.operation_id.as_deref().map_or_else(|| issued.id.clone(), |id| operation_token(&ctx.tenant, id))
    );
    let given = Attempt {
        kind: AttemptKind::Start,
        quote: issued.quote.clone().unwrap_or_default(),
        pending,
    };
    let outcome = charge_invoice(
        deps,
        db,
        row,
        &issued,
        ChargeAsk {
            attempt_at: t,
            idempotency_key: key,
            scheduled: false,
            costs: Some(ctx),
            given: Some(given),
        },
    )
    .await?;
    let paid = match outcome {
        ChargeOutcome::Declined(_, reason) => return Err(invalid(field, reason).into()),
        ChargeOutcome::Paid(paid) => paid,
    };
    db.query(
        "SELECT billing.start_paid($1, $2)",
        &[
            Param::from(row.account_id.as_str()),
            Param::from(paid.id.as_str()),
        ],
    )
    .await?;
    Ok(paid)
}

async fn refuse_unvoidable(deps: &Deps, db: &Db, row: &Row) -> Result<(), Error> {
    let owed = one(
        db,
        "SELECT number FROM billing.invoices WHERE account_id = $1 AND status = 'open' AND kind NOT IN ('renewal', 'start', 'last') ORDER BY issued_at, id LIMIT 1",
        &[Param::from(row.account_id.as_str())],
    )
    .await?;
    if let Some(owed) = owed {
        return Err(invalid("planId", format!("Invoice {} is still owed, and a change of Plan never voids it: pay it first (billing.invoices.pay), then change the Plan.", owed.string("number"))).into());
    }
    let awaited = deps
        .sql(
            "SELECT i.number FROM billing.invoices i
        WHERE i.account_id = $1 AND i.status = 'open'
          AND (EXISTS (SELECT 1 FROM billing.open_charge_attempts a WHERE a.account_id = i.account_id AND a.invoice_id = i.id)
               OR EXISTS (SELECT 1 FROM billing.payments p WHERE p.account_id = i.account_id AND p.invoice_id = i.id))
        ORDER BY i.issued_at, i.id LIMIT 1",
            &[Param::from(row.account_id.as_str())],
        )
        .await?;
    if let Some(first) = awaited.first() {
        let mut error = ToolError::new(
            ErrorCode::OperationInProgress,
            format!(
                "A payment of invoice {} awaits our payment provider's answer, so it is not voided yet: pay it again (billing.invoices.pay), which asks about the same payment, then change the Plan.",
                first.string("number")
            ),
        );
        error.retry_after_seconds = Some(60);
        return Err(error.into());
    }
    Ok(())
}

fn runs_free(deps: &Deps, row: &Row) -> bool {
    (row.status == "active" || row.status == "past_due")
        && deps.plan_of(row.plan_id.as_deref()).is_some_and(is_free)
}

struct StartInput {
    payment_method_token: Option<String>,
    code: Option<String>,
    keep_active: Option<Vec<String>>,
    running_ads: Value,
    interval: Option<Interval>,
}

impl StartInput {
    fn of(input: &Value) -> Self {
        Self {
            payment_method_token: input_text(input, "paymentMethodToken").map(str::to_owned),
            code: input_text(input, "code").map(str::to_owned),
            keep_active: input
                .get("keepActive")
                .and_then(Value::as_array)
                .map(|ids| {
                    ids.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                }),
            running_ads: json!({ "runningAds": input.get("runningAds") }),
            interval: input_interval(input),
        }
    }
}

struct Started {
    billing: Value,
    invoice: Value,
    check: Option<Value>,
}

impl Started {
    fn out(self) -> Value {
        let mut out = json!({ "billing": self.billing, "invoice": self.invoice });
        if let (Some(check), Value::Object(map)) = (self.check, &mut out) {
            map.insert("check".into(), check);
        }
        out
    }
}

async fn start_plan(
    deps: &Deps,
    ctx: &Ctx,
    db: &Db,
    row: &mut Row,
    plan: &PlanConfig,
    input: &StartInput,
    t: i64,
    allowed: Move,
) -> Result<Started, Error> {
    let before = row.clone();
    let pending = allowed.start.clone();
    if input.interval == Some(Interval::Year) && plan.annual_months.is_none() {
        return Err(invalid(
            "interval",
            format!("The {} Plan is billed by the month only.", plan.name),
        )
        .into());
    }
    let free = pending.is_none() && is_free(plan);
    let trial_days = trial_days_of(plan, row);
    let trial = pending.is_none() && !free && !row.trial_used && trial_days > 0;
    if row.status == "past_due" {
        let owed = match &row.open_invoice_id {
            None => None,
            Some(id) => find_invoice(db, &row.account_id, id, false).await?,
        };
        let owes = owed.map_or_else(
            || "an unpaid invoice".to_owned(),
            |o| format!("invoice {}", o.number),
        );
        return Err(invalid(
            "planId",
            format!(
                "{} still owes {owes} from its Plan before: pay it first (billing.invoices.pay, or a new card through billing.payment-methods.set, which tries it), then start the {} Plan.",
                row.account_name, plan.name
            ),
        )
        .into());
    }
    if let Some(token) = &input.payment_method_token {
        match save_card(deps, ctx, token, "paymentMethodToken").await? {
            SavedCard::Check(check) => {
                return Ok(kept(
                    ctx,
                    Started {
                        billing: billing_out(deps, row),
                        invoice: Value::Null,
                        check: Some(check),
                    },
                ));
            }
            SavedCard::Saved { reference, card } => {
                row.card = Some(card);
                row.card_ref = Some(reference);
                row.card_changed_at = Some(t);
            }
        }
    } else if let Some(pending) = pending.as_ref().filter(|_| row.card_ref.is_none()) {
        connect_provider(deps, ctx).await?;
        row.card = pending.card.clone();
        row.card_ref = Some(pending.card_ref.clone());
        row.card_changed_at = Some(pending.asked_at);
    } else if !free && row.card_ref.is_none() {
        let also = if trial {
            format!(", its {trial_days}-day trial too (nothing is charged until the trial ends)")
        } else {
            String::new()
        };
        return Err(invalid(
            "paymentMethodToken",
            format!(
                "A card is needed to start the {} Plan{also}: add one through the payment form.",
                plan.name
            ),
        )
        .into());
    }
    pause_for(deps, ctx, db, plan, input, allowed).await?;
    let key = format!(
        "billing:{}",
        ctx.operation_id.as_deref().map_or_else(new_id, |id| operation_token(&ctx.tenant, id))
    );
    let owed = charge_open(deps, db, row, t, &key, ctx).await?;
    if let (Some(declined), Some(unpaid)) = (owed.declined.clone(), owed.last.clone()) {
        let account_id = row.account_id.clone();
        let reason = declined.clone();
        let unpaid_id = unpaid.id.clone();
        ctx.keep(Box::new(move |kept_db: Db| {
            Box::pin(async move {
                record_decline(&kept_db, &account_id, &unpaid_id, t, &reason, false).await?;
                Ok(())
            })
        }));
        return Err(invalid("paymentMethodToken", format!("Invoice {} is still open and the card was declined for it: {declined} Pay it, or use another card, to start a Plan again.", unpaid.number)).into());
    }
    let mut invoice: Option<InvoiceRow> = None;
    give_plan_code(db, input.code.as_deref()).await?;
    if pending.is_none() {
        bill_by(
            db,
            &row.account_id,
            plan,
            input.interval.unwrap_or(Interval::Month),
        )
        .await?;
    }
    if free {
        db.query(
            "SELECT billing.start_free($1, $2)",
            &[
                Param::from(row.account_id.as_str()),
                Param::from(plan.id.as_str()),
            ],
        )
        .await?;
    } else if trial {
        db.query(
            "SELECT billing.start_trial($1, $2)",
            &[
                Param::from(row.account_id.as_str()),
                Param::from(plan.id.as_str()),
            ],
        )
        .await?;
    } else {
        invoice =
            Some(start_paid(deps, ctx, db, row, plan, t, "paymentMethodToken", pending).await?);
    }
    let mut after = read_row(db, &row.account_id).await?;
    after.card = row.card.clone();
    after.card_ref = row.card_ref.clone();
    after.card_changed_at = row.card_changed_at;
    after.version = row.version;
    if after.suspended_for.as_deref() == Some("ended") {
        after.suspended_for = None;
    }
    log_subscription(deps, ctx, &before, &mut after);
    save_row(db, &after, false).await?;
    let billing = billing_out(deps, &read_row(db, &row.account_id).await?);
    let invoice = match &invoice {
        Some(invoice) => seen_by(ctx, invoice).await?,
        None => Value::Null,
    };
    Ok(Started {
        billing,
        invoice,
        check: None,
    })
}

fn no_proration() -> Value {
    json!({ "charged": null, "credited": null })
}
