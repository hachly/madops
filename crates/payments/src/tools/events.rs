// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use futures::FutureExt;
use madops_base::attention::fix_page;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Database, Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::record::Place;
use madops_base::kit::ingress::hmac_ingress_async;
use madops_base::kit::{Algorithm, Encoding, HmacIngressOptions, find_provider_connection};
use madops_base::params;
use madops_base::tenant::PrincipalKind;
use madops_base::seams::payment_providers::{
    FindRefundRequest, PaymentMatch, ProviderEvent, ProviderOutcome, RefundRequest, SubscriptionEndRequest, SubscriptionReference, SubscriptionReferenceKind, ask_provider_checked, parse_event, requirement_words,
};
use madops_base::tool::{ActionClass, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::common::{RowPlace, Snap, business_event, db_of, is_uuid, log_row, not_found, pay_tool, provider_error, record_event, records_named, snap, sql_one, sql_rows};
use crate::deps::{Deps, deps, deps_in};
use crate::ledger::{InvoiceChange, RecordInput, RefundRecord, apply_to_invoice, keyed_payment, lock_provider_key, provider_unknown, record, record_refund, refund, settle_refund};
use crate::processing_fees::fee_in_refund;
use crate::store::{due_of, invoice_row};
use crate::tools::card_links::card_saved;
use crate::tools::checks::{settle_payment, take_for_settle};
use crate::tools::payouts::payout_settled;
use crate::tools::subscriptions::provider_subscription_event;
use crate::money::format;
use crate::schemas::id;
use crate::util::{get, n, num, s, st};

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn int(v: &Value) -> i64 {
    match v.as_f64() {
        Some(n) if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 => n as i64,
        _ => 0,
    }
}

pub fn connection_ref(payment_account_id: &str, payload: &str) -> Option<String> {
    if payment_account_id != "platform" {
        return Some(payment_account_id.to_owned());
    }
    let event = parse_event(payload)?;
    let account_id = text(event.data.get("accountId").unwrap_or(&Value::Null))?;
    Some(format!("platform:{account_id}"))
}

pub async fn event_payment_account(db: &Db, provider: &str, provider_account_id: &str) -> Result<Option<String>, Error> {
    let found = sql_one(
        db,
        "SELECT id::text FROM payments.accounts WHERE provider = $1 AND provider_account_id = $2 AND deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1",
        params![provider, provider_account_id],
    )
    .await?;
    Ok(found.and_then(|f| f.get("id").and_then(Value::as_str).map(str::to_owned)))
}

fn provider_account_of(payload: &str, event: &ProviderEvent) -> Option<String> {
    let top = serde_json::from_str::<Value>(payload).ok().and_then(|v| v.get("account").cloned()).unwrap_or(Value::Null);
    text(&top).or_else(|| text(event.data.get("account").unwrap_or(&Value::Null)))
}

fn input_schema() -> madops_base::z::Schema {
    z::object([
        ("provider", z::string().min(1.0)),
        ("paymentAccountId", z::union(vec![id(), z::literal("platform")])),
        ("payload", z::string().min(2.0)),
        ("signature", z::string().min(1.0)),
    ])
}

const PASSES: [ErrorCode; 2] = [ErrorCode::OperationInProgress, ErrorCode::QuotaExceeded];

async fn receive(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let tenant = ctx.tenant.clone();
    let provider_id = st(&input, "provider");
    let payment_account_id = st(&input, "paymentAccountId");
    let payload = st(&input, "payload");
    let provider = deps.provider(&provider_id).await?;
    let event = parse_event(&payload);
    let (Some(provider), Some(event)) = (provider, event) else { return Err(not_found().into()) };
    let mut account: Option<Value> = None;
    if payment_account_id != "platform" {
        let found = sql_one(
            db,
            "SELECT * FROM payments.accounts WHERE account_id = $1 AND id = $2 AND provider = $3 AND deleted_at IS NULL FOR UPDATE",
            params![tenant.account_id.as_str(), payment_account_id.as_str(), provider.id()],
        )
        .await?;
        let Some(found) = found else { return Err(not_found().into()) };
        if let Some(own) = provider_account_of(&payload, &event) {
            if own != st(&found, "provider_account_id") {
                return Err(ToolError::new(ErrorCode::Unauthenticated, "This event is for another account at the provider, not the Payment account it names.").into());
            }
        }
        account = Some(found);
    }
    let sub_account_id = account.as_ref().and_then(|a| text(get(a, "sub_account_id")));
    let claimed = sql_one(
        db,
        "INSERT INTO payments.events (account_id, payment_account, event_id, sub_account_id, provider, type, applied, received_at)
         VALUES ($1, $2, $3, $4, $5, $6, false, clock_timestamp()) ON CONFLICT DO NOTHING RETURNING event_id",
        params![
            tenant.account_id.as_str(),
            payment_account_id.as_str(),
            event.id.as_str(),
            crate::util::opt(account.as_ref().and_then(|a| get(a, "sub_account_id").as_str().map(str::to_owned))),
            provider.id(),
            event.type_.as_str()
        ],
    )
    .await?;
    let mut applied = false;
    let mut failed: Vec<String> = Vec::new();
    if claimed.is_some() {
        let wallet_charge = event.type_ == "payment.succeeded" && event.data.get("walletTopUp") == Some(&Value::Bool(true));
        applied = match &account {
            Some(account) if !wallet_charge => apply(&ctx, &deps, account, &event).await?,
            _ => false,
        };
        if payment_account_id == "platform" || wallet_charge || event.type_.starts_with("dispute.") || event.type_.starts_with("refund.") {
            let handed = hand_off(&mut failed, "the Wallet", to_wallet(&ctx, provider.id(), &payment_account_id, &event).await)?;
            applied = handed || applied;
        }
        if payment_account_id == "platform" && matches!(event.type_.as_str(), "refund.succeeded" | "dispute.lost") {
            let handed = hand_off(&mut failed, "billing", to_billing(&ctx, provider.id(), &event).await)?;
            applied = handed || applied;
        }
        if applied {
            db.query(
                "UPDATE payments.events SET applied = true WHERE account_id = $1 AND payment_account = $2 AND event_id = $3",
                params![tenant.account_id.as_str(), payment_account_id.as_str(), event.id.as_str()],
            )
            .await?;
        }
    }
    let raw = madops_base::json::normalize_numbers(serde_json::from_str::<Value>(&payload).map_err(|e| Error::other(e.to_string()))?);
    let mut data = json!({
        "provider": provider.id(),
        "paymentAccountId": payment_account_id,
        "eventId": event.id,
        "eventType": event.type_,
        "applied": applied,
        "replay": claimed.is_none(),
        "event": raw,
    });
    if !failed.is_empty() {
        let platform = payment_account_id == "platform";
        data["attention"] = json!({
            "key": format!("payments-event:{}:{}", provider.id(), event.id),
            "kind": "payments-event",
            "title": format!("A {} event from your payment provider could not be applied", event.type_),
            "detail": failed.join(" "),
            "about": if platform { Value::Null } else { json!({ "kind": "payment-account", "id": payment_account_id }) },
            "fix": {
                "label": "Open payment settings",
                "tool": null,
                "input": null,
                "url": if platform { fix_page(None, "settings/billing") } else { fix_page(sub_account_id.as_deref(), "settings/payment-accounts") },
            },
            "right": { "module": "payments", "action": "manage-settings" },
            "forAccount": true,
        });
    }
    business_event(&ctx, "payments.provider-event", sub_account_id.as_deref(), data);
    Ok(json!({ "eventId": event.id, "type": event.type_, "applied": applied }))
}

fn hand_off(failed: &mut Vec<String>, part: &str, done: Result<bool, Error>) -> Result<bool, Error> {
    match done {
        Ok(applied) => Ok(applied),
        Err(Error::Tool(error)) if !PASSES.contains(&error.code) => {
            failed.push(format!("{part}: {}", error.message));
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

async fn applied_by(ctx: &Ctx, tool: &str, input: Value) -> Result<Option<Value>, Error> {
    match ctx.tools().call(tool, input).await? {
        CallResult::Ok { data, .. } => Ok(Some(data)),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(None),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn to_wallet(ctx: &Ctx, provider: &str, payment_account_id: &str, event: &ProviderEvent) -> Result<bool, Error> {
    let answer = applied_by(ctx, "wallet.provider-events.apply", json!({ "provider": provider, "paymentAccountId": payment_account_id, "eventId": event.id, "type": event.type_, "data": event.data })).await?;
    Ok(answer.is_some_and(|a| a.get("applied") == Some(&Value::Bool(true))))
}

async fn to_billing(ctx: &Ctx, provider: &str, event: &ProviderEvent) -> Result<bool, Error> {
    let answer = applied_by(ctx, "billing.provider-events.apply", json!({ "provider": provider, "eventId": event.id, "type": event.type_, "data": event.data })).await?;
    Ok(answer.is_some_and(|a| a.get("applied") == Some(&Value::Bool(true))))
}

async fn to_client_plans(ctx: &Ctx, deps: &Deps, account: &Value, event: &ProviderEvent) -> Result<bool, Error> {
    let Some(answer) = applied_by(
        ctx,
        "client-plans.provider-events.apply",
        json!({ "provider": st(account, "provider"), "paymentAccountId": st(account, "id"), "eventId": event.id, "type": event.type_, "data": event.data }),
    )
    .await?
    else {
        return Ok(false);
    };
    let applied = answer.get("applied") == Some(&Value::Bool(true));
    let refund = answer.get("refund").filter(|r| madops_base::js::truthy(r));
    let (true, Some(refund)) = (event.type_ == "payment.succeeded", refund) else { return Ok(applied) };
    let reason = refund.get("reason").and_then(Value::as_str).unwrap_or_default().to_owned();
    return_payment(ctx, deps, account, event, &reason, false).await?;
    Ok(true)
}

async fn return_payment(ctx: &Ctx, deps: &Deps, account: &Value, event: &ProviderEvent, reason: &str, sale: bool) -> Result<(), Error> {
    let Some(provider) = deps.provider(&st(account, "provider")).await? else { return Ok(()) };
    let data = &event.data;
    let field = |k: &str| data.get(k).cloned().unwrap_or(Value::Null);
    let subscription_id = text(&field("subscriptionId"));
    let checkout_id = text(&field("checkoutId"));
    let reference = match (subscription_id, checkout_id) {
        (Some(id), _) => Some(SubscriptionReference { kind: SubscriptionReferenceKind::Subscription, id }),
        (None, Some(id)) => Some(SubscriptionReference { kind: SubscriptionReferenceKind::Checkout, id }),
        _ => None,
    };
    let payment_id = text(&field("paymentId"));
    let amount_micros = int(&field("amountMicros"));
    let currency = text(&field("currency")).unwrap_or_else(|| "USD".to_owned());
    let provider_account_id = st(account, "provider_account_id");
    let mut refused: Vec<String> = Vec::new();
    if let (Some(reference), Some(subscriptions)) = (reference, provider.subscriptions()) {
        let provider_subscription_id = text(&field("providerSubscriptionId"));
        let request = SubscriptionEndRequest { provider_account_id: provider_account_id.clone(), reference, at_period_end: false, provider_subscription_id: Some(provider_subscription_id) };
        match ask_provider_checked(|| subscriptions.end(request.clone())).await? {
            ProviderOutcome::Unknown(error) => return Err(provider_unknown(Some(&error)).into()),
            ProviderOutcome::Declined(refusal) => refused.push(format!("The provider did not stop the subscription: {}", refusal.message)),
            ProviderOutcome::Done(()) => {}
        }
    }
    if let Some(payment_id) = payment_id.as_ref().filter(|_| amount_micros > 0) {
        let request = RefundRequest { provider_account_id: provider_account_id.clone(), payment_id: payment_id.clone(), amount_micros, idempotency_key: format!("returned:{payment_id}") };
        match ask_provider_checked(|| provider.refund(request.clone())).await? {
            ProviderOutcome::Unknown(error) => return Err(provider_unknown(Some(&error)).into()),
            ProviderOutcome::Declined(refusal) => refused.push(format!("The provider refused the refund: {}", refusal.message)),
            ProviderOutcome::Done(_) => {}
        }
    }
    if refused.is_empty() {
        return Ok(());
    }
    let account_id = st(account, "id");
    business_event(
        ctx,
        "payments.refund-failed",
        None,
        json!({
            "paymentAccountId": account_id,
            "providerPaymentId": payment_id,
            "attention": {
                "key": format!("refund-failed:{account_id}:{}", payment_id.clone().unwrap_or_else(|| event.id.clone())),
                "kind": "refund-failed",
                "title": format!("A payment of {} was taken for {}", format(amount_micros, &currency), if sale { "a sale that had already failed" } else { "a subscription that has ended" }),
                "detail": format!("{reason} {} {} the payment in the payment provider's own dashboard.", refused.join(" "), if sale { "Refund" } else { "Stop it and refund" }),
                "about": { "kind": "payment-account", "id": account_id },
                "deadline": null,
                "right": { "module": "payments", "action": "refund" },
            },
        }),
    );
    Ok(())
}

fn sale_snap(sale: &Value) -> Snap {
    Snap { value: crate::util::object(get(sale, "before").clone()), version: crate::util::num(get(sale, "version")) }
}

async fn apply(ctx: &Ctx, deps: &Deps, account: &Value, event: &ProviderEvent) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let data = &event.data;
    let field = |k: &str| data.get(k).cloned().unwrap_or(Value::Null);
    let account_id = st(account, "id");
    let sub_account_id = text(get(account, "sub_account_id"));
    let account_place = RowPlace::new(sub_account_id.clone(), st(account, "account_id"));
    if event.type_ == "account.updated" {
        let ready = field("ready") == Value::Bool(true);
        let requirements: Vec<String> = match field("requirements") {
            Value::Array(items) => items.iter().filter_map(|r| r.as_str().map(str::to_owned)).collect(),
            _ => Vec::new(),
        };
        let losses = match field("lossesCarriedBy").as_str() {
            Some(l @ ("provider" | "platform")) => Some(l.to_owned()),
            _ => None,
        };
        let why = field("disabledReason").as_str().unwrap_or_default().to_owned();
        let stopped = !ready && requirements.is_empty() && !why.is_empty() && !why.starts_with("requirements.") && !why.starts_with("action_required.");
        if st(account, "status") == "disconnected" {
            return Ok(false);
        }
        let before = snap(db, "payment-account", &account_place, &account_id, false).await?;
        db.query(
            "SELECT payments.account_status_set($1, $2, $3, $4)",
            params![account_id.as_str(), ready, madops_base::db::Param::array(&requirements), crate::util::opt(losses)],
        )
        .await?;
        log_row(ctx, "payment-account", &account_place, &account_id, before.as_ref()).await?;
        if !ready && !requirements.is_empty() {
            business_event(
                ctx,
                "payments.needs-attention",
                sub_account_id.as_deref(),
                json!({ "paymentAccountId": account_id, "message": format!("The payment provider still needs: {}. Finish its setup from Payments.", requirement_words(&requirements)) }),
            );
        } else if stopped {
            business_event(
                ctx,
                "payments.needs-attention",
                sub_account_id.as_deref(),
                json!({ "paymentAccountId": account_id, "message": format!("The payment provider stopped card payments on this account ({why}). Its own dashboard says what it needs; payments start again once it allows them.") }),
            );
        } else {
            business_event(
                ctx,
                "payments.account.updated",
                sub_account_id.as_deref(),
                json!({ "paymentAccountId": account_id, "ready": ready, "attentionResolved": format!("payments:payment-account:{account_id}") }),
            );
        }
        return Ok(true);
    }
    if sub_account_id.is_none() && event.type_ == "payment.succeeded" {
        let payment_id = text(&field("paymentId"));
        let sale = match &payment_id {
            Some(pid) => sql_one(
                db,
                "SELECT payments.account_sale_paid($1, $2, $3, $4, $5) AS s",
                params![account_id.as_str(), st(account, "provider"), pid.as_str(), int(&field("amountMicros")).to_string(), crate::util::opt(text(&field("currency")))],
            )
            .await?
            .map(|r| get(&r, "s").clone())
            .filter(|s| !s.is_null()),
            None => None,
        };
        if let Some(sale) = sale {
            log_row(ctx, "account-sale", &account_place, &st(&sale, "id"), Some(&sale_snap(&sale))).await?;
            let before = get(&sale, "before");
            business_event(
                ctx,
                "payments.account-sale.paid",
                None,
                json!({ "saleId": st(&sale, "id"), "buyerAccountId": get(before, "counterparty_account_id"), "reference": get(before, "reference"), "providerPaymentId": payment_id }),
            );
            return Ok(true);
        }
        if let Some(pid) = &payment_id {
            if deps.sale_charge_failed(&st(account, "account_id"), &account_id, pid).await? {
                return_payment(ctx, deps, account, event, "The payment for a sale to another Account went through after it had failed, so nothing was sold for it.", true).await?;
                return Ok(true);
            }
        }
    }
    if sub_account_id.is_none() && event.type_ == "payment.failed" {
        let payment_id = text(&field("paymentId"));
        let sale = match &payment_id {
            Some(pid) => sql_one(db, "SELECT payments.account_sale_failed($1, $2, $3) AS s", params![account_id.as_str(), st(account, "provider"), pid.as_str()])
                .await?
                .map(|r| get(&r, "s").clone())
                .filter(|s| !s.is_null()),
            None => None,
        };
        if let Some(sale) = sale {
            log_row(ctx, "account-sale", &account_place, &st(&sale, "id"), Some(&sale_snap(&sale))).await?;
            return Ok(true);
        }
    }
    if sub_account_id.is_none() {
        return to_client_plans(ctx, deps, account, event).await;
    }
    apply_in_place(ctx, deps, account, event).await
}

async fn apply_in_place(ctx: &Ctx, deps: &Deps, account: &Value, event: &ProviderEvent) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let data = &event.data;
    let field = |k: &str| data.get(k).cloned().unwrap_or(Value::Null);
    let place = Place { sub_account_id: st(account, "sub_account_id"), account_id: st(account, "account_id") };
    let account_id = st(account, "id");
    let payment_id = text(&field("paymentId"));
    let key = text(&field("idempotencyKey"));
    let settles = ["payment.", "refund.", "card.", "dispute.", "subscription."].iter().any(|p| event.type_.starts_with(p));
    let read = || event_names(db, &place, account, event, payment_id.as_deref(), key.as_deref());
    if settles {
        take_for_settle(ctx, &place, read).await?;
    }
    if let Some(key) = key.as_deref().filter(|_| event.type_.starts_with("payment.") || event.type_.starts_with("refund.")) {
        lock_provider_key(db, &account_id, key).await?;
        if settles {
            take_for_settle(ctx, &place, read).await?;
        }
    }
    let payment = match &payment_id {
        Some(pid) => {
            sql_one(
                db,
                "SELECT * FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND provider_payment_id = $4 AND deleted_at IS NULL FOR UPDATE",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), account_id.as_str(), pid.as_str()],
            )
            .await?
        }
        None => None,
    };
    match event.type_.as_str() {
        "card.saved" => card_saved(ctx, deps, account, &place, event).await,
        "payment.succeeded" | "payment.failed" => {
            let succeeded = event.type_ == "payment.succeeded";
            let kept = match field("savedCard") {
                Value::Object(card) if succeeded => Some(card),
                _ => None,
            };
            let card_kept = match kept {
                None => false,
                Some(card) => card_saved(ctx, deps, account, &place, &ProviderEvent { data: card, ..event.clone() }).await?,
            };
            let payment = match (payment, &key) {
                (Some(p), _) => Some(p),
                (None, None) => None,
                (None, Some(key)) => keyed_payment(db, &place, &account_id, key).await?,
            };
            Ok(payment_settled(ctx, deps, account, &place, payment, payment_id.as_deref(), key.as_deref(), succeeded, data).await? || card_kept)
        }
        "refund.succeeded" | "refund.failed" => refund_settled(ctx, deps, &place, account, payment.as_ref(), event.type_ == "refund.succeeded", data).await,
        "dispute.created" | "dispute.won" | "dispute.lost" => {
            let Some(payment) = payment else { return Ok(false) };
            let amount = field("amountMicros");
            let pid = st(&payment, "id");
            db.query(
                "SELECT payments.payment_dispute_set($1, $2, $3, $4)",
                params![pid.as_str(), &event.type_["dispute.".len()..], crate::util::opt(amount.is_number().then(|| int(&amount))), text(&field("disputeId")).unwrap_or_default()],
            )
            .await?;
            record_event(
                ctx,
                "payments.dispute",
                Some(&place.sub_account_id),
                "payment",
                &pid,
                json!({ "paymentId": pid, "providerPaymentId": get(&payment, "provider_payment_id"), "stage": event.type_, "amountMicros": int(&amount), "feeMicros": int(&field("feeMicros")) }),
            );
            Ok(true)
        }
        "payout.paid" | "payout.failed" => payout_settled(ctx, &place, account, &event.type_, data).await,
        "subscription.renewed" | "subscription.updated" => provider_subscription_event(ctx, &place, &account_id, &event.type_, data).await,
        _ => Ok(false),
    }
}

async fn event_names(db: &Db, place: &Place, account: &Value, event: &ProviderEvent, payment_id: Option<&str>, key: Option<&str>) -> Result<Value, Error> {
    let data = &event.data;
    let account_id = st(account, "id");
    let by_id = match payment_id {
        None => None,
        Some(pid) => {
            sql_one(
                db,
                "SELECT id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND provider_payment_id = $4 AND deleted_at IS NULL",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), account_id.as_str(), pid],
            )
            .await?
        }
    };
    let by_key = match key {
        Some(key) if by_id.is_none() => {
            sql_one(
                db,
                "SELECT id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND provider_key = $4 AND deleted_at IS NULL",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), account_id.as_str(), key],
            )
            .await?
        }
        _ => None,
    };
    let kept = data.get("savedCard").and_then(Value::as_object);
    let setup_id = if event.type_ == "card.saved" { data.get("setupId").and_then(text) } else { kept.and_then(|k| k.get("setupId")).and_then(text) };
    let link = match &setup_id {
        None => None,
        Some(setup_id) => {
            sql_one(
                db,
                "SELECT contact_id, subscription_id FROM payments.card_links WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND provider_setup_id = $4 AND deleted_at IS NULL",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), account_id.as_str(), setup_id.as_str()],
            )
            .await?
        }
    };
    let from_event = if event.type_.starts_with("subscription.") { data.get("subscriptionId").and_then(text) } else { None };
    let subscriptions: Vec<String> = [link.as_ref().and_then(|l| l.get("subscription_id")).and_then(Value::as_str).map(str::to_owned), from_event]
        .into_iter()
        .flatten()
        .filter(|id| is_uuid(id))
        .collect();
    let payment_ids: Vec<Value> = [by_id, by_key].into_iter().flatten().map(|r| get(&r, "id").clone()).collect();
    let mut also: Vec<Value> = link.iter().map(|l| get(l, "contact_id").clone()).collect();
    also.extend(records_named(db, place, "subscription", &subscriptions).await?.into_iter().map(Value::String));
    Ok(json!({ "paymentIds": payment_ids, "also": also }))
}

#[allow(clippy::too_many_arguments)]
async fn payment_settled(
    ctx: &Ctx,
    deps: &Deps,
    account: &Value,
    place: &Place,
    payment: Option<Value>,
    payment_id: Option<&str>,
    key: Option<&str>,
    succeeded: bool,
    data: &Map<String, Value>,
) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let field = |k: &str| data.get(k).cloned().unwrap_or(Value::Null);
    let reason = if succeeded { None } else { Some(text(&field("reason")).unwrap_or_else(|| "The payment failed.".to_owned())) };
    let given_up = payment.as_ref().is_some_and(|p| st(p, "status") == "failed") && succeeded;
    if let Some(payment) = payment.as_ref().filter(|_| !given_up) {
        return Ok(settle_payment(ctx, deps, place, payment, payment_id, succeeded, reason.as_deref()).await?.is_some());
    }
    if !succeeded {
        return Ok(false);
    }
    let invoice_id = text(&field("invoiceId"));
    let amount = int(&field("amountMicros"));
    let currency = text(&field("currency")).unwrap_or_else(|| "USD".to_owned());
    let Some(payment_id) = payment_id else { return Ok(false) };
    if amount <= 0 || (!given_up && invoice_id.is_none() && key.is_none()) {
        return Ok(false);
    }
    let account_id = st(account, "id");
    if given_up && let Some(payment) = &payment {
        let own_id = st(payment, "id");
        let recorded = sql_one(
            db,
            "SELECT id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND provider_payment_id = $4 AND id <> $5",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), account_id.as_str(), payment_id, own_id.as_str()],
        )
        .await?;
        if recorded.is_some() {
            return Ok(false);
        }
        if s(payment, "provider_payment_id").as_deref() == Some(payment_id) {
            let row_place = RowPlace::from(place);
            let before = snap(db, "payment", &row_place, &own_id, false).await?;
            db.query(
                "UPDATE payments.payments SET provider_payment_id = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), own_id.as_str()],
            )
            .await?;
            log_row(ctx, "payment", &row_place, &own_id, before.as_ref()).await?;
        }
    }
    let invoice = match &invoice_id {
        None => None,
        Some(invoice_id) => invoice_row(db, place, invoice_id, true).await?,
    };
    if invoice_id.is_some() && invoice.as_ref().is_none_or(|i| s(i, "payment_account_id").as_deref() != Some(account_id.as_str())) {
        return Ok(false);
    }
    let owes = invoice.as_ref().is_some_and(|i| st(i, "state") != "void" && due_of(i) >= amount);
    let contact_id = match &invoice {
        Some(invoice) => s(invoice, "contact_id"),
        None if given_up => payment.as_ref().and_then(|p| s(p, "contact_id")),
        None => None,
    };
    let note = if owes {
        None
    } else if let Some(invoice) = &invoice {
        Some(format!("A second charge for invoice {}, already paid; refunded at once.", crate::util::js_string(get(invoice, "number"))))
    } else if given_up {
        Some("A charge the provider took after it was given up (never received, or called off); refunded at once.".to_owned())
    } else {
        Some("A charge the provider took for a call that ended before it was recorded; refunded at once.".to_owned())
    };
    let row = record(
        ctx,
        place,
        RecordInput {
            provider_payment_id: Some(payment_id.to_owned()),
            provider_key: if given_up { None } else { key.map(str::to_owned) },
            provider_customer: text(&field("providerCustomer")),
            payment_account_id: Some(account_id.clone()),
            amount_micros: amount,
            currency,
            method: "card".into(),
            status: "succeeded".into(),
            contact_id,
            invoice_id: if owes { invoice.as_ref().and_then(|i| s(i, "id")) } else { None },
            note,
            duplicate: !owes,
            ..RecordInput::default()
        },
    )
    .await?;
    if owes && let Some(invoice) = &invoice {
        apply_to_invoice(ctx, place, &st(invoice, "id"), InvoiceChange { paid: amount, ..InvoiceChange::default() }).await?;
        return Ok(true);
    }
    let why = if invoice.is_some() {
        "A second charge for an invoice already paid."
    } else if given_up {
        "A charge taken after it was given up."
    } else {
        "A charge nothing here recorded."
    };
    refund(ctx, deps, place, &row, amount, Some(why)).await?;
    Ok(true)
}

fn not_yet(why: &str) -> Error {
    let mut error = ToolError::new(ErrorCode::OperationInProgress, format!("{why} Send the event again later."));
    error.retry_after_seconds = Some(300);
    error.into()
}

async fn answer_lost(ctx: &Ctx, place: &Place, account: &Value, amount: i64) -> Result<bool, Error> {
    let found = sql_one(
        db_of(ctx)?,
        "SELECT id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND status = 'processing' AND provider_payment_id IS NULL
        AND provider_key IS NOT NULL AND amount_micros >= $4 AND created_at > $5 AND deleted_at IS NULL LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(account, "id"), amount.max(0), madops_base::json::iso_ms(ctx.now() - 24 * 3_600_000)],
    )
    .await?;
    Ok(found.is_some())
}

async fn refund_settled(ctx: &Ctx, deps: &Deps, place: &Place, account: &Value, payment: Option<&Value>, succeeded: bool, data: &Map<String, Value>) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let field = |k: &str| data.get(k).cloned().unwrap_or(Value::Null);
    let refund_id = text(&field("refundId"));
    let amount = int(&field("amountMicros"));
    let key = text(&field("idempotencyKey"));
    let Some(payment) = payment else {
        if answer_lost(ctx, place, account, amount).await? {
            return Err(not_yet("The payment this refund is for is not known by its provider id yet."));
        }
        return Ok(false);
    };
    let pid = st(payment, "id");
    let account_id = st(account, "id");
    let base = |more: Vec<Param>| -> Vec<Param> {
        let mut all = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(pid.as_str())];
        all.extend(more);
        all
    };
    const WHERE: &str = "sub_account_id = $1 AND account_id = $2 AND payment_id = $3 AND deleted_at IS NULL";
    let mut known = match &refund_id {
        None => None,
        Some(rid) => sql_one(db, &format!("SELECT * FROM payments.refunds WHERE {WHERE} AND (provider_refund_id = $4 OR id::text = $4) FOR UPDATE"), &base(vec![Param::from(rid.as_str())])).await?,
    };
    if known.is_none()
        && let Some(key) = &key
    {
        known = sql_one(
            db,
            &format!("SELECT * FROM payments.refunds WHERE {WHERE} AND payment_account_id = $4 AND provider_key = $5 FOR UPDATE"),
            &base(vec![Param::from(account_id.as_str()), Param::from(key.as_str())]),
        )
        .await?;
    }
    if known.is_none() && amount > 0 && refund_id.is_none() && key.is_none() {
        known = sql_one(
            db,
            &format!("SELECT * FROM payments.refunds WHERE {WHERE} AND status = 'pending' AND provider_refund_id IS NULL AND provider_key IS NOT NULL AND amount_micros = $4 ORDER BY created_at, id LIMIT 1 FOR UPDATE"),
            &base(vec![Param::from(amount)]),
        )
        .await?;
    }
    if known.is_none()
        && key.is_none()
        && let Some(rid) = &refund_id
    {
        known = pending_refund_made_as(db, deps, place, account, payment, rid).await?;
    }
    if let Some(known) = known {
        return settle_refund(ctx, place, payment, &known, if succeeded { "succeeded" } else { "failed" }, refund_id.as_deref(), text(&field("reason")).as_deref()).await;
    }
    if !succeeded || amount <= 0 {
        return Ok(false);
    }
    if num(get(payment, "refunded_micros")) + amount > num(get(payment, "amount_micros")) {
        let pending = sql_one(db, &format!("SELECT id FROM payments.refunds WHERE {WHERE} AND status = 'pending' LIMIT 1"), &base(vec![])).await?;
        if pending.is_some() {
            return Err(not_yet("A refund of this payment is still waiting for the provider's word."));
        }
        return Ok(false);
    }
    record_refund(
        ctx,
        place,
        payment,
        RefundRecord {
            provider_refund_id: refund_id,
            payment_account_id: Some(account_id),
            amount_micros: amount,
            fee_micros: fee_in_refund(payment, amount),
            status: "succeeded",
            reason: Some("Refunded at the provider.".to_owned()),
            provider_key: None,
        },
    )
    .await?;
    Ok(true)
}

async fn pending_refund_made_as(db: &Db, deps: &Deps, place: &Place, account: &Value, payment: &Value, refund_id: &str) -> Result<Option<Value>, Error> {
    let Some(provider) = deps.provider(&st(account, "provider")).await? else { return Ok(None) };
    let Some(provider_payment_id) = s(payment, "provider_payment_id") else { return Ok(None) };
    let pending = sql_rows(
        db,
        "SELECT * FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND payment_id = $3 AND payment_account_id = $4 AND deleted_at IS NULL
        AND status = 'pending' AND provider_refund_id IS NULL AND provider_key IS NOT NULL ORDER BY created_at, id LIMIT 20",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(payment, "id"), st(account, "id")],
    )
    .await?;
    for row in &pending {
        let Some(key) = s(row, "provider_key") else { continue };
        let asked = FindRefundRequest {
            provider_account_id: st(account, "provider_account_id"),
            payment_id: provider_payment_id.clone(),
            idempotency_key: key,
            expected: PaymentMatch { customer: s(payment, "provider_customer"), amount_micros: n(row, "amount_micros"), currency: st(row, "currency") },
        };
        let found = match provider.find_refund(asked).await {
            None => return Ok(None),
            Some(Ok(found)) => found,
            Some(Err(error)) => return Err(provider_error(error)),
        };
        if found.map(|f| f.id).as_deref() != Some(refund_id) {
            continue;
        }
        return sql_one(
            db,
            "SELECT * FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'pending' AND provider_refund_id IS NULL FOR UPDATE",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), st(row, "id")],
        )
        .await;
    }
    Ok(None)
}

pub fn ingress(platform: &madops_base::Platform) -> madops_base::tool::SignedIngress {
    let pool = platform.database.app.clone();
    let find: madops_base::kit::ingress::Find = Arc::new(move |provider: String, reference: String| {
        let pool = pool.clone();
        async move {
            let db = Database::borrow(&pool).await?;
            find_provider_connection(&db, &provider, &reference).await
        }
        .boxed()
    });
    let seams = platform.seams.clone();
    hmac_ingress_async(
        HmacIngressOptions {
            find,
            connection: Arc::new(|input: &Value, _request| {
                let provider = input.get("provider").and_then(Value::as_str)?.to_owned();
                let reference = connection_ref(input.get("paymentAccountId").and_then(Value::as_str).unwrap_or_default(), input.get("payload").and_then(Value::as_str).unwrap_or_default())?;
                Some((provider, reference))
            }),
            accepts: Arc::new(|_| true),
            signed: Arc::new(|input: &Value, _request| input.get("payload").and_then(Value::as_str).map(str::to_owned)),
            signature: Arc::new(|input: &Value, _request| input.get("signature").and_then(Value::as_str).map(str::to_owned)),
            event_id: Arc::new(|signed: &str, _input: &Value| parse_event(signed).map(|e| e.id)),
            algorithm: Algorithm::Sha256,
            encoding: Encoding::Hex,
            timestamp: None,
            now: None,
            replayed: Some(Arc::new(|mut saved: Value| {
                if let Value::Object(map) = &mut saved {
                    map.insert("applied".into(), Value::Bool(false));
                }
                saved
            })),
            quota: None,
            after_region_loss: Some(Arc::new(|_input: &Value| "refetch")),
        },
        Arc::new(move |id| {
            let seams = seams.clone();
            async move { Ok(deps_in(&seams)?.provider(&id).await?.is_some()) }.boxed()
        }),
    )
}

pub fn tools() -> Vec<Tool> {
    vec![pay_tool(
        RoleAction::Create,
        Tool {
            name: "payments.events.receive",
            title: "Receive a payment provider event",
            description: "Takes an event the payment provider posts (an account ready, a payment or refund settled or failed, a dispute, a renewal, a card saved through a link), trusted only through its signature over the raw body with the secret of the Payment account it names. Each event applies once; a second delivery changes nothing. paymentAccountId is the Payment account the event is signed for, or \"platform\" for our own payment account.",
            input: input_schema(),
            output: z::object([("eventId", z::string()), ("type", z::string()), ("applied", z::boolean())]),
            scope: ToolScope::Either,
            tables: vec![
                "payments.events",
                "payments.accounts",
                "payments.payments",
                "payments.refunds",
                "payments.invoices",
                "payments.subscriptions",
                "payments.checkouts",
                "payments.orders",
                "payments.variants",
                "payments.coupons",
                "payments.gift_cards",
                "payments.cards",
                "payments.card_links",
                "plan_subscriptions",
                "plan_payments",
            ],
            action_class: ActionClass::Compensatable,
            principals: vec![PrincipalKind::Provider],
            examples: vec![json!({ "provider": "fake", "paymentAccountId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "payload": "{\"id\":\"evt_1\",\"type\":\"account.updated\",\"data\":{\"ready\":true}}", "signature": "00" })],
            handler: handler(receive),
            ..Tool::default()
        },
    )]
}
