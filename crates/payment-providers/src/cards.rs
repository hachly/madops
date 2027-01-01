// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::seams::payment_providers::*;
use madops_base::shared::with_details;
use serde_json::{Value, json};

use crate::client::*;
use crate::{PLATFORM, Stripe};

pub fn refund_failure(code: Option<&str>) -> String {
    let words = match code {
        Some("lost_or_stolen_card") => {
            "The customer's card was reported lost or stolen, so their bank could not take the refund. Refund them another way, such as by bank transfer."
        }
        Some("expired_or_canceled_card") => {
            "The customer's card has expired or was cancelled, so their bank could not take the refund. Refund them another way, such as by bank transfer."
        }
        Some("charge_for_pending_refund_disputed") => "The customer disputed this payment, so it cannot be refunded now. Answer the dispute instead.",
        Some("insufficient_funds") => "The Payment account does not hold enough to make the refund. Add funds to it, then refund again.",
        Some("declined") => "The customer's bank declined the refund. Try again later, or refund them another way.",
        Some("merchant_request") => "The refund was cancelled at the business's own request.",
        _ => "The refund could not be made. Try again, or refund the customer another way.",
    };
    with_details(words, code)
}

fn card_of(pm: &Value, token: String) -> Option<SavedCardDetails> {
    if pm["type"] != "card" {
        return None;
    }
    let card = &pm["card"];
    Some(SavedCardDetails {
        token,
        brand: text(&card["brand"])?.to_owned(),
        last4: text(&card["last4"])?.to_owned(),
        exp_month: card["exp_month"].as_f64()? as i64,
        exp_year: card["exp_year"].as_f64()? as i64,
    })
}

fn invalid_card() -> ProviderError {
    refused("invalid_card", "The card was not recognised.")
}

fn setup_error(setup: &Value) -> ProviderError {
    let error = &setup["last_setup_error"];
    refused(decline_code(error).unwrap_or("card_declined"), why_failed(error, "The card was declined."))
}

pub fn waits_for_payer(intent: &Value) -> bool {
    let error = &intent["last_payment_error"];
    intent["status"] == "requires_payment_method"
        && authentication_required(error)
        && id_of(&error["payment_method"]).or_else(|| id_of(&intent["payment_method"])).is_some()
}

fn payment_methods() -> Value {
    json!({"enabled": true, "allow_redirects": "never"})
}

fn held_under(row: &Value, account: &str, key: &str, expected: &PaymentMatch, amount: Option<i64>) -> Result<bool, ProviderError> {
    let meta = &row["metadata"];
    if text(&row["id"]).is_none() || text(&meta["mados_key"]) != Some(key) {
        return Ok(false);
    }
    let customer = expected.customer.as_deref();
    let same_customer = text(&meta["mados_customer"]).is_none_or(|held| customer.is_none_or(|asked| held == asked));
    let same = amount.is_none_or(|amount| row["amount"].as_i64() == Some(amount))
        && text(&row["currency"]).is_some_and(|currency| currency.eq_ignore_ascii_case(&expected.currency))
        && same_customer
        && (account != PLATFORM || customer.is_some_and(|customer| text(&meta["mados_account"]) == Some(customer)));
    if same { Ok(true) } else { Err(ProviderError::failed("Stripe holds something else under this key.")) }
}

fn first_held<'a>(rows: &'a [Value], held: impl Fn(&Value) -> Result<bool, ProviderError>) -> Result<Option<&'a Value>, ProviderError> {
    for row in rows {
        if held(row)? {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

impl Stripe {
    pub async fn saved_card(&self, account: &str, customer: &str, method: &str) -> Result<Option<SavedCardDetails>, ProviderError> {
        let pm = self.read(account, &format!("/v1/payment_methods/{}", stripe_id("pm", method)?)).await?;
        Ok(card_of(&pm, format!("{customer}:{method}")))
    }

    async fn fresh_card(&self, account: &str, token: &str) -> Result<(SavedCardDetails, Option<String>), ProviderError> {
        if !has_id("pm", token) {
            return Err(invalid_card());
        }
        let pm = self.read_first(account, &format!("/v1/payment_methods/{token}")).await?;
        let card = card_of(&pm, token.to_owned()).ok_or_else(invalid_card)?;
        let customer = id_of(&pm["customer"]);
        let created = pm["created"].as_f64().unwrap_or(0.0) * 1000.0;
        if customer.is_some() && self.now() as f64 - created > 3_600_000.0 {
            return Err(refused(CARD_TOO_OLD, "This card was not just entered; enter it again."));
        }
        Ok((card, customer.map(str::to_owned)))
    }

    async fn fresh(&self, intent: Value, account: &str, setup: bool) -> Value {
        let (prefix, path) = if setup { ("seti", "setup_intents") } else { ("pi", "payment_intents") };
        if (intent["status"] == "requires_action" || (!setup && waits_for_payer(&intent)))
            && let Some(id) = text(&intent["id"]).filter(|id| has_id(prefix, id))
            && let Ok(latest) = self.read(account, &format!("/v1/{path}/{id}")).await
        {
            return latest;
        }
        intent
    }

    fn intent_state(&self, intent: &Value, account: &str) -> Result<FoundCharge, ProviderError> {
        let id = required_id(intent, "payment")?;
        Ok(match text(&intent["status"]) {
            Some("succeeded") => FoundCharge::Succeeded { id, took_micros: Some(from_stripe_amount(&intent["amount"], text(&intent["currency"]).unwrap_or("usd")) as i64) },
            Some("requires_action") => FoundCharge::ActionRequired { check: self.check_link(account, &id), id },
            _ if waits_for_payer(intent) => FoundCharge::ActionRequired { check: self.check_link(account, &id), id },
            Some("requires_payment_method" | "canceled") => {
                let fallback = if intent["status"] == "canceled" { "The payment was cancelled." } else { "The card was declined." };
                let reason = why_failed(&intent["last_payment_error"], fallback).to_owned();
                FoundCharge::Failed { id, reason }
            }
            _ => FoundCharge::Processing { id },
        })
    }

    pub async fn charge_once(&self, o: &ChargeRequest) -> Result<ChargeAnswer, ProviderError> {
        if !STRIPE_TRAITS.methods.contains(&o.method) {
            return Err(refused("method_unsupported", "This payment method is not taken through Stripe here; pay by card."));
        }
        let account = o.provider_account_id.as_str();
        let currency = o.currency.to_uppercase();
        let amount = to_stripe_amount(o.amount_micros, &currency)?;
        let mut form = json!({"amount": amount, "currency": currency.to_lowercase(), "confirm": true});
        if let Some(token) = &o.saved_token {
            let Some((customer, method)) = token.split_once(':').filter(|(c, m)| has_id("cus", c) && has_id("pm", m)) else {
                return Err(refused("invalid_card", "The saved card was not recognised."));
            };
            form["customer"] = json!(customer);
            form["payment_method"] = json!(method);
            form["off_session"] = json!(true);
        } else if let Some(card) = &o.card {
            let (_, typed) = self.fresh_card(account, card).await?;
            let kept_for = if let Some(keep) = &o.keep_card {
                let setup = self.read_first(account, &format!("/v1/setup_intents/{}", stripe_id("seti", &keep.setup_id)?)).await?;
                id_of(&setup["customer"]).map(str::to_owned)
            } else {
                None
            };
            form["payment_method"] = json!(card);
            form["customer"] = json!(kept_for.as_ref().or(typed.as_ref()));
            if kept_for.is_some() {
                form["setup_future_usage"] = json!("off_session");
            }
        } else {
            return Err(refused("missing_card", "No card was given."));
        }
        form["automatic_payment_methods"] = payment_methods();
        form["description"] = json!(o.description);
        form["metadata"] = json!({
            "mados_key": o.idempotency_key,
            "mados_customer": o.customer,
            "mados_account": (account == PLATFORM).then_some(&o.customer),
            "mados_sub_account": o.sub_account_id.as_deref().filter(|id| !id.is_empty()),
            "mados_setup": o.keep_card.as_ref().filter(|_| o.card.is_some()).map(|keep| &keep.setup_id),
            "mados_wallet": o.wallet_top_up.then_some("topup"),
        });
        if let Some(invoice) = &o.invoice_id {
            form["metadata"]["mados_invoice"] = json!(invoice);
        }
        let answer = self.post(account, "/v1/payment_intents", Some(&o.idempotency_key), form).await?;
        let intent = self.fresh(answer, account, false).await;
        match self.intent_state(&intent, account)? {
            FoundCharge::Succeeded { id, .. } => Ok(ChargeAnswer::Succeeded { id }),
            FoundCharge::Processing { id } => Ok(ChargeAnswer::Processing { id }),
            FoundCharge::ActionRequired { id, check } => Ok(ChargeAnswer::ActionRequired { id, check }),
            FoundCharge::Failed { reason, .. } => {
                let fallback = if intent["status"] == "canceled" { "canceled" } else { "card_declined" };
                Err(refused(decline_code(&intent["last_payment_error"]).unwrap_or(fallback), reason))
            }
        }
    }

    pub async fn refund_once(&self, o: &RefundRequest) -> Result<RefundAnswer, ProviderError> {
        let account = o.provider_account_id.as_str();
        let intent = self.read_first(account, &format!("/v1/payment_intents/{}", stripe_id("pi", &o.payment_id)?)).await?;
        let currency = text(&intent["currency"]).unwrap_or("usd");
        let account_id = if account == PLATFORM { text(&intent["metadata"]["mados_account"]) } else { None };
        let refund = self
            .post(
                account,
                "/v1/refunds",
                Some(&o.idempotency_key),
                json!({
                    "payment_intent": o.payment_id, "amount": to_stripe_amount(o.amount_micros, currency)?,
                    "metadata": {"mados_key": o.idempotency_key, "mados_account": account_id, "mados_customer": text(&intent["metadata"]["mados_customer"])},
                }),
            )
            .await?;
        let id = required_id(&refund, "refund")?;
        let status = match text(&refund["status"]) {
            Some("failed" | "canceled") => return Err(refused("refund_failed", refund_failure(text(&refund["failure_reason"])))),
            Some("succeeded") => RefundAnswerStatus::Succeeded,
            _ => RefundAnswerStatus::Pending,
        };
        Ok(RefundAnswer { id, status: Some(status) })
    }

    pub async fn save_card(&self, o: CardRequest) -> Result<SaveCardAnswer, ProviderError> {
        let account = &o.provider_account_id;
        let token = &o.card;
        let (mut card, customer) = self.fresh_card(account, token).await?;
        if let Some(customer) = customer {
            card.token = format!("{customer}:{token}");
            return Ok(SaveCardAnswer::Saved { card });
        }
        let made = self.post(account, "/v1/customers", Some(&format!("save-card:{token}:customer")), json!({"metadata": {"mados_card": token}})).await?;
        let customer = required_id(&made, "customer")?;
        let setup = self
            .post(
                account,
                "/v1/setup_intents",
                Some(&format!("save-card:{token}")),
                json!({
                    "customer": customer, "payment_method": token, "confirm": true, "usage": "off_session", "automatic_payment_methods": payment_methods(),
                }),
            )
            .await?;
        let setup = self.fresh(setup, account, true).await;
        if setup["status"] == "requires_action"
            && let Some(id) = text(&setup["id"])
        {
            return Ok(SaveCardAnswer::ActionRequired { check: self.check_link(account, id) });
        }
        if setup["status"] != "succeeded" {
            return Err(setup_error(&setup));
        }
        card.token = format!("{customer}:{token}");
        Ok(SaveCardAnswer::Saved { card })
    }

    pub async fn start_card_setup(&self, o: CardSetupRequest) -> Result<CardSetup, ProviderError> {
        let account = &o.provider_account_id;
        let key = &o.idempotency_key;
        let customer = self.post(account, "/v1/customers", Some(&format!("{key}:customer")), json!({"metadata": {"mados_customer": o.customer}})).await?;
        let setup = self
            .post(
                account,
                "/v1/setup_intents",
                Some(key),
                json!({
                    "customer": required_id(&customer, "customer")?, "usage": "off_session", "automatic_payment_methods": payment_methods(),
                    "metadata": {"mados_key": key, "mados_customer": o.customer},
                }),
            )
            .await?;
        Ok(CardSetup { setup_id: required_id(&setup, "card setup")? })
    }

    pub async fn confirm_card_setup(&self, o: ConfirmCardSetupRequest) -> Result<CardSetupConfirmed, ProviderError> {
        let account = &o.provider_account_id;
        let id = &o.setup_id;
        if !has_id("seti", id) {
            return Err(refused("setup_unknown", "The provider does not know this card setup."));
        }
        self.fresh_card(account, &o.card).await?;
        let key = format!("confirm:{id}:{}", o.card);
        let path = format!("/v1/setup_intents/{id}");
        let setup = match self.post(account, &format!("{path}/confirm"), Some(&key), json!({"payment_method": o.card})).await {
            Err(e) if e.refusal().is_some_and(|r| r.code == "setup_intent_unexpected_state") => {
                let setup = self.read(account, &path).await?;
                if setup["status"] != "succeeded" || id_of(&setup["payment_method"]) != Some(&o.card) {
                    return Err(e);
                }
                setup
            }
            other => other?,
        };
        let setup = self.fresh(setup, account, true).await;
        let check = match text(&setup["status"]) {
            Some("succeeded") => None,
            Some("requires_action") => Some(self.check_link(account, id)),
            _ => return Err(setup_error(&setup)),
        };
        Ok(CardSetupConfirmed { check })
    }

    pub async fn find_charge(&self, o: FindChargeRequest) -> Result<Option<FoundCharge>, ProviderError> {
        let account = &o.provider_account_id;
        let amount = if o.any_amount { None } else { Some(to_stripe_amount(o.expected.amount_micros, &o.expected.currency)?) };
        let held = |intent: &Value| held_under(intent, account, &o.idempotency_key, &o.expected, amount);
        if let Some(id) = o.payment_id {
            let path = format!("/v1/payment_intents/{}", stripe_id("pi", &id)?);
            let intent = match self.read(account, &path).await {
                Err(e) if e.refusal().is_some_and(|r| r.code == "resource_missing") => return Ok(None),
                answer => answer?,
            };
            if text(&intent["id"]) != Some(&id) || !held(&intent)? {
                return Ok(None);
            }
            return self.intent_state(&intent, account).map(Some);
        }
        let query = metadata_query("mados_key", &o.idempotency_key);
        let mut page = None;
        let mut seen = HashSet::new();
        loop {
            let found = self.get(account, "/v1/payment_intents/search", json!({"query": query, "limit": 100, "page": page})).await?;
            if let Some(intent) = first_held(list(&found["data"]), held)? {
                return self.intent_state(intent, account).map(Some);
            }
            if found["has_more"] != true {
                return Ok(None);
            }
            page = text(&found["next_page"]).map(str::to_owned);
            if !page.as_ref().is_some_and(|cursor| seen.insert(cursor.clone())) {
                return Err(ProviderError::failed("Stripe returned no new cursor for the next page of payments."));
            }
        }
    }

    pub async fn find_refund(&self, o: FindRefundRequest) -> Result<Option<FoundRefund>, ProviderError> {
        let payment = stripe_id("pi", &o.payment_id)?;
        let amount = to_stripe_amount(o.expected.amount_micros, &o.expected.currency)?;
        let mut after = None;
        let mut seen = HashSet::new();
        loop {
            let form = json!({"payment_intent": payment, "limit": 100, "starting_after": after});
            let listed = self.get(&o.provider_account_id, "/v1/refunds", form).await?;
            let data = list(&listed["data"]);
            let held = |r: &Value| Ok(id_of(&r["payment_intent"]) == Some(payment) && held_under(r, &o.provider_account_id, &o.idempotency_key, &o.expected, Some(amount))?);
            if let Some(refund) = first_held(data, held)? {
                let Some(id) = text(&refund["id"]) else { return Ok(None) };
                let status = match text(&refund["status"]) {
                    Some("succeeded") => RefundStatus::Succeeded,
                    Some("failed" | "canceled") => RefundStatus::Failed,
                    _ => RefundStatus::Pending,
                };
                return Ok(Some(FoundRefund { id: id.to_owned(), status }));
            }
            if listed["has_more"] != true {
                return Ok(None);
            }
            after = data.last().and_then(|r| text(&r["id"])).map(str::to_owned);
            if !after.as_ref().is_some_and(|id| seen.insert(id.clone())) {
                return Err(ProviderError::failed("Stripe returned no new cursor for the next page of refunds."));
            }
        }
    }

    pub async fn cancel_charge(&self, o: CancelChargeRequest) -> Result<FoundCharge, ProviderError> {
        let account = &o.provider_account_id;
        let id = stripe_id("pi", &o.payment_id)?;
        let path = format!("/v1/payment_intents/{id}");
        let intent = match self.post(account, &format!("{path}/cancel"), None, json!({})).await {
            Err(e) if e.refusal().is_some_and(|r| r.code == "payment_intent_unexpected_state") => self.read(account, &path).await?,
            other => other?,
        };
        self.intent_state(&intent, account)
    }

    pub async fn detach_card(&self, o: CardRequest) -> Result<(), ProviderError> {
        let method = stripe_id("pm", o.card.split_once(':').map_or(&*o.card, |(_, pm)| pm))?;
        self.post(&o.provider_account_id, &format!("/v1/payment_methods/{method}/detach"), Some(&format!("detach:{method}")), json!({})).await?;
        Ok(())
    }
}
