// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use madops_base::attention::fix_page;
use madops_base::context::{Activity, BusinessEventInput, Ctx};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::iso_ms;
use madops_base::kit::{AttemptRule, define_attempt_limit};
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::params;
use madops_base::record::{PAYMENT_FAILED, Place, contact_news, place_country, place_today, told_of_trouble};
use madops_base::record::country::place_language;
use madops_base::record::util::{lock_key, maker_of};
use madops_base::runtime::operations::operation_token;
use madops_base::seams::payment_providers::{
    ACCESS_REVOKED, Asked, Case, CancelChargeRequest, ChargeAnswer, ChargeRequest, FindChargeRequest, FindRefundRequest, FoundCharge, FoundRefund, IDEMPOTENCY_WINDOW_MS, KeepCard, PayerCheck, PaymentMatch, PaymentProvider,
    ProviderOutcome, ProviderRefusal, RefundAnswerStatus, RefundRequest, ask_provider_checked,
};
use madops_base::shared::js::trim;
use madops_base::shared::provider_details::{split_details, with_details};
use madops_base::shared::words::{long_day, money_said, words};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, AttemptLimit, CostEstimate};
use serde_json::{Map, Value, json};

use crate::common::{MODULE, Message, NO_WAY, Sent, business_event, contact_info, db_of, given_email, given_is_own, invalid, log_place, method_kind, numbered_from, place_of, provider_of, record_event, settings_of, snap, snap_place, sql_one, sql_rows, tell, way_to};
use crate::deps::Deps;
use madops_base::shared::email_layout::{EmailBlock, email_blocks_html, email_blocks_text};
use madops_base::shared::money::format;
use crate::invoice_terms::{deposit_in, has_deposit, parts_of, parts_paid};
use crate::invoicing::{message_text, receipt_settings};
use crate::order_receipt::{Receipt, Words, order_placed, order_receipt, said};
use crate::processing_fees::refund_fee_share;
use crate::pricing::counts;
use crate::returns::refund_undone;
use crate::store::{KEPT_FOR_REST, TAKEN_BACK, invoice_row, page_closed, payment_row, subscription_charge, unanswered};
use crate::tools::gift_cards::cut_sold;
use crate::tools::money_tools::CARD_CHARGE;
use crate::tools::sales::{UPSELL_TOOL, take_stock};
use crate::util::{arr, b, filled, get, ms_of, n, num, s, st};

pub const CARD_METHODS: [&str; 3] = ["card", "apple-pay", "google-pay"];
pub fn card_waits(p: &Value) -> bool {
    st(p, "status") == "processing" && CARD_METHODS.contains(&st(p, "method").as_str())
}
pub const CARD_WAITS_SQL: &str = "p.status = 'processing' AND p.method IN ('card', 'apple-pay', 'google-pay')";

pub fn provider_unknown() -> ToolError {
    let mut error = ToolError::new(
        ErrorCode::OperationInProgress,
        "The payment provider has not answered yet. Retry with the same operation_id: it answers the same payment or refund, never a second one.",
    );
    error.retry_after_seconds = Some(60);
    error
}

#[derive(Clone, Debug)]
pub struct ChargeInput {
    pub place: Place,
    pub account: Value,
    pub amount_micros: i64,
    pub currency: String,
    pub method: String,
    pub card: Option<String>,
    pub saved_card: Option<Value>,
    pub keep_card: Option<KeepCard>,
    pub contact_id: Option<String>,
    pub customer: String,
    pub description: String,
    pub invoice_id: Option<String>,
    pub tells_invoice: bool,
    pub order_id: Option<String>,
    pub subscription_id: Option<String>,
    pub checkout_id: Option<String>,
    pub tax_micros: i64,
    pub tip_micros: i64,
    pub fee_micros: i64,
    pub path: String,
    pub key: Option<String>,
    pub idempotency_key: Option<String>,
    pub once: Option<String>,
    pub anew: bool,
    pub rest_of: Option<Value>,
    pub only_ask: bool,
}

impl ChargeInput {
    pub fn new(place: &Place, account: &Value) -> Self {
        Self {
            place: place.clone(),
            account: account.clone(),
            amount_micros: 0,
            currency: String::new(),
            method: "card".into(),
            card: None,
            saved_card: None,
            keep_card: None,
            contact_id: None,
            customer: String::new(),
            description: String::new(),
            invoice_id: None,
            tells_invoice: false,
            order_id: None,
            subscription_id: None,
            checkout_id: None,
            tax_micros: 0,
            tip_micros: 0,
            fee_micros: 0,
            path: String::new(),
            key: None,
            idempotency_key: None,
            once: None,
            anew: false,
            rest_of: None,
            only_ask: false,
        }
    }
}

pub fn charged(row: Value, check: Option<&PayerCheck>, held: bool, again: bool) -> Value {
    let mut out = row.as_object().cloned().unwrap_or_default();
    out.insert("check".into(), check.map_or(Value::Null, |c| json!({ "url": c.url })));
    out.insert("held".into(), json!(held));
    if again {
        out.insert("again".into(), json!(true));
    }
    Value::Object(out)
}

fn out_of_sight(row: Value) -> Value {
    let mut out = charged(row, None, true, true);
    out["outOfSight"] = json!(true);
    out
}

pub async fn lock_provider_key(db: &Db, payment_account_id: &str, key: &str) -> Result<(), Error> {
    lock_key(db, &["payments.provider-key", payment_account_id, key]).await
}

pub async fn keyed_payment(db: &Db, place: &Place, payment_account_id: &str, key: &str) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        "SELECT * FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND provider_key = $4 AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_account_id, key],
    )
    .await
}

fn kind_of(method: &str) -> Result<madops_base::seams::payment_providers::PaymentMethodKind, Error> {
    method_kind(method).ok_or_else(|| Error::other(format!("{method} is no payment method a provider takes")))
}

fn provider_operation(ctx: &Ctx) -> String {
    ctx.operation_id.as_deref().map_or_else(madops_base::ids::new_id, |id| operation_token(&ctx.tenant, id))
}

pub async fn charge(ctx: &Ctx, deps: &Deps, input: &ChargeInput) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let provider = provider_of(deps, &st(&input.account, "provider")).await?;
    let suffix = input.key.as_deref().unwrap_or("charge");
    let operation = input.once.as_ref().map_or_else(|| provider_operation(ctx), |once| operation_token(&ctx.tenant, once));
    let account_id = st(&input.account, "id");
    let mut key = input.idempotency_key.clone().unwrap_or_else(|| format!("{operation}:{suffix}"));
    let earlier = loop {
        lock_provider_key(db, &account_id, &key).await?;
        match keyed_payment(db, &input.place, &account_id, &key).await? {
            Some(earlier) if (input.once.is_some() || input.anew) && crate::util::b(&earlier, "duplicate") => {
                let id = st(&earlier, "id");
                let waits = "SELECT 1 FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND payment_id = $3 AND status = 'pending' AND deleted_at IS NULL";
                let pending = db.query_opt(waits, params![&input.place.sub_account_id, &input.place.account_id, &id]).await?.is_some();
                if pending || n(&earlier, "refunded_micros") < n(&earlier, "amount_micros") {
                    let mut error = refund_waits(&input.path);
                    error.reason = error.reason.filter(|_| pending || input.once.is_some());
                    return Err(error.into());
                }
                key = format!("{}:{id}", input.idempotency_key.as_deref().unwrap_or(&operation));
            }
            earlier => break earlier,
        }
    };
    let request = ChargeRequest {
        provider_account_id: st(&input.account, "provider_account_id"),
        amount_micros: input.amount_micros,
        currency: input.currency.clone(),
        method: kind_of(&input.method)?,
        card: input.card.clone(),
        saved_token: input.saved_card.as_ref().and_then(|card| s(card, "provider_token")),
        customer: input.customer.clone(),
        description: input.description.clone(),
        sub_account_id: Some(input.place.sub_account_id.clone()),
        idempotency_key: key.clone(),
        keep_card: if input.card.is_some() { input.keep_card.clone() } else { None },
        wallet_top_up: false,
        invoice_id: input.invoice_id.clone().filter(|_| input.tells_invoice && input.tip_micros == 0 && input.fee_micros == 0),
    };
    if let Some(earlier) = earlier {
        return charged_before(ctx, input, earlier, &provider, &request).await;
    }
    if input.idempotency_key.is_none()
        && let Some(id) = &ctx.operation_id
        && db.query_opt(
            "SELECT 1 FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND provider_key = $4",
            params![&input.place.sub_account_id, &input.place.account_id, &account_id, format!("{id}:{suffix}")],
        ).await?.is_some()
    {
        return Err(ToolError::new(ErrorCode::OperationConflict, "This operation id matches an earlier payment. Check that payment before charging again.").into());
    }
    let link_id = card_limit(db, input).await?;
    ctx.services.costs(CostEstimate { amount_micros: input.amount_micros, currency: input.currency.clone(), description: input.description.clone() }).await?;
    let asked = match (ctx.runs_again, input.idempotency_key.is_some()) {
        (true, _) => Asked::Before,
        (_, true) => Asked::First,
        _ => Asked::Never,
    };
    let answer = ask_provider_checked(asked, Case { what: "charge", provider: provider.id(), reference: &request.idempotency_key }, || provider.charge(request.clone())).await?;
    let done = match &answer {
        ProviderOutcome::Declined(refusal) => {
            if input.idempotency_key.is_some() && input.checkout_id.is_some() && said_by_bank(refusal) {
                keep_refusal(ctx, input, &key, &refusal.message);
            }
            let mut error = invalid(&input.path, format!("{REFUSED}{}", refusal.message));
            error.retry_after_seconds = refusal.passes().then_some(60);
            error.reason = (refusal.code == ACCESS_REVOKED).then(|| refusal.code.clone());
            return Err(error.into());
        }
        ProviderOutcome::Done(value) => Some(value.clone()),
        ProviderOutcome::Unknown => None,
    };
    let status = match &done {
        Some(ChargeAnswer::Succeeded { .. }) => "succeeded",
        _ => "processing",
    };
    let row = record(
        ctx,
        &input.place,
        RecordInput {
            provider_payment_id: done.as_ref().map(|d| d.id().to_owned()),
            provider_key: Some(key.clone()),
            provider_customer: Some(input.customer.clone()),
            payment_account_id: Some(account_id.clone()),
            amount_micros: input.amount_micros,
            currency: input.currency.clone(),
            method: input.method.clone(),
            status: status.into(),
            contact_id: input.contact_id.clone(),
            invoice_id: input.invoice_id.clone(),
            order_id: input.order_id.clone(),
            subscription_id: input.subscription_id.clone(),
            checkout_id: input.checkout_id.clone(),
            note: None,
            tax_micros: input.tax_micros,
            tip_micros: input.tip_micros,
            fee_micros: input.fee_micros,
            ..RecordInput::default()
        },
    )
    .await?;
    if let Some(link_id) = link_id {
        let before = snap_place(db, "card-link", &input.place, &link_id).await?;
        db.execute(
            "UPDATE payments.card_links SET used_by_payment = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![&input.place.sub_account_id, &input.place.account_id, &link_id, st(&row, "id")],
        )
        .await?;
        log_place(ctx, "card-link", &input.place, &link_id, before.as_ref()).await?;
    }
    let check = match &done {
        Some(ChargeAnswer::ActionRequired { check, .. }) => Some(check.clone()),
        _ => None,
    };
    if let Some(check) = &check {
        if input.saved_card.is_some() {
            ask_payer(ctx, db, &input.place, &row, check, &input.description).await?;
        }
    }
    let held = check.is_some();
    Ok(charged(row, check.as_ref(), held, false))
}

async fn card_limit(db: &Db, input: &ChargeInput) -> Result<Option<String>, Error> {
    let Some(card) = &input.saved_card else { return Ok(None) };
    let link = sql_one(
        db,
        "SELECT id, agreed, used_by_payment FROM payments.card_links WHERE sub_account_id = $1 AND account_id = $2 AND card_id = $3 AND agreed IS NOT NULL FOR UPDATE",
        params![&input.place.sub_account_id, &input.place.account_id, st(card, "id")],
    )
    .await?;
    let fits = match (&link, &input.rest_of) {
        (None, None) => true,
        (Some(link), Some(rest_of)) => {
            let agreed = get(link, "agreed");
            get(link, "used_by_payment").is_null() && get(agreed, "reference") == rest_of && st(agreed, "currency") == input.currency && input.amount_micros <= n(agreed, "amountMicros")
        }
        _ => false,
    };
    if !fits {
        return Err(invalid(&input.path, if input.rest_of.is_some() { "The customer agreed to no such charge on this card." } else { KEPT_FOR_REST }).into());
    }
    Ok(link.map(|link| st(&link, "id")))
}

fn said_by_bank(refusal: &ProviderRefusal) -> bool {
    !refusal.of_this_try() && !matches!(refusal.code.as_str(), "invalid_amount" | "invalid_card" | "invalid_request" | "missing_card" | "method_unsupported")
}

fn keep_refusal(ctx: &Ctx, input: &ChargeInput, key: &str, reason: &str) {
    let (mut own, place, account_id) = (ctx.clone(), input.place.clone(), st(&input.account, "id"));
    let refused = RecordInput {
        provider_key: Some(key.to_owned()),
        provider_customer: Some(input.customer.clone()),
        payment_account_id: Some(account_id.clone()),
        amount_micros: input.amount_micros,
        currency: input.currency.clone(),
        method: input.method.clone(),
        status: "failed".into(),
        failure: Some(reason.to_owned()),
        contact_id: input.contact_id.clone(),
        checkout_id: input.checkout_id.clone(),
        ..RecordInput::default()
    };
    ctx.keep(Box::new(move |db: Db| {
        Box::pin(async move {
            let key = refused.provider_key.clone().unwrap_or_default();
            lock_provider_key(&db, &account_id, &key).await?;
            if keyed_payment(&db, &place, &account_id, &key).await?.is_some() {
                return Ok(());
            }
            own.db = Some(db.clone());
            own.activity = Activity::new(madops_base::ids::new_id(), None);
            record(&own, &place, refused).await?;
            let lines = std::mem::take(&mut own.activity.held().lines);
            append_action(&db, &own.tenant, &ActionInput { action: UPSELL_TOOL.into(), action_class: Some(ActionClass::Irreversible), lines, ..ActionInput::default() }, &AppendOptions::default()).await?;
            Ok(())
        })
    }));
}

async fn ask_payer(ctx: &Ctx, db: &Db, place: &Place, payment: &Value, check: &PayerCheck, what: &str) -> Result<(), Error> {
    let Some(contact_id) = s(payment, "contact_id") else { return Ok(()) };
    let Some(contact) = contact_info(db, place, Some(&contact_id)).await? else { return Ok(()) };
    let Some(way) = way_to(&contact) else { return Ok(()) };
    let language = place_language(db, place).await?;
    let amount = money_said(language, n(payment, "amount_micros"), &st(payment, "currency"));
    let what = if language == "en" || get(payment, "subscription_id").is_null() { Paid::For(what) } else { Paid::Subscription };
    let body = words(language, "server.payment.confirm", &[("amount", &amount), ("what", &what.said(language)), ("link", &check.url)]);
    let sent = tell(
        ctx,
        way,
        Message {
            contact_id: contact.id.clone(),
            channel: "email".into(),
            to: None,
            subject: words(language, "server.payment.confirmSubject", &[("amount", &amount)]),
            body: body.clone(),
            key: Some(format!("check-{}", st(payment, "id"))),
            email: None,
            action: Some((words(language, "server.payment.confirmAction", &[]), check.url.clone())),
        },
        body,
    )
    .await;
    match sent {
        Err(error) if error.may_go_again().is_some() => Err(error),
        _ => Ok(()),
    }
}

struct Word {
    id: String,
    status: &'static str,
    reason: Option<String>,
}

fn found_word(found: &FoundCharge) -> Word {
    match found {
        FoundCharge::Failed { id, reason } => Word { id: id.clone(), status: "failed", reason: Some(reason.clone()) },
        FoundCharge::Succeeded { id, .. } => Word { id: id.clone(), status: "succeeded", reason: None },
        other => Word { id: other.id().to_owned(), status: "processing", reason: None },
    }
}

pub fn stands_alone(payment: &Value) -> bool {
    ["invoice_id", "order_id", "checkout_id", "subscription_id"].iter().all(|of| get(payment, of).is_null())
}

pub fn as_taken(payment: &Value, took_micros: Option<i64>) -> Value {
    let mut payment = payment.clone();
    if let Some(took) = took_micros.filter(|took| *took > 0 && unanswered(&payment)) {
        payment["amount_micros"] = json!(took);
    }
    payment
}

pub fn took(found: &FoundCharge) -> Option<i64> {
    match found {
        FoundCharge::Succeeded { took_micros, .. } => *took_micros,
        _ => None,
    }
}

pub async fn provider_word(provider: &Arc<dyn PaymentProvider>, account: &Value, payment: &Value) -> Result<Option<FoundCharge>, Error> {
    let Some(key) = s(payment, "provider_key") else { return Ok(None) };
    let mut request = FindChargeRequest {
        provider_account_id: st(account, "provider_account_id"),
        idempotency_key: key,
        payment_id: s(payment, "provider_payment_id"),
        any_amount: unanswered(payment) && stands_alone(payment),
        expected: PaymentMatch { customer: s(payment, "provider_customer"), amount_micros: n(payment, "amount_micros"), currency: st(payment, "currency") },
    };
    let mut answer = provider.find_charge(request.clone()).await;
    if matches!(answer, Some(Err(_))) && unanswered(payment) && !request.any_amount {
        request.any_amount = true;
        if let Some(Ok(Some(ended @ (FoundCharge::Succeeded { .. } | FoundCharge::Failed { .. })))) = provider.find_charge(request).await {
            answer = Some(Ok(Some(ended)));
        }
    }
    match answer {
        None => Ok(None),
        Some(Ok(found)) => Ok(found),
        Some(Err(error)) if error.refusal().is_some_and(|r| r.code == ACCESS_REVOKED) => Err(ToolError { reason: Some(ACCESS_REVOKED.to_owned()), ..provider_unknown() }.into()),
        Some(Err(error)) => Err(crate::common::provider_error(error)),
    }
}

pub async fn call_off(ctx: &Ctx, deps: &Deps, place: &Place, account: &Value, payment: &Value, reason: &str) -> Result<Option<Value>, Error> {
    let provider = provider_of(deps, &st(account, "provider")).await?;
    let Some(payment_id) = s(payment, "provider_payment_id") else { return Ok(None) };
    if st(payment, "status") != "processing" {
        return Ok(None);
    }
    let found = match provider.cancel_charge(CancelChargeRequest { provider_account_id: st(account, "provider_account_id"), payment_id }).await {
        None => return Ok(None),
        Some(Ok(found)) => found,
        Some(Err(_)) => return Ok(None),
    };
    let (status, why) = match &found {
        FoundCharge::Succeeded { .. } => ("succeeded", None),
        FoundCharge::Failed { .. } => ("failed", Some(reason)),
        _ => return Ok(None),
    };
    Ok(Some(settle_charge(ctx, place, payment, Some(found.id()), status, why).await?))
}

async fn charged_before(ctx: &Ctx, input: &ChargeInput, earlier: Value, provider: &Arc<dyn PaymentProvider>, request: &ChargeRequest) -> Result<Value, Error> {
    let same = s(&earlier, "invoice_id") == input.invoice_id
        && s(&earlier, "checkout_id") == input.checkout_id
        && s(&earlier, "contact_id") == input.contact_id
        && n(&earlier, "amount_micros") == input.amount_micros
        && st(&earlier, "currency") == input.currency;
    if crate::util::b(&earlier, "duplicate") {
        return Err(invalid(&input.path, "The payment the provider took for this was refunded, because nothing it paid for was recorded. Pay again.").into());
    }
    if input.idempotency_key.is_none() && !same {
        return Err(ToolError::new(ErrorCode::OperationConflict, "That operation id was already used for another payment. Send a new one.").into());
    }
    let refused = |row: &Value| s(row, "failure").unwrap_or_else(|| "the provider refused it".into());
    if st(&earlier, "status") == "failed" {
        return Err(invalid(&input.path, format!("{REFUSED}{}", refused(&earlier))).into());
    }
    if st(&earlier, "status") != "processing" || !get(&earlier, "checkout_id").is_null() {
        return Ok(charged(earlier, None, false, true));
    }
    let by_key = unanswered(&earlier);
    if !by_key || input.only_ask || ctx.now() - ms_of(get(&earlier, "created_at")).unwrap_or(0) >= IDEMPOTENCY_WINDOW_MS {
        if !by_key && !CARD_METHODS.contains(&st(&earlier, "method").as_str()) {
            return Ok(charged(earlier, None, false, true));
        }
        let found = match provider_word(provider, &input.account, &earlier).await {
            Err(error) if error.as_tool().is_some_and(|e| e.reason.as_deref() == Some(ACCESS_REVOKED)) => return Ok(out_of_sight(earlier)),
            found => found.unwrap_or(None),
        };
        let found = match found {
            None => return Ok(charged(earlier, None, true, true)),
            Some(FoundCharge::Processing { .. }) if by_key => return Ok(charged(earlier, None, true, true)),
            Some(FoundCharge::ActionRequired { .. }) if by_key && stands_alone(&earlier) => return Ok(charged(earlier, None, true, true)),
            Some(FoundCharge::ActionRequired { id, check }) => {
                let row = if by_key { settle_charge(ctx, &input.place, &earlier, Some(&id), "processing", None).await? } else { earlier };
                return Ok(charged(row, Some(&check), true, true));
            }
            Some(found) => found,
        };
        let word = found_word(&found);
        let settled = settle_charge(ctx, &input.place, &as_taken(&earlier, took(&found)), Some(&word.id), word.status, word.reason.as_deref()).await?;
        if st(&settled, "status") == "failed" {
            return Err(invalid(&input.path, format!("{REFUSED}{}", refused(&settled))).into());
        }
        return Ok(charged(settled, None, false, true));
    }
    let again = ChargeRequest { amount_micros: n(&earlier, "amount_micros"), currency: st(&earlier, "currency"), ..request.clone() };
    let answer = ask_provider_checked(Asked::Before, Case { what: "charge", provider: provider.id(), reference: &again.idempotency_key }, || provider.charge(again.clone())).await?;
    match answer {
        ProviderOutcome::Unknown => Ok(charged(earlier, None, false, true)),
        ProviderOutcome::Declined(refusal) => {
            settle_charge(ctx, &input.place, &earlier, None, "failed", Some(&refusal.message)).await?;
            Err(invalid(&input.path, format!("{REFUSED}{}", refusal.message)).into())
        }
        ProviderOutcome::Done(ChargeAnswer::ActionRequired { id, check }) => {
            let row = settle_charge(ctx, &input.place, &earlier, Some(&id), "processing", None).await?;
            Ok(charged(row, Some(&check), true, true))
        }
        ProviderOutcome::Done(done) => {
            let status = if matches!(done, ChargeAnswer::Succeeded { .. }) { "succeeded" } else { "processing" };
            Ok(charged(settle_charge(ctx, &input.place, &earlier, Some(done.id()), status, None).await?, None, false, true))
        }
    }
}

pub async fn settle_charge(ctx: &Ctx, place: &Place, payment: &Value, provider_payment_id: Option<&str>, status: &str, reason: Option<&str>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let failure = (status == "failed").then(|| reason.unwrap_or("The payment failed.").to_owned());
    let id = st(payment, "id");
    let before = snap_place(db, "payment", place, &id).await?;
    db.query(
        "UPDATE payments.payments SET provider_payment_id = COALESCE(provider_payment_id, $4), status = $5, failure = $6, amount_micros = $7, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), provider_payment_id, status, failure.clone(), n(payment, "amount_micros")],
    )
    .await?;
    log_place(ctx, "payment", place, &id, before.as_ref()).await?;
    let after = payment_row(db, place, &id, false).await?.ok_or_else(|| Error::other("the payment vanished"))?;
    if status == "processing" {
        return Ok(after);
    }
    settled_event(ctx, place, &after, status, failure.as_deref());
    if status == "succeeded" {
        succeeded_event(ctx, place, &after).await?;
    }
    let amount = format(n(payment, "amount_micros"), &st(payment, "currency"));
    if let Some(invoice_id) = s(payment, "invoice_id").filter(|i| !i.is_empty()) {
        if !crate::util::b(payment, "duplicate") {
            let held = before.map_or_else(|| invoice_share(payment), |row| invoice_share(&Value::Object(row.value)));
            let paid = if status == "succeeded" { invoice_share(payment) } else { 0 };
            let change = InvoiceChange { processing: -held, paid, refunded: 0 };
            apply_to_invoice(ctx, place, &invoice_id, change).await?;
        }
    }
    if status == "failed" {
        if reason == Some(PAID_BY_HAND) || page_closed(db, place, payment).await? {
            return Ok(after);
        }
        let why = sentence_end(reason.unwrap_or("the provider gave no reason"));
        let invoice_id = s(payment, "invoice_id").filter(|i| !i.is_empty());
        let invoice = match &invoice_id {
            Some(invoice_id) => invoice_row(db, place, invoice_id, false).await?,
            None => None,
        };
        if let Some(invoice) = &invoice {
            record_event(ctx, INVOICE_PAYMENT_FAILED, Some(&place.sub_account_id), "invoice", &st(invoice, "id"), invoice_unpaid(db, place, invoice, invoice_share(payment), &why).await?);
            if CARD_METHODS.contains(&st(payment, "method").as_str()) {
                return Ok(after);
            }
        }
        let message = format!("A payment of {amount} failed: {why}");
        let mut item = json!({
            "key": payment_key(&id),
            "kind": "payments",
            "title": "A payment failed",
            "detail": message,
            "about": { "kind": "payment", "id": id },
            "fix": { "label": "Open payments", "tool": null, "input": null, "url": fix_page(Some(&place.sub_account_id), "payments") },
            "right": { "module": "payments", "action": "manage-settings" },
        });
        let mut data = json!({ "paymentId": id, "message": message });
        match (invoice_id, s(payment, "contact_id")) {
            (None, Some(contact_id)) => data["notify"] = unpaid_notice(db, place, &contact_id, &[], format!("{{about}}'s payment of {amount} failed"), why).await?,
            (invoice_id, _) => {
                match invoice_id {
                    Some(invoice_id) => item["key"] = json!(invoice_unpaid_key(&invoice_id)),
                    None => item["news"] = json!(true),
                }
                data["attention"] = item;
            }
        }
        business_event(ctx, "payments.needs-attention", Some(&place.sub_account_id), data);
    }
    Ok(after)
}

pub const REFUSED: &str = "The payment was refused: ";
pub const PAID_BY_HAND: &str = "Paid another way before the bank confirmed this payment.";
pub const INVOICE_PAYMENT_FAILED: &str = "payments.invoice.payment-failed";

pub async fn take_back(ctx: &Ctx, place: &Place, payment: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let id = st(payment, "id");
    let before = snap_place(db, "payment", place, &id).await?;
    db.query(
        "UPDATE payments.payments SET status = 'failed', failure = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), TAKEN_BACK],
    )
    .await?;
    log_place(ctx, "payment", place, &id, before.as_ref()).await?;
    let after = payment_row(db, place, &id, false).await?.ok_or_else(|| Error::other("the payment vanished"))?;
    record_event(ctx, "payments.payment.taken-back", None, "payment", &id, json!({ "paymentId": id, "contactId": get(payment, "contact_id"), "invoiceId": get(payment, "invoice_id") }));
    if let Some(invoice_id) = s(payment, "invoice_id") {
        apply_to_invoice(ctx, place, &invoice_id, InvoiceChange { paid: -invoice_share(payment), ..InvoiceChange::default() }).await?;
    }
    Ok(after)
}

pub fn refusal_of(error: &Error) -> Option<String> {
    let refused = error.as_tool().filter(|tool| tool.code == ErrorCode::InvalidInput)?;
    Some(sentence_end(refused.message.strip_prefix(REFUSED).unwrap_or(&refused.message)))
}

pub async fn unpaid_notice(db: &Db, place: &Place, contact_id: &str, sent: &[&str], title: String, body: String) -> Result<Value, Error> {
    let told = told_of_trouble(db, place, MODULE, contact_id, sent).await?;
    Ok(json!({ "userIds": told.theirs, "others": told.others, "kind": PAYMENT_FAILED, "title": title, "body": body, "recordId": contact_id, "recordKind": "contact" }))
}

pub async fn invoice_unpaid(db: &Db, place: &Place, invoice: &Value, amount_micros: i64, reason: &str) -> Result<Value, Error> {
    let (id, number, contact_id, currency) = (st(invoice, "id"), st(invoice, "number"), st(invoice, "contact_id"), st(invoice, "currency"));
    let title = format!("{{about}}'s payment of {} failed", format(amount_micros, &currency));
    let notify = unpaid_notice(db, place, &contact_id, &["invoice", &id, "payments.invoices.send"], title, format!("Invoice {number}. {reason}")).await?;
    Ok(json!({ "invoiceId": id, "number": number, "contactId": contact_id, "opportunityId": get(invoice, "opportunity_id"), "amount": amount_micros, "currency": currency, "reason": reason, "notify": notify }))
}

const REFUSED_ON_PAGE: &str = "payments.refused";

pub fn refused_on_page() -> AttemptLimit {
    define_attempt_limit(REFUSED_ON_PAGE, "place", AttemptRule { slow_after: None, pause_after: 1, pause_ms: 60 * 60_000, quiet_ms: 60 * 60_000 }, "skip", "none", "This refusal was told already.")
}

pub async fn customer_refused(ctx: &Ctx, place: &Place, invoice: &Value, amount_micros: i64, reason: &str) -> Result<(), Error> {
    let id = st(invoice, "id");
    if ctx.tenant.principal.kind != PrincipalKind::Visitor || ctx.services.count_attempt(REFUSED_ON_PAGE, &id).await?.get("skipped").is_some() {
        return Ok(());
    }
    let mut event = BusinessEventInput::new(INVOICE_PAYMENT_FAILED, crate::util::object(invoice_unpaid(db_of(ctx)?, place, invoice, amount_micros, reason).await?));
    event.record_kind = Some("invoice".to_owned());
    event.record_id = Some(id);
    let action = ActionInput { action: "payments.invoices.pay".into(), action_class: Some(ActionClass::Compensatable), events: vec![event], ..ActionInput::default() };
    let tenant = ctx.tenant.clone();
    ctx.keep(Box::new(move |db: Db| {
        Box::pin(async move {
            append_action(&db, &tenant, &action, &AppendOptions::default()).await?;
            Ok(())
        })
    }));
    Ok(())
}

pub fn payment_key(payment_id: &str) -> String {
    format!("payments:payment:{payment_id}")
}

pub fn invoice_unpaid_key(invoice_id: &str) -> String {
    format!("invoice-autopay:{invoice_id}")
}

fn sentence_end(reason: &str) -> String {
    let trimmed = madops_base::shared::js::trim(reason);
    if trimmed.ends_with(['.', '!', '?']) { trimmed.to_owned() } else { format!("{trimmed}.") }
}

pub fn settled_event(ctx: &Ctx, place: &Place, payment: &Value, status: &str, reason: Option<&str>) {
    let id = st(payment, "id");
    record_event(
        ctx,
        "payments.payment.settled",
        Some(&place.sub_account_id),
        "payment",
        &id,
        json!({ "paymentId": id, "contactId": get(payment, "contact_id"), "status": status, "reason": reason, "attentionResolved": payment_key(&id) }),
    );
}

#[derive(Clone, Debug, Default)]
pub struct RecordInput {
    pub provider_customer: Option<String>,
    pub provider_payment_id: Option<String>,
    pub provider_key: Option<String>,
    pub payment_account_id: Option<String>,
    pub amount_micros: i64,
    pub currency: String,
    pub method: String,
    pub method_name: Option<String>,
    pub status: String,
    pub failure: Option<String>,
    pub contact_id: Option<String>,
    pub invoice_id: Option<String>,
    pub order_id: Option<String>,
    pub subscription_id: Option<String>,
    pub checkout_id: Option<String>,
    pub note: Option<String>,
    pub gift_card_id: Option<String>,
    pub duplicate: bool,
    pub tax_micros: i64,
    pub paid_at: Option<i64>,
    pub tip_micros: i64,
    pub fee_micros: i64,
}

pub async fn record(ctx: &Ctx, place: &Place, input: RecordInput) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let id = madops_base::ids::new_id();
    db.query(
        "INSERT INTO payments.payments (sub_account_id, account_id, id, provider_payment_id, payment_account_id, amount_micros, currency, method, status, note,
       contact_id, invoice_id, order_id, subscription_id, checkout_id, gift_card_id, duplicate, created_at, provider_key, tax_micros, tip_micros, fee_micros, provider_customer, method_name, failure)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
       coalesce($14::uuid, (SELECT i.subscription_id FROM payments.invoices i WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.id = $12::uuid)),
       $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25)",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            input.provider_payment_id,
            input.payment_account_id,
            input.amount_micros,
            input.currency.as_str(),
            input.method.as_str(),
            input.status.as_str(),
            input.note,
            input.contact_id,
            input.invoice_id,
            input.order_id,
            input.subscription_id,
            input.checkout_id,
            input.gift_card_id,
            input.duplicate,
            iso_ms(input.paid_at.unwrap_or_else(|| ctx.now())),
            input.provider_key,
            input.tax_micros,
            input.tip_micros,
            input.fee_micros,
            input.provider_customer,
            input.method_name,
            input.failure
        ],
    )
    .await?;
    log_place(ctx, "payment", place, &id, None).await?;
    let row = payment_row(db, place, &id, false).await?.ok_or_else(|| Error::other("the payment vanished"))?;
    if st(&row, "status") == "succeeded" {
        succeeded_event(ctx, place, &row).await?;
    }
    Ok(row)
}

pub fn is_new_money(payment: &Value) -> bool {
    st(payment, "method") != "gift-card"
}

pub fn new_money(payment: &Value, micros: i64) -> i64 {
    if is_new_money(payment) { micros } else { 0 }
}

pub async fn came_from(db: &Db, place: &Place, payment: &Value) -> Result<Value, Error> {
    let found = sql_one(
        db,
        "WITH RECURSIVE history(id, checkout_id) AS (
            SELECT id, checkout_id FROM payments.subscriptions WHERE sub_account_id = $1 AND account_id = $2 AND id = $4
            UNION
            SELECT s.id, s.checkout_id FROM payments.subscriptions s JOIN history h ON h.id = s.moved_to_id WHERE s.sub_account_id = $1 AND s.account_id = $2
         )
         SELECT source FROM payments.checkouts
          WHERE sub_account_id = $1 AND account_id = $2 AND source IS NOT NULL AND (id = $3 OR id IN (SELECT checkout_id FROM history)) LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), get(payment, "checkout_id"), get(payment, "subscription_id")],
    )
    .await?;
    Ok(found.map_or(Value::Null, |r| get(&r, "source").clone()))
}

async fn what_it_paid(ctx: &Ctx, place: &Place, payment: &Value) -> Result<Map<String, Value>, Error> {
    let about = sql_one(
        db_of(ctx)?,
        "SELECT i.number, i.opportunity_id, i.payment_schedule, i.total_micros, i.paid_micros, c.reference, c.items
           FROM (SELECT 1) one
           LEFT JOIN payments.invoices i ON i.sub_account_id = $1 AND i.account_id = $2 AND i.id = $3
           LEFT JOIN payments.checkouts c ON c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $4",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), get(payment, "invoice_id"), get(payment, "checkout_id")],
    )
    .await?
    .unwrap_or(Value::Null);
    let charged = arr(&about, "items").iter().map(|item| get(get(item, "charge"), "reference"));
    let booking = std::iter::once(get(&about, "reference")).chain(charged).find(|r| st(r, "kind") == "calendars.booking").map_or(Value::Null, |r| get(r, "id").clone());
    let given = |key: &str| !get(payment, key).is_null();
    let kind = [(!booking.is_null(), "appointment"), (given("invoice_id"), "invoice"), (given("subscription_id"), "subscription"), (given("order_id"), "order")];
    let mut out = Map::new();
    out.insert("paidFor".into(), json!(kind.iter().find(|(is, _)| *is).map(|(_, word)| *word)));
    out.insert("invoiceId".into(), get(payment, "invoice_id").clone());
    out.insert("number".into(), get(&about, "number").clone());
    out.insert("orderId".into(), get(payment, "order_id").clone());
    out.insert("subscriptionId".into(), get(payment, "subscription_id").clone());
    out.insert("bookingId".into(), booking);
    out.insert("opportunityId".into(), get(&about, "opportunity_id").clone());
    if given("invoice_id") {
        let parts = parts_of(get(&about, "payment_schedule"));
        let before = n(&about, "paid_micros");
        let after = before + if b(payment, "duplicate") { 0 } else { invoice_share(payment) };
        let named = parts_paid(&parts, before, after);
        out.insert("depositPaid".into(), json!(has_deposit(&parts) && deposit_in(&parts, after) && !deposit_in(&parts, before)));
        out.insert("paidInFull".into(), json!(after >= n(&about, "total_micros") && after > before));
        out.insert("instalment".into(), if named.is_empty() { Value::Null } else { json!(named.join(", ")) });
    }
    Ok(out)
}

pub async fn succeeded_event(ctx: &Ctx, place: &Place, payment: &Value) -> Result<(), Error> {
    let id = st(payment, "id");
    let mut data = what_it_paid(ctx, place, payment).await?;
    data.insert("paymentId".into(), json!(id));
    data.insert("contactId".into(), get(payment, "contact_id").clone());
    data.insert("amountMicros".into(), json!(n(payment, "amount_micros")));
    data.insert("currency".into(), get(payment, "currency").clone());
    data.insert("isNewMoney".into(), json!(is_new_money(payment)));
    data.insert("paidAt".into(), json!(crate::util::iso(get(payment, "created_at"))));
    data.insert("from".into(), came_from(db_of(ctx)?, place, payment).await?);
    data.insert("by".into(), maker_of(db_of(ctx)?, place, "payment", &id).await?);
    record_event(ctx, "payments.payment.succeeded", Some(&place.sub_account_id), "payment", &id, Value::Object(data));
    if subscription_charge(payment) && !b(payment, "duplicate") {
        let runs = sql_one(
            db_of(ctx)?,
            "SELECT 1 FROM payments.subscriptions
              WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL AND status <> 'cancelled' AND NOT (cancel_at_period_end AND retrying)",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), get(payment, "subscription_id")],
        )
        .await?;
        if runs.is_some() && !get(payment, "contact_id").is_null() && !defer_receipt(ctx, ReceiptAbout { kind: "payment", id: &id }) {
            crate::renewals::queue_receipt(ctx, &st(payment, "subscription_id"), &id).await?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default)]
pub struct InvoiceChange {
    pub paid: i64,
    pub processing: i64,
    pub refunded: i64,
}

pub const INVOICE_CLOSED: &str = "payments.invoice.closed";

pub fn paid_of(v: &Map<String, Value>) -> bool {
    let total = num(v.get("total_micros").unwrap_or(&Value::Null));
    num(v.get("paid_micros").unwrap_or(&Value::Null)) >= total && total > 0
}

fn price_ids(lines: Option<&Value>) -> Vec<String> {
    match lines {
        Some(Value::Array(items)) => items.iter().filter_map(|l| l.get("priceId").and_then(Value::as_str).map(str::to_owned)).collect(),
        _ => Vec::new(),
    }
}

pub async fn sold_from_stock(ctx: &Ctx, place: &Place, lines: Option<&Value>) -> Result<Option<String>, Error> {
    let mut lines = lines.and_then(Value::as_array).cloned().unwrap_or_default();
    if lines.iter().any(|l| l.get("stockTaken").is_some()) {
        return Ok(None);
    }
    let mut sold: Vec<Value> = lines.iter().filter(|l| counts(l) && !get(l, "variantId").is_null()).cloned().collect();
    if sold.is_empty() {
        return Ok(None);
    }
    take_stock(ctx, place, &mut sold).await?;
    for line in &mut lines {
        if let Some(taken) = sold.iter().find(|l| get(l, "id") == get(line, "id")) {
            *line = taken.clone();
        }
    }
    Ok(Some(madops_base::json::stringify(&Value::Array(lines))))
}

pub async fn apply_to_invoice(ctx: &Ctx, place: &Place, invoice_id: &str, change: InvoiceChange) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let Some(before) = snap(db, "invoice", &place.into(), invoice_id, true).await? else { return Ok(()) };
    let mut counted = before.value.clone();
    counted.insert("paid_micros".into(), json!(num(before.value.get("paid_micros").unwrap_or(&Value::Null)) + change.paid));
    let sold = if !paid_of(&before.value) && paid_of(&counted) { sold_from_stock(ctx, place, before.value.get("lines")).await? } else { None };
    db.query(
        "UPDATE payments.invoices SET paid_micros = paid_micros + $4, processing_micros = processing_micros + $5, refunded_micros = refunded_micros + $6, lines = coalesce($7, lines), version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), invoice_id, change.paid, change.processing, change.refunded, sold],
    )
    .await?;
    let after = log_place(ctx, "invoice", place, invoice_id, Some(&before)).await?;
    let paid_now = num(after.value.get("paid_micros").unwrap_or(&Value::Null)) - num(before.value.get("paid_micros").unwrap_or(&Value::Null));
    let field = |k: &str| after.value.get(k).cloned().unwrap_or(Value::Null);
    let news = field("contact_id").as_str().filter(|_| paid_now > 0 && field("subscription_id").is_null()).map(|contact_id| {
        let shown = |micros: i64| format(micros, field("currency").as_str().unwrap_or_default());
        let left = num(&field("total_micros")) - num(&field("paid_micros"));
        contact_news(
            MODULE,
            contact_id,
            format!("{{about}} paid {} on invoice {}", shown(paid_now), field("number").as_str().unwrap_or_default()),
            if left > 0 { format!("{} left to pay", shown(left)) } else { "Paid in full".to_owned() },
            Some(["invoice", invoice_id, "payments.invoices.send"]),
        )
    });
    if paid_now > 0 && !paid_of(&after.value) {
        let mut extra = Map::new();
        extra.insert("amountPaid".into(), json!(paid_now));
        extra.extend(news.clone().map(|news| ("attention".to_owned(), news)));
        invoice_event(ctx, place, "payments.invoice.partly-paid", invoice_id, &after.value, extra).await?;
    }
    if !paid_of(&before.value) && paid_of(&after.value) {
        paid_in_full(ctx, place, invoice_id, &after.value, news).await?;
    }
    Ok(())
}

pub async fn paid_in_full(ctx: &Ctx, place: &Place, invoice_id: &str, value: &Map<String, Value>, news: Option<Value>) -> Result<(), Error> {
    let field = |k: &str| value.get(k).cloned().unwrap_or(Value::Null);
    let product_ids = products_of_prices(db_of(ctx)?, place, &price_ids(value.get("lines"))).await?;
    let mut resolved = crate::tools::estimates::accepted_keys(db_of(ctx)?, place, &Value::Object(value.clone())).await?;
    resolved.push(invoice_unpaid_key(invoice_id));
    let mut data = json!({
        "invoiceId": invoice_id,
        "contactId": field("contact_id"),
        "opportunityId": field("opportunity_id"),
        "amount": num(&field("total_micros")),
        "currency": field("currency"),
        "productIds": product_ids,
        "productId": product_ids,
        "attentionResolved": resolved,
    });
    if let Some(news) = news {
        data["attention"] = news;
    }
    record_event(ctx, "payments.invoice.paid", None, "invoice", invoice_id, data);
    Ok(())
}

pub async fn invoice_event(ctx: &Ctx, place: &Place, type_: &str, invoice_id: &str, value: &Map<String, Value>, extra: Map<String, Value>) -> Result<(), Error> {
    let field = |k: &str| value.get(k).cloned().unwrap_or(Value::Null);
    let total = num(&field("total_micros"));
    let due = (total - num(&field("paid_micros")) - num(&field("processing_micros"))).max(0);
    let product_ids = products_of_prices(db_of(ctx)?, place, &price_ids(value.get("lines"))).await?;
    let mut data = Map::new();
    data.insert("invoiceId".into(), json!(invoice_id));
    data.insert("number".into(), field("number"));
    data.insert("contactId".into(), field("contact_id"));
    data.insert("opportunityId".into(), field("opportunity_id"));
    data.insert("amount".into(), json!(total));
    data.insert("amountDue".into(), json!(due));
    data.insert("currency".into(), field("currency"));
    data.insert("productIds".into(), json!(product_ids));
    for (k, v) in extra {
        data.insert(k, v);
    }
    record_event(ctx, type_, None, "invoice", invoice_id, Value::Object(data));
    Ok(())
}

pub async fn products_of_prices(db: &Db, place: &Place, price_ids: &[String]) -> Result<Vec<String>, Error> {
    if price_ids.is_empty() {
        return Ok(Vec::new());
    }
    let unique = crate::util::unique(price_ids.iter().cloned());
    let found = sql_rows(
        db,
        "SELECT DISTINCT product_id FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY product_id",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), crate::util::ids(&unique)],
    )
    .await?;
    Ok(found.iter().map(|r| st(r, "product_id")).collect())
}

async fn back_on_gift_card(ctx: &Ctx, place: &Place, payment: &Value, refund_id: &str, amount_micros: i64) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let card = match s(payment, "gift_card_id").filter(|g| !g.is_empty()) {
        Some(gift) => {
            sql_one(
                db,
                "SELECT id, currency, order_id FROM payments.gift_cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), gift.as_str()],
            )
            .await?
        }
        None => None,
    };
    let Some(card) = card.filter(|c| st(c, "currency") == st(payment, "currency")) else {
        return Err(invalid("paymentId", "This payment came off a gift card that is no longer here, so there is nowhere to put the refund back.").into());
    };
    let card_id = st(&card, "id");
    let before = snap_place(db, "gift-card", place, &card_id).await?;
    db.query(
        "UPDATE payments.gift_cards SET balance_micros = balance_micros + $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), card_id.as_str(), amount_micros],
    )
    .await?;
    log_place(ctx, "gift-card", place, &card_id, before.as_ref()).await?;
    cut_sold(ctx, place, filled(&card, "order_id").as_deref(), refund_id, 0, &[]).await
}

pub fn invoice_share(payment: &Value) -> i64 {
    (n(payment, "amount_micros") - n(payment, "tip_micros") - n(payment, "fee_micros")).max(0)
}

pub fn invoice_refunded(payment: &Value, refunded_micros: i64) -> i64 {
    refunded_micros.max(0).min(invoice_share(payment))
}

pub fn refundable_micros(payment: &Value, lost_micros: i64) -> i64 {
    let fee = n(payment, "fee_micros");
    let besides = n(payment, "refunded_micros") - n(payment, "fee_refunded_micros");
    if st(payment, "status") == "succeeded" { (n(payment, "amount_micros") - fee - besides - lost_micros.max(0)).max(0) } else { 0 }
}

pub fn disputes_of(sub_account_id: &str, account_id: &str, payment_id: &str) -> String {
    let soonest = |column: &str| format!("(array_agg(d.{column} ORDER BY d.answer_link IS NULL, d.answer_by, d.updated_at DESC))[1] AS {column}");
    format!(
        "SELECT CASE WHEN bool_or(d.stage = 'lost') THEN 'lost' WHEN bool_or(d.stage NOT IN ('inquiry', 'closed', 'won')) THEN 'created' WHEN bool_or(d.stage = 'inquiry') THEN 'inquiry' WHEN bool_or(d.stage = 'won') THEN 'won' WHEN count(*) > 0 THEN 'closed' END AS stage,
          coalesce(sum(d.amount_micros) FILTER (WHERE d.stage = 'lost'), sum(d.amount_micros) FILTER (WHERE d.stage = 'created'), sum(d.amount_micros)) AS amount_micros,
          {}, {}, {}
     FROM payments.payment_disputes d WHERE d.sub_account_id = {sub_account_id} AND d.account_id = {account_id} AND d.payment_id = {payment_id}",
        soonest("reason"),
        soonest("answer_by"),
        soonest("answer_link"),
    )
}

pub async fn lost_to_dispute(db: &Db, place: &Place, payment_id: &str) -> Result<i64, Error> {
    let lost = sql_one(
        db,
        &format!("SELECT x.amount_micros FROM ({}) x WHERE x.stage = 'lost'", disputes_of("$1", "$2", "$3")),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id],
    )
    .await?;
    Ok(lost.map_or(0, |l| n(&l, "amount_micros")))
}

pub async fn took_payment(db: &Db, place: &Place, payment_account_id: &str) -> Result<Option<Value>, Error> {
    sql_one(db, "SELECT * FROM payments.accounts WHERE account_id = $1 AND id = $2", params![place.account_id.as_str(), payment_account_id]).await
}

fn refund_request(account: &Value, provider_payment_id: &str, amount_micros: i64, key: &str) -> RefundRequest {
    RefundRequest { provider_account_id: st(account, "provider_account_id"), payment_id: provider_payment_id.to_owned(), amount_micros, idempotency_key: key.to_owned() }
}

fn refund_status(status: Option<RefundAnswerStatus>, retried: bool) -> &'static str {
    match status {
        Some(RefundAnswerStatus::Succeeded) => "succeeded",
        None if !retried => "succeeded",
        _ => "pending",
    }
}

pub async fn booked_since(ctx: &Ctx, place: &Place, payment: &Value) -> Result<bool, Error> {
    let key = format!("{}:refund:{}", provider_operation(ctx), st(payment, "id"));
    let booked = "SELECT 1 AS one FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND provider_key = $4 AND reason = $5 AND deleted_at IS NULL";
    Ok(sql_one(db_of(ctx)?, booked, params![place.sub_account_id.as_str(), place.account_id.as_str(), s(payment, "payment_account_id"), key, REFUNDED_AT_PROVIDER]).await?.is_some())
}

pub struct Refunded {
    pub refund_id: String,
    pub payment: Value,
}

pub async fn refund(ctx: &Ctx, deps: &Deps, place: &Place, payment: &Value, part_micros: i64, reason: Option<&str>, pressed: bool) -> Result<Refunded, Error> {
    let db = db_of(ctx)?;
    let payment_id = st(payment, "id");
    let held = payment_row(db, place, &payment_id, false).await?.unwrap_or_else(|| payment.clone());
    let fee_micros = refund_fee_share(&held, part_micros);
    let amount_micros = part_micros + fee_micros;
    let currency = st(payment, "currency");
    ctx.services.costs(CostEstimate { amount_micros, currency: currency.clone(), description: "Money refunded".into() }).await?;
    let account = match s(payment, "payment_account_id").filter(|a| !a.is_empty()) {
        Some(id) => took_payment(db, place, &id).await?,
        None => None,
    };
    let id = madops_base::ids::new_id();
    let mut status = "succeeded";
    let mut provider_refund_id: Option<String> = None;
    let mut provider_key: Option<String> = None;
    let provider_payment_id = s(payment, "provider_payment_id").filter(|p| !p.is_empty());
    if st(payment, "method") == "gift-card" {
        back_on_gift_card(ctx, place, payment, &id, amount_micros).await?;
    } else if let (Some(account), Some(provider_payment_id)) = (&account, &provider_payment_id) {
        let provider = provider_of(deps, &st(account, "provider")).await?;
        let account_id = st(account, "id");
        let own_key = format!("{}:refund:{payment_id}", provider_operation(ctx));
        let booked = booked_since(ctx, place, payment).await?;
        let anew = pressed && amount_micros * 2 > n(&held, "amount_micros");
        let key = if !anew && !booked && refundable_micros(&held, 0) == part_micros {
            let made = sql_rows(db, "SELECT id FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND payment_id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id.as_str()]).await?;
            format!("refund:{payment_id}:{}:{amount_micros}", made.len())
        } else {
            own_key
        };
        provider_key = Some(key.clone());
        let request = refund_request(account, provider_payment_id, amount_micros, &key);
        lock_provider_key(db, &account_id, &key).await?;
        let earlier = sql_one(
            db,
            "SELECT * FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND provider_key = $4 AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), account_id.as_str(), key.as_str()],
        )
        .await?;
        if let Some(earlier) = earlier {
            let now = payment_row(db, place, &payment_id, false).await?.ok_or_else(|| Error::other("the payment vanished"))?;
            return Ok(Refunded { refund_id: st(&earlier, "id"), payment: now });
        }
        if let Some(id) = &ctx.operation_id
            && db.query_opt(
                "SELECT 1 FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND provider_key = $4",
                params![&place.sub_account_id, &place.account_id, &account_id, format!("{id}:refund:{payment_id}")],
            ).await?.is_some()
        {
            return Err(ToolError::new(ErrorCode::OperationConflict, "This operation id matches an earlier refund. Check that refund before refunding again.").into());
        }
        let tries = AtomicUsize::new(0);
        let answer = ask_provider_checked(if ctx.runs_again { Asked::Before } else { Asked::Never }, Case { what: "refund", provider: provider.id(), reference: &request.idempotency_key }, || {
            tries.fetch_add(1, Ordering::Relaxed);
            provider.refund(request.clone())
        })
        .await?;
        match answer {
            ProviderOutcome::Declined(refusal) => return Err(invalid("amount", format!("The provider refused the refund: {}", refusal.message)).into()),
            ProviderOutcome::Done(value) => {
                provider_refund_id = Some(value.id);
                status = refund_status(value.status, tries.into_inner() > 1);
            }
            ProviderOutcome::Unknown => status = "pending",
        }
    }
    record_refund(
        ctx,
        place,
        payment,
        RefundRecord { id: id.clone(), provider_refund_id, payment_account_id: s(payment, "payment_account_id"), amount_micros, fee_micros, status, reason: reason.map(str::to_owned), provider_key },
    )
    .await?;
    let after = payment_row(db, place, &payment_id, false).await?.ok_or_else(|| Error::other("the payment vanished"))?;
    Ok(Refunded { refund_id: id, payment: after })
}

pub async fn not_back_yet(ctx: &Ctx, place: &Place, once: &[String]) -> Result<bool, Error> {
    let held = "SELECT 1 FROM payments.payments p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND split_part(p.provider_key, ':', 1) = ANY ($3::text[]) AND p.duplicate AND p.deleted_at IS NULL
        AND (p.refunded_micros < p.amount_micros OR EXISTS (SELECT 1 FROM payments.refunds r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.payment_id = p.id AND r.status = 'pending' AND r.deleted_at IS NULL))";
    let askings: Vec<String> = once.iter().map(|once| operation_token(&ctx.tenant, once)).collect();
    Ok(db_of(ctx)?.query_opt(held, params![&place.sub_account_id, &place.account_id, askings]).await?.is_some())
}

pub fn refund_waits(path: &str) -> ToolError {
    let mut error = invalid(path, "An earlier charge for this has not been refunded yet.");
    error.retry_after_seconds = Some(60);
    error.reason = Some(REFUND_WAITS.into());
    error
}

pub const REFUND_WAITS: &str = "refund-waits";
pub const REFUNDED_AT_PROVIDER: &str = "Refunded at the provider.";

pub struct RefundRecord {
    pub id: String,
    pub provider_refund_id: Option<String>,
    pub payment_account_id: Option<String>,
    pub amount_micros: i64,
    pub fee_micros: i64,
    pub status: &'static str,
    pub reason: Option<String>,
    pub provider_key: Option<String>,
}

pub async fn record_refund(ctx: &Ctx, place: &Place, payment: &Value, refund: RefundRecord) -> Result<String, Error> {
    let db = db_of(ctx)?;
    let id = refund.id;
    let fee = refund.fee_micros;
    let payment_id = st(payment, "id");
    let currency = st(payment, "currency");
    db.query(
        "INSERT INTO payments.refunds (sub_account_id, account_id, id, payment_id, provider_refund_id, payment_account_id, amount_micros, currency, status, reason, created_at, provider_key, fee_micros)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            payment_id.as_str(),
            refund.provider_refund_id,
            refund.payment_account_id,
            refund.amount_micros,
            currency.as_str(),
            refund.status,
            refund.reason,
            iso_ms(ctx.now()),
            refund.provider_key,
            fee
        ],
    )
    .await?;
    log_place(ctx, "refund", place, &id, None).await?;
    let mut made = json!({ "refundId": id, "paymentId": payment_id, "contactId": get(payment, "contact_id"), "invoiceId": get(payment, "invoice_id"), "amount": refund.amount_micros, "currency": currency, "isNewMoney": is_new_money(payment), "from": came_from(db, place, payment).await? });
    if refund.status == "succeeded" && refunds_made_good(db, place, &payment_id).await? {
        made["attentionResolved"] = json!(format!("refund-failed:{payment_id}"));
    }
    record_event(ctx, "payments.refund.made", None, "refund", &id, made);
    let before = snap(db, "payment", &place.into(), &payment_id, true).await?;
    db.query(
        "UPDATE payments.payments SET refunded_micros = refunded_micros + $4, fee_refunded_micros = fee_refunded_micros + $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id.as_str(), refund.amount_micros, fee],
    )
    .await?;
    log_place(ctx, "payment", place, &payment_id, before.as_ref()).await?;
    let was = before.as_ref().map_or(0, |b| num(b.value.get("refunded_micros").unwrap_or(&Value::Null)) - num(b.value.get("fee_refunded_micros").unwrap_or(&Value::Null)));
    let off_invoice = invoice_refunded(payment, was + refund.amount_micros - fee) - invoice_refunded(payment, was);
    if let Some(invoice_id) = s(payment, "invoice_id").filter(|i| !i.is_empty()) {
        if !crate::util::b(payment, "duplicate") && off_invoice != 0 {
            apply_to_invoice(ctx, place, &invoice_id, InvoiceChange { refunded: off_invoice, ..InvoiceChange::default() }).await?;
        }
    }
    if refund.status == "succeeded" {
        refund_receipt(ctx, place, &id).await?;
    }
    Ok(id)
}

async fn refunds_made_good(db: &Db, place: &Place, payment_id: &str) -> Result<bool, Error> {
    let owed = sql_one(
        db,
        "SELECT 1 AS owed FROM payments.refunds f WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.payment_id = $3 AND f.status = 'failed' AND f.deleted_at IS NULL
           AND f.amount_micros > (SELECT coalesce(sum(r.amount_micros), 0) FROM payments.refunds r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.payment_id = $3
             AND r.status = 'succeeded' AND r.deleted_at IS NULL AND r.created_at >= f.created_at) LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id],
    )
    .await?;
    Ok(owed.is_none())
}

async fn refund_receipt(ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let about = ReceiptAbout { kind: "refund", id };
    if let Receipt::Ready { contact_id, words } = receipt_for(db, place, about).await? {
        if !defer_receipt(ctx, about) {
            tell_receipt(ctx, about, &contact_id, words).await?;
        }
    }
    Ok(())
}

pub async fn settle_refund(ctx: &Ctx, place: &Place, payment: &Value, refunded: &Value, status: &str, provider_refund_id: Option<&str>, reason: Option<&str>) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let refund_id = st(refunded, "id");
    if status == "pending" {
        if st(refunded, "status") != "pending" || provider_refund_id.is_none() || !get(refunded, "provider_refund_id").is_null() {
            return Ok(false);
        }
        let before = snap_place(db, "refund", place, &refund_id).await?;
        db.query(
            "UPDATE payments.refunds SET provider_refund_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), refund_id.as_str(), provider_refund_id],
        )
        .await?;
        log_place(ctx, "refund", place, &refund_id, before.as_ref()).await?;
        return Ok(true);
    }
    let succeeded = status == "succeeded";
    let was_status = st(refunded, "status");
    if was_status != "pending" && !(was_status == "succeeded" && !succeeded) {
        return Ok(false);
    }
    let before = snap_place(db, "refund", place, &refund_id).await?;
    let failure = if succeeded { None } else { Some(reason.unwrap_or("The provider could not make the refund.").to_owned()) };
    db.query(
        "UPDATE payments.refunds SET status = $4, failure = $5, provider_refund_id = COALESCE(provider_refund_id, $6), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), refund_id.as_str(), status, failure, provider_refund_id],
    )
    .await?;
    log_place(ctx, "refund", place, &refund_id, before.as_ref()).await?;
    let mut settled = vec![format!("refund-unknown:{refund_id}")];
    if succeeded && refunds_made_good(db, place, &st(payment, "id")).await? {
        settled.push(format!("refund-failed:{}", st(payment, "id")));
    }
    record_event(ctx, "payments.refund.settled", Some(&place.sub_account_id), "refund", &refund_id, json!({ "refundId": refund_id, "paymentId": get(payment, "id"), "status": status, "attentionResolved": settled }));
    if succeeded {
        refund_receipt(ctx, place, &refund_id).await?;
    } else {
        refund_undone(ctx, place, payment, &refund_id).await?;
        let back = n(refunded, "amount_micros");
        let fee_back = n(refunded, "fee_micros");
        let payment_id = st(payment, "id");
        let p_before = snap_place(db, "payment", place, &payment_id).await?;
        db.query(
            "UPDATE payments.payments SET refunded_micros = refunded_micros - $4, fee_refunded_micros = fee_refunded_micros - $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id.as_str(), back, fee_back],
        )
        .await?;
        log_place(ctx, "payment", place, &payment_id, p_before.as_ref()).await?;
        cut_sold(ctx, place, filled(payment, "order_id").as_deref(), &format!("undone:{refund_id}"), 0, &[]).await?;
        let was = p_before.as_ref().map_or(0, |b| num(b.value.get("refunded_micros").unwrap_or(&Value::Null)) - num(b.value.get("fee_refunded_micros").unwrap_or(&Value::Null)));
        let on_invoice = invoice_refunded(payment, was - (back - fee_back)) - invoice_refunded(payment, was);
        if let Some(invoice_id) = s(payment, "invoice_id").filter(|i| !i.is_empty()) {
            if !crate::util::b(payment, "duplicate") && on_invoice != 0 {
                apply_to_invoice(ctx, place, &invoice_id, InvoiceChange { refunded: on_invoice, ..InvoiceChange::default() }).await?;
            }
        }
        let why = split_details(reason.unwrap_or("the provider gave no reason"));
        let sold = filled(payment, "order_id").or(filled(payment, "subscription_id")).is_some();
        let back = if sold { " Any access, visits or gift card balance it ended comes back for the time already paid, unless the subscription has ended since." } else { "" };
        let said = format!("A refund of {} failed: {}{back}", format(n(refunded, "amount_micros"), &st(refunded, "currency")), sentence_end(&why.plain));
        business_event(ctx, "payments.needs-attention", Some(&place.sub_account_id), json!({ "paymentId": payment_id, "refundId": refund_id, "message": with_details(&said, why.details.as_deref()) }));
    }
    Ok(true)
}

pub async fn refund_word(provider: &Arc<dyn PaymentProvider>, account: &Value, payment: &Value, refunded: &Value) -> Result<Option<FoundRefund>, Error> {
    let (Some(payment_id), Some(key)) = (s(payment, "provider_payment_id"), s(refunded, "provider_key")) else { return Ok(None) };
    let request = FindRefundRequest {
        provider_account_id: st(account, "provider_account_id"),
        payment_id,
        idempotency_key: key,
        expected: PaymentMatch { customer: s(payment, "provider_customer"), amount_micros: n(refunded, "amount_micros"), currency: st(refunded, "currency") },
    };
    match provider.find_refund(request).await {
        None => Ok(None),
        Some(Ok(found)) => Ok(found),
        Some(Err(error)) => Err(crate::common::provider_error(error)),
    }
}

pub async fn ask_refund_again(ctx: &Ctx, provider: &Arc<dyn PaymentProvider>, place: &Place, account: &Value, payment: &Value, refunded: &Value) -> Result<Option<&'static str>, Error> {
    let (Some(provider_payment_id), Some(key)) = (s(payment, "provider_payment_id"), s(refunded, "provider_key")) else { return Ok(None) };
    if st(refunded, "status") != "pending" {
        return Ok(None);
    }
    if ctx.now() - ms_of(get(refunded, "created_at")).unwrap_or(0) >= IDEMPOTENCY_WINDOW_MS {
        return Ok(None);
    }
    let request = refund_request(account, &provider_payment_id, n(refunded, "amount_micros"), &key);
    match ask_provider_checked(Asked::Before, Case { what: "refund", provider: provider.id(), reference: &request.idempotency_key }, || provider.refund(request.clone())).await? {
        ProviderOutcome::Unknown => Ok(None),
        ProviderOutcome::Declined(refusal) => {
            settle_refund(ctx, place, payment, refunded, "failed", None, Some(&format!("The provider refused the refund: {}", refusal.message))).await?;
            Ok(Some("failed"))
        }
        ProviderOutcome::Done(value) => {
            let status = refund_status(value.status, true);
            settle_refund(ctx, place, payment, refunded, status, Some(&value.id), None).await?;
            Ok(Some(status))
        }
    }
}

pub const RECEIPT_DUE: &str = "payments.receipt.due";

pub const ORDER_PLACED: &str = "placed";
pub const RECEIPT_KINDS: [&str; 4] = ["payment", "order", "refund", ORDER_PLACED];

#[derive(Clone, Copy, Debug)]
pub struct ReceiptAbout<'a> {
    pub kind: &'a str,
    pub id: &'a str,
}

#[derive(Clone, Copy, Debug)]
pub enum Paid<'a> {
    Order,
    OrderNumber(&'a str),
    Payment,
    Subscription,
    Invoice(&'a str),
    For(&'a str),
}

impl Paid<'_> {
    fn said(self, language: &str) -> String {
        match self {
            Paid::Order => words(language, "server.receipt.yourOrder", &[]),
            Paid::OrderNumber(number) => words(language, "server.receipt.orderNumber", &[("number", number)]),
            Paid::Subscription => words(language, "server.receipt.yourSubscription", &[]),
            Paid::Invoice(number) => words(language, "server.receipt.invoice", &[("number", number)]),
            Paid::For(what) if language == "en" || what != CARD_CHARGE => what.to_owned(),
            Paid::Payment | Paid::For(_) => words(language, "server.receipt.yourPayment", &[]),
        }
    }
}

pub fn receipt_words(language: &'static str, what: Paid<'_>, amount_micros: i64, currency: &str, refund: Option<&str>, fee_micros: i64) -> Words {
    let amount = money_said(language, amount_micros, currency);
    let values = [("amount", amount.as_str()), ("what", &what.said(language)), ("fee", &money_said(language, fee_micros, currency)), ("reason", trim(refund.unwrap_or_default()))];
    let say = |key: &str| words(language, key, &values);
    let (subject, body, fee) = match refund {
        Some(_) => ("server.receipt.refundSubject", "server.receipt.refunded", "server.receipt.feeRefunded"),
        None => ("server.receipt.subject", "server.receipt.received", "server.receipt.fee"),
    };
    let reason = refund.filter(|r| !trim(r).is_empty()).map(|_| say("server.receipt.reason"));
    let fee = (fee_micros > 0).then(|| say(fee));
    Words { language, subject: say(subject), blocks: [Some(say(body)), reason, fee].into_iter().flatten().map(said).collect(), delivery: None, about: refund.is_none().then(|| (what.said(language), amount.clone())) }
}

#[allow(clippy::too_many_arguments)]
pub async fn receipt(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    about: ReceiptAbout<'_>,
    contact_id: Option<&str>,
    what: Paid<'_>,
    amount_micros: i64,
    currency: &str,
    refund: Option<&str>,
    deps: Option<&Deps>,
) -> Result<(), Error> {
    let Some(contact_id) = contact_id else { return Ok(()) };
    if defer_receipt(ctx, about) {
        return Ok(());
    }
    let language = place_language(db, place).await?;
    let mut words = receipt_words(language, what, amount_micros, currency, refund, 0);
    if about.kind == "payment" {
        let paid = sql_one(
            db,
            "SELECT fee_micros FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), about.id],
        )
        .await?;
        if let Some(paid) = paid.filter(|p| n(p, "fee_micros") > 0) {
            words = receipt_words(language, what, amount_micros, currency, refund, n(&paid, "fee_micros"));
        }
    }
    if about.kind == ORDER_PLACED {
        let Receipt::Ready { words, .. } = order_placed(db, place, about.id).await? else { return Ok(()) };
        return tell_receipt(ctx, about, contact_id, words).await;
    }
    if about.kind == "order" {
        if let Receipt::Ready { words: itemised, .. } = order_receipt(db, place, about.id).await? {
            words = itemised;
        }
        let review = match deps {
            None => None,
            Some(deps) => crate::product_reviews::receipt_review_line(deps, ctx, place, about.id).await?,
        };
        words.blocks.extend(review.map(said));
    }
    tell_receipt(ctx, about, contact_id, words).await
}

fn defer_receipt(ctx: &Ctx, about: ReceiptAbout<'_>) -> bool {
    if matches!(ctx.tenant.principal.kind, PrincipalKind::Visitor | PrincipalKind::Provider) {
        let mut data = Map::new();
        data.insert(format!("{}Id", about.kind), json!(about.id));
        record_event(ctx, RECEIPT_DUE, None, about.kind, about.id, Value::Object(data));
        return true;
    }
    false
}

async fn tell_receipt(ctx: &Ctx, about: ReceiptAbout<'_>, contact_id: &str, words: Words) -> Result<(), Error> {
    match send_receipt(ctx, about, contact_id.to_owned(), words).await {
        Err(error) if error.may_go_again().is_some() => Err(error),
        _ => Ok(()),
    }
}

async fn as_numbered(db: &Db, place: &Place, about: ReceiptAbout<'_>, words: Words) -> Result<Words, Error> {
    if !matches!(about.kind, "payment" | "order") {
        return Ok(words);
    }
    let kept = receipt_settings(&settings_of(db, place, false).await?);
    let number = match kept.numbered {
        Some((prefix, start)) => Some(numbered_from(db, place, "receipt", &prefix, start).await?),
        None => None,
    };
    let heading = [kept.title.or_else(|| number.is_some().then(|| self::words(words.language, "server.receipt.title", &[]))), number].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let mut blocks = words.blocks;
    if !heading.is_empty() {
        blocks.insert(0, said(heading));
    }
    Ok(Words { language: words.language, subject: kept.subject.unwrap_or(words.subject), blocks, ..words })
}

pub async fn send_receipt(ctx: &Ctx, about: ReceiptAbout<'_>, contact_id: String, words: Words) -> Result<Sent, Error> {
    let (db, place) = (db_of(ctx)?, place_of(ctx)?);
    let mut words = words;
    if about.kind != ORDER_PLACED {
        let day = long_day(words.language, &place_today(db, &place, ctx.now()).await?, place_country(db, &place).await?.as_deref());
        let (product, amount) = words.about.clone().unwrap_or_default();
        let Some(own) = message_text(&settings_of(db, &place, false).await?, "receipt", &[("product", &product), ("amount", &amount), ("date", &day)]) else {
            return Ok(Sent { sent: false, reason: Some("Receipts are turned off in payment settings.".to_owned()), stored: false, message_id: None, goes_at: None });
        };
        if let Some(own) = own.filter(|_| words.about.is_some()) {
            words.blocks[0] = said(own);
        }
    }
    let contact = contact_info(db, &place, Some(&contact_id)).await?;
    let given = given_email(db, &place, about.id, Some(&contact_id)).await?;
    let own = given_is_own(given.as_deref(), contact.as_ref()) == Some(true);
    let Some(way) = contact.and_then(|c| given.map(|to| ("email", to)).or_else(|| way_to(&c))) else {
        receipt_failed(about, NO_WAY);
        return Ok(Sent { sent: false, reason: Some(NO_WAY.to_owned()), stored: false, message_id: None, goes_at: None });
    };
    let mut words = as_numbered(db, &place, about, words).await?;
    if let Some(delivery) = words.delivery.filter(|_| own) {
        let after = words.blocks.iter().rposition(|b| matches!(b, EmailBlock::Rows { .. })).map_or(words.blocks.len(), |at| at + 1);
        words.blocks.insert(after, delivery);
    }
    let text = email_blocks_text(words.language, &words.blocks);
    let key = format!("receipt:{}:{}", about.kind, about.id);
    let email = Some((text.clone(), email_blocks_html(words.language, &words.blocks)));
    let result = tell(ctx, way, Message { contact_id, channel: "email".into(), to: None, subject: words.subject, body: text.clone(), key: Some(key), email, action: None }, text).await;
    let reason = match &result {
        Ok(sent) if sent.sent => return result,
        Err(error) if error.may_go_again().is_some() => return result,
        Ok(sent) => sent.reason.as_deref().unwrap_or("Not sent").to_owned(),
        Err(error) => error.to_string(),
    };
    receipt_failed(about, &reason);
    result
}

fn receipt_failed(about: ReceiptAbout<'_>, reason: &str) {
    eprintln!("{}", json!({ "level": "WARN", "message": "Receipt not sent", "recordKind": about.kind, "recordId": about.id, "reason": reason }));
}

pub async fn receipt_payment(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        "SELECT p.contact_id, p.status, p.method, p.amount_micros, p.currency, p.fee_micros, p.order_id, p.checkout_id, p.subscription_id, p.created_at, i.number AS invoice_number, o.number AS order_number, d.name AS product_name
       FROM payments.payments p
       LEFT JOIN payments.orders o ON o.sub_account_id = p.sub_account_id AND o.account_id = p.account_id AND o.id = p.order_id AND o.deleted_at IS NULL
       LEFT JOIN payments.invoices i ON i.sub_account_id = p.sub_account_id AND i.account_id = p.account_id AND i.id = p.invoice_id AND i.deleted_at IS NULL
       LEFT JOIN payments.subscriptions s ON s.sub_account_id = p.sub_account_id AND s.account_id = p.account_id AND s.id = p.subscription_id
       LEFT JOIN payments.prices r ON r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.price_id
       LEFT JOIN payments.products d ON d.sub_account_id = s.sub_account_id AND d.account_id = s.account_id AND d.id = coalesce((p.sale #>> '{items,0,productId}')::uuid, r.product_id)
      WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3 AND p.deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await
}

fn paid_for(payment: &Value) -> Paid<'_> {
    if let Some(number) = get(payment, "invoice_number").as_str() {
        return Paid::Invoice(number);
    }
    if let Some(number) = get(payment, "order_number").as_str() {
        return Paid::OrderNumber(number);
    }
    if !get(payment, "order_id").is_null() || !get(payment, "checkout_id").is_null() {
        return Paid::Order;
    }
    match get(payment, "product_name").as_str().filter(|name| !name.trim().is_empty()) {
        Some(name) => Paid::For(name),
        None if get(payment, "subscription_id").is_null() => Paid::Payment,
        None => Paid::Subscription,
    }
}

pub async fn receipt_for(db: &Db, place: &Place, about: ReceiptAbout<'_>) -> Result<Receipt, Error> {
    if about.kind == "order" {
        return order_receipt(db, place, about.id).await;
    }
    if about.kind == ORDER_PLACED {
        return order_placed(db, place, about.id).await;
    }
    let args = params![place.sub_account_id.as_str(), place.account_id.as_str(), about.id];
    if about.kind == "refund" {
        let refunded = sql_one(
            db,
            "SELECT f.payment_id, f.status, f.currency, f.reason, f.fee_micros, f.amount_micros - coalesce((
                    SELECT sum((c ->> 'amountMicros')::bigint)::bigint
                      FROM payments.payments p
                      JOIN payments.gift_cards g ON g.sub_account_id = p.sub_account_id AND g.account_id = p.account_id AND g.id = p.gift_card_id
                     CROSS JOIN jsonb_array_elements(g.refunds) c
                     WHERE p.sub_account_id = f.sub_account_id AND p.account_id = f.account_id AND p.id = f.payment_id AND c ->> 'id' = f.id::text), 0) AS amount_micros
               FROM payments.refunds f WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = $3 AND f.deleted_at IS NULL",
            args,
        )
        .await?;
        let Some(refunded) = refunded.filter(|r| st(r, "status") == "succeeded") else { return Ok(Receipt::Missing("No refund was made.")) };
        if n(&refunded, "amount_micros") == 0 {
            return Ok(Receipt::Missing("Nothing of the refund stayed on the gift card."));
        }
        let payment = receipt_payment(db, place, &st(&refunded, "payment_id")).await?;
        let Some((payment, contact_id)) = payment.and_then(|p| s(&p, "contact_id").filter(|c| !c.is_empty()).map(|c| (p, c))) else {
            return Ok(Receipt::Missing("The refund names no Contact."));
        };
        let reason = s(&refunded, "reason").unwrap_or_default();
        let mut words = receipt_words(place_language(db, place).await?, paid_for(&payment), n(&refunded, "amount_micros"), &st(&refunded, "currency"), Some(&reason), n(&refunded, "fee_micros"));
        if st(&payment, "method") == "gift-card" {
            words.blocks.insert(1, said(self::words(words.language, "server.receipt.backOnGiftCard", &[])));
        }
        return Ok(Receipt::Ready { contact_id, words });
    }
    let payment = receipt_payment(db, place, about.id).await?;
    let Some(payment) = payment.filter(|p| st(p, "status") == "succeeded") else { return Ok(Receipt::Missing("No payment was received.")) };
    let Some(contact_id) = s(&payment, "contact_id") else { return Ok(Receipt::Missing("The payment names no Contact.")) };
    let words = receipt_words(place_language(db, place).await?, paid_for(&payment), n(&payment, "amount_micros"), &st(&payment, "currency"), None, n(&payment, "fee_micros"));
    Ok(Receipt::Ready { contact_id, words })
}
