// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::js;
use madops_base::shared::money::currency_digits;
use serde_json::{Map, Value, json};

use crate::format::Problem;
use crate::forms::definition::fields_of;
use crate::store_serve::to_fixed;

pub const SUBMISSION_REFERENCE: &str = "sites.submission";

const MOST: i64 = 1000;

fn minor_digits(currency: &str) -> Option<u32> {
    if !currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    currency_digits(currency).map(|digits| digits as u32)
}

pub struct Sale {
    pub items: Vec<Value>,
    pub answers: Map<String, Value>,
    pub taxed: bool,
}

fn whole(value: &Value) -> Option<i64> {
    let n = value.as_f64()?;
    (n.fract() == 0.0 && n.is_finite()).then_some(n as i64)
}

pub fn sale_of(definition: &Value, answers: &Map<String, Value>, submission_id: &str) -> (Sale, Vec<Problem>) {
    let mut items = Vec::new();
    let mut kept = Map::new();
    let mut problems = Vec::new();
    let mut taxed = false;
    for field in fields_of(definition) {
        if field.kind != "payment" {
            continue;
        }
        let Some(payment) = &field.payment else { continue };
        let value = match answers.get(&field.key) {
            None | Some(Value::Null) | Some(Value::Bool(false)) => continue,
            Some(v) => v,
        };
        let at = format!("answers.{}", field.key);
        if payment.tax == Some(true) {
            taxed = true;
        }
        if let Some(offered) = payment.price_ids.as_ref().filter(|p| !p.is_empty()) {
            let list: Vec<Value> = match value {
                Value::Array(items) => items.clone(),
                other => vec![other.clone()],
            };
            let picked: Vec<Value> = if *value == Value::Bool(true) {
                offered.iter().map(|price_id| json!({ "priceId": price_id })).collect()
            } else {
                list.into_iter().map(|v| if let Value::String(s) = &v { json!({ "priceId": s }) } else { v }).collect()
            };
            let mut bought = Vec::new();
            for pick in picked {
                let Some(price_id) = pick.as_object().and_then(|p| p.get("priceId")).and_then(Value::as_str) else {
                    let how = if offered.len() == 1 { "tick it" } else { "one of the prices it offers" };
                    problems.push(Problem::new(at.clone(), format!("Choose what to buy in {}: {how}.", field.label)));
                    continue;
                };
                if !offered.iter().any(|o| o == price_id) {
                    problems.push(Problem::new(at.clone(), format!("{} does not sell that price.", field.label)));
                    continue;
                }
                let quantity = match pick.get("quantity") {
                    None | Some(Value::Null) => Some(1),
                    Some(q) => whole(q).filter(|q| (1..=MOST).contains(q)),
                };
                let Some(quantity) = quantity else {
                    problems.push(Problem::new(at.clone(), format!("Buy between 1 and {MOST} of each item in {}.", field.label)));
                    continue;
                };
                bought.push(json!({ "priceId": price_id, "quantity": quantity }));
            }
            items.extend(bought.iter().cloned());
            kept.insert(field.key.clone(), Value::Array(bought));
            continue;
        }
        if let Some(donation) = &payment.donation {
            let minimum = &donation.minimum;
            let gift = value.as_object();
            let micros = gift.and_then(|g| g.get("amountMicros"));
            let currency = gift.and_then(|g| g.get("currency")).and_then(Value::as_str);
            let digits = currency.and_then(minor_digits);
            let whole_micros = micros.and_then(whole);
            let shown = minimum.amount_micros as f64 / 1e6;
            match (whole_micros, currency, digits) {
                (Some(micros), Some(currency), Some(digits)) => {
                    if currency != minimum.currency {
                        problems.push(Problem::new(at.clone(), format!("{} is given in {}, not {currency}.", field.label, minimum.currency)));
                    } else if micros < minimum.amount_micros {
                        problems.push(Problem::new(at.clone(), format!("{} must be at least {} {}.", field.label, to_fixed(shown, digits as usize), minimum.currency)));
                    } else if micros % 10_i64.pow(6_u32.saturating_sub(digits)) != 0 {
                        problems.push(Problem::new(at.clone(), format!("{} must be a whole number of {}.", field.label, if digits == 0 { "units" } else { "cents" })));
                    } else {
                        items.push(json!({ "amount": { "amountMicros": micros, "currency": currency }, "name": field.label, "reference": { "kind": SUBMISSION_REFERENCE, "id": submission_id }, "quantity": 1 }));
                        kept.insert(field.key.clone(), json!({ "amountMicros": micros, "currency": currency }));
                    }
                }
                _ => problems.push(Problem::new(at.clone(), format!("{} must be an amount, such as {} {}.", field.label, to_fixed(shown, 2), minimum.currency))),
            }
            continue;
        }
        if let Some(amount) = payment.amount.as_ref().filter(|a| a.amount_micros > 0) {
            items.push(json!({ "amount": { "amountMicros": amount.amount_micros, "currency": amount.currency }, "name": field.label, "reference": { "kind": SUBMISSION_REFERENCE, "id": submission_id }, "quantity": 1 }));
            kept.insert(field.key.clone(), json!(true));
        }
    }
    (Sale { items, answers: kept, taxed }, problems)
}

pub fn tax_address(raw: Option<&Value>) -> (Option<Value>, Vec<Problem>) {
    let empty = Map::new();
    let a = raw.and_then(Value::as_object).unwrap_or(&empty);
    let text = |key: &str| a.get(key).and_then(Value::as_str).filter(|v| !js::trim(v).is_empty()).map(|v| js::trim(v).to_owned());
    let mut problems = Vec::new();
    let country = text("country").map(|c| c.to_uppercase());
    let postal_code = text("postalCode");
    if !country.as_deref().is_some_and(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase())) {
        problems.push(Problem::new("address.country", "Give the country of the address, such as FR, to work out the tax."));
    }
    if postal_code.is_none() {
        problems.push(Problem::new("address.postalCode", "Give the postcode of the address to work out the tax."));
    }
    let (Some(country), Some(postal_code)) = (country, postal_code) else { return (None, problems) };
    if !problems.is_empty() {
        return (None, problems);
    }
    let lines: Vec<Value> = match a.get("lines") {
        Some(Value::Array(lines)) => lines.iter().filter_map(Value::as_str).filter(|l| !js::trim(l).is_empty()).map(|l| json!(js::trim(l))).collect(),
        _ => Vec::new(),
    };
    (Some(json!({ "lines": lines, "city": text("city"), "region": text("region"), "postalCode": postal_code, "country": country })), problems)
}
