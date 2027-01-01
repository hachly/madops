// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use madops_base::front::start::whatwg_url;
use madops_base::js::encode_uri_component;
use madops_base::record::json_object;
use madops_base::seams::payment_providers::*;
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, OnceCell};

use crate::client::*;
use crate::events::account_update;
use crate::{PLATFORM, Stripe};

type AccountRead = Arc<OnceCell<(i64, Option<Value>)>>;

#[derive(Default)]
pub struct Cache {
    countries: Mutex<Option<(i64, Option<Vec<String>>)>>,
    accounts: Mutex<HashMap<String, AccountRead>>,
    currencies: Mutex<HashMap<String, (i64, Vec<String>)>>,
}

impl Stripe {
    async fn read_countries(&self) -> Option<Vec<String>> {
        let mut found = Vec::new();
        let mut after = None;
        for _ in 0..10 {
            let answer = self.get(PLATFORM, "/v1/country_specs", json!({"limit": 100, "starting_after": after})).await.ok()?;
            let data = list(&answer["data"]);
            for spec in data {
                if let Some(id) = text(&spec["id"]).filter(|s| s.len() == 2 && s.bytes().all(|c| c.is_ascii_alphabetic())) {
                    found.push(id.to_ascii_uppercase());
                }
            }
            after = data.last().and_then(|s| text(&s["id"])).map(str::to_owned);
            if answer["has_more"] != true || after.is_none() {
                break;
            }
        }
        (!found.is_empty()).then_some(found)
    }

    pub async fn countries(&self) -> Option<Vec<String>> {
        let mut cached = self.cache.countries.lock().await;
        if let Some((until, countries)) = &*cached
            && self.now() < *until
        {
            return countries.clone();
        }
        let found = self.read_countries().await;
        let keep = if found.is_some() { 86_400_000 } else { 300_000 };
        *cached = Some((self.now() + keep, found.clone()));
        found
    }

    async fn read_account(&self, account: &str) -> Option<Value> {
        let read = {
            let mut accounts = self.cache.accounts.lock().await;
            let entry = accounts.entry(account.to_owned()).or_default();
            if entry.get().is_some_and(|(until, value)| value.is_none() || self.now() >= *until) {
                *entry = AccountRead::default();
            }
            entry.clone()
        };
        let (_, value) = read
            .get_or_init(|| async {
                let value = if account == PLATFORM {
                    self.read(PLATFORM, "/v1/account").await.ok()
                } else if has_id("acct", account) {
                    self.read(PLATFORM, &format!("/v1/accounts/{account}")).await.ok()
                } else {
                    None
                };
                let keep = if value.as_ref().is_some_and(|v| v["details_submitted"] == true) { 3_600_000 } else { 60_000 };
                (self.now() + keep, value)
            })
            .await;
        if value.is_none() {
            let mut accounts = self.cache.accounts.lock().await;
            if accounts.get(account).is_some_and(|entry| Arc::ptr_eq(entry, &read)) {
                accounts.remove(account);
            }
        }
        value.clone()
    }

    pub async fn profile(&self, account: &str) -> ProviderProfile {
        let account = self.read_account(account).await.unwrap_or_default();
        let name = text(&account["business_profile"]["name"]).or_else(|| text(&account["settings"]["dashboard"]["display_name"]));
        ProviderProfile { name: name.map(str::to_owned), country: text(&account["country"]).map(str::to_uppercase) }
    }

    pub async fn standing(&self, account: &str) -> Result<Map<String, Value>, ProviderError> {
        let now = self.read(PLATFORM, &format!("/v1/accounts/{}", stripe_id("acct", account)?)).await?;
        if text(&now["id"]) != Some(account) {
            return Err(ProviderError::failed("Stripe answered without the account it was asked for"));
        }
        Ok(json_object(&account_update(&now)))
    }

    pub async fn currencies(&self, account: &str) -> Vec<String> {
        if let Some((at, currencies)) = self.cache.currencies.lock().await.get(account)
            && self.now() - at < 3_600_000
        {
            return currencies.clone();
        }
        let Some(profile) = self.read_account(account).await else { return vec![] };
        let Some(country) = text(&profile["country"]) else { return vec![] };
        let Ok(spec) = self.read(PLATFORM, &format!("/v1/country_specs/{}", encode_uri_component(country))).await else { return vec![] };
        let currencies: Vec<_> = list(&spec["supported_payment_currencies"]).iter().filter_map(Value::as_str).map(str::to_uppercase).collect();
        self.cache.currencies.lock().await.insert(account.to_owned(), (self.now(), currencies.clone()));
        currencies
    }

    pub async fn connect(&self, o: ConnectRequest) -> Result<Connected, ProviderError> {
        let Some(country) = o.country else {
            return Err(refused(
                "country_required",
                if o.sub_account_id.is_none() {
                    "Stripe needs the business's country to open its account: name it."
                } else {
                    "Stripe needs the business's country to open its account: name it, or set the Sub-account's country in Settings, Business profile."
                },
            ));
        };
        let mut body = json!({});
        if let Some(label) = o.label {
            body["display_name"] = json!(label);
        }
        body["identity"] = json!({"country": country.to_lowercase()});
        body["dashboard"] = json!("full");
        body["configuration"] = json!({"merchant": {"capabilities": {"card_payments": {"requested": true}}}});
        body["defaults"] = json!({"responsibilities": {"fees_collector": "stripe", "losses_collector": "stripe"}});
        body["metadata"] = json!({"mados_account": o.account_id});
        if let Some(sub) = o.sub_account_id {
            body["metadata"]["mados_sub_account"] = json!(sub);
        }
        let key = o.idempotency_key.filter(|key| !key.is_empty()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let made = self.post_json("/v2/core/accounts", Some(&key), body).await?;
        let id = required_id(&made, "connected account")?;
        if let Some(url) = whatwg_url(&self.options.hooks) {
            let _ = self.post(&id, "/v1/payment_method_domains", Some(&format!("domain:{id}")), json!({"domain_name": url.hostname})).await;
        }
        Ok(Connected { onboarding_url: self.onboarding_link(&id), provider_account_id: id })
    }

    pub async fn list_products(&self, o: ListProductsRequest) -> Result<ProductPage, ProviderError> {
        let account = &o.provider_account_id;
        let limit = o.limit.unwrap_or(20).clamp(1, 100);
        let listed = self.get(account, "/v1/products", json!({"active": true, "limit": limit, "starting_after": o.cursor})).await?;
        let found = list(&listed["data"]);
        let mut products = Vec::new();
        for product in found {
            let (Some(id), Some(name)) = (text(&product["id"]), text(&product["name"])) else { continue };
            let mut prices = Vec::new();
            let mut after = None;
            for _ in 0..5 {
                let priced = self.get(account, "/v1/prices", json!({"product": id, "active": true, "limit": 100, "starting_after": after})).await?;
                let rows = list(&priced["data"]);
                prices.extend(rows.iter().filter_map(price));
                after = rows.last().and_then(|p| text(&p["id"])).map(str::to_owned);
                if priced["has_more"] != true || after.is_none() {
                    break;
                }
            }
            prices.reverse();
            products.push(ProviderProduct { id: id.to_owned(), name: name.to_owned(), description: text(&product["description"]).map(str::to_owned), prices });
        }
        let cursor = found.last().filter(|_| listed["has_more"] == true).and_then(|p| text(&p["id"])).map(str::to_owned);
        Ok(ProductPage { products, cursor })
    }
}

fn price(value: &Value) -> Option<ProviderPrice> {
    let id = text(&value["id"])?.to_owned();
    let currency = text(&value["currency"])?.to_uppercase();
    let amount = &value["unit_amount"];
    if safe_integer(amount)? < 0 || value["billing_scheme"] != "per_unit" {
        return None;
    }
    let cycle = &value["recurring"];
    let recurring = if cycle.is_null() {
        None
    } else {
        let interval = match text(&cycle["interval"])? {
            "day" => RecurringInterval::Day,
            "week" => RecurringInterval::Week,
            "month" => RecurringInterval::Month,
            "year" => RecurringInterval::Year,
            _ => return None,
        };
        let every = safe_integer(&cycle["interval_count"])?;
        if cycle["usage_type"] == "metered" || every < 1 {
            return None;
        }
        Some(Recurring { interval, every })
    };
    Some(ProviderPrice { id, amount_micros: from_stripe_amount(amount, &currency) as i64, currency, recurring })
}
