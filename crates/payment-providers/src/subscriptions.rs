// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::indexmap::IndexSet;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::seams::payment_providers::*;
use madops_base::shared::wall_clock::months_after;
use serde_json::{Value, json};

use crate::Stripe;
use crate::client::*;

const LONGEST_PAGE_SECONDS: i64 = 25 * 3600;

fn key_of(reference: &SubscriptionReference) -> &'static str {
    match reference.kind {
        SubscriptionReferenceKind::Checkout => "mados_checkout",
        SubscriptionReferenceKind::Subscription => "mados_subscription",
    }
}

fn runs_for(reference: &SubscriptionReference, sub: &Value) -> bool {
    !matches!(text(&sub["status"]), Some("canceled" | "incomplete_expired")) && text(&sub["metadata"][key_of(reference)]) == Some(&reference.id)
}

fn pays(sub: &Value) -> bool {
    matches!(text(&sub["status"]), Some("active" | "trialing" | "past_due")) && sub["cancel_at_period_end"] != true
}

pub fn period_end(sub: &Value) -> Option<f64> {
    sub["items"]["data"][0]["current_period_end"].as_f64().or_else(|| sub["current_period_end"].as_f64())
}

pub fn iso_of(seconds: f64) -> String {
    iso_ms((seconds * 1000.0) as i64)
}

fn line_amount(line: &Value) -> i64 {
    let off: i64 = list(&line["discount_amounts"]).iter().filter_map(|d| safe_integer(&d["amount"])).sum();
    safe_integer(&line["amount"]).unwrap_or(0) - off
}

fn same_name(sub: &Value, o: &SubscriptionChangeRequest) -> bool {
    text(&sub["metadata"]["mados_name"]) == Some(&o.name)
}

fn already_paid() -> ProviderError {
    refused("already_paid", "This subscription is already paid; it starts as soon as the payment is confirmed.")
}

fn coupon_months(paid: i64, first_charge: i64, months: i64) -> i64 {
    let last = months_after(first_charge, months - 1);
    (months..).find(|months| months_after(paid, *months) > last).unwrap_or(months)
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
            Err(ProviderError::Refusal(refusal)) if refusal.code != PROVIDER_BUSY => Ok(None),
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

    async fn pages(&self, account: &str, reference: &SubscriptionReference, mut query: Value) -> Result<Vec<Value>, ProviderError> {
        let key = key_of(reference);
        let mut found = Vec::new();
        query["limit"] = json!(100);
        for _ in 0..20 {
            let listed = self.get(account, "/v1/checkout/sessions", query.clone()).await?;
            let sessions = list(&listed["data"]);
            found.extend(sessions.iter().filter(|s| text(&s["metadata"][key]) == Some(&reference.id)).cloned());
            let after = sessions.last().and_then(|s| text(&s["id"]));
            if listed["has_more"] != true || after.is_none() {
                break;
            }
            query["starting_after"] = json!(after);
        }
        Ok(found)
    }

    async fn page_to_pay(&self, o: &SubscriptionCheckoutRequest) -> Result<Option<CheckoutStarted>, ProviderError> {
        let account = &o.provider_account_id;
        let since = self.now().div_euclid(1000) - LONGEST_PAGE_SECONDS;
        let mut kept = None;
        for page in self.pages(account, &o.reference, json!({"created": {"gte": since}})).await? {
            let id = stripe_id("cs", text(&page["id"]).unwrap_or(""))?;
            match (text(&page["status"]), text(&page["url"])) {
                (Some("complete"), _) => self.refuse_paid(account, &o.reference, &page).await?,
                (Some("open"), Some(url)) if kept.is_none() && text(&page["metadata"]["mados_key"]) == Some(&o.idempotency_key) => {
                    kept = Some(CheckoutStarted { id: id.to_owned(), url: url.to_owned() });
                }
                (Some("open"), _) => {
                    self.post(account, &format!("/v1/checkout/sessions/{id}/expire"), Some(&format!("end:{id}:expire")), json!({})).await?;
                }
                _ => {}
            }
        }
        if kept.is_none() {
            match self.running_for(account, &o.reference, None).await {
                Ok(running) if running.iter().any(pays) => return Err(already_paid()),
                Ok(_) => {}
                Err(ProviderError::Refusal(refusal)) if refusal.code != PROVIDER_BUSY => {
                    for page in self.pages(account, &o.reference, json!({"status": "complete"})).await? {
                        if let Some(id) = id_of(&page["subscription"])
                            && self.read_running(account, &o.reference, id).await?.as_ref().is_some_and(pays)
                        {
                            return Err(already_paid());
                        }
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(kept)
    }

    async fn refuse_paid(&self, account: &str, reference: &SubscriptionReference, page: &Value) -> Result<(), ProviderError> {
        let Some(sub) = id_of(&page["subscription"]) else { return Ok(()) };
        match self.read_running(account, reference, sub).await? {
            Some(sub) if sub["cancel_at_period_end"] != true => Err(already_paid()),
            _ => Ok(()),
        }
    }

    async fn read_page(&self, account: &str, id: &str) -> Result<Option<Value>, ProviderError> {
        if !has_id("cs", id) {
            return Ok(None);
        }
        match self.read(account, &format!("/v1/checkout/sessions/{id}")).await {
            Ok(page) => Ok(Some(page)),
            Err(ProviderError::Refusal(refusal)) if refusal.code != PROVIDER_BUSY => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn coupon(&self, o: &SubscriptionCheckoutRequest, product: &str, currency: &str, first_charge: i64) -> Result<Option<String>, ProviderError> {
        let Some(discount) = &o.discount else { return Ok(None) };
        let months = discount.months.map(|months| coupon_months(self.now(), first_charge, months));
        let mut form = if let Some(percent) = discount.percent_off {
            json!({"percent_off": percent})
        } else if let Some(amount) = discount.amount_off_micros {
            json!({"amount_off": to_stripe_amount(amount, currency)?, "currency": currency.to_lowercase()})
        } else {
            return Ok(None);
        };
        form["duration"] = json!(if months.is_some() { "repeating" } else { "forever" });
        form["duration_in_months"] = json!(months);
        form["applies_to"] = json!({"products": [product]});
        form["metadata"] = json!({"mados_key": o.idempotency_key});
        let longer = months.filter(|_| months != discount.months).map(|months| format!(":{months}")).unwrap_or_default();
        let made = self.post(&o.provider_account_id, "/v1/coupons", Some(&format!("{}:coupon{longer}", o.idempotency_key)), form).await?;
        Ok(text(&made["id"]).map(str::to_owned))
    }

    fn update_of(&self, sub: &Value, o: &SubscriptionChangeRequest) -> Result<Option<Value>, ProviderError> {
        let currency = o.price.currency.to_uppercase();
        let amount = to_stripe_amount(o.price.amount_micros, &currency)?;
        let item = &sub["items"]["data"][0];
        let price = &item["price"];
        let (Some(item_id), Some(product)) = (text(&item["id"]), id_of(&price["product"])) else {
            return Err(ProviderError::failed("Stripe answered a subscription with no item"));
        };
        let new_interval = price["recurring"]["interval"] != json!(o.interval);
        let same_price =
            safe_integer(&price["unit_amount"]) == Some(amount) && text(&price["currency"]).is_some_and(|c| c.to_uppercase() == currency) && !new_interval;
        let sold_with_coupon = o.ends_coupon && !list(&sub["discounts"]).is_empty();
        if same_price && same_name(sub, o) && !sold_with_coupon && safe_integer(&item["quantity"]) == Some(o.quantity) {
            return Ok(None);
        }
        let renewal = o.from == SubscriptionChangeFrom::Renewal;
        let from = item["current_period_start"].as_i64().unwrap_or(0);
        let at = o.proration_date.as_deref().and_then(date_parse).filter(|_| !renewal).map(|ms| ms.div_euclid(1000).max(from));
        let trial_end = period_end(sub).filter(|end| renewal && new_interval && end * 1000.0 > self.now() as f64);
        let proration = match o.from {
            SubscriptionChangeFrom::Now => "always_invoice",
            SubscriptionChangeFrom::NextCharge => "create_prorations",
            SubscriptionChangeFrom::Renewal => "none",
        };
        let mut item = json!({"id": item_id, "quantity": o.quantity});
        if !same_price || (o.ends_coupon && !same_name(sub, o)) {
            item["price_data"] = json!({"currency": currency.to_lowercase(), "product": product, "unit_amount": amount, "recurring": {"interval": o.interval}});
        }
        Ok(Some(json!({"items": [item], "proration_behavior": proration, "proration_date": at, "trial_end": trial_end})))
    }

    async fn change_subscriptions(&self, o: SubscriptionChangeRequest) -> Result<SubscriptionChanged, ProviderError> {
        let account = &o.provider_account_id;
        quantity(o.quantity)?;
        let running = self.running_for(account, &o.reference, o.provider_subscription_id.as_deref()).await?;
        let mut until = None;
        for sub in &running {
            until = period_end(sub);
            let Some(mut form) = self.update_of(sub, &o)? else { continue };
            let id = stripe_id("sub", text(&sub["id"]).unwrap_or(""))?;
            let key = format!("{}:{id}", o.idempotency_key);
            if !same_name(sub, &o) {
                let old = id_of(&sub["items"]["data"][0]["price"]["product"]).filter(|_| !o.ends_coupon).map(|old| format!("/{old}"));
                let product = self.post(account, &format!("/v1/products{}", old.unwrap_or_default()), Some(&format!("{key}:product")), json!({"name": o.name})).await?;
                if form["items"][0]["price_data"].is_object() {
                    form["items"][0]["price_data"]["product"] = json!(required_id(&product, "product")?);
                }
            }
            form["metadata"] = json!({"mados_name": o.name});
            form["discounts"] = json!(o.ends_coupon.then_some(""));
            form["payment_behavior"] = json!((o.from == SubscriptionChangeFrom::Now).then_some("error_if_incomplete"));
            until = period_end(&self.post(account, &format!("/v1/subscriptions/{id}"), Some(&key), form).await?);
        }
        Ok(SubscriptionChanged { changed: !running.is_empty(), period_end: until.map(iso_of) })
    }

    async fn preview_change(&self, o: SubscriptionChangeRequest) -> Result<Option<SubscriptionChangePreview>, ProviderError> {
        let account = &o.provider_account_id;
        quantity(o.quantity)?;
        let running = self.running_for(account, &o.reference, o.provider_subscription_id.as_deref()).await?;
        if running.is_empty() {
            return Ok(None);
        }
        let mut seen = SubscriptionChangePreview { due_micros: 0, proration_micros: 0, period_end: None, applied: true };
        for sub in &running {
            let mut until = period_end(sub);
            let update = self.update_of(sub, &o)?;
            seen.applied &= update.is_none();
            if let Some(terms) = update.filter(|_| o.from != SubscriptionChangeFrom::Renewal) {
                let at = terms["proration_date"].as_f64().unwrap_or(0.0);
                let asked = json!({"subscription": sub["id"], "subscription_details": terms, "discounts": o.ends_coupon.then_some("")});
                let invoice = self.post(account, "/v1/invoices/create_preview", None, asked).await?;
                let lines = self.invoice_lines(account, &invoice).await?;
                let micros = |amount: i64| from_stripe_amount(&json!(amount), &o.price.currency) as i64;
                let number = |key: &str| safe_integer(&invoice[key]).ok_or_else(|| ProviderError::failed(format!("Stripe answered a preview with no {key}")));
                if o.from == SubscriptionChangeFrom::Now {
                    until = paid_until(&lines).or(until);
                    let total = number("total")?;
                    seen.due_micros += micros(if total < 0 { total } else { number("amount_due")? });
                }
                let made = |line: &&Value| prorates(line) && line["period"]["start"].as_f64().is_some_and(|start| start >= at);
                seen.proration_micros += micros(lines.iter().filter(made).map(line_amount).sum());
            }
            seen.period_end = until.map(iso_of);
        }
        Ok(Some(seen))
    }

    pub async fn invoice_lines(&self, account: &str, invoice: &Value) -> Result<Vec<Value>, ProviderError> {
        let mut page = invoice["lines"].clone();
        let mut lines = list(&page["data"]).to_vec();
        while page["has_more"] == true {
            let (Some(url), Some(last)) = (text(&invoice["lines"]["url"]), lines.last().and_then(|l| text(&l["id"]))) else {
                return Err(ProviderError::failed("Stripe answered an invoice without its other lines"));
            };
            page = self.get(account, url, json!({"limit": 100, "starting_after": last})).await?;
            lines.extend_from_slice(list(&page["data"]));
        }
        Ok(lines)
    }

    async fn resume_subscriptions(&self, o: SubscriptionResumeRequest) -> Result<SubscriptionResumed, ProviderError> {
        let account = &o.provider_account_id;
        let running = self.running_for(account, &o.reference, o.provider_subscription_id.flatten().as_deref()).await?;
        let mut pay_url = None;
        for sub in &running {
            let owes = matches!(text(&sub["status"]), Some("past_due" | "unpaid"));
            let mut form = json!({});
            if sub["cancel_at_period_end"] == true && !o.late_payment {
                form["cancel_at_period_end"] = json!(false);
            }
            if owes {
                form["payment_settings"] = json!({"save_default_payment_method": "on_subscription"});
            }
            if form == json!({}) {
                continue;
            }
            let id = stripe_id("sub", text(&sub["id"]).unwrap_or(""))?;
            self.post(account, &format!("/v1/subscriptions/{id}"), None, form).await?;
            if owes {
                let open = self.get(account, "/v1/invoices", json!({"subscription": id, "status": "open", "limit": 1})).await?;
                pay_url = text(&open["data"][0]["hosted_invoice_url"]).map(str::to_owned).or(pay_url);
            }
        }
        Ok(SubscriptionResumed { resumed: !running.is_empty(), pay_url })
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
        let session_key = match o.reference.kind {
            SubscriptionReferenceKind::Checkout => key.clone(),
            SubscriptionReferenceKind::Subscription => {
                if let Some(page) = self.page_to_pay(&o).await? {
                    return Ok(page);
                }
                format!("{key}:{}", madops_base::ids::new_id())
            }
        };
        let metadata = json!({(key_of(&o.reference)): o.reference.id, "mados_key": key});
        let product = self.post(account, "/v1/products", Some(&format!("{key}:product")), json!({"name": o.name, "metadata": metadata})).await?;
        let id = required_id(&product, "product")?;
        let anchor = o
            .first_charge_at
            .as_deref()
            .filter(|_| o.trial_days <= 0)
            .and_then(date_parse)
            .map(|ms| ms.div_euclid(1000))
            .filter(|seconds| seconds * 1000 > self.now() + 3_600_000);
        let trial_end = anchor.filter(|seconds| seconds * 1000 > months_after(self.now(), if matches!(o.interval, SubscriptionInterval::Year) { 12 } else { 1 }));
        let anchor = anchor.filter(|_| trial_end.is_none());
        let first_charge = trial_end.or(anchor).map_or(self.now() + o.trial_days * 86_400_000, |seconds| seconds * 1000);
        let coupon = self.coupon(&o, &id, &currency, first_charge).await?;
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
                Some(&session_key),
                json!({
                    "mode": "subscription", "line_items": lines,
                    "subscription_data": {
                        "metadata": subscription, "trial_period_days": (o.trial_days > 0).then_some(o.trial_days), "trial_end": trial_end,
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

    async fn end(&self, o: SubscriptionEndRequest) -> Result<Option<String>, ProviderError> {
        let account = &o.provider_account_id;
        let mut started: Vec<_> = o.provider_subscription_id.flatten().filter(|id| !id.is_empty()).into_iter().collect();
        for page in self.pages(account, &o.reference, json!({"status": "open"})).await? {
            let page = stripe_id("cs", text(&page["id"]).unwrap_or(""))?;
            let path = format!("/v1/checkout/sessions/{page}/expire");
            match self.post(account, &path, Some(&format!("end:{page}:expire")), json!({})).await {
                Ok(_) => {}
                Err(ProviderError::Refusal(refusal)) if refusal.code != PROVIDER_BUSY => {
                    if let Some(session) = self.read_page(account, page).await?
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
        let mut paid_until = None;
        for id in ids {
            let path = format!("/v1/subscriptions/{}", stripe_id("sub", &id)?);
            if o.at_period_end {
                let ending = self.post(account, &path, None, json!({"cancel_at_period_end": true})).await?;
                paid_until = period_end(&ending).map(iso_of);
            } else {
                self.delete(account, &path).await?;
            }
        }
        Ok(paid_until)
    }

    async fn change(&self, o: SubscriptionChangeRequest) -> Option<Result<SubscriptionChanged, ProviderError>> {
        Some(self.change_subscriptions(o).await)
    }

    async fn preview(&self, o: SubscriptionChangeRequest) -> Option<Result<Option<SubscriptionChangePreview>, ProviderError>> {
        Some(self.preview_change(o).await)
    }

    async fn resume(&self, o: SubscriptionResumeRequest) -> Option<Result<SubscriptionResumed, ProviderError>> {
        Some(self.resume_subscriptions(o).await)
    }
}
