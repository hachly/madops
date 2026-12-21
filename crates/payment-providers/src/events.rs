// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::indexmap::IndexSet;
use madops_base::json::{iso_ms, num};
use madops_base::seams::declared::payments::{StripeInbound, StripeScope};
use madops_base::seams::payment_providers::{ProviderError, ProviderEvent, SavedCardDetails};
use serde_json::{Value, json};

use crate::cards::{refund_failure, waits_for_payer};
use crate::client::*;
use crate::{PLATFORM, Stripe};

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

fn account_update(object: &Value) -> Value {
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
        "charge.dispute.created" if !status.starts_with("warning_") => Some("dispute.created"),
        "charge.dispute.funds_withdrawn" => Some("dispute.created"),
        "charge.dispute.funds_reinstated" => Some("dispute.won"),
        "charge.dispute.closed" => match status {
            "won" | "warning_closed" | "prevented" => Some("dispute.won"),
            "lost" => Some("dispute.lost"),
            _ => None,
        },
        _ => None,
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
            Err(ProviderError::Refusal(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn invoice_payment(&self, id: &str, account: &str) -> Result<String, ProviderError> {
        let found = self.get(account, "/v1/invoice_payments", json!({"invoice": stripe_id("in", id)?, "limit": 3})).await?;
        let payments = list(&found["data"]);
        let paid = payments.iter().find(|p| p["status"] == "paid").or_else(|| payments.first());
        Ok(paid.and_then(|p| text(&p["payment"]["payment_intent"])).unwrap_or(id).to_owned())
    }

    async fn kept_card(&self, subscription: &str, account: &str) -> Result<Option<SavedCardDetails>, ProviderError> {
        let sub = self.read(account, &format!("/v1/subscriptions/{}", stripe_id("sub", subscription)?)).await?;
        let (Some(customer), Some(method)) = (id_of(&sub["customer"]), id_of(&sub["default_payment_method"])) else { return Ok(None) };
        self.saved_card(account, customer, method).await
    }

    async fn invoice_data(&self, object: &Value, account: &str, currency: &str, paid: bool) -> Result<Option<Value>, ProviderError> {
        let details = &object["parent"]["subscription_details"];
        let (Some(mut data), Some(id)) = (reference(&details["metadata"]), text(&object["id"])) else { return Ok(None) };
        let payment = self.invoice_payment(id, account).await?;
        let mut saved = None;
        if let Some(subscription) = id_of(&details["subscription"]) {
            data["providerSubscriptionId"] = json!(subscription);
            if paid && object["billing_reason"] == "subscription_create" {
                saved = self.kept_card(subscription, account).await?;
            }
        }
        let latest = list(&object["lines"]["data"]).iter().filter_map(|line| line["period"]["end"].as_f64()).fold(0.0, f64::max);
        if latest > 0.0 {
            let ms = latest * 1000.0;
            if ms > 8_640_000_000_000_000.0 {
                return Err(ProviderError::failed("Invalid time value"));
            }
            data["periodEnd"] = json!(iso_ms(ms as i64));
        }
        data["paymentId"] = json!(payment);
        data["amountMicros"] = num(from_stripe_amount(&object[if paid { "amount_paid" } else { "amount_due" }], currency));
        data["currency"] = json!(currency);
        if let Some(card) = saved {
            data["savedMethod"] = json!(card);
        }
        if !paid {
            data["reason"] = json!("The payment for this period did not go through; Stripe tries it again.");
        }
        Ok(Some(data))
    }

    pub async fn event(&self, raw: &Value, scope: StripeScope) -> Result<Option<StripeInbound>, ProviderError> {
        let (Some(id), Some(kind)) = (text(&raw["id"]), text(&raw["type"])) else { return Ok(None) };
        if raw["livemode"] != self.options.live {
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
            "payment_intent.succeeded" => {
                let mut data = json!({"paymentId": object_id});
                if let Some(key) = key {
                    data["idempotencyKey"] = json!(key);
                }
                if let Some(customer) = text(&metadata["mados_customer"]) {
                    data["providerCustomer"] = json!(customer);
                }
                if metadata["mados_wallet"] == "topup" {
                    data["walletTopUp"] = json!(true);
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
                data["reason"] = json!(text(&error["message"]).unwrap_or(if canceled { "The payment was cancelled." } else { "The payment failed." }));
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
            "charge.dispute.created" | "charge.dispute.funds_withdrawn" | "charge.dispute.funds_reinstated" | "charge.dispute.closed" => {
                let Some(stage) = dispute_stage(kind, text(&object["status"]).unwrap_or("")) else { return Ok(None) };
                let fee = list(&object["balance_transactions"])
                    .iter()
                    .filter(|bt| text(&bt["currency"]).is_some_and(|c| c.to_uppercase() == currency))
                    .map(|bt| from_stripe_amount(&bt["fee"], &currency))
                    .sum::<f64>();
                let mut data = json!({"paymentId": id_of(&object["payment_intent"])});
                if let Some(id) = object_id {
                    data["disputeId"] = json!(id);
                }
                data["amountMicros"] = num(from_stripe_amount(&object["amount"], &currency));
                data["feeMicros"] = num(if stage == "dispute.created" { fee } else { 0.0 });
                data["currency"] = json!(currency);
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
                ("subscription.updated", data)
            }
            "setup_intent.succeeded" if !ours => {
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
