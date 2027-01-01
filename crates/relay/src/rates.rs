// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use chrono::DateTime;
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::json::stringify;
use madops_base::seams::declared::platform::require_relay_link;
use madops_base::seams::declared::wallet::{RateMargin, RatePart, RelayRatesOf, SupplierRate, SupplierRates, SupplierRead};
use madops_base::seams::relay::{INSTALL_SEAM, SeamOptions, relay_connector_of};
use serde_json::{Value, json};

pub struct Rates(pub Platform);

impl RelayRatesOf for Rates {
    fn rates(&self, provider: &str) -> Arc<dyn SupplierRates> {
        Arc::new(Prices { platform: self.0.clone(), provider: provider.to_owned() })
    }
}

struct Prices {
    platform: Platform,
    provider: String,
}

fn price(provider: &str, read_at: &str, rate: &Value) -> Result<SupplierRate, Error> {
    let amount = &rate["amount"];
    let kind = &rate["kind"];
    let item = rate["item"].as_str().unwrap_or_default();
    let invalid = || {
        let mut fields = json!({});
        for key in ["amount", "kind"] {
            if let Some(field) = rate.get(key) {
                fields[key] = field.clone();
            }
        }
        Error::other(format!("The relay's {provider} rate for {item} is not a price: {}", stringify(&fields)))
    };
    let digits = if let Some(s) = amount.as_str() { s.to_owned() } else { stringify(amount) };
    let cost = digits
        .parse::<i64>()
        .ok()
        .filter(|n| digits.len() <= 40 && digits.bytes().all(|d| d.is_ascii_digit()) && *n <= 999_999_999_999_999)
        .ok_or_else(invalid)?;
    let margin = match kind.as_str() {
        Some("usage") => RateMargin::Usage,
        Some("fees") => RateMargin::Fees,
        Some("ai") => RateMargin::Ai,
        _ => return Err(invalid()),
    };
    let field = |key: &str| rate[key].as_str().unwrap_or_default().to_owned();
    Ok(SupplierRate {
        item: item.to_owned(),
        cost,
        per: rate["per"].as_f64(),
        margin,
        unit: field("unit"),
        currency: field("currency"),
        label: field("label"),
        scope: field("scope"),
        route: serde_json::from_value(rate["route"].clone()).map_err(|e| Error::other(e.to_string()))?,
        parts: vec![RatePart { amount: cost, what: "the relay's price".to_owned(), source: "relay".to_owned(), at: read_at.to_owned() }],
    })
}

#[async_trait]
impl SupplierRates for Prices {
    fn provider(&self) -> &str {
        &self.provider
    }

    async fn read(&self) -> Result<SupplierRead, Error> {
        let seams = &self.platform.seams;
        if require_relay_link(seams)?.current().is_none() {
            return Err(Error::other("This install is connected to no relay"));
        }
        let read_at = DateTime::from_timestamp_millis(self.platform.now()).ok_or_else(|| Error::other("Invalid time value"))?;
        let answer = relay_connector_of(seams)?.call(&INSTALL_SEAM, "rates", vec![], &SeamOptions::default()).await?;
        let providers = answer["providers"].as_array().ok_or_else(|| Error::other("providers.find is not a function"))?;
        let mut read = SupplierRead { provider: self.provider.clone(), read_at, rates: vec![], complete: vec![], unpriced: vec![], failed: vec![] };
        if let Some(sold) = providers.iter().find(|p| p["provider"] == self.provider) {
            let at = sold["readAt"].as_str().unwrap_or_default();
            let rates = sold["rates"].as_array().ok_or_else(|| Error::other("sold.rates.map is not a function"))?;
            read.rates = rates.iter().map(|rate| price(&self.provider, at, rate)).collect::<Result<_, _>>()?;
            read.complete = serde_json::from_value(sold["complete"].clone()).map_err(|e| Error::other(e.to_string()))?;
        }
        Ok(read)
    }
}
