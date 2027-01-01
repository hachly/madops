// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::seams::payment_providers::{ProviderError, RecordTaxRequest, ReverseTaxRequest, TaxAddress, TaxAnswer, TaxRequest};
use madops_base::shared::js::number;
use serde_json::{Value, json};

use crate::client::*;
use crate::{PLATFORM, Stripe};

fn calculation(micros: i64, currency: &str, reference: &str, address: &TaxAddress) -> Result<Value, ProviderError> {
    Ok(json!({
        "currency": currency.to_lowercase(),
        "line_items": [{"amount": to_stripe_amount(micros, currency)?, "reference": reference, "tax_behavior": "exclusive"}],
        "customer_details": {
            "address": {
                "country": address.country,
                "state": address.region.as_deref().filter(|s| !s.is_empty()),
                "postal_code": address.postal_code.as_deref().filter(|s| !s.is_empty()),
            },
            "address_source": "billing",
        }
    }))
}

fn numeric(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(*b),
        Value::String(s) => number(s),
        Value::Array(a) if a.is_empty() => 0.0,
        Value::Array(a) if a.len() == 1 && !a[0].is_boolean() => numeric(&a[0]),
        other => other.as_f64().unwrap_or(f64::NAN),
    }
}

impl Stripe {
    pub async fn tax(&self, o: TaxRequest) -> Result<TaxAnswer, ProviderError> {
        let Some(address) = o.address.filter(|_| o.amount_micros > 0) else {
            return Ok(TaxAnswer { amount_micros: 0, rate_bps: 0, rate_ppm: None, delivery: o.delivery });
        };
        let account = o.provider_account_id.flatten();
        let currency = o.currency.to_uppercase();
        let mut form = calculation(o.amount_micros, &currency, "plan", &address)?;
        if o.delivery {
            form["shipping_cost"] = json!({ "amount": to_stripe_amount(o.amount_micros, &currency)?, "tax_behavior": "exclusive", "tax_code": "txcd_92010001" });
        }
        let calc = self.post(account.as_deref().unwrap_or(PLATFORM), "/v1/tax/calculations", None, form).await?;
        if o.delivery {
            let amount = from_stripe_amount(&calc["shipping_cost"]["amount_tax"], &currency);
            let ppm = (amount * 1_000_000.0 / o.amount_micros as f64).round() as i64;
            return Ok(TaxAnswer { amount_micros: amount as i64, rate_bps: (ppm + 50) / 100, rate_ppm: Some(ppm), delivery: true });
        }
        let amount = from_stripe_amount(&calc["tax_amount_exclusive"], &currency);
        let mut percent = None;
        for part in list(&calc["tax_breakdown"]) {
            let Some(value) = part["tax_rate_details"].get("percentage_decimal") else { continue };
            let value = numeric(value);
            if numeric(&part["amount"]) <= 0.0 || !value.is_finite() {
                continue;
            }
            *percent.get_or_insert(0.0) += value;
        }
        let rate = percent.map_or(amount * 10_000.0 / o.amount_micros as f64, |p| p * 100.0);
        let rate_bps = if rate - rate.floor() < 0.5 { rate.floor() } else { rate.ceil() };
        Ok(TaxAnswer { amount_micros: amount as i64, rate_bps: rate_bps as i64, rate_ppm: Some((rate * 100.0).round() as i64), delivery: false })
    }

    pub async fn record_tax(&self, o: RecordTaxRequest) -> Result<(), ProviderError> {
        if o.amount_micros <= 0 {
            return Ok(());
        }
        let reference = &o.reference;
        let form = calculation(o.amount_micros, &o.currency.to_uppercase(), reference, &o.address)?;
        let calc = self.post(PLATFORM, "/v1/tax/calculations", Some(&format!("tax-calculation:{reference}")), form).await?;
        let id = required_id(&calc, "tax calculation")?;
        let transaction = self
            .post(
                PLATFORM,
                "/v1/tax/transactions/create_from_calculation",
                Some(&format!("tax-transaction:{reference}")),
                json!({"calculation": id, "reference": reference}),
            )
            .await?;
        if let Some(transaction) = text(&transaction["id"])
            && let Some(id) = o.payment_id.filter(|id| has_id("pi", id))
        {
            self.post(
                PLATFORM,
                &format!("/v1/payment_intents/{id}"),
                Some(&format!("tax-kept:{reference}")),
                json!({"metadata": {"mados_tax_transaction": transaction}}),
            )
            .await?;
        }
        Ok(())
    }

    pub async fn reverse_tax(&self, o: ReverseTaxRequest) -> Result<(), ProviderError> {
        if o.amount_micros <= 0 {
            return Ok(());
        }
        let intent = self.read(PLATFORM, &format!("/v1/payment_intents/{}", stripe_id("pi", &o.payment_id)?)).await?;
        let Some(transaction) = text(&intent["metadata"]["mados_tax_transaction"]) else { return Ok(()) };
        let full = o.amount_micros as f64 >= received(&intent, &o.currency);
        self.post(
            PLATFORM,
            "/v1/tax/transactions/create_reversal",
            Some(&format!("tax-reversal:{}", o.refund_id)),
            json!({
                "mode": if full { "full" } else { "partial" },
                "original_transaction": transaction,
                "reference": format!("refund:{}", o.refund_id),
                "flat_amount": if full { None } else { Some(-to_stripe_amount(o.amount_micros, &o.currency)?) },
            }),
        )
        .await?;
        Ok(())
    }
}
