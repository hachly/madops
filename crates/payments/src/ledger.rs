// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::Place;
use madops_base::record::util::lock_key;
use madops_base::runtime::operations::operation_token;
use madops_base::seams::payment_providers::{
    CancelChargeRequest, ChargeAnswer, ChargeRequest, FindChargeRequest, FindRefundRequest, FoundCharge, FoundRefund, IDEMPOTENCY_WINDOW_MS, KeepCard, PayerCheck, PaymentMatch, PaymentProvider,
    ProviderError, ProviderOutcome, RefundAnswerStatus, RefundRequest, ask_provider_checked,
};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::CostEstimate;
use serde_json::{Map, Value, json};

use crate::common::{Message, Sent, business_event, contact_info, db_of, invalid, log_place, method_kind, provider_of, record_event, send_to_contact, snap, snap_place, sql_one, sql_rows};
use crate::deps::Deps;
use madops_base::shared::money::format;
use crate::order_receipt::{Receipt, Words, order_receipt};
use crate::processing_fees::refund_fee_share;
use crate::store::{payment_row, subscription_charge, unanswered};
use crate::util::{b, get, ms_of, n, num, s, st};

const CARD_METHODS: [&str; 3] = ["card", "apple-pay", "google-pay"];

pub fn provider_unknown(cause: Option<&Error>) -> ToolError {
    let said = cause.map_or_else(String::new, |e| format!(" ({e})"));
    let mut error = ToolError::new(
        ErrorCode::OperationInProgress,
        format!("The payment provider has not answered yet{said}. Retry with the same operation_id: it answers the same payment or refund, never a second one."),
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
    pub saved_token: Option<String>,
    pub keep_card: Option<KeepCard>,
    pub contact_id: Option<String>,
    pub customer: String,
    pub description: String,
    pub invoice_id: Option<String>,
    pub order_id: Option<String>,
    pub subscription_id: Option<String>,
    pub checkout_id: Option<String>,
    pub tax_micros: i64,
    pub tip_micros: i64,
    pub fee_micros: i64,
    pub path: String,
    pub key: Option<String>,
    pub idempotency_key: Option<String>,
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
            saved_token: None,
            keep_card: None,
            contact_id: None,
            customer: String::new(),
            description: String::new(),
            invoice_id: None,
            order_id: None,
            subscription_id: None,
            checkout_id: None,
            tax_micros: 0,
            tip_micros: 0,
            fee_micros: 0,
            path: String::new(),
            key: None,
            idempotency_key: None,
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
    let key = input.idempotency_key.clone().unwrap_or_else(|| format!("{}:{suffix}", provider_operation(ctx)));
    let request = ChargeRequest {
        provider_account_id: st(&input.account, "provider_account_id"),
        amount_micros: input.amount_micros,
        currency: input.currency.clone(),
        method: kind_of(&input.method)?,
        card: input.card.clone(),
        saved_token: input.saved_token.clone(),
        customer: input.customer.clone(),
        description: input.description.clone(),
        sub_account_id: Some(input.place.sub_account_id.clone()),
        idempotency_key: key.clone(),
        keep_card: if input.card.is_some() { input.keep_card.clone() } else { None },
        wallet_top_up: false,
    };
    let account_id = st(&input.account, "id");
    lock_provider_key(db, &account_id, &key).await?;
    if let Some(earlier) = keyed_payment(db, &input.place, &account_id, &key).await? {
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
    ctx.services.costs(CostEstimate { amount_micros: input.amount_micros, currency: input.currency.clone(), description: input.description.clone() }).await?;
    let answer = ask_provider_checked(|| provider.charge(request.clone())).await?;
    let done = match &answer {
        ProviderOutcome::Declined(refusal) => return Err(invalid(&input.path, format!("The payment was refused: {}", refusal.message)).into()),
        ProviderOutcome::Done(value) => Some(value.clone()),
        ProviderOutcome::Unknown(_) => None,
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
    let check = match &done {
        Some(ChargeAnswer::ActionRequired { check, .. }) => Some(check.clone()),
        _ => None,
    };
    if let Some(check) = &check {
        if input.saved_token.is_some() {
            ask_payer(ctx, db, &input.place, &row, check, &input.description).await?;
        }
    }
    let held = check.is_some();
    Ok(charged(row, check.as_ref(), held, false))
}

async fn ask_payer(ctx: &Ctx, db: &Db, place: &Place, payment: &Value, check: &PayerCheck, what: &str) -> Result<(), Error> {
    let Some(contact_id) = s(payment, "contact_id") else { return Ok(()) };
    let Some(contact) = contact_info(db, place, Some(&contact_id)).await? else { return Ok(()) };
    let Some(email) = contact.email.clone() else { return Ok(()) };
    let amount = format(n(payment, "amount_micros"), &st(payment, "currency"));
    let _ = send_to_contact(
        ctx,
        Message {
            contact_id: contact.id.clone(),
            channel: "email".into(),
            to: Some(email),
            subject: format!("Confirm your payment of {amount}"),
            body: format!("Your bank asks you to confirm a payment of {amount} ({what}) before it goes through. Nothing has been taken yet. Confirm it here: {}", check.url),
            key: Some(format!("check-{}", st(payment, "id"))),
            email: None,
            action: Some(("Confirm the payment".into(), check.url.clone())),
        },
    )
    .await;
    Ok(())
}

struct Word {
    id: String,
    status: &'static str,
    reason: Option<String>,
}

fn found_word(found: &FoundCharge) -> Word {
    match found {
        FoundCharge::Failed { id, reason } => Word { id: id.clone(), status: "failed", reason: Some(reason.clone()) },
        FoundCharge::Succeeded { id } => Word { id: id.clone(), status: "succeeded", reason: None },
        other => Word { id: other.id().to_owned(), status: "processing", reason: None },
    }
}

pub async fn provider_word(provider: &Arc<dyn PaymentProvider>, account: &Value, payment: &Value, by_key: bool) -> Result<Option<FoundCharge>, Error> {
    let Some(key) = s(payment, "provider_key") else { return Ok(None) };
    let payment_id = s(payment, "provider_payment_id");
    if !by_key && payment_id.is_none() {
        return Ok(None);
    }
    let request = FindChargeRequest {
        provider_account_id: st(account, "provider_account_id"),
        idempotency_key: key,
        payment_id: if by_key { None } else { payment_id },
        expected: PaymentMatch { customer: s(payment, "provider_customer"), amount_micros: n(payment, "amount_micros"), currency: st(payment, "currency") },
    };
    match provider.find_charge(request).await {
        None => Ok(None),
        Some(Ok(found)) => Ok(found),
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
    if input.idempotency_key.is_none() && !same {
        return Err(ToolError::new(ErrorCode::OperationConflict, "That operation id was already used for another payment. Send a new one.").into());
    }
    let refused = |row: &Value| s(row, "failure").unwrap_or_else(|| "the provider refused it".into());
    if st(&earlier, "status") == "failed" {
        return Err(invalid(&input.path, format!("The payment was refused: {}", refused(&earlier))).into());
    }
    if crate::util::b(&earlier, "duplicate") {
        return Err(invalid(&input.path, "The payment the provider took for this was refunded, because nothing it paid for was recorded. Pay again.").into());
    }
    if st(&earlier, "status") != "processing" || !get(&earlier, "checkout_id").is_null() {
        return Ok(charged(earlier, None, false, true));
    }
    let by_key = unanswered(&earlier);
    if !by_key || ctx.now() - ms_of(get(&earlier, "created_at")).unwrap_or(0) >= IDEMPOTENCY_WINDOW_MS {
        if !by_key && !CARD_METHODS.contains(&st(&earlier, "method").as_str()) {
            return Ok(charged(earlier, None, false, true));
        }
        let found = provider_word(provider, &input.account, &earlier, by_key).await.unwrap_or(None);
        let found = match found {
            None => return Ok(charged(earlier, None, true, true)),
            Some(FoundCharge::Processing { .. }) if by_key => return Ok(charged(earlier, None, true, true)),
            Some(FoundCharge::ActionRequired { id, check }) => {
                let row = if by_key { settle_charge(ctx, &input.place, &earlier, Some(&id), "processing", None).await? } else { earlier };
                return Ok(charged(row, Some(&check), true, true));
            }
            Some(found) => found,
        };
        let word = found_word(&found);
        let settled = settle_charge(ctx, &input.place, &earlier, Some(&word.id), word.status, word.reason.as_deref()).await?;
        if st(&settled, "status") == "failed" {
            return Err(invalid(&input.path, format!("The payment was refused: {}", refused(&settled))).into());
        }
        return Ok(charged(settled, None, false, true));
    }
    let again = ChargeRequest { amount_micros: n(&earlier, "amount_micros"), currency: st(&earlier, "currency"), ..request.clone() };
    let answer = ask_provider_checked(|| provider.charge(again.clone())).await?;
    match answer {
        ProviderOutcome::Unknown(_) => Ok(charged(earlier, None, false, true)),
        ProviderOutcome::Declined(refusal) => {
            settle_charge(ctx, &input.place, &earlier, None, "failed", Some(&refusal.message)).await?;
            Err(invalid(&input.path, format!("The payment was refused: {}", refusal.message)).into())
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
        "UPDATE payments.payments SET provider_payment_id = COALESCE(provider_payment_id, $4), status = $5, failure = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), provider_payment_id, status, failure.clone()],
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
    let part = invoice_share(payment);
    if let Some(invoice_id) = s(payment, "invoice_id").filter(|i| !i.is_empty()) {
        if !crate::util::b(payment, "duplicate") {
            let change = if status == "succeeded" { InvoiceChange { processing: -part, paid: part, refunded: 0 } } else { InvoiceChange { processing: -part, ..InvoiceChange::default() } };
            apply_to_invoice(ctx, place, &invoice_id, change).await?;
        }
    }
    if status == "failed" {
        business_event(
            ctx,
            "payments.needs-attention",
            Some(&place.sub_account_id),
            json!({ "paymentId": id, "message": format!("A payment of {amount} failed: {}", sentence_end(reason.unwrap_or("the provider gave no reason"))) }),
        );
    }
    Ok(after)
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
        json!({ "paymentId": id, "contactId": get(payment, "contact_id"), "status": status, "reason": reason }),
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
    pub status: String,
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
       contact_id, invoice_id, order_id, subscription_id, checkout_id, gift_card_id, duplicate, created_at, provider_key, tax_micros, tip_micros, fee_micros, provider_customer)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
       coalesce($14::uuid, (SELECT i.subscription_id FROM payments.invoices i WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.id = $12::uuid)),
       $15, $16, $17, $18, $19, $20, $21, $22, $23)",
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
            input.provider_customer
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

pub async fn succeeded_event(ctx: &Ctx, place: &Place, payment: &Value) -> Result<(), Error> {
    let invoice = match s(payment, "invoice_id") {
        None => None,
        Some(invoice_id) => {
            sql_one(
                db_of(ctx)?,
                "SELECT opportunity_id FROM payments.invoices WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), invoice_id.as_str()],
            )
            .await?
        }
    };
    let id = st(payment, "id");
    record_event(
        ctx,
        "payments.payment.succeeded",
        Some(&place.sub_account_id),
        "payment",
        &id,
        json!({
            "paymentId": id,
            "contactId": get(payment, "contact_id"),
            "amountMicros": n(payment, "amount_micros"),
            "currency": get(payment, "currency"),
            "paidAt": crate::util::iso(get(payment, "created_at")),
            "opportunityId": invoice.as_ref().map_or(Value::Null, |i| get(i, "opportunity_id").clone()),
        }),
    );
    if subscription_charge(payment) && !b(payment, "duplicate") {
        let first = sql_one(
            db_of(ctx)?,
            "WITH RECURSIVE history(id, checkout_id) AS (
                SELECT id, checkout_id FROM payments.subscriptions
                 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL
                   AND status <> 'cancelled' AND NOT (cancel_at_period_end AND retrying)
                UNION
                SELECT s.id, s.checkout_id FROM payments.subscriptions s JOIN history h ON h.id = s.moved_to_id
                 WHERE s.sub_account_id = $1 AND s.account_id = $2
             )
             SELECT 1 FROM history
              WHERE NOT EXISTS (SELECT 1 FROM history WHERE checkout_id IS NOT NULL)
                AND NOT EXISTS (
                    SELECT 1 FROM payments.payments p JOIN history h ON h.id = p.subscription_id
                     WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id <> $4
                       AND p.invoice_id IS NULL AND p.status = 'succeeded' AND NOT p.duplicate AND p.deleted_at IS NULL
                ) LIMIT 1",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), get(payment, "subscription_id"), id.as_str()],
        )
        .await?;
        if first.is_some() && !get(payment, "contact_id").is_null() && !defer_receipt(ctx, ReceiptAbout { kind: "payment", id: &id }) {
            crate::renewals::queue_first_receipt(ctx, &st(payment, "subscription_id"), &id).await?;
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

fn paid_of(v: &Map<String, Value>) -> bool {
    let total = num(v.get("total_micros").unwrap_or(&Value::Null));
    num(v.get("paid_micros").unwrap_or(&Value::Null)) >= total && total > 0
}

fn price_ids(lines: Option<&Value>) -> Vec<String> {
    match lines {
        Some(Value::Array(items)) => items.iter().filter_map(|l| l.get("priceId").and_then(Value::as_str).map(str::to_owned)).collect(),
        _ => Vec::new(),
    }
}

pub async fn apply_to_invoice(ctx: &Ctx, place: &Place, invoice_id: &str, change: InvoiceChange) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let Some(before) = snap(db, "invoice", &place.into(), invoice_id, true).await? else { return Ok(()) };
    db.query(
        "UPDATE payments.invoices SET paid_micros = paid_micros + $4, processing_micros = processing_micros + $5, refunded_micros = refunded_micros + $6, version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), invoice_id, change.paid, change.processing, change.refunded],
    )
    .await?;
    let after = log_place(ctx, "invoice", place, invoice_id, Some(&before)).await?;
    let paid_now = num(after.value.get("paid_micros").unwrap_or(&Value::Null)) - num(before.value.get("paid_micros").unwrap_or(&Value::Null));
    if paid_now > 0 && !paid_of(&after.value) {
        let mut extra = Map::new();
        extra.insert("amountPaid".into(), json!(paid_now));
        invoice_event(ctx, place, "payments.invoice.partly-paid", invoice_id, &after.value, extra).await?;
    }
    if !paid_of(&before.value) && paid_of(&after.value) {
        let product_ids = products_of_prices(db, place, &price_ids(after.value.get("lines"))).await?;
        record_event(
            ctx,
            "payments.invoice.paid",
            None,
            "invoice",
            invoice_id,
            json!({
                "invoiceId": invoice_id,
                "contactId": after.value.get("contact_id").cloned().unwrap_or(Value::Null),
                "amount": num(after.value.get("total_micros").unwrap_or(&Value::Null)),
                "currency": after.value.get("currency").cloned().unwrap_or(Value::Null),
                "productIds": product_ids,
                "productId": product_ids,
            }),
        );
    }
    Ok(())
}

pub async fn invoice_event(ctx: &Ctx, place: &Place, type_: &str, invoice_id: &str, value: &Map<String, Value>, extra: Map<String, Value>) -> Result<(), Error> {
    let field = |k: &str| value.get(k).cloned().unwrap_or(Value::Null);
    let total = num(&field("total_micros"));
    let due = (total - num(&field("paid_micros")) - num(&field("processing_micros"))).max(0);
    let product_ids = products_of_prices(db_of(ctx)?, place, &price_ids(value.get("lines"))).await?;
    let mut data = Map::new();
    data.insert("invoiceId".into(), json!(invoice_id));
    data.insert("contactId".into(), field("contact_id"));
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

async fn back_on_gift_card(ctx: &Ctx, place: &Place, payment: &Value, amount_micros: i64) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let card = match s(payment, "gift_card_id").filter(|g| !g.is_empty()) {
        Some(gift) => {
            sql_one(
                db,
                "SELECT id, currency FROM payments.gift_cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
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
    Ok(())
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
    format!(
        "SELECT CASE WHEN bool_or(d.stage = 'lost') THEN 'lost' WHEN bool_or(d.stage = 'created') THEN 'created' WHEN count(*) > 0 THEN 'won' END AS stage,
          coalesce(sum(d.amount_micros) FILTER (WHERE d.stage = 'lost'), sum(d.amount_micros) FILTER (WHERE d.stage = 'created'), sum(d.amount_micros)) AS amount_micros
     FROM payments.payment_disputes d WHERE d.sub_account_id = {sub_account_id} AND d.account_id = {account_id} AND d.payment_id = {payment_id}"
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

pub struct Refunded {
    pub refund_id: String,
    pub payment: Value,
}

pub async fn refund(ctx: &Ctx, deps: &Deps, place: &Place, payment: &Value, part_micros: i64, reason: Option<&str>) -> Result<Refunded, Error> {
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
    let mut status = "succeeded";
    let mut provider_refund_id: Option<String> = None;
    let mut provider_key: Option<String> = None;
    let provider_payment_id = s(payment, "provider_payment_id").filter(|p| !p.is_empty());
    if st(payment, "method") == "gift-card" {
        back_on_gift_card(ctx, place, payment, amount_micros).await?;
    } else if let (Some(account), Some(provider_payment_id)) = (&account, &provider_payment_id) {
        let provider = provider_of(deps, &st(account, "provider")).await?;
        let key = format!("{}:refund:{payment_id}", provider_operation(ctx));
        provider_key = Some(key.clone());
        let request = refund_request(account, provider_payment_id, amount_micros, &key);
        let account_id = st(account, "id");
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
        madops_base::money::check().await?;
        let (answer, retried) = match provider.refund(request.clone()).await {
            Err(ProviderError::Failed(_)) => (provider.refund(request).await, true),
            answer => (answer, false),
        };
        match answer {
            Err(ProviderError::Refusal(refusal)) => return Err(invalid("amount", format!("The provider refused the refund: {}", refusal.message)).into()),
            Ok(value) => {
                provider_refund_id = Some(value.id);
                status = refund_status(value.status, retried);
            }
            Err(ProviderError::Failed(_)) => status = "pending",
        }
    }
    let id = record_refund(
        ctx,
        place,
        payment,
        RefundRecord { provider_refund_id, payment_account_id: s(payment, "payment_account_id"), amount_micros, fee_micros, status, reason: reason.map(str::to_owned), provider_key },
    )
    .await?;
    let after = payment_row(db, place, &payment_id, false).await?.ok_or_else(|| Error::other("the payment vanished"))?;
    Ok(Refunded { refund_id: id, payment: after })
}

pub struct RefundRecord {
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
    let id = madops_base::ids::new_id();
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
    record_event(
        ctx,
        "payments.refund.made",
        None,
        "refund",
        &id,
        json!({ "refundId": id, "paymentId": payment_id, "contactId": get(payment, "contact_id"), "invoiceId": get(payment, "invoice_id"), "amount": refund.amount_micros, "currency": currency }),
    );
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

async fn refund_receipt(ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let about = ReceiptAbout { kind: "refund", id };
    if let Receipt::Ready { contact_id, words } = receipt_for(db, place, about).await? {
        if !defer_receipt(ctx, about) {
            email_receipt(ctx, db, place, about, &contact_id, words).await?;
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
    if succeeded {
        refund_receipt(ctx, place, &refund_id).await?;
    } else {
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
        let was = p_before.as_ref().map_or(0, |b| num(b.value.get("refunded_micros").unwrap_or(&Value::Null)) - num(b.value.get("fee_refunded_micros").unwrap_or(&Value::Null)));
        let on_invoice = invoice_refunded(payment, was - (back - fee_back)) - invoice_refunded(payment, was);
        if let Some(invoice_id) = s(payment, "invoice_id").filter(|i| !i.is_empty()) {
            if !crate::util::b(payment, "duplicate") && on_invoice != 0 {
                apply_to_invoice(ctx, place, &invoice_id, InvoiceChange { refunded: on_invoice, ..InvoiceChange::default() }).await?;
            }
        }
        business_event(
            ctx,
            "payments.needs-attention",
            Some(&place.sub_account_id),
            json!({
                "paymentId": payment_id,
                "refundId": refund_id,
                "message": format!("A refund of {} failed: {}", format(n(refunded, "amount_micros"), &st(refunded, "currency")), sentence_end(reason.unwrap_or("the provider gave no reason"))),
            }),
        );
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
    match ask_provider_checked(|| provider.refund(request.clone())).await? {
        ProviderOutcome::Unknown(_) => Ok(None),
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

pub const RECEIPT_KINDS: [&str; 3] = ["payment", "order", "refund"];

#[derive(Clone, Copy, Debug)]
pub struct ReceiptAbout<'a> {
    pub kind: &'a str,
    pub id: &'a str,
}

pub fn receipt_words(what: &str, amount_micros: i64, currency: &str, refund: Option<&str>, fee_micros: i64) -> Words {
    let amount = format(amount_micros, currency);
    let fee = if fee_micros > 0 {
        format!("\n\nProcessing fee{}: {}, included in {amount}.", if refund.is_some() { " refunded" } else { "" }, format(fee_micros, currency))
    } else {
        String::new()
    };
    match refund {
        Some(refund) => {
            let mut body = format!("We refunded {amount} for {what}.");
            let reason = madops_base::shared::js::trim(refund);
            if !reason.is_empty() {
                body.push_str(&format!("\n\nReason: {reason}"));
            }
            body.push_str(&fee);
            Words { subject: format!("Refund of {amount} for {what}"), body }
        }
        None => Words { subject: format!("Your receipt: {what}"), body: format!("We received {amount} for {what}.{fee}") },
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn receipt(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    about: ReceiptAbout<'_>,
    contact_id: Option<&str>,
    what: &str,
    amount_micros: i64,
    currency: &str,
    refund: Option<&str>,
    deps: Option<&Deps>,
) -> Result<(), Error> {
    let Some(contact_id) = contact_id else { return Ok(()) };
    if defer_receipt(ctx, about) {
        return Ok(());
    }
    let mut words = receipt_words(what, amount_micros, currency, refund, 0);
    if about.kind == "payment" {
        let paid = sql_one(
            db,
            "SELECT fee_micros FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), about.id],
        )
        .await?;
        if let Some(paid) = paid.filter(|p| n(p, "fee_micros") > 0) {
            words = receipt_words(what, amount_micros, currency, refund, n(&paid, "fee_micros"));
        }
    }
    if about.kind == "order" {
        if let Receipt::Ready { words: itemised, .. } = order_receipt(db, place, about.id).await? {
            words = itemised;
        }
        let review = match deps {
            None => None,
            Some(deps) => crate::product_reviews::receipt_review_line(deps, ctx, place, about.id).await?,
        };
        if let Some(review) = review {
            words.body = format!("{}\n\n{review}", words.body);
        }
    }
    email_receipt(ctx, db, place, about, contact_id, words).await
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

async fn email_receipt(ctx: &Ctx, db: &Db, place: &Place, about: ReceiptAbout<'_>, contact_id: &str, words: Words) -> Result<(), Error> {
    let Some(contact) = contact_info(db, place, Some(contact_id)).await?.filter(|c| c.email.is_some()) else {
        receipt_failed(about, "No email address for this Contact.");
        return Ok(());
    };
    // A failed email must not roll back a payment the provider already took.
    let _ = send_receipt(ctx, about, contact.id, contact.email, words).await;
    Ok(())
}

pub async fn send_receipt(ctx: &Ctx, about: ReceiptAbout<'_>, contact_id: String, to: Option<String>, words: Words) -> Result<Sent, Error> {
    let key = format!("receipt:{}:{}", about.kind, about.id);
    let result = send_to_contact(
        ctx,
        Message { contact_id, channel: "email".into(), to, subject: words.subject, body: words.body, key: Some(key), email: None, action: None },
    )
    .await;
    let reason = match &result {
        Ok(sent) if sent.sent => return result,
        Ok(sent) => sent.reason.as_deref().unwrap_or("Not sent").to_owned(),
        Err(error) => error.to_string(),
    };
    receipt_failed(about, &reason);
    result
}

fn receipt_failed(about: ReceiptAbout<'_>, reason: &str) {
    eprintln!("{}", json!({ "level": "WARN", "message": "Receipt not sent", "recordKind": about.kind, "recordId": about.id, "reason": reason }));
}

async fn receipt_payment(db: &Db, place: &Place, id: &str) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        "SELECT p.contact_id, p.status, p.amount_micros, p.currency, p.fee_micros, p.order_id, p.checkout_id, p.subscription_id, i.number AS invoice_number
       FROM payments.payments p
       LEFT JOIN payments.invoices i ON i.sub_account_id = p.sub_account_id AND i.account_id = p.account_id AND i.id = p.invoice_id AND i.deleted_at IS NULL
      WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3 AND p.deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await
}

fn paid_for(payment: &Value) -> String {
    if let Some(number) = s(payment, "invoice_number") {
        return format!("invoice {number}");
    }
    if !get(payment, "order_id").is_null() || !get(payment, "checkout_id").is_null() {
        return "your order".into();
    }
    if !get(payment, "subscription_id").is_null() { "your subscription".into() } else { "your payment".into() }
}

pub async fn receipt_for(db: &Db, place: &Place, about: ReceiptAbout<'_>) -> Result<Receipt, Error> {
    if about.kind == "order" {
        return order_receipt(db, place, about.id).await;
    }
    let args = params![place.sub_account_id.as_str(), place.account_id.as_str(), about.id];
    if about.kind == "refund" {
        let refunded = sql_one(
            db,
            "SELECT payment_id, status, amount_micros, currency, reason, fee_micros FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            args,
        )
        .await?;
        let Some(refunded) = refunded.filter(|r| st(r, "status") == "succeeded") else { return Ok(Receipt::Missing("No refund was made.")) };
        let payment = receipt_payment(db, place, &st(&refunded, "payment_id")).await?;
        let Some((payment, contact_id)) = payment.and_then(|p| s(&p, "contact_id").filter(|c| !c.is_empty()).map(|c| (p, c))) else {
            return Ok(Receipt::Missing("The refund names no Contact."));
        };
        let reason = s(&refunded, "reason").unwrap_or_default();
        let words = receipt_words(&paid_for(&payment), n(&refunded, "amount_micros"), &st(&refunded, "currency"), Some(&reason), n(&refunded, "fee_micros"));
        return Ok(Receipt::Ready { contact_id, words });
    }
    let payment = receipt_payment(db, place, about.id).await?;
    let Some(payment) = payment.filter(|p| st(p, "status") == "succeeded") else { return Ok(Receipt::Missing("No payment was received.")) };
    let Some(contact_id) = s(&payment, "contact_id") else { return Ok(Receipt::Missing("The payment names no Contact.")) };
    let words = receipt_words(&paid_for(&payment), n(&payment, "amount_micros"), &st(&payment, "currency"), None, n(&payment, "fee_micros"));
    Ok(Receipt::Ready { contact_id, words })
}
