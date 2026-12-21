// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::indexmap::IndexSet;
use madops_base::js::date_parse;
use madops_base::seams::payment_providers::*;
use serde_json::{Value, json};

use crate::Stripe;
use crate::client::*;

fn key_of(reference: &SubscriptionReference) -> &'static str {
    match reference.kind {
        SubscriptionReferenceKind::Checkout => "mados_checkout",
        SubscriptionReferenceKind::Subscription => "mados_subscription",
    }
}

fn runs_for(reference: &SubscriptionReference, sub: &Value) -> bool {
    !matches!(text(&sub["status"]), Some("canceled" | "incomplete_expired")) && text(&sub["metadata"][key_of(reference)]) == Some(&reference.id)
}

fn quantity(count: i64) -> Result<(), ProviderError> {
    if !(1..=MAX_SAFE).contains(&count) {
        return Err(refused("invalid_request", "A subscription charges at least one of its price."));
    }
    Ok(())
}

impl Stripe {
    async fn read_running(&self, account: &str, reference: &SubscriptionReference, id: &str) -> Result<Option<Value>, ProviderError> {
        if !has_id("sub", id) {
            return Ok(None);
        }
        match self.read(account, &format!("/v1/subscriptions/{id}")).await {
            Ok(sub) => Ok(runs_for(reference, &sub).then_some(sub)),
            Err(ProviderError::Refusal(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn running_for(&self, account: &str, reference: &SubscriptionReference, known: Option<&str>) -> Result<Vec<Value>, ProviderError> {
        if let Some(id) = known
            && let Some(sub) = self.read_running(account, reference, id).await?
        {
            return Ok(vec![sub]);
        }
        let query = format!("{} AND -status:'canceled'", metadata_query(key_of(reference), &reference.id));
        let found = self.get(account, "/v1/subscriptions/search", json!({"query": query, "limit": 10})).await?;
        Ok(list(&found["data"]).iter().filter(|sub| runs_for(reference, sub)).cloned().collect())
    }

    async fn open_pages(&self, account: &str, reference: &SubscriptionReference) -> Result<Vec<String>, ProviderError> {
        let key = key_of(reference);
        let mut found = Vec::new();
        let mut after = None;
        for _ in 0..20 {
            let listed = self.get(account, "/v1/checkout/sessions", json!({"status": "open", "limit": 100, "starting_after": after})).await?;
            let sessions = list(&listed["data"]);
            for session in sessions {
                if let Some(id) = text(&session["id"])
                    && text(&session["metadata"][key]) == Some(&reference.id)
                {
                    found.push(id.to_owned());
                }
            }
            after = sessions.last().and_then(|s| text(&s["id"])).map(str::to_owned);
            if listed["has_more"] != true || after.is_none() {
                break;
            }
        }
        Ok(found)
    }

    async fn read_page(&self, account: &str, id: &str) -> Result<Option<Value>, ProviderError> {
        if !has_id("cs", id) {
            return Ok(None);
        }
        match self.read(account, &format!("/v1/checkout/sessions/{id}")).await {
            Ok(page) => Ok(Some(page)),
            Err(ProviderError::Refusal(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn coupon(&self, o: &SubscriptionCheckoutRequest, product: &str, currency: &str) -> Result<Option<String>, ProviderError> {
        let Some(discount) = &o.discount else { return Ok(None) };
        let mut form = if let Some(percent) = discount.percent_off {
            json!({"percent_off": percent})
        } else if let Some(amount) = discount.amount_off_micros {
            json!({"amount_off": to_stripe_amount(amount, currency)?, "currency": currency.to_lowercase()})
        } else {
            return Ok(None);
        };
        form["duration"] = json!(if discount.months.is_some() { "repeating" } else { "forever" });
        form["duration_in_months"] = json!(discount.months);
        form["applies_to"] = json!({"products": [product]});
        form["metadata"] = json!({"mados_key": o.idempotency_key});
        let made = self.post(&o.provider_account_id, "/v1/coupons", Some(&format!("{}:coupon", o.idempotency_key)), form).await?;
        Ok(text(&made["id"]).map(str::to_owned))
    }

    async fn change_subscriptions(&self, o: SubscriptionChangeRequest) -> Result<SubscriptionChanged, ProviderError> {
        let account = &o.provider_account_id;
        let currency = o.price.currency.to_uppercase();
        quantity(o.quantity)?;
        let amount = to_stripe_amount(o.price.amount_micros, &currency)?;
        let running = self.running_for(account, &o.reference, o.provider_subscription_id.as_deref()).await?;
        for sub in &running {
            let id = stripe_id("sub", text(&sub["id"]).unwrap_or(""))?;
            let item = &sub["items"]["data"][0];
            let price = &item["price"];
            let (Some(item_id), Some(product_id)) = (text(&item["id"]), id_of(&price["product"])) else {
                return Err(ProviderError::failed("Stripe answered a subscription with no item"));
            };
            let new_interval = price["recurring"]["interval"] != json!(o.interval);
            let same_price =
                safe_integer(&price["unit_amount"]) == Some(amount) && text(&price["currency"]).is_some_and(|c| c.to_uppercase() == currency) && !new_interval;
            let same_name = text(&sub["metadata"]["mados_name"]) == Some(&o.name);
            if same_price && same_name && safe_integer(&item["quantity"]) == Some(o.quantity) {
                continue;
            }
            let key = format!("{}:{id}", o.idempotency_key);
            let mut product = product_id.to_owned();
            if !same_name {
                let made = self
                    .post(
                        account,
                        "/v1/products",
                        Some(&format!("{key}:product")),
                        json!({
                            "name": o.name, "metadata": {"mados_key": o.idempotency_key},
                        }),
                    )
                    .await?;
                product = text(&made["id"]).unwrap_or(product_id).to_owned();
            }
            let period_end = item["current_period_end"].as_f64().or_else(|| sub["current_period_end"].as_f64());
            let trial_end = period_end.filter(|end| o.from == SubscriptionChangeFrom::Renewal && new_interval && end * 1000.0 > self.now() as f64);
            let proration = match o.from {
                SubscriptionChangeFrom::Now => "always_invoice",
                SubscriptionChangeFrom::NextCharge => "create_prorations",
                SubscriptionChangeFrom::Renewal => "none",
            };
            let mut update = json!({"id": item_id, "quantity": o.quantity});
            if !same_price || !same_name {
                update["price_data"] =
                    json!({"currency": currency.to_lowercase(), "product": product, "unit_amount": amount, "recurring": {"interval": o.interval}});
            }
            self.post(
                account,
                &format!("/v1/subscriptions/{id}"),
                Some(&key),
                json!({
                    "items": [update], "proration_behavior": proration, "trial_end": trial_end, "metadata": {"mados_name": o.name},
                }),
            )
            .await?;
        }
        Ok(SubscriptionChanged { changed: !running.is_empty() })
    }

    async fn resume_subscriptions(&self, o: SubscriptionResumeRequest) -> Result<SubscriptionResumed, ProviderError> {
        let account = &o.provider_account_id;
        let running = self.running_for(account, &o.reference, o.provider_subscription_id.flatten().as_deref()).await?;
        for sub in &running {
            if sub["cancel_at_period_end"] != true {
                continue;
            }
            let id = stripe_id("sub", text(&sub["id"]).unwrap_or(""))?;
            self.post(account, &format!("/v1/subscriptions/{id}"), None, json!({"cancel_at_period_end": false})).await?;
        }
        Ok(SubscriptionResumed { resumed: !running.is_empty() })
    }
}

#[async_trait]
impl SubscriptionCheckouts for Stripe {
    fn offers(&self, _: OptionalCheckoutMethod) -> bool {
        true
    }

    async fn page_expired(&self, o: PageExpiredRequest) -> Option<Result<bool, ProviderError>> {
        let page = self.read_page(&o.provider_account_id, &o.page_id).await;
        Some(page.map(|page| {
            page.is_some_and(|p| {
                p["id"] == o.page_id
                    && p["mode"] == "subscription"
                    && p["status"] == "expired"
                    && p["payment_status"] == "unpaid"
                    && p.get("subscription") == Some(&Value::Null)
                    && p["metadata"][key_of(&o.reference)] == o.reference.id
            })
        }))
    }

    async fn start(&self, o: SubscriptionCheckoutRequest) -> Result<CheckoutStarted, ProviderError> {
        let account = &o.provider_account_id;
        let currency = o.price.currency.to_uppercase();
        quantity(o.quantity)?;
        if o.setup_fee.as_ref().is_some_and(|fee| fee.currency.to_uppercase() != currency) {
            return Err(refused("invalid_request", "A setup fee is charged in the subscription's own currency."));
        }
        let key = &o.idempotency_key;
        let metadata = json!({(key_of(&o.reference)): o.reference.id, "mados_key": key});
        let product = self.post(account, "/v1/products", Some(&format!("{key}:product")), json!({"name": o.name, "metadata": metadata})).await?;
        let id = required_id(&product, "product")?;
        let coupon = self.coupon(&o, &id, &currency).await?;
        let anchor = o
            .first_charge_at
            .as_deref()
            .filter(|_| o.trial_days <= 0)
            .and_then(date_parse)
            .map(|ms| ms.div_euclid(1000))
            .filter(|seconds| seconds * 1000 > self.now() + 3_600_000);
        let mut lines = vec![json!({
            "quantity": o.quantity, "price_data": {
                "currency": currency.to_lowercase(), "unit_amount": to_stripe_amount(o.price.amount_micros, &currency)?,
                "recurring": {"interval": o.interval}, "product": id,
            },
        })];
        if let Some(fee) = &o.setup_fee {
            lines.push(json!({
                "quantity": 1, "price_data": {
                    "currency": currency.to_lowercase(), "unit_amount": to_stripe_amount(fee.amount_micros, &currency)?,
                    "product_data": {"name": format!("{}: setup fee", o.name)},
                },
            }));
        }
        let mut subscription = metadata.clone();
        subscription["mados_name"] = json!(o.name);
        let session = self
            .post(
                account,
                "/v1/checkout/sessions",
                Some(key),
                json!({
                    "mode": "subscription", "line_items": lines,
                    "subscription_data": {
                        "metadata": subscription, "trial_period_days": (o.trial_days > 0).then_some(o.trial_days),
                        "billing_cycle_anchor": anchor, "proration_behavior": anchor.map(|_| "none"),
                    },
                    "discounts": coupon.map(|coupon| json!([{"coupon": coupon}])),
                    "customer_email": o.email, "success_url": o.return_url, "cancel_url": o.return_url, "metadata": metadata,
                }),
            )
            .await?;
        let (Some(id), Some(url)) = (text(&session["id"]), text(&session["url"])) else {
            return Err(ProviderError::failed("Stripe answered a checkout page with no address"));
        };
        Ok(CheckoutStarted { id: id.to_owned(), url: url.to_owned() })
    }

    async fn end(&self, o: SubscriptionEndRequest) -> Result<(), ProviderError> {
        let account = &o.provider_account_id;
        let mut started: Vec<_> = o.provider_subscription_id.flatten().filter(|id| !id.is_empty()).into_iter().collect();
        for page in self.open_pages(account, &o.reference).await? {
            if !has_id("cs", &page) {
                continue;
            }
            let path = format!("/v1/checkout/sessions/{page}/expire");
            match self.post(account, &path, Some(&format!("end:{page}:expire")), json!({})).await {
                Ok(_) => {}
                Err(ProviderError::Refusal(_)) => {
                    if let Some(session) = self.read_page(account, &page).await?
                        && let Some(sub) = id_of(&session["subscription"])
                    {
                        started.push(sub.to_owned());
                    }
                }
                Err(error) => return Err(error),
            }
        }
        let mut ids = IndexSet::new();
        for id in started {
            if self.read_running(account, &o.reference, &id).await?.is_some() {
                ids.insert(id);
            }
        }
        for sub in self.running_for(account, &o.reference, None).await? {
            if let Some(id) = text(&sub["id"]) {
                ids.insert(id.to_owned());
            }
        }
        for id in ids {
            let path = format!("/v1/subscriptions/{}", stripe_id("sub", &id)?);
            if o.at_period_end {
                self.post(account, &path, None, json!({"cancel_at_period_end": true})).await?;
            } else {
                self.delete(account, &path).await?;
            }
        }
        Ok(())
    }

    async fn change(&self, o: SubscriptionChangeRequest) -> Option<Result<SubscriptionChanged, ProviderError>> {
        Some(self.change_subscriptions(o).await)
    }

    async fn resume(&self, o: SubscriptionResumeRequest) -> Option<Result<SubscriptionResumed, ProviderError>> {
        Some(self.resume_subscriptions(o).await)
    }
}
