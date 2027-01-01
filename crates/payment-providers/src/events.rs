// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::indexmap::IndexSet;
use madops_base::front::log::report_error;
use madops_base::js::encode_uri_component;
use madops_base::json::num;
use madops_base::seams::declared::payments::{StripeInbound, StripeScope};
use madops_base::seams::payment_providers::{DISPUTES_SHUT, KEYS_REFUSED, PROVIDER_UNAVAILABLE, ProviderError, ProviderEvent, SavedCardDetails};
use serde_json::{Value, json};

use crate::cards::{refund_failure, waits_for_payer};
use crate::client::*;
use crate::subscriptions::{iso_of, period_end};
use crate::{PLATFORM, Stripe};

const ENDPOINT_EVENTS: [&str; 11] = [
    "charge.dispute.closed",
    "charge.dispute.created",
    "charge.dispute.funds_reinstated",
    "charge.dispute.funds_withdrawn",
    "charge.dispute.updated",
    "payment_intent.canceled",
    "payment_intent.payment_failed",
    "payment_intent.succeeded",
    "refund.created",
    "refund.failed",
    "refund.updated",
];

const CONNECT_ENDPOINT_EVENTS: [&str; 6] = [
    "account.application.deauthorized",
    "account.updated",
    "customer.subscription.deleted",
    "invoice.paid",
    "invoice.payment_failed",
    "setup_intent.succeeded",
];

const DISPUTES_LAST_S: i64 = 180 * 86_400;

fn reference(metadata: &Value) -> Option<Value> {
    if let Some(id) = text(&metadata["mados_subscription"]) {
        Some(json!({"subscriptionId": id}))
    } else {
        text(&metadata["mados_checkout"]).map(|id| json!({"checkoutId": id}))
    }
}

fn card_data(setup: &str, card: SavedCardDetails) -> Value {
    json!({
        "setupId": setup, "token": card.token, "brand": card.brand, "last4": card.last4,
        "expMonth": card.exp_month, "expYear": card.exp_year,
    })
}

pub fn account_update(object: &Value) -> Value {
    let requirements = &object["requirements"];
    let due: IndexSet<_> = list(&requirements["currently_due"]).iter().chain(list(&requirements["past_due"])).filter_map(Value::as_str).collect();
    let mut data = json!({"ready": object["capabilities"]["card_payments"] == "active", "requirements": due.into_iter().collect::<Vec<_>>()});
    if let Some(reason) = text(&requirements["disabled_reason"]) {
        data["disabledReason"] = json!(reason);
    }
    match text(&object["controller"]["losses"]["payments"]) {
        Some("stripe") => data["lossesCarriedBy"] = json!("provider"),
        Some("application") => data["lossesCarriedBy"] = json!("platform"),
        _ => {}
    }
    data
}

fn dispute_stage(kind: &str, status: &str) -> Option<&'static str> {
    match kind {
        "charge.dispute.created" | "charge.dispute.updated" if matches!(status, "warning_needs_response" | "warning_under_review") => Some("dispute.inquiry"),
        "charge.dispute.created" if !status.starts_with("warning_") => Some("dispute.created"),
        "charge.dispute.updated" if matches!(status, "needs_response" | "under_review") => Some("dispute.created"),
        "charge.dispute.funds_withdrawn" => Some("dispute.created"),
        "charge.dispute.funds_reinstated" => Some("dispute.won"),
        "charge.dispute.closed" => match status {
            "won" | "prevented" => Some("dispute.won"),
            "warning_closed" => Some("dispute.closed"),
            "lost" => Some("dispute.lost"),
            _ => None,
        },
        _ => None,
    }
}

fn disputes_shut(error: ProviderError) -> ProviderError {
    match error {
        ProviderError::Refusal(refusal) if refusal.message == KEYS_REFUSED => refused(PROVIDER_UNAVAILABLE, DISPUTES_SHUT),
        error => error,
    }
}

fn dispute_now(status: &str) -> Option<&'static str> {
    match status {
        "warning_needs_response" | "warning_under_review" => Some("dispute.inquiry"),
        "warning_closed" => Some("dispute.closed"),
        "needs_response" | "under_review" => Some("dispute.created"),
        "won" | "prevented" => Some("dispute.won"),
        "lost" => Some("dispute.lost"),
        _ => None,
    }
}

fn dispute_reason(reason: Option<&str>) -> &'static str {
    match reason {
        Some("fraudulent") => "The customer says they did not make this payment.",
        Some("unrecognized") => "The customer does not recognize this payment.",
        Some("duplicate") => "The customer says they were charged twice.",
        Some("product_not_received") => "The customer says they never got what they paid for.",
        Some("product_unacceptable") => "The customer says what they got was faulty or not as described.",
        Some("subscription_canceled") => "The customer says they had cancelled the subscription.",
        Some("credit_not_processed") => "The customer says they were owed a refund and did not get it.",
        Some("debit_not_authorized") => "The customer says they did not allow this bank debit.",
        Some("insufficient_funds") => "The customer's bank account did not hold enough money.",
        Some("incorrect_account_details") => "The customer's bank account details were wrong.",
        Some("bank_cannot_process" | "check_returned") => "The customer's bank could not process the payment.",
        Some("noncompliant") => "The customer's bank says the payment broke the card network's rules.",
        _ => "The customer questioned this payment with their bank.",
    }
}

impl Stripe {
    async fn platform_account(&self, metadata: &Value, payment: Option<&str>) -> Result<Option<String>, ProviderError> {
        if let Some(id) = text(&metadata["mados_account"]) {
            return Ok(Some(id.to_owned()));
        }
        let Some(id) = payment.filter(|id| has_id("pi", id)) else { return Ok(None) };
        match self.read(PLATFORM, &format!("/v1/payment_intents/{id}")).await {
            Ok(intent) => Ok(text(&intent["metadata"]["mados_account"]).map(str::to_owned)),
            Err(ProviderError::Refusal(refusal)) if !refusal.of_this_try() => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn invoice_payment(&self, id: &str, account: &str) -> Result<String, ProviderError> {
        let found = self.get(account, "/v1/invoice_payments", json!({"invoice": stripe_id("in", id)?, "limit": 3})).await?;
        let payments = list(&found["data"]);
        let paid = payments.iter().find(|p| p["status"] == "paid").or_else(|| payments.first());
        Ok(paid.and_then(|p| text(&p["payment"]["payment_intent"])).unwrap_or(id).to_owned())
    }

    async fn kept_card(&self, sub: &Value, account: &str) -> Result<Option<SavedCardDetails>, ProviderError> {
        let (Some(customer), Some(method)) = (id_of(&sub["customer"]), id_of(&sub["default_payment_method"])) else { return Ok(None) };
        self.saved_card(account, customer, method).await
    }

    async fn since(&self, account: &str, subscription: &str, invoice: &Value, status: &str) -> Result<bool, ProviderError> {
        let asked = json!({"subscription": stripe_id("sub", subscription)?, "status": status, "created": {"gte": invoice["created"]}, "limit": 100});
        let page = self.get(account, "/v1/invoices", asked).await?;
        Ok(list(&page["data"]).iter().any(|i| i["id"] == invoice["id"] || (i["billing_reason"] == "subscription_cycle" && i["attempted"] == true)))
    }

    async fn invoice_data(&self, object: &Value, account: &str, currency: &str, paid: bool) -> Result<Option<Value>, ProviderError> {
        let details = &object["parent"]["subscription_details"];
        let (Some(mut data), Some(id)) = (reference(&details["metadata"]), text(&object["id"])) else { return Ok(None) };
        let payment = self.invoice_payment(id, account).await?;
        let mut saved = None;
        if let Some(subscription) = id_of(&details["subscription"]) {
            data["providerSubscriptionId"] = json!(subscription);
            let first = object["billing_reason"] == "subscription_create";
            if paid && (first || object["billing_reason"] == "subscription_cycle") {
                let sub = self.read(account, &format!("/v1/subscriptions/{}", stripe_id("sub", subscription)?)).await?;
                let until = period_end(&sub).ok_or_else(|| ProviderError::failed("Stripe answered a subscription with no period"))?;
                data["periodEnd"] = json!(iso_of(until));
                data["laterOwed"] = json!(!first && self.since(account, subscription, object, "open").await?);
                if first {
                    data["trial"] = json!(sub["trial_end"].as_f64() == Some(until));
                    saved = self.kept_card(&sub, account).await?;
                }
            }
        }
        data["paymentId"] = json!(payment);
        data["amountMicros"] = num(from_stripe_amount(&object[if paid { "amount_paid" } else { "amount_due" }], currency));
        data["currency"] = json!(currency);
        if let Some(at) = safe_integer(&object["status_transitions"]["paid_at"]).filter(|_| paid) {
            data["paidAt"] = json!(iso_of(at as f64));
        }
        if let Some(card) = saved {
            data["savedMethod"] = json!(card);
        }
        if !paid {
            let intent = if has_id("pi", &payment) { self.read(account, &format!("/v1/payment_intents/{payment}")).await? } else { Value::Null };
            data["reason"] = json!(why_failed(&intent["last_payment_error"], "The payment for this period did not go through."));
            let invoice = self.read(account, &format!("/v1/invoices/{}", stripe_id("in", id)?)).await?;
            data["nextTryAt"] = json!(safe_integer(&invoice["next_payment_attempt"]).map(|at| iso_of(at as f64)));
            let mut settled = matches!(text(&invoice["status"]), Some("paid" | "void"));
            if let Some(subscription) = id_of(&details["subscription"]).filter(|_| !settled) {
                settled = self.since(account, subscription, &invoice, "paid").await?;
            }
            data["settled"] = json!(settled);
        }
        Ok(Some(data))
    }

    fn dispute_data(&self, object: &Value, account: &str, stage: &str) -> Value {
        let currency = text(&object["currency"]).unwrap_or("usd").to_uppercase();
        let fee = list(&object["balance_transactions"])
            .iter()
            .filter(|bt| text(&bt["currency"]).is_some_and(|c| c.to_uppercase() == currency))
            .map(|bt| from_stripe_amount(&bt["fee"], &currency))
            .sum::<f64>();
        let mut data = json!({"paymentId": id_of(&object["payment_intent"])});
        let id = text(&object["id"]);
        if let Some(id) = id {
            data["disputeId"] = json!(id);
        }
        data["amountMicros"] = num(from_stripe_amount(&object["amount"], &currency));
        data["feeMicros"] = num(if stage == "dispute.created" { fee } else { 0.0 });
        data["currency"] = json!(currency);
        data["reason"] = json!(dispute_reason(text(&object["reason"])));
        if let Some(id) = id.filter(|_| account != PLATFORM && matches!(text(&object["status"]), Some("needs_response" | "warning_needs_response"))) {
            data["answerLink"] = json!(format!("https://dashboard.stripe.com/{account}/{}disputes/{id}", if self.options.live { "" } else { "test/" }));
            data["answerBy"] = json!(safe_integer(&object["evidence_details"]["due_by"]).map(|at| iso_of(at as f64)));
        }
        data
    }

    async fn dispute_read(&self, told: &Value, account: &str) -> Option<Value> {
        let id = text(&told["id"])?;
        let path = format!("/v1/disputes/{}", encode_uri_component(id));
        match tokio::time::timeout(std::time::Duration::from_secs(5), self.read(account, &path)).await {
            Ok(Ok(now)) if now["id"] == told["id"] => return Some(now),
            Ok(Err(error)) => report_error("stripe disputes", &disputes_shut(error).to_string()),
            _ => report_error("stripe disputes", "Stripe did not say in time how a dispute stands"),
        }
        None
    }

    pub async fn disputes(&self, account: &str) -> Result<Vec<ProviderEvent>, ProviderError> {
        let mut found = Vec::new();
        let since = self.now() / 1000 - DISPUTES_LAST_S;
        let mut after = Value::Null;
        loop {
            let page = self.get(account, "/v1/disputes", json!({"limit": 100, "created": {"gte": since}, "starting_after": after})).await.map_err(disputes_shut)?;
            let disputes = list(&page["data"]);
            found.extend(disputes.iter().cloned());
            after = disputes.last().map_or(Value::Null, |d| d["id"].clone());
            if page["has_more"] != true || after.is_null() {
                break;
            }
        }
        Ok(found
            .iter()
            .filter_map(|object| {
                let (id, stage) = (text(&object["id"])?, dispute_now(text(&object["status"])?)?);
                let mut data = self.dispute_data(object, account, stage);
                data["opened"] = json!(stage == "dispute.inquiry");
                let id = format!("{id}:{stage}:{}", text(&data["answerBy"]).unwrap_or_default());
                let Value::Object(data) = data else { return None };
                Some(ProviderEvent { id, type_: stage.to_owned(), data })
            })
            .collect())
    }

    pub async fn event(&self, raw: &Value, scope: StripeScope) -> Result<Option<StripeInbound>, ProviderError> {
        let (Some(id), Some(kind)) = (text(&raw["id"]), text(&raw["type"])) else { return Ok(None) };
        let sent = ENDPOINT_EVENTS.contains(&kind) || (matches!(scope, StripeScope::Connect) && CONNECT_ENDPOINT_EVENTS.contains(&kind));
        if !sent || raw["livemode"] != self.options.live {
            return Ok(None);
        }
        let account = match (scope, text(&raw["account"])) {
            (StripeScope::Connect, Some(named)) => named,
            (StripeScope::Account, None) => PLATFORM,
            _ => return Ok(None),
        };
        let object = &raw["data"]["object"];
        let metadata = &object["metadata"];
        let ours = account == PLATFORM;
        let currency = text(&object["currency"]).unwrap_or("usd").to_uppercase();
        let key = text(&metadata["mados_key"]);
        let object_id = text(&object["id"]);
        let (name, mut data) = match kind {
            "account.updated" if !ours && object_id == Some(account) => ("account.updated", account_update(object)),
            "account.application.deauthorized" if !ours => ("account.disconnected", json!({})),
            "payment_intent.succeeded" => {
                let mut data = json!({"paymentId": object_id, "saidAt": raw["created"]});
                if let Some(key) = key {
                    data["idempotencyKey"] = json!(key);
                }
                if let Some(customer) = text(&metadata["mados_customer"]) {
                    data["providerCustomer"] = json!(customer);
                }
                if metadata["mados_wallet"] == "topup" {
                    data["walletTopUp"] = json!(true);
                }
                if let Some(invoice) = text(&metadata["mados_invoice"]) {
                    data["invoiceId"] = json!(invoice);
                }
                data["amountMicros"] = num(received(object, &currency));
                data["currency"] = json!(currency);
                if !ours
                    && let (Some(setup), Some(customer), Some(method)) =
                        (text(&metadata["mados_setup"]), id_of(&object["customer"]), id_of(&object["payment_method"]))
                    && let Some(card) = self.saved_card(account, customer, method).await?
                {
                    data["savedCard"] = card_data(setup, card);
                }
                ("payment.succeeded", data)
            }
            "payment_intent.payment_failed" | "payment_intent.canceled" => {
                let canceled = kind == "payment_intent.canceled";
                if !canceled && waits_for_payer(object) {
                    return Ok(None);
                }
                let error = &object["last_payment_error"];
                let mut data = json!({"paymentId": object_id});
                if let Some(key) = key {
                    data["idempotencyKey"] = json!(key);
                }
                data["reason"] = json!(why_failed(error, if canceled { "The payment was cancelled." } else { "The payment failed." }));
                data["code"] = json!(decline_code(error).unwrap_or(if canceled { "canceled" } else { "payment_failed" }));
                ("payment.failed", data)
            }
            "refund.created" | "refund.updated" | "refund.failed" => {
                let done = match text(&object["status"]) {
                    Some("succeeded") => "refund.succeeded",
                    Some("failed" | "canceled") => "refund.failed",
                    _ => return Ok(None),
                };
                let mut data = json!({
                    "paymentId": id_of(&object["payment_intent"]), "refundId": object_id,
                    "amountMicros": num(from_stripe_amount(&object["amount"], &currency)), "currency": currency,
                });
                if let Some(key) = key {
                    data["idempotencyKey"] = json!(key);
                    data["reference"] = json!(key);
                }
                if done == "refund.failed" {
                    data["reason"] = json!(refund_failure(text(&object["failure_reason"])));
                }
                (done, data)
            }
            "charge.dispute.created" | "charge.dispute.updated" | "charge.dispute.funds_withdrawn" | "charge.dispute.funds_reinstated" | "charge.dispute.closed" => {
                let status = text(&object["status"]).unwrap_or("");
                let Some(stage) = dispute_stage(kind, status) else { return Ok(None) };
                let mut data = self.dispute_data(object, account, stage);
                if data["answerLink"].is_string() {
                    let read = self.dispute_read(object, account).await;
                    data["asTold"] = json!(read.is_none());
                    let now = read.unwrap_or_else(|| object.clone());
                    let same = text(&now["status"]).and_then(dispute_now) == Some(stage);
                    let now = if same { self.dispute_data(&now, account, stage) } else { Value::Null };
                    data["answerLink"] = now["answerLink"].clone();
                    data["answerBy"] = now["answerBy"].clone();
                }
                data["opened"] = json!(kind == "charge.dispute.created");
                (stage, data)
            }
            "invoice.paid" | "invoice.payment_failed" if !ours => {
                let paid = kind == "invoice.paid";
                let Some(data) = self.invoice_data(object, account, &currency, paid).await? else { return Ok(None) };
                (if paid { "payment.succeeded" } else { "payment.failed" }, data)
            }
            "customer.subscription.deleted" if !ours => {
                let Some(mut data) = reference(metadata) else { return Ok(None) };
                data["status"] = json!("cancelled");
                data["providerSubscriptionId"] = json!(object_id);
                ("subscription.updated", data)
            }
            "setup_intent.succeeded" if !ours && key.is_some() => {
                let (Some(customer), Some(method), Some(setup)) = (id_of(&object["customer"]), id_of(&object["payment_method"]), object_id) else {
                    return Ok(None);
                };
                let Some(card) = self.saved_card(account, customer, method).await? else { return Ok(None) };
                ("card.saved", card_data(setup, card))
            }
            _ => return Ok(None),
        };
        if ours {
            let Some(account_id) = self.platform_account(metadata, text(&data["paymentId"])).await? else { return Ok(None) };
            data["accountId"] = json!(account_id);
        }
        let Value::Object(data) = data else { return Ok(None) };
        Ok(Some(StripeInbound { provider_account_id: account.to_owned(), event: ProviderEvent { id: id.to_owned(), type_: name.to_owned(), data } }))
    }
}
