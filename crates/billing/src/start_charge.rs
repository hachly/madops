// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::atomic::{AtomicBool, Ordering};

use madops_base::db::{Param, Row as SqlRow};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::iso_ms;
use madops_base::seams::payment_providers::{
    Asked, Case, ChargeAnswer, ChargeRequest, FindChargeRequest, FindRefundRequest, FoundCharge, FoundRefund, PaymentMatch,
    IDEMPOTENCY_WINDOW_MS, ProviderError, ProviderOutcome, ProviderRefusal,
    RefundRequest, RefundStatus, ask_provider,
};
use serde_json::Value;

use crate::core::{Row, awaiting_answer, js_json};
use crate::deps::Deps;

#[derive(Clone, Debug)]
pub struct PendingCharge {
    expected: PaymentMatch,
    pub number: String,
    pub provider: String,
    pub charge_key: String,
    pub card_ref: String,
    pub card: Option<Value>,
    pub asked_at: i64,
    pub sent_at: i64,
}

impl PendingCharge {
    fn of(r: &SqlRow) -> Self {
        let card = r.value("card");
        Self {
            expected: PaymentMatch {
                customer: Some(r.string("account_id")),
                amount_micros: r.i64("total").unwrap_or(0),
                currency: r.string("currency"),
            },
            number: r.string("number"),
            provider: r.string("provider"),
            charge_key: r.string("charge_key"),
            card_ref: r.string("card_ref"),
            card: if card.is_null() { None } else { Some(card) },
            asked_at: r.ms("asked_at").unwrap_or(0),
            sent_at: r.ms("sent_at").unwrap_or(0),
        }
    }
}

const PENDING: &str = "account_id, invoice ->> 'total_micros' AS total, invoice ->> 'currency' AS currency, invoice ->> 'number' AS number, provider, charge_key, card_ref, card, asked_at, coalesce(sent_at, asked_at) AS sent_at";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttemptKind {
    Start,
    Proration,
    Resale,
    Open,
}

impl AttemptKind {
    fn table(self) -> &'static str {
        match self {
            Self::Start => "start_charge_attempts",
            Self::Proration => "proration_charge_attempts",
            Self::Resale => "resale_charge_attempts",
            Self::Open => "open_charge_attempts",
        }
    }

    fn conflict(self) -> &'static str {
        match self {
            Self::Start | Self::Proration => "account_id",
            Self::Resale => "account_id, charge_key",
            Self::Open => "account_id, invoice_id",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Attempt {
    pub kind: AttemptKind,
    pub quote: String,
    pub pending: Option<PendingCharge>,
}

fn in_progress(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::OperationInProgress, message)
}

pub async fn pending_start(
    deps: &Deps,
    account_id: &str,
    plan_id: &str,
    provider_account_id: &str,
) -> Result<Option<PendingCharge>, Error> {
    let found = deps.sql(&format!("SELECT invoice ->> 'plan_id' AS plan_id, {PENDING} FROM billing.start_charge_attempts WHERE account_id = $1"), &[Param::from(account_id)]).await?;
    let Some(first) = found.first() else {
        return Ok(None);
    };
    let pending = PendingCharge::of(first);
    let found_plan = first.str("plan_id");
    let released = release_lapsed(
        deps,
        account_id,
        provider_account_id,
        Attempt {
            kind: AttemptKind::Start,
            quote: String::new(),
            pending: Some(pending.clone()),
        },
    )
    .await?;
    if released.pending.is_none() {
        return Ok(None);
    }
    if found_plan.as_deref() != Some(plan_id) || pending.provider != deps.provider.id() {
        return Err(in_progress("A previous Plan start is awaiting a payment. Retry that start with the original Plan and payment provider.").into());
    }
    Ok(Some(pending))
}

const MOVE_CURRENT: &str = "(b.status IN ('active', 'past_due') AND a.invoice ->> 'from_plan_id' IS NOT DISTINCT FROM b.plan_id
  AND (a.invoice ->> 'period_start')::timestamptz IS NOT DISTINCT FROM b.period_start
  AND (a.invoice ->> 'period_end')::timestamptz IS NOT DISTINCT FROM b.period_end)";

fn move_columns() -> String {
    format!(
        "a.account_id, a.invoice ->> 'plan_id' AS plan_id, a.invoice ->> 'number' AS number, a.provider, a.charge_key, a.card_ref, a.card, a.asked_at,
  coalesce(a.sent_at, a.asked_at) AS sent_at, a.invoice ->> 'total_micros' AS total, a.invoice ->> 'currency' AS currency, a.refund_tries, a.refund_id, {MOVE_CURRENT} AS current"
    )
}

struct StaleMove {
    account_id: String,
    pending: PendingCharge,
    refund_tries: i64,
}

impl StaleMove {
    fn of(r: &SqlRow) -> Self {
        Self {
            account_id: r.string("account_id"),
            pending: PendingCharge::of(r),
            refund_tries: r.i64("refund_tries").unwrap_or(0),
        }
    }
}

pub async fn pending_proration(
    deps: &Deps,
    account_id: &str,
    plan_id: &str,
    provider_account_id: &str,
) -> Result<Option<PendingCharge>, Error> {
    wait_for_orphaned_moves(deps, account_id, provider_account_id).await?;
    let found = deps
        .sql(&format!("SELECT {} FROM billing.proration_charge_attempts a JOIN billing.accounts b ON b.account_id = a.account_id WHERE a.account_id = $1", move_columns()), &[Param::from(account_id)])
        .await?;
    let Some(first) = found.first() else {
        return Ok(None);
    };
    let stale = StaleMove::of(first);
    let found_plan = first.string("plan_id");
    let name = deps
        .plans()
        .iter()
        .find(|p| p.id == found_plan)
        .map_or_else(|| found_plan.clone(), |p| p.name.clone());
    if first.bool("current") != Some(true) {
        let number = stale.pending.number.clone();
        if settle_stale_move(deps, provider_account_id, &stale).await? {
            return Ok(None);
        }
        return Err(awaiting_answer(format!("A payment for the earlier change to the {name} Plan (invoice {number}) is still being confirmed; try again shortly."), Some(60)).into());
    }
    let pending = stale.pending;
    let released = release_lapsed(
        deps,
        account_id,
        provider_account_id,
        Attempt {
            kind: AttemptKind::Proration,
            quote: String::new(),
            pending: Some(pending.clone()),
        },
    )
    .await?;
    if released.pending.is_none() {
        return Ok(None);
    }
    if found_plan == plan_id && pending.provider == deps.provider.id() {
        return Ok(Some(pending));
    }
    let mut error = in_progress(format!(
        "The change to the {name} Plan awaits its payment provider's answer (invoice {}). Change to that Plan again, which asks about the same payment, before another change.",
        pending.number
    ));
    error.retry_after_seconds = Some(60);
    Err(error.into())
}

const REFUND_TRIES: i64 = 3;

async fn look_up(
    deps: &Deps,
    provider_account_id: &str,
    pending: &PendingCharge,
) -> Option<Option<FoundCharge>> {
    if pending.provider != deps.provider.id() {
        return None;
    }
    match deps
        .provider
        .find_charge(FindChargeRequest {
            provider_account_id: provider_account_id.to_owned(),
            expected: pending.expected.clone(),
            idempotency_key: pending.charge_key.clone(),
            payment_id: None,
            any_amount: false,
        })
        .await
    {
        None | Some(Err(_)) => None,
        Some(Ok(found)) => Some(found),
    }
}

async fn refund_of(
    deps: &Deps,
    provider_account_id: &str,
    payment_id: &str,
    key: &str,
    expected: &PaymentMatch,
) -> Option<Option<FoundRefund>> {
    match deps
        .provider
        .find_refund(FindRefundRequest {
            expected: expected.clone(),
            provider_account_id: provider_account_id.to_owned(),
            payment_id: payment_id.to_owned(),
            idempotency_key: key.to_owned(),
        })
        .await
    {
        None => Some(None),
        Some(Err(_)) => None,
        Some(Ok(found)) => Some(found),
    }
}

async fn settle_stale_move(
    deps: &Deps,
    provider_account_id: &str,
    stale: &StaleMove,
) -> Result<bool, Error> {
    let account_id = stale.account_id.as_str();
    let pending = &stale.pending;
    let found = look_up(deps, provider_account_id, pending).await;
    let Some(found) = found else { return Ok(false) };
    if matches!(found, Some(FoundCharge::Processing { .. })) {
        return Ok(false);
    }
    if found.is_none() && deps.now() - pending.sent_at < IDEMPOTENCY_WINDOW_MS {
        return Ok(false);
    }
    let keep = |refund_id: Option<String>, tries: i64| async move {
        deps.sql(
            "UPDATE billing.proration_charge_attempts SET refund_id = $3, refund_tries = $4 WHERE account_id = $1 AND charge_key = $2",
            &[Param::from(account_id), Param::from(pending.charge_key.as_str()), refund_id.map_or(Param::Null, Param::from), Param::from(tries)],
        )
        .await
        .map(|_| ())
    };
    match &found {
        Some(FoundCharge::Succeeded { id: found_id, .. }) => {
            if stale.refund_tries >= REFUND_TRIES {
                return Ok(false);
            }
            let key = format!("refund:{}:{}", pending.charge_key, stale.refund_tries);
            let mut refund = refund_of(deps, provider_account_id, found_id, &key, &pending.expected).await;
            let Some(looked) = refund.clone() else {
                return Ok(false);
            };
            if looked.is_none() {
                let amount = pending.expected.amount_micros;
                let request = RefundRequest {
                    provider_account_id: provider_account_id.to_owned(),
                    payment_id: found_id.clone(),
                    amount_micros: amount,
                    idempotency_key: key.clone(),
                };
                let request = &request;
                let asked =
                    ask_provider(
                        Asked::Before,
                        Case {
                            what: "plan refund",
                            provider: deps.provider.id(),
                            reference: &request.idempotency_key,
                        },
                        move || async move { deps.provider.refund(request.clone()).await },
                    )
                    .await;
                let asked_id = match &asked {
                    ProviderOutcome::Unknown => return Ok(false),
                    ProviderOutcome::Done(answer) => Some(answer.id.clone()),
                    ProviderOutcome::Declined(_) => None,
                };
                refund = match &asked {
                    ProviderOutcome::Declined(_) => Some(Some(FoundRefund {
                        id: String::new(),
                        status: RefundStatus::Failed,
                    })),
                    ProviderOutcome::Done(answer) => {
                        let ask = FindRefundRequest {
                            expected: pending.expected.clone(),
                            provider_account_id: provider_account_id.to_owned(),
                            payment_id: found_id.clone(),
                            idempotency_key: key.clone(),
                        };
                        match deps.provider.find_refund(ask).await {
                            None => Some(Some(FoundRefund {
                                id: answer.id.clone(),
                                status: RefundStatus::Succeeded,
                            })),
                            Some(Err(_)) => None,
                            Some(Ok(found)) => Some(found),
                        }
                    }
                    ProviderOutcome::Unknown => None,
                };
                if !matches!(refund, Some(Some(_))) {
                    keep(asked_id, stale.refund_tries).await?;
                    return Ok(false);
                }
            }
            let Some(Some(refund)) = refund else {
                return Ok(false);
            };
            if refund.status == RefundStatus::Pending {
                keep(Some(refund.id), stale.refund_tries).await?;
                return Ok(false);
            }
            if refund.status == RefundStatus::Failed {
                let tries = stale.refund_tries + 1;
                let then = if tries < REFUND_TRIES {
                    ": it is asked again.".to_owned()
                } else {
                    format!(" {tries} times: refund it by hand.")
                };
                deps.on_error(
                    "billing: a change of Plan charge not refunded",
                    &format!(
                        "The refund of change invoice {}'s charge for Account {account_id} (key {}, payment {found_id}), taken for a change that never applied, failed{then}",
                        pending.number, pending.charge_key
                    ),
                );
                keep(None, tries).await?;
                return Ok(false);
            }
            deps.on_error(
                "billing: a change of Plan charge refunded",
                &format!(
                    "The charge of change invoice {} for Account {account_id} (key {}) was taken, but its answer was lost and the change never applied: it was refunded in full (refund {}).",
                    pending.number, pending.charge_key, refund.id
                ),
            );
        }
        None => {
            deps.on_error(
                "billing: an unanswered charge released",
                &format!(
                    "The charge of change invoice {} for Account {account_id}, last sent {} under key {}, was never answered, and past the provider's idempotency window it holds no charge under that key: the change, which never applied, was released. Check the provider took nothing under that key.",
                    pending.number,
                    iso_ms(pending.sent_at),
                    pending.charge_key
                ),
            );
        }
        Some(_) => {}
    }
    deps.sql(
        "DELETE FROM billing.proration_charge_attempts WHERE account_id = $1 AND charge_key = $2",
        &[
            Param::from(account_id),
            Param::from(pending.charge_key.as_str()),
        ],
    )
    .await?;
    Ok(true)
}

pub async fn settle_stale_moves(deps: &Deps, provider_account_id: &str) -> Result<(), Error> {
    let found = deps
        .sql(
            &format!("SELECT {} FROM billing.proration_charge_attempts a JOIN billing.accounts b ON b.account_id = a.account_id WHERE NOT {MOVE_CURRENT} ORDER BY a.asked_at LIMIT 100", move_columns()),
            &[],
        )
        .await?;
    for r in &found {
        if let Err(error) = settle_stale_move(deps, provider_account_id, &StaleMove::of(r)).await {
            deps.on_error("billing.job", &error.to_string());
        }
    }
    Ok(())
}

async fn wait_for_orphaned_moves(
    deps: &Deps,
    account_id: &str,
    provider_account_id: &str,
) -> Result<(), Error> {
    let found = deps
        .sql(
            &format!(
                "SELECT {PENDING} FROM billing.open_charge_attempts a
      WHERE a.account_id = $1 AND a.charge_key NOT LIKE 'billing:' || a.invoice_id::text || ':%'
        AND NOT EXISTS (SELECT 1 FROM billing.invoices i WHERE i.account_id = a.account_id AND i.id = a.invoice_id)"
            ),
            &[Param::from(account_id)],
        )
        .await?;
    for r in &found {
        let orphan = PendingCharge::of(r);
        let found = look_up(deps, provider_account_id, &orphan).await;
        let gone =
            matches!(found, Some(None)) && deps.now() - orphan.sent_at >= IDEMPOTENCY_WINDOW_MS;
        if gone
            || matches!(
                found,
                Some(Some(
                    FoundCharge::Failed { .. } | FoundCharge::ActionRequired { .. }
                ))
            )
        {
            deps.sql("DELETE FROM billing.open_charge_attempts WHERE account_id = $1 AND charge_key = $2", &[Param::from(account_id), Param::from(orphan.charge_key.as_str())]).await?;
            continue;
        }
        if let Some(Some(FoundCharge::Succeeded { id, .. })) = &found {
            deps.on_error(
                "billing: an earlier change of Plan charge has no invoice",
                &format!(
                    "Account {account_id}: a change of Plan charged under key {} (payment {id}) before this release lost its answer and has no invoice. Refund it at the provider, then remove its billing.open_charge_attempts row; until then the Account's moves wait.",
                    orphan.charge_key
                ),
            );
        }
        return Err(awaiting_answer("An earlier change of Plan still awaits its payment provider's answer. Try again later.".to_owned(), Some(60)).into());
    }
    Ok(())
}

pub async fn pending_resale(
    deps: &Deps,
    account_id: &str,
    key: &str,
) -> Result<Option<PendingCharge>, Error> {
    let found = deps.sql(&format!("SELECT {PENDING} FROM billing.resale_charge_attempts WHERE account_id = $1 AND charge_key = $2"), &[Param::from(account_id), Param::from(key)]).await?;
    let pending = found.first().map(PendingCharge::of);
    if let Some(pending) = &pending
        && pending.provider != deps.provider.id()
    {
        return Err(
            in_progress("The original payment provider must confirm this resale charge.").into(),
        );
    }
    Ok(pending)
}

pub async fn pending_open(
    deps: &Deps,
    account_id: &str,
    invoice_id: &str,
) -> Result<Option<PendingCharge>, Error> {
    let found = deps.sql(&format!("SELECT {PENDING} FROM billing.open_charge_attempts WHERE account_id = $1 AND invoice_id = $2"), &[Param::from(account_id), Param::from(invoice_id)]).await?;
    let pending = found.first().map(PendingCharge::of);
    if let Some(pending) = &pending
        && pending.provider != deps.provider.id()
    {
        return Err(awaiting_answer(
            format!("A charge of invoice {} awaits its first payment provider's answer, which must confirm it before the invoice is charged again.", pending.number),
            None,
        )
        .into());
    }
    Ok(pending)
}

pub async fn answered_open(deps: &Deps, account_id: &str, charge_key: &str) -> Result<(), Error> {
    deps.sql(
        "DELETE FROM billing.open_charge_attempts WHERE account_id = $1 AND charge_key = $2",
        &[Param::from(account_id), Param::from(charge_key)],
    )
    .await?;
    Ok(())
}

enum Answer {
    Succeeded(String),
    Processing,
    ActionRequired,
}

fn plan_charge<'a>(deps: &'a Deps, request: &'a ChargeRequest) -> Case<'a> {
    Case {
        what: "plan charge",
        provider: deps.provider.id(),
        reference: &request.idempotency_key,
    }
}

async fn find_invoice_charge(
    deps: &Deps,
    request: &ChargeRequest,
) -> Option<ProviderOutcome<Answer>> {
    let asked = deps
        .provider
        .find_charge(FindChargeRequest {
            expected: PaymentMatch {
                customer: Some(request.customer.clone()),
                amount_micros: request.amount_micros,
                currency: request.currency.clone(),
            },
            provider_account_id: request.provider_account_id.clone(),
            idempotency_key: request.idempotency_key.clone(),
            payment_id: None,
            any_amount: false,
        })
        .await;
    match asked {
        None | Some(Ok(None)) => None,
        Some(Ok(Some(found))) => Some(match found {
            FoundCharge::Failed { reason, .. } => {
                ProviderOutcome::Declined(ProviderRefusal::new("card_declined", reason))
            }
            FoundCharge::Succeeded { id, .. } => ProviderOutcome::Done(Answer::Succeeded(id)),
            FoundCharge::Processing { .. } => ProviderOutcome::Done(Answer::Processing),
            FoundCharge::ActionRequired { .. } => ProviderOutcome::Done(Answer::ActionRequired),
        }),
        Some(Err(error)) => {
            plan_charge(deps, request).unanswered(&error);
            Some(ProviderOutcome::Unknown)
        }
    }
}

pub async fn release_lapsed(
    deps: &Deps,
    account_id: &str,
    provider_account_id: &str,
    attempt: Attempt,
) -> Result<Attempt, Error> {
    let Some(pending) = &attempt.pending else {
        return Ok(attempt);
    };
    if deps.now() - pending.sent_at < IDEMPOTENCY_WINDOW_MS
        || !matches!(
            look_up(deps, provider_account_id, pending).await,
            Some(None)
        )
    {
        return Ok(attempt);
    }
    let released = deps
        .sql_count(
            &format!(
                "DELETE FROM billing.{} WHERE account_id = $1 AND charge_key = $2",
                attempt.kind.table()
            ),
            &[
                Param::from(account_id),
                Param::from(pending.charge_key.as_str()),
            ],
        )
        .await?;
    if released > 0 {
        deps.on_error(
            "billing: an unanswered charge released",
            &format!(
                "The charge of invoice {} for Account {account_id}, last sent {} under key {}, was never answered, and past the provider's idempotency window it holds no charge under that key: it was released as not charged, and the invoice is charged again. Check the provider took nothing under that key.",
                pending.number,
                iso_ms(pending.sent_at),
                pending.charge_key
            ),
        );
    }
    Ok(Attempt {
        pending: None,
        ..attempt
    })
}

pub enum Charged {
    Done(String),
    ActionRequired,
    Declined(ProviderRefusal),
    Unknown,
}

pub async fn ask_invoice_charge(
    deps: &Deps,
    row: &Row,
    attempt: &Attempt,
    request: &ChargeRequest,
) -> Result<Charged, Error> {
    madops_base::outside::my_turn().await;
    let table = attempt.kind.table();
    let conflict = attempt.kind.conflict();
    let open = attempt.kind == AttemptKind::Open;
    let saved = AtomicBool::new(attempt.pending.is_some());
    let mut answer = if attempt.pending.is_some() {
        find_invoice_charge(deps, request).await
    } else {
        None
    };
    if answer.is_none() {
        if let Some(pending) = &attempt.pending
            && deps.now() - pending.asked_at >= IDEMPOTENCY_WINDOW_MS
        {
            return Ok(Charged::Unknown);
        }
        let saved = &saved;
        let insert = format!(
            "INSERT INTO billing.{table} (account_id, invoice, provider, charge_key, card_ref, card, asked_at, sent_at{})
           VALUES ($1, $2, $3, $4, $5, $6, $7, $7{})
           ON CONFLICT ({conflict}) DO UPDATE SET charge_key = EXCLUDED.charge_key, sent_at = EXCLUDED.sent_at
           WHERE {table}.invoice = EXCLUDED.invoice AND {table}.provider = EXCLUDED.provider
             AND {table}.charge_key = EXCLUDED.charge_key AND {table}.card_ref = EXCLUDED.card_ref",
            if open { ", invoice_id" } else { "" },
            if open { ", ($2::jsonb ->> 'id')::uuid" } else { "" },
        );
        let resend = format!(
            "UPDATE billing.{table} SET sent_at = $3 WHERE account_id = $1 AND charge_key = $2"
        );
        let (insert, resend) = (&insert, &resend);
        let asked = ask_provider(Asked::Before, plan_charge(deps, request), move || async move {
            let sent_at = iso_ms(deps.now());
            if !saved.load(Ordering::SeqCst) {
                let count = deps
                    .sql_count(
                        insert,
                        &[
                            Param::from(row.account_id.as_str()),
                            Param::from(attempt.quote.as_str()),
                            Param::from(deps.provider.id()),
                            Param::from(request.idempotency_key.as_str()),
                            request
                                .saved_token
                                .as_deref()
                                .map_or(Param::Null, Param::from),
                            row.card.as_ref().map_or(Param::Null, js_json),
                            Param::from(sent_at.as_str()),
                        ],
                    )
                    .await
                    .map_err(ProviderError::Failed)?;
                if count != 1 {
                    return Err(ProviderError::Failed(Error::other(
                        "another invoice charge is already pending",
                    )));
                }
                saved.store(true, Ordering::SeqCst);
            } else {
                deps.sql(
                    resend,
                    &[
                        Param::from(row.account_id.as_str()),
                        Param::from(request.idempotency_key.as_str()),
                        Param::from(sent_at.as_str()),
                    ],
                )
                .await
                .map_err(ProviderError::Failed)?;
            }
            deps.provider.charge(request.clone()).await
        })
        .await;
        answer = Some(match asked {
            ProviderOutcome::Done(ChargeAnswer::Succeeded { id }) => {
                ProviderOutcome::Done(Answer::Succeeded(id))
            }
            ProviderOutcome::Done(ChargeAnswer::Processing { .. }) => {
                ProviderOutcome::Done(Answer::Processing)
            }
            ProviderOutcome::Done(ChargeAnswer::ActionRequired { .. }) => {
                ProviderOutcome::Done(Answer::ActionRequired)
            }
            ProviderOutcome::Declined(refusal) => ProviderOutcome::Declined(refusal),
            ProviderOutcome::Unknown => ProviderOutcome::Unknown,
        });
    }
    let Some(answer) = answer else {
        return Ok(Charged::Unknown);
    };
    let forget = || async {
        deps.sql(
            &format!("DELETE FROM billing.{table} WHERE account_id = $1 AND charge_key = $2"),
            &[
                Param::from(row.account_id.as_str()),
                Param::from(request.idempotency_key.as_str()),
            ],
        )
        .await
        .map(|_| ())
    };
    Ok(match answer {
        ProviderOutcome::Done(Answer::Processing) => Charged::Unknown,
        ProviderOutcome::Declined(refusal) => {
            forget().await?;
            Charged::Declined(refusal)
        }
        ProviderOutcome::Done(Answer::ActionRequired) => {
            forget().await?;
            Charged::ActionRequired
        }
        ProviderOutcome::Done(Answer::Succeeded(id)) => Charged::Done(id),
        ProviderOutcome::Unknown => Charged::Unknown,
    })
}
