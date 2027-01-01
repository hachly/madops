// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::front::http_client::{FetchOptions, fetch};
use madops_base::json::iso_ms;
use madops_base::seams::declared::wallet::{RateMargin, RatePart, SupplierRate, SupplierRates, SupplierRead};
use madops_base::{Platform, error::Error};
use serde_json::Value;

use crate::tools::settings::VALIDATION_ITEM;

const CHECK_SCOPE: &str = "address-checks";

pub(crate) struct AmazonPrices {
    pub platform: Platform,
    pub region: String,
}

fn check_price(list: &Value) -> Option<i64> {
    let products = list["products"].as_object()?;
    let checks = products.iter().filter(|(_, product)| {
        let said = &product["attributes"];
        said["operation"] == "Insight" && said["pricingPlans"].is_null() && said["usagetype"].as_str().is_some_and(|usage| usage.ends_with("Recipients-Validation"))
    });
    checks
        .flat_map(|(sku, _)| list["terms"]["OnDemand"][sku].as_object().into_iter().flat_map(|terms| terms.values()))
        .flat_map(|term| term["priceDimensions"].as_object().into_iter().flat_map(|prices| prices.values()))
        .filter(|price| price["unit"] == "Count")
        .filter_map(|price| price["pricePerUnit"]["USD"].as_str()?.parse::<f64>().ok())
        .map(|dollars| (dollars * 1_000_000.0).ceil() as i64)
        .max()
        .filter(|price| *price > 0)
}

#[async_trait]
impl SupplierRates for AmazonPrices {
    fn provider(&self) -> &str {
        "ses"
    }

    async fn read(&self) -> Result<SupplierRead, Error> {
        let now = self.platform.now();
        let read_at = chrono::DateTime::from_timestamp_millis(now).ok_or_else(|| Error::other("Invalid time value"))?;
        let url = format!("https://pricing.us-east-1.amazonaws.com/offers/v1.0/aws/AmazonSES/current/{}/index.json", self.region);
        let answer = fetch(&url, FetchOptions { timeout_ms: Some(60_000), ..FetchOptions::default() }).await.map_err(|e| Error::other(e.to_string()))?;
        if !(200..300).contains(&answer.status) {
            return Err(Error::other(format!("Amazon's price list answered {}", answer.status)));
        }
        let list: Value = serde_json::from_slice(&answer.body).map_err(|e| Error::other(e.to_string()))?;
        let cost = check_price(&list).ok_or_else(|| Error::other("Amazon's price list has no price for an address check"))?;
        Ok(SupplierRead {
            provider: self.provider().to_owned(),
            read_at,
            rates: vec![SupplierRate {
                item: VALIDATION_ITEM.to_owned(),
                cost: cost.into(),
                per: None,
                margin: RateMargin::Usage,
                unit: "address".to_owned(),
                currency: "USD".to_owned(),
                label: "Email address check".to_owned(),
                scope: CHECK_SCOPE.to_owned(),
                route: None,
                parts: vec![RatePart { amount: cost.into(), what: "address check".to_owned(), source: url, at: iso_ms(now) }],
            }],
            complete: vec![CHECK_SCOPE.to_owned()],
            unpriced: vec![],
            failed: vec![],
        })
    }
}
