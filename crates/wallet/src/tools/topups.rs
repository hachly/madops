// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::runtime::operations::operation_token;
use madops_base::indexmap::IndexMap;
use madops_base::context::{ChangeLine, Ctx, Place};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::{new_id, uuidv7};
use madops_base::json::{iso_ms, parse_instant_ms};
use madops_base::context::kept;
use madops_base::kit::not_a_guess;
use madops_base::record::json_param;
use madops_base::record::cursor::{input_key, read_cursor, write_cursor};
use madops_base::seams::declared::wallet::{
    Amount, BillingCardRef, ChargeLookup, ClientCardCharge, ClientCardSave, ClientCardSaved, ClientCardTarget, ClientCardTargetAsk, ClientCards, ClientChargeLookup, ClientChargeState, PlatformCharge,
    PlatformPayments, RefundState, SavedClientCard,
};
use madops_base::seams::payment_providers::{Asked, Case, FoundCharge, IDEMPOTENCY_WINDOW_MS, NOTHING_IS_FINAL_MS, PaymentMatch, ProviderError, ProviderOutcome, ProviderRefusal, ask_provider};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, Permission, RoleAction, SensitiveKind, Sensitivity, Spends, Tool, ToolScope, UndoRule};
use madops_base::z;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::auto_recharge::{Notice, Target as WalletOf, tell, wallet_words};
use super::balance::EXAMPLE_ID;
use super::common::{
    ASK_AGAIN_MS, PRINCIPALS, USD, WITH_OPERATORS, db_of, decimals_of, derived_id, ensure_platform_connection, entry_tenant, forbidden, invalid, iso_of, live_sub_in_reach, m_of, micros_of, migrator, money,
    money_text, next_midnight, not_copied, not_found, outcome_unknown, principal_of, provider_fail, reach, require_operator, say, spend_reach, sub_in_reach, sub_name, text_of, tool_handler, utc_day, utc_month,
    whole_minor,
};
use super::events::apply_waiting;
use super::shapes::{account_wallet_view, id, money as money_shape, month_input, receipt, sub_account_wallet_view, top_up};
use super::views::{WAITING_BY_HAND, account_wallet, own_top_up_limit, rebilling_currency, sub_wallet, sub_wallet_out};
use crate::close::Actor;
use crate::db::{Fail, R, Tx, at, pm, with_tx};
use crate::deps::Deps;
use crate::money::M;
use crate::wallet::{RefundRequest, Wallet};

const TOPUP_KIND: &str = "wallet-topup";
const REFUND_KIND: &str = "wallet-refund";
const ANOTHER: &str = "true for a second top-up on purpose while another of this Wallet still waits for the card's answer; without it, a new top-up is refused until that one is answered.";

#[derive(Clone, Debug)]
pub struct TopUpRow {
    pub id: String,
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub op_key: String,
    pub kind: String,
    pub principal_kind: String,
    pub principal_id: String,
    pub amount: M,
    pub tax: M,
    pub currency: String,
    pub state: String,
    pub payment_account: Option<String>,
    pub payment_ref: Option<String>,
    pub liability: String,
    pub receipt_id: Option<String>,
    pub posted_at: Option<i64>,
    pub created_at: i64,
    pub claimed_at: Option<i64>,
    pub target_provider: Option<String>,
    pub target_payment_account: Option<String>,
    pub target_card_token: Option<String>,
    pub charge_ref: Option<String>,
    pub attempt: i64,
}

pub const TOPUP_COLUMNS: &str = "id, account_id, sub_account_id, op_key, kind, principal_kind, principal_id, amount::text, tax::text, currency, state, payment_account, payment_ref, liability, receipt_id, posted_at, created_at, claimed_at, target_provider, target_payment_account, target_card_token, charge_ref, attempt";

pub fn top_up_row(r: &Row) -> TopUpRow {
    TopUpRow {
        id: text_of(r, "id"),
        account_id: text_of(r, "account_id"),
        sub_account_id: r.str("sub_account_id"),
        op_key: text_of(r, "op_key"),
        kind: text_of(r, "kind"),
        principal_kind: text_of(r, "principal_kind"),
        principal_id: text_of(r, "principal_id"),
        amount: m_of(r, "amount"),
        tax: m_of(r, "tax"),
        currency: text_of(r, "currency"),
        state: text_of(r, "state"),
        payment_account: r.str("payment_account"),
        payment_ref: r.str("payment_ref"),
        liability: text_of(r, "liability"),
        receipt_id: r.str("receipt_id"),
        posted_at: r.ms("posted_at"),
        created_at: r.ms("created_at").unwrap_or(0),
        claimed_at: r.ms("claimed_at"),
        target_provider: r.str("target_provider"),
        target_payment_account: r.str("target_payment_account"),
        target_card_token: r.str("target_card_token"),
        charge_ref: r.str("charge_ref"),
        attempt: r.i64("attempt").unwrap_or(0),
    }
}

pub const RETRY_KEY: &str = "wallet-retry:";
const PLATFORM: &str = "platform";

fn expected_charge(row: &TopUpRow) -> PaymentMatch {
    PaymentMatch {
        customer: Some(row.sub_account_id.clone().unwrap_or_else(|| row.account_id.clone())),
        amount_micros: i64::try_from(row.amount + row.tax).unwrap_or(i64::MAX),
        currency: row.currency.clone(),
    }
}

pub fn ask_key_of(row: &TopUpRow) -> String {
    if row.attempt == 0 {
        return row.op_key.clone();
    }
    let digest = Sha256::digest(format!("{}\n{}", row.op_key, row.attempt).as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("{RETRY_KEY}{hex}")
}

fn top_up_out(row: &TopUpRow) -> Value {
    json!({
        "id": row.id,
        "amount": money(row.amount, &row.currency),
        "tax": money(row.tax, &row.currency),
        "total": money(row.amount + row.tax, &row.currency),
        "paymentId": row.payment_ref.clone().unwrap_or_default(),
        "paymentAccountId": row.payment_account.clone().unwrap_or_else(|| PLATFORM.to_owned()),
        "liability": row.liability,
        "receiptId": row.receipt_id.clone().unwrap_or_default(),
        "postedAt": iso_ms(row.posted_at.unwrap_or(0)),
    })
}

fn check_amount(amount: &Value, currency: &str) -> Result<(), ToolError> {
    let given = amount["currency"].as_str().unwrap_or_default();
    if given != currency {
        return Err(invalid("amount", &format!("Top-ups here are in {currency}, not {given}.")));
    }
    let micros = micros_of(amount);
    if micros <= 0 {
        return Err(invalid("amount", "A top-up must be more than zero."));
    }
    if !whole_minor(micros, currency) {
        let unit = if decimals_of(currency) == 0 { currency } else { "cents" };
        return Err(invalid("amount", &format!("A top-up is a whole number of {unit}; {micros} millionths is not.")));
    }
    Ok(())
}

const BILLING_CARD_KIND: &str = "wallet-billing-card";

struct BillingCardRow {
    payment_account_id: Option<String>,
    brand: String,
    last4: String,
    exp_month: Value,
    exp_year: Value,
    version: i64,
}

async fn billing_card_row(db: &Db, account_id: &str, sub_account_id: &str) -> Result<Option<BillingCardRow>, Error> {
    let r = db
        .query(
            "select payment_account_id, brand, last4, exp_month, exp_year, version::text as version from wallet.billing_card where sub_account_id = $1 and account_id = $2",
            &[Param::from(sub_account_id), Param::from(account_id)],
        )
        .await?;
    Ok(r.first().map(|row| BillingCardRow {
        payment_account_id: row.str("payment_account_id"),
        brand: text_of(row, "brand"),
        last4: text_of(row, "last4"),
        exp_month: row.value("exp_month"),
        exp_year: row.value("exp_year"),
        version: row.str("version").and_then(|v| v.parse().ok()).unwrap_or(0),
    }))
}

fn billing_card_out(sub_account_id: &str, row: &BillingCardRow) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("subAccountId".into(), json!(sub_account_id));
    out.insert("paymentAccountId".into(), json!(row.payment_account_id));
    out.insert("card".into(), json!({ "brand": row.brand, "last4": row.last4, "expMonth": row.exp_month, "expYear": row.exp_year }));
    out
}

async fn billing_card_ref(deps: &Deps, account_id: &str, sub_account_id: &str) -> R<Option<BillingCardRef>> {
    let r = migrator(deps)?
        .first("select provider, payment_account_id, provider_token from wallet.billing_card where sub_account_id = $1 and account_id = $2", &[Param::from(sub_account_id), Param::from(account_id)])
        .await?;
    Ok(r.map(|row| BillingCardRef { provider: text_of(&row, "provider"), payment_account_id: row.str("payment_account_id"), token: text_of(&row, "provider_token") }))
}

async fn keep_saved_card(deps: &Deps, account_id: &str, sub_account_id: &str, saved: &SavedClientCard) -> R<()> {
    migrator(deps)?
        .execute(
            "insert into wallet.saved_card (sub_account_id, account_id, payment_account_id, provider, provider_token, brand, last4, exp_month, exp_year, saved_at)
     values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
     on conflict (sub_account_id, account_id) do update
       set payment_account_id = excluded.payment_account_id, provider = excluded.provider, provider_token = excluded.provider_token, brand = excluded.brand,
           last4 = excluded.last4, exp_month = excluded.exp_month, exp_year = excluded.exp_year, saved_at = excluded.saved_at",
            &[
                Param::from(sub_account_id),
                Param::from(account_id),
                Param::from(saved.card.payment_account_id.clone()),
                Param::from(saved.card.provider.as_str()),
                Param::from(saved.card.token.as_str()),
                Param::from(saved.brand.as_str()),
                Param::from(saved.last4.as_str()),
                Param::from(saved.exp_month),
                Param::from(saved.exp_year),
                at(deps.now()),
            ],
        )
        .await?;
    Ok(())
}

pub const NO_CARD: &str = "no_card";
pub const NO_PAYMENT_ACCOUNT: &str = "no_payment_account";
pub const PAYMENT_ACCOUNT_GONE: &str = "payment_account_gone";

fn decline_reason(refusal: &ProviderRefusal) -> Option<String> {
    if refusal.code == NO_PAYMENT_ACCOUNT { None } else { Some(refusal.message.clone()) }
}

pub fn top_up_entry_id(top_up_id: &str) -> String {
    derived_id(&["wallet-topup-entry", top_up_id])
}

pub fn top_up_line(row: &TopUpRow) -> ChangeLine {
    let out = top_up_out(row);
    let after = json!({
        "kind": row.kind,
        "amount": out["amount"],
        "tax": out["tax"],
        "total": out["total"],
        "paymentId": out["paymentId"],
        "paymentAccountId": out["paymentAccountId"],
        "liability": row.liability,
        "receiptId": out["receiptId"],
    });
    let mut line = ChangeLine::new(TOPUP_KIND, row.id.clone(), None, after.as_object().cloned(), None, 1);
    if let Some(sub) = &row.sub_account_id {
        line.sub_account = Place::SubAccount(sub.clone());
    }
    line
}

pub async fn entry_logged(deps: &Deps, account_id: &str, entry_id: &str) -> R<bool> {
    let r = migrator(deps)?.first("select exists (select 1 from activity_log where account_id = $1 and id = $2) as there", &[Param::from(account_id), Param::from(entry_id)]).await?;
    Ok(r.and_then(|row| row.bool("there")) == Some(true))
}

async fn log_top_up(deps: &Deps, ctx: &Ctx, row: &TopUpRow) -> Result<(), Error> {
    let entry_id = top_up_entry_id(&row.id);
    if entry_logged(deps, &row.account_id, &entry_id).await? {
        return Ok(());
    }
    ctx.activity.standing(top_up_line(row), &entry_id, vec![])
}

pub fn refund_entry_id(op_key: &str) -> String {
    derived_id(&["wallet-refund-entry", op_key])
}

pub fn refund_line(op_key: &str, amount: M, payment_ref: &str, legal_reason: &str, status: &str) -> ChangeLine {
    let after = json!({ "amount": money(amount, USD), "paymentId": payment_ref, "legalReason": legal_reason, "status": status });
    ChangeLine::new(REFUND_KIND, derived_id(&["wallet-refund", op_key]), None, after.as_object().cloned(), None, 1)
}

pub struct ClaimInput {
    pub op_key: String,
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub kind: &'static str,
    pub amount: M,
    pub tax: M,
    pub currency: String,
    pub liability: &'static str,
    pub actor: Actor,
    pub entry_tenant: Option<Value>,
    pub by_hand: bool,
    pub another: bool,
}

pub struct Limit {
    pub most: Option<M>,
    pub what: String,
    pub currency: String,
}

pub async fn claim(deps: &Deps, o: &ClaimInput, limit: &Limit) -> R<TopUpRow> {
    let pool = migrator(deps)?;
    with_tx(&pool, |tx: Tx| async move { claim_in(&tx, deps, o, limit).await }).await
}

pub async fn claim_in(tx: &Tx, deps: &Deps, o: &ClaimInput, limit: &Limit) -> R<TopUpRow> {
    let now = deps.now();
    tx.q("select pg_advisory_xact_lock(hashtextextended('wallet.topup:' || $1, 0))", &[Param::from(o.sub_account_id.clone().unwrap_or_else(|| o.account_id.clone()))]).await?;
    let select = format!("select {TOPUP_COLUMNS} from wallet.topup where op_key = $1");
    let was = tx.q(&select, &[Param::from(o.op_key.as_str())]).await?.first().map(top_up_row);
    if let Some(was) = &was {
        same_top_up(was, o)?;
        if was.state != "declined" {
            return Ok(was.clone());
        }
    }
    if was.is_none() && o.by_hand && !o.another {
        refuse_while_waiting(tx, o).await?;
    }
    let used = tx
        .one(
            "select coalesce(sum(amount), 0)::text as t from wallet.topup
      where account_id = $1 and sub_account_id is not distinct from $2 and kind = $3 and state in ('charging', 'posted') and day = $4::date",
            &[Param::from(o.account_id.as_str()), Param::from(o.sub_account_id.clone()), Param::from(o.kind), Param::from(utc_day(now))],
        )
        .await?;
    let used = m_of(&used, "t");
    if let Some(most) = limit.most.filter(|most| used + o.amount > *most) {
        let resets = next_midnight(now);
        let mut error = ToolError::new(
            ErrorCode::QuotaExceeded,
            format!(
                "{} is {} a day, and {} is used today, so this top-up would pass the limit. It resets at {} (midnight UTC). To raise it, contact support.",
                limit.what,
                say(most, &limit.currency),
                say(used, &limit.currency),
                iso_ms(resets)
            ),
        );
        error.retry_after_seconds = Some(((resets - now) as u64).div_ceil(1000).max(1));
        return Err(error.into());
    }
    let p = &o.actor;
    if let Some(was) = was {
        let rows = tx
            .q(
                &format!(
                    "update wallet.topup set state = 'charging', day = $2::date, claimed_at = $3, target_provider = null, target_payment_account = null, target_card_token = null, charge_ref = null, attempt = attempt + 1
        where id = $1 and state = 'declined' and attempt = $4 returning {TOPUP_COLUMNS}"
                ),
                &[Param::from(was.id.as_str()), Param::from(utc_day(now)), at(now), Param::from(was.attempt)],
            )
            .await?;
        if let Some(row) = rows.first() {
            return Ok(top_up_row(row));
        }
        let again = tx.q(&format!("select {TOPUP_COLUMNS} from wallet.topup where id = $1"), &[Param::from(was.id.as_str())]).await?;
        return Ok(again.first().map_or(was, top_up_row));
    }
    let rows = tx
        .q(
            &format!(
                "insert into wallet.topup (id, account_id, sub_account_id, op_key, kind, amount, tax, currency, state, liability, principal_kind, principal_id, day, created_at, claimed_at, entry_tenant)
     values ($1, $2, $3, $4, $5, $6, $7, $8, 'charging', $9, $10, $11, $12::date, $13, $13, $14::jsonb) returning {TOPUP_COLUMNS}"
            ),
            &[
                Param::from(uuidv7(now)),
                Param::from(o.account_id.as_str()),
                Param::from(o.sub_account_id.clone()),
                Param::from(o.op_key.as_str()),
                Param::from(o.kind),
                pm(o.amount),
                pm(o.tax),
                Param::from(o.currency.as_str()),
                Param::from(o.liability),
                Param::from(p.kind.as_str()),
                Param::from(p.id.as_str()),
                Param::from(utc_day(now)),
                at(now),
                Param::from(o.entry_tenant.as_ref().map(Value::to_string)),
            ],
        )
        .await?;
    rows.first().map(top_up_row).ok_or_else(|| Fail::other("wallet: the top-up claim wrote no row"))
}

async fn refuse_while_waiting(tx: &Tx, o: &ClaimInput) -> R<()> {
    let waiting = tx
        .q(
            &format!(
                "select amount::text, currency from wallet.topup
        where account_id = $1 and sub_account_id is not distinct from $2 and kind = $3 and {WAITING_BY_HAND}
        order by created_at limit 1"
            ),
            &[Param::from(o.account_id.as_str()), Param::from(o.sub_account_id.clone()), Param::from(o.kind)],
        )
        .await?;
    let Some(waiting) = waiting.first() else { return Ok(()) };
    let check = if o.kind == "topup" {
        "Check on it from the Wallet (wallet.topups.check, with the id wallet.get's topUpsWaiting names): that reads its charge back and never charges the card."
    } else {
        "Check on it from the Sub-account Wallet (wallet.client-topups.check, with the id wallet.get's subAccountWallet.topUpsWaiting names): that reads its charge back and never charges the card."
    };
    let mut error = ToolError::new(
        ErrorCode::OperationInProgress,
        format!("A top-up of {} to this Wallet is still waiting for the card's answer, so this one was not charged. {check}", say(m_of(waiting, "amount"), &text_of(waiting, "currency"))),
    )
    .with_next(format!("To top up {} as well while it waits, ask again with another: true.", say(o.amount, &o.currency)));
    error.retry_after_seconds = Some((ASK_AGAIN_MS as u64).div_ceil(1000));
    Err(error.into())
}

fn same_top_up(was: &TopUpRow, o: &ClaimInput) -> Result<(), ToolError> {
    let same = was.account_id == o.account_id.to_lowercase()
        && was.sub_account_id == o.sub_account_id.as_ref().map(|s| s.to_lowercase())
        && was.principal_kind == o.actor.kind
        && was.principal_id == o.actor.id
        && was.kind == o.kind
        && was.amount == o.amount
        && was.currency == o.currency;
    if !same {
        return Err(ToolError::new(ErrorCode::OperationConflict, "This operation_id was already used for another top-up: use a new operation_id for this one. Nothing was charged for it."));
    }
    Ok(())
}

pub const ASKED_FROM: &str = "coalesce(claimed_at, created_at)";

pub fn past_window(row: &TopUpRow, now: i64) -> bool {
    now - row.claimed_at.unwrap_or(row.created_at) > IDEMPOTENCY_WINDOW_MS
}

struct Target {
    provider: Option<String>,
    payment_account: String,
    card: Option<String>,
}

async fn take_try(deps: &Deps, claimed: &TopUpRow, target: Option<&Target>) -> R<TopUpRow> {
    let r = migrator(deps)?
        .query(
            &format!(
                "update wallet.topup
        set target_provider = case when target_payment_account is null then $3 else target_provider end,
            target_card_token = case when target_payment_account is null then $5 else target_card_token end,
            target_payment_account = coalesce(target_payment_account, $4)
      where id = $1 and attempt = $2 and state = 'charging' and ($4::text is not null or target_payment_account is not null)
      returning {TOPUP_COLUMNS}"
            ),
            &[
                Param::from(claimed.id.as_str()),
                Param::from(claimed.attempt),
                Param::from(target.and_then(|t| t.provider.clone())),
                Param::from(target.map(|t| t.payment_account.clone())),
                Param::from(target.and_then(|t| t.card.clone())),
            ],
        )
        .await?;
    r.first().map(top_up_row).ok_or_else(|| superseded().into())
}

fn in_progress(message: impl Into<String>, retry_after_seconds: u64) -> ToolError {
    let mut error = ToolError::new(ErrorCode::OperationInProgress, message);
    error.retry_after_seconds = Some(retry_after_seconds);
    error
}

fn superseded() -> ToolError {
    in_progress(
        "This top-up was tried again, or answered, since this was read, so nothing is asked of the card for it here: its current try completes it.",
        (ASK_AGAIN_MS as u64).div_ceil(1000),
    )
}

fn client_target(row: &TopUpRow) -> Option<ClientCardTarget> {
    let (Some(provider), Some(payment_account_id), Some(token)) = (&row.target_provider, &row.target_payment_account, &row.target_card_token) else { return None };
    Some(ClientCardTarget {
        provider: provider.clone(),
        payment_account_id: payment_account_id.clone(),
        card: BillingCardRef { provider: provider.clone(), payment_account_id: Some(payment_account_id.clone()), token: token.clone() },
    })
}

fn unanswered(row: &TopUpRow) -> bool {
    row.state == "charging" && row.payment_ref.is_none()
}

async fn alert_unknown(deps: &Deps, row: &TopUpRow, why: &str, found: &str) -> R<()> {
    let detail = json!({ "op": row.op_key, "amount": row.amount.to_string(), "currency": row.currency, "why": why, "found": found });
    migrator(deps)?
        .execute(
            "insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at)
     select $1::uuid, 'topup_outcome_unknown', $2::uuid, $3::uuid, $4::jsonb, $5::timestamptz
      where not exists (select 1 from wallet.internal_alert a where a.kind = 'topup_outcome_unknown' and a.detail ->> 'op' = $6::text)",
            &[
                Param::from(uuidv7(deps.now())),
                Param::from(row.account_id.as_str()),
                Param::from(row.sub_account_id.clone()),
                Param::from(detail.to_string()),
                at(deps.now()),
                Param::from(row.op_key.as_str()),
            ],
        )
        .await?;
    Ok(())
}

enum LookedUp {
    Taken(String),
    Failed(String),
    NeverTaken,
}

pub const NEVER_TAKEN: &str = "never_taken";
const NOTHING_TAKEN: &str = "The payment provider never received this top-up, so nothing was taken from the card and nothing was added.";
pub const HOLDS_NONE: &str = "its provider holds no charge under its key";

fn never_taken(row: &TopUpRow, held: &Option<FoundCharge>, now: i64) -> bool {
    held.is_none() && row.charge_ref.is_none() && now - row.claimed_at.unwrap_or(row.created_at) >= NOTHING_IS_FINAL_MS
}

async fn close_never_taken(deps: &Deps, row: &TopUpRow) -> Tried {
    let auto = row.op_key.starts_with("auto:");
    let of = WalletOf { account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() };
    let of = &of;
    let closed = with_tx(&migrator(deps)?, |tx: Tx| async move {
        let closed = tx
            .q(
                "update wallet.topup set state = 'declined' where id = $1 and attempt = $2 and state = 'charging' and payment_ref is null returning id",
                &[Param::from(row.id.as_str()), Param::from(row.attempt)],
            )
            .await?;
        if closed.is_empty() {
            return Ok(false);
        }
        let (whose, what) = wallet_words(&tx, of).await?;
        let next = if auto { "Automatic top-up goes on as it is set." } else { "Top up again if you still need it." };
        let notice = Notice {
            kind: "wallet.top-up-not-taken",
            title: format!("A top-up of the {what} was not taken"),
            body: format!("The payment provider never received the {} top-up of {whose}, so nothing was taken from the card. {next}", say(row.amount, &row.currency)),
        };
        tell(&tx, of, ("wallet.topup.not-taken", "wallet.topups"), RoleAction::Create, Map::new(), notice).await?;
        Ok(true)
    })
    .await?;
    if closed { Ok(Err(Refused { code: NEVER_TAKEN.to_owned(), reason: NOTHING_TAKEN.to_owned() })) } else { Err(superseded().into()) }
}

enum Finder {
    Nothing,
    Platform(Arc<dyn PlatformPayments>, ChargeLookup),
    Client(Arc<dyn ClientCards>, ClientChargeLookup),
}

impl Finder {
    async fn find(&self) -> Option<Result<Option<FoundCharge>, ProviderError>> {
        match self {
            Self::Nothing => None,
            Self::Platform(pay, lookup) => pay.find(lookup).await,
            Self::Client(cards, lookup) => match cards.find(lookup).await {
                Err(ProviderError::Refusal(refusal)) if refusal.code == "lookup_unavailable" => None,
                found => Some(found),
            },
        }
    }
}

async fn look_up(deps: &Deps, row: &TopUpRow, finder: &Finder, why: &str) -> R<LookedUp> {
    let found: Option<Option<FoundCharge>> = match finder.find().await {
        None => None,
        Some(Ok(found)) => Some(found),
        Some(Err(_)) => return Err(outcome_unknown().into()),
    };
    match &found {
        Some(Some(FoundCharge::Succeeded { id, .. })) => return Ok(LookedUp::Taken(id.clone())),
        Some(Some(FoundCharge::Failed { reason, .. })) => return Ok(LookedUp::Failed(reason.clone())),
        Some(Some(other)) => keep_charge_ref(deps, row, other.id()).await?,
        Some(held) if never_taken(row, held, deps.now()) => return Ok(LookedUp::NeverTaken),
        Some(None) if row.charge_ref.is_none() && past_window(row, deps.now()) => return Err(outcome_unknown().into()),
        _ => {}
    }
    let seen = match found {
        None => "its provider cannot look it up",
        Some(None) if row.charge_ref.is_some() => "its provider no longer shows the charge it had",
        Some(None) => HOLDS_NONE,
        Some(Some(_)) => "its provider has it on its way",
    };
    if past_window(row, deps.now()) {
        alert_unknown(deps, row, why, seen).await?;
        return Err(in_progress(format!("{why}, and {seen}. Nothing more is charged for it: our team settles it with the payment provider."), 3_600).into());
    }
    Err(in_progress(format!("{why}, and {seen}. Nothing more is charged for it, and never anywhere else: it completes once its charge is found."), (ASK_AGAIN_MS as u64).div_ceil(1000)).into())
}

const PAST_WINDOW: &str = "This top-up's charge is past the payment provider's window for asking again under its key, so it is not asked again";

async fn keep_charge_ref(deps: &Deps, row: &TopUpRow, charge_ref: &str) -> R<()> {
    migrator(deps)?
        .execute(
            "update wallet.topup set charge_ref = $2 where id = $1 and state = 'charging' and payment_ref is null and attempt = $3",
            &[Param::from(row.id.as_str()), Param::from(charge_ref), Param::from(row.attempt)],
        )
        .await?;
    Ok(())
}

async fn not_yet_taken(deps: &Deps, row: &TopUpRow, charge_ref: &str) -> Fail {
    if let Err(error) = keep_charge_ref(deps, row, charge_ref).await {
        return error;
    }
    in_progress(
        "The payment provider has this top-up's charge still on its way, so nothing is added yet. Nothing more is charged for it: it is added once the provider says the payment went through.",
        (ASK_AGAIN_MS as u64).div_ceil(1000),
    )
    .into()
}

async fn held_under_key(finder: &Finder) -> R<Option<FoundCharge>> {
    match finder.find().await {
        None => Ok(None),
        Some(Ok(found)) => Ok(found),
        Some(Err(_)) => Err(outcome_unknown().into()),
    }
}

async fn mark_charged(deps: &Deps, row: &TopUpRow, payment_account: &str, payment_ref: &str) -> R<()> {
    let pool = migrator(deps)?;
    let kept = pool
        .execute(
            "update wallet.topup set payment_account = $3, payment_ref = $4 where id = $1 and attempt = $2 and state = 'charging' and (payment_ref is null or payment_ref = $4)",
            &[Param::from(row.id.as_str()), Param::from(row.attempt), Param::from(payment_account), Param::from(payment_ref)],
        )
        .await?;
    if kept > 0 {
        return Ok(());
    }
    let now = pool.first("select payment_ref, op_key, account_id, sub_account_id from wallet.topup where id = $1", &[Param::from(row.id.as_str())]).await?;
    if now.as_ref().and_then(|n| n.str("payment_ref")).as_deref() == Some(payment_ref) {
        return Ok(());
    }
    let detail = json!({
        "op": now.as_ref().map_or_else(|| row.id.clone(), |n| text_of(n, "op_key")),
        "attempt": row.attempt,
        "paymentRef": payment_ref,
        "paymentAccount": payment_account,
    });
    pool.execute(
        "insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at) values ($1, 'topup_try_superseded', $2, $3, $4, $5)",
        &[
            Param::from(uuidv7(deps.now())),
            Param::from(now.as_ref().and_then(|n| n.str("account_id"))),
            Param::from(now.as_ref().and_then(|n| n.str("sub_account_id"))),
            Param::from(detail.to_string()),
            at(deps.now()),
        ],
    )
    .await?;
    Err(in_progress(
        "This top-up was tried again since this charge was asked, so nothing is added for this answer here: its current try completes it, and our team settles this charge with the provider.",
        (ASK_AGAIN_MS as u64).div_ceil(1000),
    )
    .into())
}

async fn mark_declined(deps: &Deps, row: &TopUpRow) -> R<()> {
    migrator(deps)?
        .execute("update wallet.topup set state = 'declined' where id = $1 and state = 'charging' and attempt = $2", &[Param::from(row.id.as_str()), Param::from(row.attempt)])
        .await?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Refused {
    pub code: String,
    pub reason: String,
}

pub fn refusal_text(r: &Refused) -> String {
    if r.code == NEVER_TAKEN || r.reason.contains("nothing was charged") {
        return r.reason.clone();
    }
    let not_the_card = matches!(r.code.as_str(), NO_CARD | NO_PAYMENT_ACCOUNT | PAYMENT_ACCOUNT_GONE) || ProviderRefusal::new(r.code.as_str(), r.reason.as_str()).of_this_try();
    format!("{}{} Nothing was charged or posted.", if not_the_card { "" } else { "The card was declined: " }, r.reason)
}

pub enum Charged {
    Posted(TopUpRow),
    Refused(Refused),
}

type Tried = R<Result<TopUpRow, Refused>>;

async fn refuse(deps: &Deps, claimed: &TopUpRow, code: &str, reason: String) -> Tried {
    mark_declined(deps, claimed).await?;
    Ok(Err(Refused { code: code.to_owned(), reason }))
}

pub async fn charge_top_up(deps: &Deps, claimed: &TopUpRow, actor: &Actor, description: &str) -> R<Charged> {
    let mut row = claimed.clone();
    let w = deps.service()?;
    w.open_account(&row.account_id, None).await?;
    if unanswered(&row) {
        match charge_platform(deps, &row, description).await? {
            Err(refused) => return Ok(Charged::Refused(refused)),
            Ok(charged) => row = charged,
        }
    }
    if row.state == "charging" {
        w.top_up(&row.account_id, row.amount, &row.op_key, row.payment_ref.as_deref().unwrap_or(""), actor, Some(PLATFORM)).await?;
        row = issue_receipt(deps, &row.id, None).await?;
    }
    Ok(Charged::Posted(row))
}

fn asked(claimed: &TopUpRow, before: bool) -> Asked {
    if before || claimed.op_key.starts_with("auto:") { Asked::Before } else { Asked::Never }
}

async fn charge_platform(deps: &Deps, claimed: &TopUpRow, description: &str) -> Tried {
    let pay = deps.platform_payments();
    let account_id = claimed.account_id.clone();
    let op_key = ask_key_of(claimed);
    let provider = pay.provider().map(str::to_owned);
    let here = claimed.target_provider.is_none() || provider.is_none() || claimed.target_provider == provider;
    let finder = if here { Finder::Platform(pay.clone(), ChargeLookup { expected: expected_charge(claimed), idempotency_key: op_key, payment_id: claimed.charge_ref.clone() }) } else { Finder::Nothing };
    let stop = if past_window(claimed, deps.now()) {
        Some(PAST_WINDOW)
    } else if here {
        None
    } else {
        Some("Our own payment account is at another payment provider now than the one this top-up was first charged through, so it is not asked there again")
    };
    let payment_ref = if let Some(stop) = stop {
        match look_up(deps, claimed, &finder, stop).await? {
            LookedUp::Failed(reason) => return refuse(deps, claimed, "declined", reason).await,
            LookedUp::NeverTaken => return close_never_taken(deps, claimed).await,
            LookedUp::Taken(id) => id,
        }
    } else {
        let held = if claimed.target_payment_account.is_none() { None } else { held_under_key(&finder).await? };
        match &held {
            Some(FoundCharge::Failed { reason, .. }) => return refuse(deps, claimed, "declined", reason.clone()).await,
            Some(FoundCharge::Succeeded { id, .. }) => {
                mark_charged(deps, claimed, PLATFORM, id).await?;
                return Ok(Ok(TopUpRow { payment_account: Some(PLATFORM.to_owned()), payment_ref: Some(id.clone()), ..claimed.clone() }));
            }
            Some(other) => return Err(not_yet_taken(deps, claimed, other.id()).await),
            None => {}
        }
        let mut target = None;
        if claimed.target_payment_account.is_none() {
            let card = match pay.saved_card(&account_id).await {
                None => None,
                Some(Ok(card)) => Some(card),
                Some(Err(error)) => return Err(provider_fail(error)),
            };
            if card == Some(None) {
                return refuse(deps, claimed, NO_CARD, "There is no card on file: add one in billing, then try again.".to_owned()).await;
            }
            target = Some(Target { provider: provider.clone(), payment_account: PLATFORM.to_owned(), card: card.flatten() });
        }
        let row = take_try(deps, claimed, target.as_ref()).await?;
        if !unanswered(&row) {
            return Ok(Ok(row));
        }
        if row.target_provider.is_some() && provider.is_some() && row.target_provider != provider {
            return Err(superseded().into());
        }
        let charge = PlatformCharge {
            amount_micros: i64::try_from(row.amount + row.tax).unwrap_or(i64::MAX),
            currency: row.currency.clone(),
            customer: account_id.clone(),
            description: description.to_owned(),
            sub_account_id: None,
            idempotency_key: ask_key_of(&row),
            saved_token: row.target_card_token.clone(),
        };
        let answer = ask_provider(asked(claimed, claimed.target_payment_account.is_some()), Case { what: "top-up", provider: pay.provider().unwrap_or_default(), reference: &claimed.op_key }, || {
            let pay = pay.clone();
            let charge = charge.clone();
            async move { pay.charge(&charge).await }
        })
        .await;
        match answer {
            ProviderOutcome::Unknown => return Err(outcome_unknown().into()),
            ProviderOutcome::Declined(refusal) => {
                let reason = if refusal.code == NO_CARD { refusal.message.clone() } else { decline_reason(&refusal).unwrap_or_else(|| refusal.message.clone()) };
                return refuse(deps, claimed, &refusal.code, reason).await;
            }
            ProviderOutcome::Done(made) => {
                if made.status.as_deref() == Some("processing") {
                    return Err(not_yet_taken(deps, claimed, &made.id).await);
                }
                made.id
            }
        }
    };
    mark_charged(deps, claimed, PLATFORM, &payment_ref).await?;
    Ok(Ok(TopUpRow { payment_account: Some(PLATFORM.to_owned()), payment_ref: Some(payment_ref), ..claimed.clone() }))
}

pub async fn own_limit(deps: &Deps, account_id: &str) -> R<Limit> {
    let most = own_top_up_limit(deps, &migrator(deps)?, account_id, deps.now()).await?;
    Ok(Limit { most, what: "This Account's top-up limit in its first 30 days".to_owned(), currency: USD.to_owned() })
}

pub async fn client_top_up_limit(deps: &Deps, account_id: &str, sub_account_id: &str, currency: &str) -> R<Limit> {
    let cap = migrator(deps)?
        .first("select client_topups_per_day::text as per_day from wallet.cap where sub_account_id = $1 and account_id = $2", &[Param::from(sub_account_id), Param::from(account_id)])
        .await?;
    let per_day = cap.and_then(|row| row.str("per_day"));
    Ok(Limit {
        most: Some(per_day.map_or(deps.limits().client_top_up_daily, |p| p.parse().unwrap_or(0))),
        what: "The daily limit for client top-ups".to_owned(),
        currency: currency.to_owned(),
    })
}

const NO_ACCOUNT_WORDS: &str = "This Sub-account's Brand has no Payment account to take the top-up through yet.";

pub async fn charge_client_top_up(deps: &Deps, claimed: &TopUpRow, actor: &Actor, description: &str) -> R<Charged> {
    let mut row = claimed.clone();
    let Some(sub_account_id) = row.sub_account_id.clone() else { return Err(Fail::other("wallet: a client top-up names its Sub-account")) };
    let w = deps.service()?;
    w.open_account(&row.account_id, None).await?;
    if unanswered(&row) {
        match charge_client(deps, &row, &sub_account_id, description).await? {
            Err(refused) => return Ok(Charged::Refused(refused)),
            Ok(charged) => row = charged,
        }
    }
    if row.state == "charging" {
        w.client_top_up(&sub_account_id, Some(&row.account_id), row.amount, &row.op_key, row.payment_ref.as_deref().unwrap_or(""), actor).await?;
        let brand = migrator(deps)?.first("select brand_id from sub_accounts where id = $1", &[Param::from(sub_account_id.as_str())]).await?;
        let brand_id = brand.and_then(|b| b.str("brand_id"));
        row = issue_receipt(deps, &row.id, brand_id.as_deref()).await?;
    }
    Ok(Charged::Posted(row))
}

fn find_at(cards: Option<&Arc<dyn ClientCards>>, target: Option<&ClientCardTarget>, row: &TopUpRow) -> Finder {
    match (cards, target) {
        (Some(cards), Some(target)) => {
            Finder::Client(cards.clone(), ClientChargeLookup { expected: expected_charge(row), account_id: row.account_id.clone(), target: target.clone(), op_key: ask_key_of(row), payment_id: row.charge_ref.clone() })
        }
        _ => Finder::Nothing,
    }
}

async fn paid_with(deps: &Deps, claimed: &TopUpRow, payment_account: String, payment_ref: String) -> Tried {
    mark_charged(deps, claimed, &payment_account, &payment_ref).await?;
    Ok(Ok(TopUpRow { payment_account: Some(payment_account), payment_ref: Some(payment_ref), ..claimed.clone() }))
}

async fn taken_with(deps: &Deps, claimed: &TopUpRow, looked: LookedUp, target: Option<ClientCardTarget>) -> Tried {
    match looked {
        LookedUp::Failed(reason) => refuse(deps, claimed, "declined", reason).await,
        LookedUp::NeverTaken => close_never_taken(deps, claimed).await,
        LookedUp::Taken(id) => {
            let Some(target) = target else { return Err(Fail::other("wallet: a client top-up found charged has no target")) };
            paid_with(deps, claimed, target.payment_account_id, id).await
        }
    }
}

async fn charge_client(deps: &Deps, claimed: &TopUpRow, sub_account_id: &str, description: &str) -> Tried {
    let cards = deps.client_cards();
    let account_id = claimed.account_id.clone();
    let paid = |payment_account: String, payment_ref: String| paid_with(deps, claimed, payment_account, payment_ref);
    let taken = |looked: LookedUp, target: Option<ClientCardTarget>| taken_with(deps, claimed, looked, target);
    let before = client_target(claimed);
    let asked_before = before.is_some();
    if past_window(claimed, deps.now()) {
        if claimed.target_payment_account.is_none() {
            return close_never_taken(deps, claimed).await;
        }
        let finder = find_at(cards.as_ref(), before.as_ref(), claimed);
        return taken(look_up(deps, claimed, &finder, PAST_WINDOW).await?, before).await;
    }
    let mut chosen: Option<ClientCardTarget> = None;
    if before.is_none() {
        let Some(cards) = &cards else { return refuse(deps, claimed, NO_PAYMENT_ACCOUNT, NO_ACCOUNT_WORDS.to_owned()).await };
        let Some(card) = billing_card_ref(deps, &account_id, sub_account_id).await? else {
            let name = sub_name(&migrator(deps)?, sub_account_id).await?;
            return refuse(deps, claimed, NO_CARD, format!("{name} has no card on file to top up with: add a card (wallet.billing-card.set), then try again.")).await;
        };
        match cards.target(&ClientCardTargetAsk { account_id: account_id.clone(), sub_account_id: sub_account_id.to_owned(), card }).await {
            Ok(target) => chosen = Some(target),
            Err(ProviderError::Failed(error)) => return Err(Fail::Error(error)),
            Err(ProviderError::Refusal(refusal)) => {
                let reason = if refusal.code == NO_PAYMENT_ACCOUNT && refusal.message.is_empty() { NO_ACCOUNT_WORDS.to_owned() } else { refusal.message.clone() };
                return refuse(deps, claimed, &refusal.code, reason).await;
            }
        }
    }
    let Some(ask) = cards.clone() else {
        return taken(look_up(deps, claimed, &Finder::Nothing, "This top-up's Payment account cannot be reached here now, so it is not asked again").await?, before).await;
    };
    let held = if asked_before { held_under_key(&find_at(Some(&ask), before.as_ref(), claimed)).await? } else { None };
    match &held {
        Some(FoundCharge::Failed { reason, .. }) => return refuse(deps, claimed, "declined", reason.clone()).await,
        Some(FoundCharge::Succeeded { id, .. }) => {
            if let Some(before) = &before {
                return paid(before.payment_account_id.clone(), id.clone()).await;
            }
        }
        Some(other) => return Err(not_yet_taken(deps, claimed, other.id()).await),
        None => {}
    }
    let target = chosen.as_ref().map(|c| Target { provider: Some(c.provider.clone()), payment_account: c.payment_account_id.clone(), card: Some(c.card.token.clone()) });
    let row = take_try(deps, claimed, target.as_ref()).await?;
    if !unanswered(&row) {
        return Ok(Ok(row));
    }
    let Some(fixed) = client_target(&row) else { return Err(Fail::other("wallet: a client top-up kept no target")) };
    let charge = ClientCardCharge {
        account_id: account_id.clone(),
        sub_account_id: sub_account_id.to_owned(),
        card: fixed.card.clone(),
        amount: Amount { amount_micros: i64::try_from(row.amount + row.tax).unwrap_or(i64::MAX), currency: row.currency.clone() },
        description: description.to_owned(),
        op_key: ask_key_of(&row),
        target: Some(fixed.clone()),
    };
    let answer = ask_provider(asked(claimed, asked_before), Case { what: "client top-up", provider: &fixed.provider, reference: &claimed.op_key }, || {
        let ask = ask.clone();
        let charge = charge.clone();
        async move { ask.charge(&charge).await }
    })
    .await;
    match answer {
        ProviderOutcome::Unknown => Err(outcome_unknown().into()),
        ProviderOutcome::Declined(refusal) => {
            if refusal.code == PAYMENT_ACCOUNT_GONE {
                let why = refusal.message.strip_suffix('.').unwrap_or(&refusal.message).to_owned();
                let finder = find_at(Some(&ask), Some(&fixed), claimed);
                return taken(look_up(deps, &row, &finder, &why).await?, Some(fixed)).await;
            }
            if refusal.code == NO_PAYMENT_ACCOUNT {
                let reason = if refusal.message.is_empty() { NO_ACCOUNT_WORDS.to_owned() } else { refusal.message.clone() };
                return refuse(deps, claimed, &refusal.code, reason).await;
            }
            let reason = if refusal.code == NO_CARD { refusal.message.clone() } else { decline_reason(&refusal).unwrap_or_else(|| refusal.message.clone()) };
            refuse(deps, claimed, &refusal.code, reason).await
        }
        ProviderOutcome::Done(charged) => {
            if charged.status == Some(ClientChargeState::Processing) {
                return Err(not_yet_taken(deps, claimed, &charged.provider_payment_id).await);
            }
            paid(charged.payment_account_id, charged.provider_payment_id).await
        }
    }
}

async fn issue_receipt(deps: &Deps, id: &str, brand_id: Option<&str>) -> R<TopUpRow> {
    let now = deps.now();
    let pool = migrator(deps)?;
    let posted = with_tx(&pool, |tx: Tx| async move {
        let row = top_up_row(&tx.one(&format!("select {TOPUP_COLUMNS} from wallet.topup where id = $1 for update"), &[Param::from(id)]).await?);
        if row.state == "posted" {
            return Ok(row);
        }
        let receipt_id = derived_id(&["wallet-receipt", id]);
        tx.q(
            "insert into wallet.receipt (id, account_id, sub_account_id, kind, amount, tax, currency, topup_id, brand_id, issued_at)
       values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) on conflict (id) do nothing",
            &[
                Param::from(receipt_id.as_str()),
                Param::from(row.account_id.as_str()),
                Param::from(row.sub_account_id.clone()),
                Param::from(row.kind.as_str()),
                pm(row.amount),
                pm(row.tax),
                Param::from(row.currency.as_str()),
                Param::from(id),
                Param::from(brand_id.map(str::to_owned)),
                at(now),
            ],
        )
        .await?;
        let updated = tx
            .one(
                &format!("update wallet.topup set state = 'posted', receipt_id = $2, posted_at = $3, entry_owed = entry_tenant is not null where id = $1 returning {TOPUP_COLUMNS}"),
                &[Param::from(id), Param::from(receipt_id.as_str()), at(now)],
            )
            .await?;
        Ok(top_up_row(&updated))
    })
    .await?;
    apply_waiting(deps, posted.payment_ref.as_deref()).await?;
    Ok(posted)
}

fn receipt_out(r: &Row) -> Value {
    let currency = text_of(r, "currency");
    json!({
        "id": text_of(r, "id"),
        "kind": text_of(r, "kind"),
        "amount": money_text(&text_of(r, "amount"), &currency),
        "tax": money_text(&text_of(r, "tax"), &currency),
        "issuedAt": iso_of(r, "issued_at"),
        "topUpId": text_of(r, "topup_id"),
        "month": null,
        "brandId": r.str("brand_id"),
        "fileId": r.str("file_id"),
    })
}

const WALLET_WAITS: &str = "workflows.wallet-waits.retry";

async fn funded_waits(ctx: &Ctx) -> Result<(), Error> {
    ctx.tools().call(WALLET_WAITS, json!({})).await?;
    Ok(())
}

pub async fn ask_refund(deps: &Deps, w: &Wallet, r: &RefundRequest) -> R<String> {
    let pay = deps.platform_payments();
    let Some(key) = r.ask_key.clone().filter(|_| pay.has_method("refund")) else { return Ok("requested".into()) };
    let amount = i64::try_from(r.amount).unwrap_or(i64::MAX);
    let expected = PaymentMatch { customer: Some(r.account_id.clone()), amount_micros: amount, currency: USD.into() };
    let age = deps.now() - r.created_at;
    match pay.find_refund(&r.payment_ref, &key, &expected).await {
        Some(Ok(None)) if r.provider_refund_id.is_none() && age >= NOTHING_IS_FINAL_MS => return apply_refund_answer(w, r, false, None).await,
        None | Some(Ok(None)) => {}
        Some(Err(_)) => {
            w.refund_asked(&r.op_key).await?;
            return Ok("requested".into());
        }
        Some(Ok(Some(found))) => {
            w.refund_asked(&r.op_key).await?;
            if found.status == RefundState::Pending {
                w.refund_pending(&r.op_key, &found.id).await?;
                return Ok("requested".into());
            }
            return apply_refund_answer(w, r, found.status == RefundState::Succeeded, Some(found.id)).await;
        }
    }
    w.refund_asked(&r.op_key).await?;
    if r.provider_refund_id.is_some() || age >= IDEMPOTENCY_WINDOW_MS {
        return Ok("requested".into());
    }
    let answer = ask_provider(Asked::Before, Case { what: "top-up refund", provider: pay.provider().unwrap_or_default(), reference: &r.op_key }, || {
        let pay = pay.clone();
        let (charge_id, key) = (r.payment_ref.clone(), key.clone());
        async move { pay.refund(&charge_id, amount, &key).await.unwrap_or_else(|| Err(ProviderError::failed("refund is not available"))) }
    })
    .await;
    match answer {
        ProviderOutcome::Unknown => Ok("requested".into()),
        ProviderOutcome::Done(made) if made.status == Some(RefundState::Pending) => {
            w.refund_pending(&r.op_key, &made.id).await?;
            Ok("requested".into())
        }
        ProviderOutcome::Done(made) => apply_refund_answer(w, r, made.status != Some(RefundState::Failed), Some(made.id)).await,
        ProviderOutcome::Declined(_) => apply_refund_answer(w, r, false, None).await,
    }
}

async fn apply_refund_answer(w: &Wallet, r: &RefundRequest, paid: bool, provider_refund_id: Option<String>) -> R<String> {
    let answer = crate::disputes::RefundAnswer {
        account_id: r.account_id.clone(),
        amount: r.amount,
        op_id: format!("{}:{}", r.op_key, if paid { "paid" } else { "failed" }),
        payment_ref: r.payment_ref.clone(),
        paid,
        refund: Some(r.op_key.clone()),
        provider_refund_id,
    };
    match w.refund_result(&answer).await {
        Ok(_) | Err(Fail::Refusal(_)) => {}
        Err(error) => return Err(error),
    }
    Ok(w.refund_request(&r.op_key).await?.map_or_else(|| "requested".to_owned(), |x| x.state))
}

pub enum Checked {
    Posted(TopUpRow),
    Declined(String),
    Waiting(String),
}

const NOT_ASKED: &str = "Its charge has not been asked of the card yet: the Wallet asks it within a minute, and nothing is charged by checking on it.";
const CANNOT: &str = "Its charge cannot be looked up here now: our team settles it with the payment provider, and nothing more is charged for it.";

fn lookup_of(deps: &Deps, row: &TopUpRow) -> Result<(Finder, String), &'static str> {
    if row.kind == "topup" {
        if row.target_payment_account.is_none() {
            return Err(NOT_ASKED);
        }
        let pay = deps.platform_payments();
        let provider = pay.provider().map(str::to_owned);
        let here = row.target_provider.is_none() || provider.is_none() || row.target_provider == provider;
        if !here {
            return Err(CANNOT);
        }
        return Ok((Finder::Platform(pay, ChargeLookup { expected: expected_charge(row), idempotency_key: ask_key_of(row), payment_id: row.charge_ref.clone() }), PLATFORM.to_owned()));
    }
    let Some(target) = client_target(row) else { return Err(NOT_ASKED) };
    let Some(cards) = deps.client_cards() else { return Err(CANNOT) };
    let payment_account = target.payment_account_id.clone();
    Ok((Finder::Client(cards, ClientChargeLookup { expected: expected_charge(row), account_id: row.account_id.clone(), target, op_key: ask_key_of(row), payment_id: row.charge_ref.clone() }), payment_account))
}

pub async fn check_top_up(deps: &Deps, claimed: &TopUpRow, actor: &Actor) -> R<Checked> {
    let mut row = claimed.clone();
    if row.state == "declined" {
        return Ok(Checked::Declined("This top-up did not go through, so nothing was charged or added.".into()));
    }
    if row.state == "charging" && row.payment_ref.is_none() {
        let (finder, payment_account) = match lookup_of(deps, &row) {
            Ok(found) => found,
            Err(why) => return Ok(Checked::Waiting(why.into())),
        };
        let found = match finder.find().await {
            None => return Ok(Checked::Waiting(CANNOT.into())),
            Some(Err(_)) => return Ok(Checked::Waiting("The payment provider gave no answer to the lookup: check again in a minute. Nothing more is charged for it.".into())),
            Some(Ok(found)) => found,
        };
        match &found {
            Some(FoundCharge::Failed { reason, .. }) => {
                mark_declined(deps, &row).await?;
                let why = format!("The card was declined: {reason} Nothing was charged or added.");
                return Ok(Checked::Declined(why));
            }
            Some(FoundCharge::Succeeded { id, .. }) => {
                mark_charged(deps, &row, &payment_account, id).await?;
                row = TopUpRow { payment_account: Some(payment_account), payment_ref: Some(id.clone()), ..row };
            }
            held if never_taken(&row, held, deps.now()) => {
                close_never_taken(deps, &row).await?.ok();
                return Ok(Checked::Declined(NOTHING_TAKEN.into()));
            }
            other => {
                if let Some(f) = other {
                    keep_charge_ref(deps, &row, f.id()).await?;
                }
                let seen = if other.is_none() { "the payment provider holds no charge under its key yet" } else { "the payment provider has its charge still on its way" };
                return Ok(Checked::Waiting(format!("It is still waiting: {seen}. Nothing more is charged for it; it is added once the charge is found taken.")));
            }
        }
    }
    if row.state == "charging" {
        let posted = if row.kind == "topup" { charge_top_up(deps, &row, actor, "Wallet top-up").await? } else { charge_client_top_up(deps, &row, actor, "Sub-account Wallet top-up").await? };
        match posted {
            Charged::Refused(refused) => return Ok(Checked::Declined(refusal_text(&refused))),
            Charged::Posted(posted) => row = posted,
        }
    }
    Ok(Checked::Posted(row))
}

async fn by_hand_top_up(deps: &Deps, account_id: &str, id: &str, kind: &str) -> R<Option<TopUpRow>> {
    let r = migrator(deps)?
        .first(
            &format!("select {TOPUP_COLUMNS} from wallet.topup where id = $1 and account_id = $2 and kind = $3 and op_key not like 'auto:%'"),
            &[Param::from(id), Param::from(account_id), Param::from(kind)],
        )
        .await?;
    Ok(r.as_ref().map(top_up_row))
}

fn checked_top_up() -> z::Schema {
    z::object([
        ("id", id()),
        ("state", z::enumeration(&["waiting", "posted", "declined"])),
        ("amount", money_shape()),
        ("why", z::string().nullable().describe("Why it still waits, or was declined; null once posted.")),
    ])
}

async fn answer_check(deps: &Deps, ctx: &Ctx, row: &TopUpRow) -> Result<Value, Error> {
    let checked = check_top_up(deps, row, &principal_of(ctx)).await?;
    let (state, why) = match &checked {
        Checked::Posted(posted) => {
            log_top_up(deps, ctx, posted).await?;
            if ctx.activity.recorded() {
                funded_waits(ctx).await?;
            }
            ("posted", Value::Null)
        }
        Checked::Declined(why) => ("declined", json!(why)),
        Checked::Waiting(why) => ("waiting", json!(why)),
    };
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    Ok(json!({ "id": row.id, "state": state, "amount": money(row.amount, &row.currency), "why": why }))
}

fn tool_fail(fail: Fail) -> Error {
    fail.into()
}

fn top_up_tenant(ctx: &Ctx) -> Value {
    let mut tenant = entry_tenant(ctx);
    tenant["operationId"] = json!(ctx.operation_id);
    tenant
}

fn tax_on(deps: &Deps, amount: M) -> M {
    amount * M::from(deps.limits().top_up_tax_bps) / 10_000 / 10_000 * 10_000
}

fn charge_shown(card: &Value, amount: M, tax: M, currency: &str) -> Value {
    let named = card["last4"].as_str().map(|last4| {
        let mut brand = card["brand"].as_str().filter(|brand| !brand.is_empty()).unwrap_or("card").chars();
        format!("{}{} ending {last4}", brand.next().map(|first| first.to_uppercase().to_string()).unwrap_or_default(), brand.as_str())
    });
    json!({ "card": named, "tax": (tax > 0).then(|| money(tax, currency)), "total": money(amount + tax, currency) })
}

async fn topups_create_preview(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    check_amount(&input["amount"], USD)?;
    let amount = micros_of(&input["amount"]);
    let billing = ctx.tools().call("billing.get", json!({})).await?.into_result()?;
    Ok(charge_shown(&billing["card"], amount, tax_on(&deps, amount), USD))
}

async fn client_topups_create_preview(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sub = input["subAccountId"].as_str().unwrap_or_default().to_owned();
    live_sub_in_reach(&ctx, &sub).await?;
    let card = billing_card_row(db_of(&ctx)?, &ctx.tenant.account_id, &sub).await?.map_or(Value::Null, |row| billing_card_out(&sub, &row)["card"].clone());
    Ok(charge_shown(&card, micros_of(&input["amount"]), 0, input["amount"]["currency"].as_str().unwrap_or_default()))
}

async fn topups_create(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    ensure_platform_connection(&deps, &ctx).await?;
    let account_id = ctx.tenant.account_id.clone();
    check_amount(&input["amount"], USD)?;
    let amount = micros_of(&input["amount"]);
    let tax = tax_on(&deps, amount);
    let op_key = format!("topup:{account_id}:{}", ctx.operation_id.as_deref().map_or_else(new_id, |id| operation_token(&ctx.tenant, id)));
    ctx.services
        .costs(CostEstimate { amount_micros: i64::try_from(amount + tax).unwrap_or(i64::MAX), currency: USD.into(), description: "A Wallet top-up charged to the card on file".into() })
        .await?;
    let w = deps.service()?;
    w.open_account(&account_id, None).await?;
    madops_base::outside::my_turn().await;
    let claimed = claim(
        &deps,
        &ClaimInput {
            op_key,
            account_id: account_id.clone(),
            sub_account_id: None,
            kind: "topup",
            amount,
            tax,
            currency: USD.into(),
            liability: "ours",
            actor: principal_of(&ctx),
            entry_tenant: Some(top_up_tenant(&ctx)),
            by_hand: true,
            another: input["another"] == json!(true),
        },
        &own_limit(&deps, &account_id).await?,
    )
    .await?;
    let row = match charge_top_up(&deps, &claimed, &principal_of(&ctx), "Wallet top-up").await? {
        Charged::Refused(refused) => return Err(invalid("amount", &refusal_text(&refused)).into()),
        Charged::Posted(row) => row,
    };
    log_top_up(&deps, &ctx, &row).await?;
    funded_waits(&ctx).await?;
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    let reach_ids = reach(&ctx).await?;
    Ok(json!({ "topUp": top_up_out(&row), "wallet": account_wallet(&deps, db_of(&ctx)?, &account_id, &reach_ids).await? }))
}

async fn client_topups_create(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sub = input["subAccountId"].as_str().unwrap_or_default().to_owned();
    live_sub_in_reach(&ctx, &sub).await?;
    let account_id = ctx.tenant.account_id.clone();
    deps.service()?.ensure_rebilled_wallet(&account_id, &sub, false).await?;
    let pool = migrator(&deps)?;
    let wallet = sub_wallet(&pool, &account_id, &sub).await?;
    let currency = match rebilling_currency(&pool, &account_id).await? {
        Some(c) => Some(c),
        None => wallet.as_ref().map(|w| w.currency.clone()),
    };
    let (Some(wallet), Some(_)) = (wallet, currency) else {
        let name = sub_name(&pool, &sub).await?;
        return Err(invalid("subAccountId", &format!("{name} has no Sub-account Wallet to top up: the Account does not rebill {name}.")).into());
    };
    check_amount(&input["amount"], &wallet.currency)?;
    let amount = micros_of(&input["amount"]);
    let operation = ctx.operation_id.as_deref().map_or_else(new_id, |id| operation_token(&ctx.tenant, id));
    let op_key = format!("client-topup:{account_id}:{sub}:{operation}");
    ctx.services.costs(CostEstimate { amount_micros: i64::try_from(amount).unwrap_or(i64::MAX), currency: wallet.currency.clone(), description: "A Sub-account Wallet top-up".into() }).await?;
    let limit = client_top_up_limit(&deps, &account_id, &sub, &wallet.currency).await?;
    madops_base::outside::my_turn().await;
    let claimed = claim(
        &deps,
        &ClaimInput {
            op_key,
            account_id: account_id.clone(),
            sub_account_id: Some(sub.clone()),
            kind: "client-topup",
            amount,
            tax: 0,
            currency: wallet.currency.clone(),
            liability: "account",
            actor: principal_of(&ctx),
            entry_tenant: Some(top_up_tenant(&ctx)),
            by_hand: true,
            another: input["another"] == json!(true),
        },
        &limit,
    )
    .await?;
    let charged = match charge_client_top_up(&deps, &claimed, &principal_of(&ctx), "Sub-account Wallet top-up").await {
        Ok(charged) => charged,
        Err(Fail::Refusal(refusal)) => return Err(invalid("subAccountId", &refusal.message).into()),
        Err(error) => return Err(tool_fail(error)),
    };
    let row = match charged {
        Charged::Refused(r) => {
            let error = if r.code == NO_PAYMENT_ACCOUNT { invalid("subAccountId", &r.reason) } else { invalid("amount", &refusal_text(&r)) };
            return Err(error.into());
        }
        Charged::Posted(row) => row,
    };
    log_top_up(&deps, &ctx, &row).await?;
    funded_waits(&ctx).await?;
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    let receipt = pool
        .first(
            "select id, kind, amount::text, tax::text, currency, topup_id, brand_id, file_id, issued_at from wallet.receipt
          where topup_id = $1 and account_id = $2 and sub_account_id = $3",
            &[Param::from(row.id.as_str()), Param::from(account_id.as_str()), Param::from(row.sub_account_id.clone())],
        )
        .await?;
    let Some(receipt) = receipt else { return Err(Error::other("wallet: a posted client top-up has no receipt")) };
    let Some(after) = sub_wallet(&pool, &account_id, &sub).await? else { return Err(not_found().into()) };
    Ok(json!({ "topUp": top_up_out(&row), "subAccountWallet": Value::Object(sub_wallet_out(&after)), "receipt": receipt_out(&receipt) }))
}

async fn topups_check(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(row) = by_hand_top_up(&deps, &ctx.tenant.account_id, input["id"].as_str().unwrap_or_default(), "topup").await? else { return Err(not_found().into()) };
    answer_check(&deps, &ctx, &row).await
}

async fn client_topups_check(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = by_hand_top_up(&deps, &ctx.tenant.account_id, input["id"].as_str().unwrap_or_default(), "client-topup").await?;
    let Some((row, sub)) = found.and_then(|r| r.sub_account_id.clone().map(|s| (r, s))) else { return Err(not_found().into()) };
    sub_in_reach(&ctx, &sub).await?;
    let live = db_of(&ctx)?.query("SELECT tenancy.sub_account_live($1, $2) AS live", &[Param::from(ctx.tenant.account_id.as_str()), Param::from(sub.as_str())]).await?;
    if live.first().and_then(|r| r.bool("live")) != Some(true) {
        return Err(invalid("id", "That top-up's Sub-account is in the trash: nothing of its Wallet is changed until it is restored.").into());
    }
    answer_check(&deps, &ctx, &row).await
}

async fn billing_card_set(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sub = input["subAccountId"].as_str().unwrap_or_default().to_owned();
    let token = input["token"].as_str().unwrap_or_default().to_owned();
    live_sub_in_reach(&ctx, &sub).await?;
    let account_id = ctx.tenant.account_id.clone();
    let no_account = "This Sub-account's Brand has no Payment account to save a card with yet.";
    let Some(cards) = deps.client_cards() else { return Err(invalid("subAccountId", no_account).into()) };
    let saved = match cards.save(&ClientCardSave { account_id: account_id.clone(), sub_account_id: sub.clone(), token }).await {
        Ok(saved) => saved,
        Err(ProviderError::Failed(error)) => return Err(error),
        Err(ProviderError::Refusal(refusal)) => {
            if refusal.code == "no_payment_account" {
                return Err(invalid("subAccountId", &refusal.message).into());
            }
            return Err(invalid("token", &format!("The provider refused the card: {}", refusal.message)).into());
        }
    };
    let db = db_of(&ctx)?;
    let saved = match saved {
        ClientCardSaved::Check { check } => {
            let mut out = match billing_card_row(db, &account_id, &sub).await? {
                Some(now) => billing_card_out(&sub, &now),
                None => {
                    let mut empty = Map::new();
                    empty.insert("subAccountId".into(), json!(sub));
                    empty.insert("paymentAccountId".into(), Value::Null);
                    empty.insert("card".into(), Value::Null);
                    empty
                }
            };
            out.insert("check".into(), json!({ "url": check.url }));
            return Ok(kept(&ctx, Value::Object(out)));
        }
        ClientCardSaved::Saved(saved) => saved,
    };
    if saved.card.payment_account_id.is_none() {
        return Err(invalid("subAccountId", no_account).into());
    }
    keep_saved_card(&deps, &account_id, &sub, &saved).await?;
    let before = billing_card_row(db, &account_id, &sub).await?;
    let version = match db.query("select wallet.billing_card_set($1)::text as v", &[Param::from(sub.as_str())]).await {
        Ok(r) => r.first().and_then(|row| row.str("v")).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0),
        Err(error) => {
            migrator(&deps)?.execute("delete from wallet.saved_card where sub_account_id = $1 and account_id = $2", &[Param::from(sub.as_str()), Param::from(account_id.as_str())]).await?;
            let error = Error::from(error);
            match error.pg_code() {
                Some("42501") => return Err(forbidden("Only the Sub-account's Owners and Admins, or Account staff who manage billing settings, set its card.").into()),
                Some("P0002") => return Err(invalid("token", "The card was saved at another Payment account than the one this Sub-account's Brand sells through now: add the card again.").into()),
                _ => return Err(error),
            }
        }
    };
    let Some(after) = billing_card_row(db, &account_id, &sub).await? else { return Err(not_found().into()) };
    let out = billing_card_out(&sub, &after);
    if before.as_ref().is_some_and(|b| b.version == version) {
        return Ok(kept(&ctx, Value::Object(out)));
    }
    let mut line = ChangeLine::new(
        BILLING_CARD_KIND,
        derived_id(&["wallet-billing-card", &sub]),
        before.as_ref().map(|b| billing_card_out(&sub, b)),
        Some(out.clone()),
        before.as_ref().map(|b| b.version),
        version,
    );
    line.sub_account = Place::SubAccount(sub.clone());
    ctx.activity.change(line);
    Ok(Value::Object(out))
}

async fn billing_card_get(_deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sub = input["subAccountId"].as_str().unwrap_or_default().to_owned();
    sub_in_reach(&ctx, &sub).await?;
    Ok(match billing_card_row(db_of(&ctx)?, &ctx.tenant.account_id, &sub).await? {
        Some(row) => Value::Object(billing_card_out(&sub, &row)),
        None => json!({ "subAccountId": sub, "paymentAccountId": null, "card": null }),
    })
}

fn month_end(month: &str) -> i64 {
    let mut parts = month.split('-').map(|p| p.parse::<i64>().unwrap_or(0));
    let y = parts.next().unwrap_or(1970);
    let m = parts.next().unwrap_or(1);
    let (y, m) = if m >= 12 { (y + (m / 12), m % 12 + 1) } else { (y, m + 1) };
    parse_instant_ms(&format!("{y:04}-{m:02}-01T00:00:00Z")).unwrap_or(0)
}

async fn receipts_list(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let account_id = ctx.tenant.account_id.clone();
    let scope = ctx.tenant.sub_account_id.clone();
    let subs = match &scope {
        None => reach(&ctx).await?,
        Some(s) => vec![s.clone()],
    };
    let kind = input.get("kind").and_then(Value::as_str).map(str::to_owned);
    let month = input.get("month").and_then(Value::as_str).map(str::to_owned);
    let pool = migrator(&deps)?;
    let mut items: Vec<Value> = Vec::new();
    if kind.as_deref() != Some("statement") {
        let r = pool
            .query(
                "select id, kind, amount::text, tax::text, currency, topup_id, brand_id, file_id, issued_at from wallet.receipt
            where account_id = $1 and (($2::boolean and sub_account_id is null) or sub_account_id = any($3::uuid[]))
              and ($4::text is null or kind = $4) and ($5::text is null or to_char(issued_at at time zone 'UTC', 'YYYY-MM') = $5)",
                &[Param::from(account_id.as_str()), Param::from(scope.is_none()), Param::array(&subs), Param::from(kind.clone()), Param::from(month.clone())],
            )
            .await?;
        items.extend(r.iter().map(receipt_out));
    }
    if kind.is_none() || kind.as_deref() == Some("statement") {
        let ledger_filter = if scope.is_none() { "l.ledger = 'USD'" } else { "l.ledger <> 'USD' and l.sub_account_id = $3" };
        let sql = format!(
            "select to_char(l.applied_at at time zone 'UTC', 'YYYY-MM') as month, l.ledger, sum(case when l.kind = 'credit' then -l.amount else l.amount end)::text as total
             from wallet.line l
            where l.account_id = $1 and l.kind in ('settle', 'charge', 'credit') and l.sub_account_id = any($2::uuid[]) and {ledger_filter}
            group by 1, 2"
        );
        let charged = match &scope {
            None => spend_reach(&ctx, &pool).await?,
            Some(s) => vec![s.clone()],
        };
        let mut params = vec![Param::from(account_id.as_str()), Param::array(&charged)];
        if let Some(s) = &scope {
            params.push(Param::from(s.as_str()));
        }
        let r = pool.query(&sql, &params).await?;
        let now = deps.now();
        let current = utc_month(now);
        let mut by_month: IndexMap<String, (M, String)> = IndexMap::new();
        for x in &r {
            let ledger = text_of(x, "ledger");
            let currency = if ledger == USD { USD.to_owned() } else { ledger.rfind('-').map_or(ledger.clone(), |i| ledger[i + 1..].to_owned()) };
            let entry = by_month.entry(text_of(x, "month")).or_insert((0, currency.clone()));
            entry.0 += m_of(x, "total");
            entry.1 = currency;
        }
        if !by_month.contains_key(&current)
            && let Some(s) = &scope
        {
            deps.service()?.ensure_rebilled_wallet(&account_id, s, false).await?;
        }
        let topped_up = pool
            .query(
                "select distinct to_char(issued_at at time zone 'UTC', 'YYYY-MM') as month from wallet.receipt
            where account_id = $1 and (($2::boolean and sub_account_id is null) or sub_account_id = $3::uuid)",
                &[Param::from(account_id.as_str()), Param::from(scope.is_none()), Param::from(scope.clone())],
            )
            .await?;
        let quiet: Vec<String> = topped_up.iter().map(|r| text_of(r, "month")).filter(|m| !by_month.contains_key(m)).collect();
        if !quiet.is_empty() {
            let own = match &scope {
                None => None,
                Some(s) => sub_wallet(&pool, &account_id, s).await?,
            };
            if scope.is_none() || own.is_some() {
                let currency = if scope.is_none() { USD.to_owned() } else { own.as_ref().map_or_else(|| USD.to_owned(), |o| o.currency.clone()) };
                for m in quiet {
                    by_month.insert(m, (0, currency.clone()));
                }
            }
        }
        for (m, (total, currency)) in &by_month {
            if month.as_ref().is_some_and(|wanted| wanted != m) {
                continue;
            }
            let issued = if *m == current { now } else { month_end(m) };
            items.push(json!({
                "id": derived_id(&["wallet-statement", &account_id, scope.as_deref().unwrap_or("account"), m]),
                "kind": "statement",
                "amount": money(*total, currency),
                "tax": money(0, currency),
                "issuedAt": iso_ms(issued),
                "topUpId": null,
                "month": m,
                "brandId": null,
                "fileId": null,
            }));
        }
    }
    let key_of = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_owned();
    items.sort_by(|a, b| key_of(b, "issuedAt").cmp(&key_of(a, "issuedAt")).then_with(|| key_of(b, "id").cmp(&key_of(a, "id"))));
    let key = input_key("wallet.receipts.list", &input);
    let from = match input.get("cursor").and_then(Value::as_str) {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let start = usize::try_from(from).unwrap_or(0).min(items.len());
    let end = usize::try_from(from + limit).unwrap_or(usize::MAX).min(items.len());
    let slice = items[start..end].to_vec();
    let cursor = if usize::try_from(from + limit).unwrap_or(usize::MAX) < items.len() { json!(write_cursor(from + limit, &key)) } else { Value::Null };
    Ok(json!({ "receipts": slice, "cursor": cursor }))
}

async fn refunds_request(_deps: Arc<Deps>, _input: Value, _ctx: Ctx) -> Result<Value, Error> {
    Err(ToolError::forbidden("Top-ups are final: Wallet money is not refunded, and nothing was changed.").with_next("Keep the balance for later usage; a refund the law requires is made by our staff.").into())
}

async fn transfers_create(_deps: Arc<Deps>, _input: Value, _ctx: Ctx) -> Result<Value, Error> {
    Err(ToolError::forbidden("Wallet money never moves between Accounts, in any ledger; nothing was moved.").with_next("The other Account tops up its own Wallet (wallet.topups.create).").into())
}

async fn refunds_legal(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_operator(&ctx, "make a refund, and only where the law requires it,")?;
    let account_id = input["accountId"].as_str().unwrap_or_default().to_owned();
    if account_id != ctx.tenant.account_id {
        return Err(not_found().into());
    }
    check_amount(&input["amount"], USD)?;
    let payment_id = input["paymentId"].as_str().unwrap_or_default().to_owned();
    let legal_reason_in = input["legalReason"].as_str().unwrap_or_default().to_owned();
    let op_id = format!("refund-legal:{}", ctx.operation_id.as_deref().map_or_else(new_id, |id| operation_token(&ctx.tenant, id)));
    let w = deps.service()?;
    let tenant = entry_tenant(&ctx);
    madops_base::outside::my_turn().await;
    match w.refund_legal(&account_id, micros_of(&input["amount"]), &op_id, &payment_id, &principal_of(&ctx), &legal_reason_in, Some(&op_id), Some(&tenant)).await {
        Ok(_) => {}
        Err(Fail::Refusal(refusal)) => {
            if refusal.code == "refund_too_large" {
                let most = refusal.detail.iter().find(|(k, _)| k == "max").map_or(0, |(_, v)| v.parse::<M>().unwrap_or(0));
                return Err(invalid("amount", &format!("More than may be refunded: at most {}.", say(most, USD))).into());
            }
            if refusal.code == "legal_reason_required" {
                return Err(invalid("legalReason", &refusal.message).into());
            }
            return Err(invalid("paymentId", &refusal.message).into());
        }
        Err(error) => return Err(error.into()),
    }
    let set = w.refund_set_aside(&op_id).await?;
    let amount = set.as_ref().map_or_else(|| micros_of(&input["amount"]), |s| s.0);
    let payment_ref = set.as_ref().and_then(|s| s.1.clone()).unwrap_or(payment_id);
    let legal_reason = set.as_ref().and_then(|s| s.2.clone()).unwrap_or(legal_reason_in);
    let request = w.refund_request(&op_id).await?;
    let status = match &request {
        Some(r) if r.state == "requested" => ask_refund(&deps, &w, r).await?,
        Some(r) => r.state.clone(),
        None => "requested".to_owned(),
    };
    let entry_id = refund_entry_id(&op_id);
    if entry_logged(&deps, &account_id, &entry_id).await? {
        ctx.activity.keep();
    } else {
        ctx.activity.standing(refund_line(&op_id, amount, &payment_ref, &legal_reason, &status), &entry_id, vec![])?;
    }
    let remainder = w.refundable_left(&account_id, &payment_ref).await?;
    Ok(json!({
        "id": derived_id(&["wallet-refund", &op_id]),
        "amount": money(amount, USD),
        "paymentId": payment_ref,
        "legalReason": legal_reason,
        "remainder": money(remainder, USD),
        "status": status,
    }))
}

const PROMO_GRANT_MAX: M = 5_000_000_000;

async fn promotional_grant(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    check_amount(&input["amount"], USD)?;
    let amount = micros_of(&input["amount"]);
    if amount > PROMO_GRANT_MAX {
        return Err(invalid("amount", &format!("One grant gives at most {}.", say(PROMO_GRANT_MAX, USD))).into());
    }
    let Some(operation_id) = ctx.operation_id.clone().filter(|o| !o.is_empty()) else {
        return Err(ToolError::new(ErrorCode::InvalidInput, "Giving promotional credit needs an operation_id, so a retry gives it once: send the same operation_id again when you try again.").into());
    };
    let reason = input["reason"].as_str().unwrap_or_default().to_owned();
    let op_id = format!("promo-grant:{}", operation_token(&ctx.tenant, &operation_id));
    let w = deps.service()?;
    let live = w
        .pool
        .first("select id::text as id from accounts where id::text = lower($1) and closed_at is null and purged_at is null", &[Param::from(input["accountId"].as_str().unwrap_or_default())])
        .await?;
    let Some(account_id) = live.map(|r| text_of(&r, "id")) else {
        return Err(invalid("accountId", "No open Account has this id; accounts.list names each.").into());
    };
    let actor = principal_of(&ctx);
    let made = match w.promo_grant(&account_id, amount, &op_id, &actor, Some(&reason)).await {
        Ok(made) => made,
        Err(Fail::Refusal(refusal)) if refusal.code == "not_found" => {
            w.open_account(&account_id, None).await?;
            match w.promo_grant(&account_id, amount, &op_id, &actor, Some(&reason)).await {
                Ok(made) => made,
                Err(error) => return Err(error.into()),
            }
        }
        Err(error) => return Err(error.into()),
    };
    let (unspent, _) = w.promotional(&account_id).await?;
    let out = json!({ "accountId": account_id, "granted": money(amount, USD), "promotional": { "unspent": money(unspent.max(0), USD) } });
    if !made {
        return Ok(kept(&ctx, out));
    }
    let after = json!({ "accountId": account_id, "amount": money(amount, USD), "reason": reason });
    ctx.activity.change(ChangeLine::new("wallet-promo-grant", derived_id(&["wallet-promo-grant", &op_id]), None, after.as_object().cloned(), None, 1));
    Ok(out)
}

async fn promotional_write_off(deps: Arc<Deps>, _input: Value, ctx: Ctx) -> Result<Value, Error> {
    let amount = deps.service()?.promo_write_off(&ctx.tenant.account_id, &ctx.operation_id.as_deref().map_or_else(new_id, |id| operation_token(&ctx.tenant, id))).await?;
    if amount == 0 {
        return Ok(kept(&ctx, json!({ "writtenOff": money(0, USD) })));
    }
    let after = json!({ "writtenOff": money(amount, USD) });
    ctx.activity.change(ChangeLine::new("wallet-promo-writeoff", derived_id(&["wallet-promo-writeoff", &ctx.tenant.account_id]), None, after.as_object().cloned(), None, 1));
    Ok(json!({ "writtenOff": money(amount, USD) }))
}

async fn slices_close(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let account_id = ctx.tenant.account_id.clone();
    let pool = migrator(&deps)?;
    let gone = pool
        .query(
            "SELECT s.id::text AS id FROM sub_accounts s
          WHERE s.account_id = $1 AND s.deleted_at IS NOT NULL AND s.deleted_at <= now() - make_interval(days => $2) AND s.purged_at IS NULL
            AND EXISTS (SELECT 1 FROM wallet.balance_row b WHERE b.account_id = s.account_id AND b.sub_account_id = s.id)
          ORDER BY s.deleted_at, s.id",
            &[Param::from(account_id.as_str()), Param::from(input["inTrashDays"].as_i64().unwrap_or(0))],
        )
        .await?;
    if gone.is_empty() {
        return Ok(kept(&ctx, json!({ "closed": [] })));
    }
    let ids: Vec<String> = gone.iter().map(|g| text_of(g, "id")).collect();
    pool.execute(
        "update wallet.balance_row b set purged_name = s.name from sub_accounts s
          where b.account_id = $1 and b.kind = 'sub_wallet' and b.sub_account_id = any($2::uuid[]) and s.account_id = b.account_id and s.id = b.sub_account_id and b.purged_name is distinct from s.name",
        &[Param::from(account_id.as_str()), Param::array(&ids)],
    )
    .await?;
    let mut closed = Vec::new();
    for id in &ids {
        let (returned, left) = deps.service()?.close_slice(&account_id, id).await?;
        if returned == 0 && left == 0 {
            continue;
        }
        closed.push((id.clone(), money(returned, USD), money(left, USD)));
    }
    let out: Vec<Value> = closed.iter().map(|(id, returned, left)| json!({ "subAccountId": id, "returned": returned, "left": left })).collect();
    if closed.is_empty() {
        return Ok(kept(&ctx, json!({ "closed": out })));
    }
    for (id, returned, left) in &closed {
        let after = json!({ "returned": returned, "left": left });
        ctx.activity.change(ChangeLine::new("wallet-slice-close", derived_id(&["wallet-slice-close", id]), None, after.as_object().cloned(), None, 1));
    }
    Ok(json!({ "closed": out }))
}

fn estimate(description: &'static str) -> Spends {
    Spends {
        estimate: Arc::new(move |input: &Value, _| CostEstimate {
            amount_micros: i64::try_from(micros_of(&input["amount"]).max(0)).unwrap_or(i64::MAX),
            currency: input["amount"]["currency"].as_str().unwrap_or_default().to_owned(),
            description: description.to_owned(),
        }),
        reserve: None,
        when_refused: None,
        named: None,
    }
}

const TOPUP_TABLES: [&str; 4] = ["wallet.topup", "wallet.receipt", "wallet.transfer", "wallet.balance_row"];

fn charge_shape() -> z::Schema {
    z::object([("card", z::string().nullable()), ("tax", money_shape().nullable()), ("total", money_shape())])
}

fn card_shape() -> z::Schema {
    z::object([("brand", z::string()), ("last4", z::string()), ("expMonth", z::number().int()), ("expYear", z::number().int())])
}

pub fn top_up_tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let stands = || Some((TOPUP_KIND, TOPUP_TABLES.to_vec()));
    let read = || UndoRule::none("A read changes nothing.");
    vec![
        Tool {
            name: "wallet.topups.create",
            title: "Top up the Wallet",
            description: "Tops up the Account Wallet from the Account's card on file, through our own payment account, in US dollars and whole cents. Top-ups are final. Pass an operation_id and reuse it on retry, so a lost reply never charges twice. While a top-up by hand still waits for the card's answer (wallet.get's topUpsWaiting), a new top-up is refused: check on the waiting one with wallet.topups.check, which never charges, or pass another: true for a second top-up on purpose.",
            input: z::object([("amount", money_shape()), ("another", z::boolean().optional().describe(ANOTHER))]),
            output: z::object([("topUp", top_up()), ("wallet", account_wallet_view())]),
            scope: ToolScope::Account,
            from_sub_account: Some("Only the Account's Owners and Admins top up the Account Wallet, from Account scope; a client tops up its Sub-account Wallet with wallet.client-topups.create."),
            tables: TOPUP_TABLES.to_vec(),
            stands: stands(),
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Top-ups are final: Wallet money is never refunded."),
            spends: Some(estimate("A Wallet top-up charged to the card on file")),
            principals: PRINCIPALS.to_vec(),
            permission: Permission { module: "billing", action: RoleAction::Create },
            includes: vec![WALLET_WAITS],
            copy: not_copied(),
            examples: vec![json!({ "amount": { "amountMicros": 50_000_000, "currency": "USD" } })],
            handler: tool_handler(deps, topups_create),
            ..Tool::default()
        },
        Tool {
            name: "wallet.topups.create.preview",
            title: "What topping up the Wallet would charge",
            description: "The card wallet.topups.create would charge, the tax and the total, before anyone confirms. Nothing is charged.",
            input: z::object([("amount", json_param(money_shape())), ("another", z::query_boolean().optional())]),
            output: charge_shape(),
            scope: ToolScope::Account,
            action_class: ActionClass::Read,
            undo: read(),
            principals: PRINCIPALS.to_vec(),
            permission: Permission { module: "billing", action: RoleAction::View },
            includes: vec!["billing.get"],
            copy: not_copied(),
            examples: vec![json!({ "amount": { "amountMicros": 50_000_000, "currency": "USD" } })],
            handler: tool_handler(deps, topups_create_preview),
            ..Tool::default()
        },
        Tool {
            name: "wallet.client-topups.create.preview",
            title: "What topping up a Sub-account Wallet would charge",
            description: "The card wallet.client-topups.create would charge and the total, before anyone confirms. Nothing is charged.",
            input: z::object([("subAccountId", id()), ("amount", json_param(money_shape())), ("another", z::query_boolean().optional())]),
            output: charge_shape(),
            scope: ToolScope::Either,
            action_class: ActionClass::Read,
            undo: read(),
            principals: PRINCIPALS.to_vec(),
            permission: Permission { module: "billing", action: RoleAction::View },
            copy: not_copied(),
            examples: vec![json!({ "subAccountId": EXAMPLE_ID, "amount": { "amountMicros": 50_000_000, "currency": "USD" } })],
            handler: tool_handler(deps, client_topups_create_preview),
            ..Tool::default()
        },
        Tool {
            name: "wallet.client-topups.create",
            title: "Top up a Sub-account Wallet",
            description: "A client funds its Sub-account Wallet through the Payment account its Brand sells through, in the Account's rebilling currency and whole minor units. The money is the Account's liability, not ours, and the receipt comes from the Brand. While a top-up by hand of that Wallet still waits for the card's answer (wallet.get's subAccountWallet.topUpsWaiting), a new top-up is refused: check on the waiting one with wallet.client-topups.check, which never charges, or pass another: true for a second top-up on purpose.",
            input: z::object([("subAccountId", id()), ("amount", money_shape()), ("another", z::boolean().optional().describe(ANOTHER))]),
            output: z::object([("topUp", top_up()), ("subAccountWallet", sub_account_wallet_view()), ("receipt", receipt())]),
            scope: ToolScope::Either,
            tables: TOPUP_TABLES.to_vec(),
            stands: stands(),
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Top-ups are final."),
            spends: Some(Spends { named: Some(Arc::new(|_: &Value| true)), ..estimate("A Sub-account Wallet top-up") }),
            principals: PRINCIPALS.to_vec(),
            permission: Permission { module: "billing", action: RoleAction::Create },
            includes: vec![WALLET_WAITS],
            copy: not_copied(),
            examples: vec![json!({ "subAccountId": EXAMPLE_ID, "amount": { "amountMicros": 50_000_000, "currency": "USD" } })],
            handler: tool_handler(deps, client_topups_create),
            ..Tool::default()
        },
        Tool {
            name: "wallet.topups.check",
            title: "Check on a waiting top-up",
            description: "Checks on an Account Wallet top-up still waiting for the card's answer (wallet.get's topUpsWaiting names each by id): reads its charge back from the payment provider by its key, adds it to the Wallet once found taken, or marks it declined once found failed. It never charges the card, whatever it finds; one still on its way stays waiting, saying why. Answers the top-up's state: waiting, posted or declined.",
            input: z::object([("id", id())]),
            output: checked_top_up(),
            scope: ToolScope::Account,
            from_sub_account: Some("Only the Account's Owners and Admins check on the Account Wallet's top-ups, from Account scope; a client checks on its own with wallet.client-topups.check."),
            tables: TOPUP_TABLES.to_vec(),
            stands: stands(),
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("It only adds money the card already paid; top-ups are final."),
            principals: PRINCIPALS.to_vec(),
            permission: Permission { module: "billing", action: RoleAction::Create },
            includes: vec![WALLET_WAITS],
            copy: not_copied(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: tool_handler(deps, topups_check),
            ..Tool::default()
        },
        Tool {
            name: "wallet.client-topups.check",
            title: "Check on a waiting Sub-account Wallet top-up",
            description: "Checks on a Sub-account Wallet top-up still waiting for the card's answer (wallet.get's subAccountWallet.topUpsWaiting names each by id): reads its charge back from the Payment account it was charged through by its key, adds it to the Sub-account Wallet once found taken, or marks it declined once found failed. It never charges the card, whatever it finds; one still on its way stays waiting, saying why. Answers the top-up's state: waiting, posted or declined.",
            input: z::object([("id", id())]),
            output: checked_top_up(),
            scope: ToolScope::Either,
            tables: TOPUP_TABLES.to_vec(),
            stands: stands(),
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("It only adds money the card already paid; top-ups are final."),
            principals: PRINCIPALS.to_vec(),
            permission: Permission { module: "billing", action: RoleAction::Create },
            includes: vec![WALLET_WAITS],
            copy: not_copied(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: tool_handler(deps, client_topups_check),
            ..Tool::default()
        },
        Tool {
            name: "wallet.billing-card.set",
            title: "Set a Sub-account's billing card",
            description: "Saves the card a client's Sub-account Wallet top-ups charge, at the Payment account the Sub-account's Brand sells through, from a token of that provider's hosted card fields (the card number never reaches us). We keep only the provider's reference, the brand, last four digits and expiry. The Sub-account's Owners and Admins set it, and Account staff whose Role manages billing settings. A card the provider refuses changes nothing. When the card's bank asks for its own check (3D Secure), nothing changes yet: `check` is its page, to show in a frame (it answers the CARD_FIELDS_CHECKED message), with the card on file as it is (none: null), and setting the same token again once it passed saves the card.",
            input: z::object([("subAccountId", id()), ("token", not_a_guess(z::string().min(1)))]),
            output: z::object([("subAccountId", id()), ("paymentAccountId", id().nullable()), ("card", card_shape().nullable()), ("check", z::object([("url", z::string())]).optional())]),
            scope: ToolScope::Either,
            tables: vec!["wallet.billing_card"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("A card on file is replaced by setting another."),
            sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
            principals: PRINCIPALS.to_vec(),
            permission: Permission { module: "billing", action: RoleAction::ManageSettings },
            copy: not_copied(),
            examples: vec![json!({ "subAccountId": EXAMPLE_ID, "token": "fake_pm_visa_4242" })],
            handler: tool_handler(deps, billing_card_set),
            ..Tool::default()
        },
        Tool {
            name: "wallet.billing-card.get",
            title: "Read a Sub-account's billing card",
            description: "Use this to see the card a client's Sub-account Wallet top-ups charge. It answers the card as wallet.billing-card.set saved it: its brand, last four digits and expiry, and the Payment account it was saved at; card is null when none is on file. Never the provider's reference. Change it with wallet.billing-card.set, from a token of the card fields payments.card-fields.get opens for the Sub-account.",
            input: z::object([("subAccountId", id())]),
            output: z::object([("subAccountId", id()), ("paymentAccountId", id().nullable()), ("card", card_shape().nullable())]),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: PRINCIPALS.to_vec(),
            permission: Permission { module: "billing", action: RoleAction::View },
            copy: not_copied(),
            examples: vec![json!({ "subAccountId": EXAMPLE_ID })],
            handler: tool_handler(deps, billing_card_get),
            ..Tool::default()
        },
        Tool {
            name: "wallet.receipts.list",
            title: "List Wallet receipts",
            description: "Receipts for top-ups, and a statement of Wallet charges for each month with charges or a top-up, the current month's included and kept up to date as charges post; a month where nothing happened has none. Account staff see the Account's; Sub-account staff see their own Sub-account Wallet's.",
            input: z::object([
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().gte(1).lte(200).optional()),
                ("kind", z::enumeration(&["topup", "client-topup", "statement"]).optional()),
                ("month", month_input().optional()),
            ]),
            output: z::object([("receipts", z::array(receipt())), ("cursor", z::string().nullable())]),
            scope: ToolScope::Either,
            tables: vec![],
            action_class: ActionClass::Read,
            undo: read(),
            principals: PRINCIPALS.to_vec(),
            permission: Permission { module: "billing", action: RoleAction::View },
            copy: not_copied(),
            examples: vec![json!({})],
            handler: tool_handler(deps, receipts_list),
            ..Tool::default()
        },
        Tool {
            name: "wallet.refunds.request",
            title: "Ask for a Wallet refund",
            description: "Always refused: top-ups are final, and no User, App or agent can ask for Wallet money back.",
            input: z::object([("amount", money_shape().optional()), ("reason", z::string().optional())]),
            output: z::object([("refunded", z::literal(json!(false)))]),
            scope: ToolScope::Either,
            refuses_by_contract: Some("forbidden"),
            tables: vec!["wallet.transfer"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Nothing is ever done."),
            principals: vec![PrincipalKind::User, PrincipalKind::App, PrincipalKind::Operator],
            permission: Permission { module: "billing", action: RoleAction::Refund },
            copy: not_copied(),
            examples: vec![json!({})],
            handler: tool_handler(deps, refunds_request),
            ..Tool::default()
        },
        Tool {
            name: "wallet.transfers.create",
            title: "Move Wallet money to another Account",
            description: "Always refused: Wallet money never moves between Accounts, in any ledger.",
            input: z::object([("toAccountId", id()), ("amount", money_shape())]),
            output: z::object([("moved", z::literal(json!(false)))]),
            scope: ToolScope::Either,
            refuses_by_contract: Some("forbidden"),
            tables: vec!["wallet.transfer"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Nothing is ever done."),
            principals: vec![PrincipalKind::User, PrincipalKind::App, PrincipalKind::Operator],
            permission: Permission { module: "billing", action: RoleAction::Edit },
            copy: not_copied(),
            examples: vec![json!({ "toAccountId": EXAMPLE_ID, "amount": { "amountMicros": 1_000_000, "currency": "USD" } })],
            handler: tool_handler(deps, transfers_create),
            ..Tool::default()
        },
        Tool {
            name: "wallet.refunds.legal",
            title: "Make a legally required refund",
            description: "An Operator, with the Account's approval, refunds what the law requires back to the original payment: at most the balance minus reserved money minus unspent promotional credit, and at most the payment's unrefunded amount, in whole cents. The legal reason is recorded.",
            input: z::object([("accountId", id()), ("paymentId", z::string()), ("amount", money_shape()), ("legalReason", z::string().trim().min(1))]),
            output: z::object([
                ("id", id()),
                ("amount", money_shape()),
                ("paymentId", z::string()),
                ("legalReason", z::string()),
                ("remainder", money_shape()),
                ("status", z::enumeration(&["requested", "paid", "failed"])),
            ]),
            scope: ToolScope::Account,
            tables: vec!["wallet.transfer", "wallet.balance_row", "wallet.refund_request"],
            stands: Some((REFUND_KIND, vec!["wallet.transfer", "wallet.balance_row", "wallet.refund_request"])),
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("A refund is final; a failed refund returns the money to the Wallet."),
            principals: WITH_OPERATORS.to_vec(),
            permission: Permission { module: "operations", action: RoleAction::Refund },
            copy: not_copied(),
            examples: vec![json!({ "accountId": EXAMPLE_ID, "paymentId": "ch_example", "amount": { "amountMicros": 1_000_000, "currency": "USD" }, "legalReason": "A regulator ordered it" })],
            handler: tool_handler(deps, refunds_legal),
            ..Tool::default()
        },
        Tool {
            name: "wallet.promotional.grant",
            title: "Give promotional credit",
            description: "Our Operators only, on our staff realm: gives an Account promotional credit in its Wallet, in US dollars and whole cents, at most $5,000 at a time, with the reason recorded in the Activity log. The Account spends it as it spends money it paid in, its Sub-accounts' Budget slices drawing on it too; it is never refunded or paid out, and what is left when the Account's close is final is written off. The same operation again gives it once.",
            input: z::object([
                ("accountId", id().describe("The Account given the credit (accounts.list names each).")),
                ("amount", money_shape()),
                ("reason", z::string().trim().min(1).max(500).describe("Why, as the Activity log keeps it, such as \"Covers our own A2P registration\".")),
            ]),
            output: z::object([("accountId", id()), ("granted", money_shape()), ("promotional", z::object([("unspent", money_shape())]))]),
            scope: ToolScope::Account,
            tables: vec!["wallet.transfer", "wallet.balance_row"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Promotional credit given is not taken back; what is left when the Account closes for good is written off."),
            principals: vec![PrincipalKind::Operator],
            operator_own: true,
            permission: Permission { module: "operations", action: RoleAction::Edit },
            copy: not_copied(),
            examples: vec![json!({ "accountId": EXAMPLE_ID, "amount": { "amountMicros": 100_000_000, "currency": "USD" }, "reason": "Covers our own A2P registration" })],
            handler: tool_handler(deps, promotional_grant),
            ..Tool::default()
        },
        Tool {
            name: "wallet.promotional.write-off",
            title: "Write off promotional credit",
            description: "For the platform's timers only: writes off a closed Account's unspent promotional credit once its close is final (accounts.close.final); it is never refunded.",
            input: z::object([]),
            output: z::object([("writtenOff", money_shape())]),
            scope: ToolScope::Account,
            tables: vec!["wallet.transfer"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Promotional credit written off with an Account whose close is final does not come back."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "billing", action: RoleAction::ManageSettings },
            copy: not_copied(),
            examples: vec![json!({})],
            handler: tool_handler(deps, promotional_write_off),
            ..Tool::default()
        },
        Tool {
            name: "wallet.slices.close",
            title: "Close purged Sub-accounts' Budget slices",
            description: "For the platform's timers only: as Sub-accounts are purged from the Account's trash (clients.trash.purge, which says how many days there), the money of each one's Budget slice goes back to the Account's own Wallet row, to the millionth: its holds are released first, what the slice owes is paid from the row, and what the row cannot pay stays owed until the Account's next top-up. A Sub-account Wallet (a client's own money) is never moved: its Sub-account's name is kept beside it, and wallet.get lists it.",
            input: z::object([("inTrashDays", z::number().int().gte(1))]),
            output: z::object([("closed", z::array(z::object([("subAccountId", id()), ("returned", money_shape()), ("left", money_shape())])))]),
            scope: ToolScope::Account,
            tables: vec!["wallet.transfer", "wallet.balance_row"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A purged Sub-account does not come back, and its slice was the Account's own money."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "billing", action: RoleAction::ManageSettings },
            copy: not_copied(),
            examples: vec![json!({ "inTrashDays": 30 })],
            handler: tool_handler(deps, slices_close),
            ..Tool::default()
        },
    ]
}
