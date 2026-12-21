// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::{collections::HashMap, sync::Mutex};

use madops_base::{Platform, error::Error, js::encode_uri_component, seams::twilio::Exchange};

use crate::{
    Twilio,
    billing::entries,
    client::Call,
    fx::{Ecb, fixed_six, no_rate, price_micros, usd_micros},
};

const PRICES_KEPT_MS: i64 = 3 * 3_600_000;
const FAILED_KEPT_MS: i64 = 5 * 60_000;

#[derive(Clone)]
struct Entry {
    until: i64,
    prices: HashMap<String, i64>,
}

pub(crate) struct Prices {
    pub(crate) exchange: Ecb,
    kept: Mutex<HashMap<String, Entry>>,
}

impl Prices {
    pub(crate) fn new(platform: &Platform) -> Self {
        Self {
            exchange: Ecb::new(platform),
            kept: Mutex::default(),
        }
    }
}

impl Twilio {
    async fn number_prices(&self, country: &str) -> Result<HashMap<String, i64>, Error> {
        let path = format!(
            "/v1/PhoneNumbers/Countries/{}",
            encode_uri_component(country)
        );
        let answer = self.request(Call::new("GET", path).host("pricing")).await?;
        let mut prices = HashMap::new();
        let unit = answer["price_unit"]
            .as_str()
            .unwrap_or("USD")
            .to_uppercase();
        let refused = |why: Option<&str>| {
            Error::other(format!(
                "Twilio priced numbers in {country} in {unit}, not USD, and {}",
                no_rate(&unit, why)
            ))
        };
        for p in entries(&answer, "phone_number_prices")? {
            if p.is_null() {
                return Err(Error::other(
                    "Cannot read properties of null (reading 'current_price')",
                ));
            }
            let Some(kind) = p["number_type"].as_str() else {
                continue;
            };
            let price = if p["current_price"].is_null() {
                &p["base_price"]
            } else {
                &p["current_price"]
            };
            let text = match price.as_f64() {
                Some(n) => fixed_six(n),
                None => match price.as_str().filter(|s| !s.is_empty()) {
                    Some(s) => s.to_owned(),
                    None => continue,
                },
            };
            let micros = if unit == "USD" {
                price_micros(&text)?
            } else {
                let rates = self
                    .prices
                    .exchange
                    .rates()
                    .await
                    .map_err(|error| refused(Some(&error.to_string())))?;
                usd_micros(&text, &unit, &rates)?.ok_or_else(|| refused(None))?
            };
            prices.insert(kind.to_lowercase(), micros);
        }
        Ok(prices)
    }

    pub(crate) async fn price_now(&self, kind: &str, country: &str) -> Result<Option<i64>, Error> {
        let iso = country.to_uppercase();
        let key = if kind == "toll-free" {
            "toll free"
        } else {
            kind
        };
        let previous = self.prices.kept.lock().unwrap().get(&iso).cloned();
        if let Some(entry) = previous
            .as_ref()
            .filter(|entry| self.platform.now() < entry.until)
        {
            return Ok(entry.prices.get(key).copied());
        }
        let until = self.platform.now() + PRICES_KEPT_MS;
        let entry = match self.number_prices(&iso).await {
            Ok(prices) => Entry { until, prices },
            Err(_) => Entry {
                until: self.platform.now() + FAILED_KEPT_MS,
                prices: previous.map(|e| e.prices).unwrap_or_default(),
            },
        };
        let price = entry.prices.get(key).copied();
        self.prices.kept.lock().unwrap().insert(iso, entry);
        Ok(price)
    }
}
