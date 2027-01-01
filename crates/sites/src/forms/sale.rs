// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::money::currency_digits;
use madops_base::shared::postal_address::{AddressAnswer, address_answer, country_code};
use madops_base::shared::words::{money_said, words};
use serde_json::{Map, Value, json};

use crate::format::Problem;
use crate::forms::definition::fields_of;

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

pub fn sale_of(definition: &Value, answers: &Map<String, Value>, submission_id: &str, language: &str) -> (Sale, Vec<Problem>) {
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
            let picked: Vec<Value> = if *value == Value::Bool(true) && !payment.picks_one() {
                offered.iter().map(|price_id| json!({ "priceId": price_id })).collect()
            } else {
                list.into_iter().map(|v| if let Value::String(s) = &v { json!({ "priceId": s }) } else { v }).collect()
            };
            let mut bought = Vec::new();
            for pick in picked {
                let Some(price_id) = pick.as_object().and_then(|p| p.get("priceId")).and_then(Value::as_str) else {
                    let how = if offered.len() == 1 { "tick it" } else { "one of what it offers" };
                    problems.push(Problem::new(at.clone(), format!("Choose what to buy in {}: {how}.", field.label)));
                    continue;
                };
                if !offered.iter().chain(payment.extra.iter().map(|e| &e.price_id)).any(|o| o == price_id) {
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
                let mut item = json!({ "priceId": price_id, "quantity": quantity });
                if let Some(variant_id) = pick.get("variantId").filter(|v| v.is_string()) {
                    item["variantId"] = variant_id.clone();
                }
                bought.push(item);
            }
            if !bought.is_empty() && !bought.iter().any(|item| offered.iter().any(|o| item["priceId"] == o.as_str())) {
                problems.push(Problem::new(at.clone(), format!("{} is only an extra: choose what it goes with too.", payment.extra.as_ref().map_or("This", |e| e.label.as_str()))));
            }
            if payment.picks_one() && bought.iter().filter(|item| offered.iter().any(|o| item["priceId"] == o.as_str())).count() > 1 {
                problems.push(Problem::new(at.clone(), format!("Choose only one in {}.", field.label)));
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
            let at_least = || words(language, "server.form.atLeast", &[("amount", &money_said(language, minimum.amount_micros, &minimum.currency))]);
            match (whole_micros, currency, digits) {
                (Some(micros), Some(currency), Some(digits)) => {
                    if currency != minimum.currency {
                        problems.push(Problem::new(at.clone(), format!("{} is given in {}, not {currency}.", field.label, minimum.currency)));
                    } else if micros < minimum.amount_micros {
                        problems.push(Problem::new(at.clone(), at_least()));
                    } else if micros % 10_i64.pow(6_u32.saturating_sub(digits)) != 0 {
                        problems.push(Problem::new(at.clone(), format!("{} must be a whole number of {}.", field.label, if digits == 0 { "units" } else { "cents" })));
                    } else {
                        items.push(json!({ "amount": { "amountMicros": micros, "currency": currency }, "name": field.label, "reference": { "kind": SUBMISSION_REFERENCE, "id": submission_id }, "quantity": 1 }));
                        kept.insert(field.key.clone(), json!({ "amountMicros": micros, "currency": currency }));
                    }
                }
                _ => problems.push(Problem::new(at.clone(), at_least())),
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

const WITH_POSTCODES: &str = "AS AT AU AX BE BL BR CA CH CN CZ DE DK EE ES FI FK FM FR GB GF GG GL GP GR GS GU HU IM IN IO IT JE JP KR LI LT LU LV MF MH MP MQ MX MY NC NL NO NZ PF PL PM PN PR PT PW RE RO RU SE SG SH SJ SK SM TC TR TW UA US VI WF YT ZA";

pub fn tax_address(raw: Option<&Value>, home: Option<&str>) -> Result<Value, Problem> {
    let a = raw.and_then(address_answer);
    let part = |of: fn(&AddressAnswer) -> &str| a.as_ref().map(of).filter(|text| !text.is_empty());
    let lacks = |part: &str| Problem::new(format!("address.{part}"), words("en", "server.form.taxAddress", &[]));
    let lines = a.as_ref().map(|a| &a.lines).filter(|lines| !lines.is_empty()).ok_or_else(|| lacks("lines"))?;
    let city = part(|a| &a.city).ok_or_else(|| lacks("city"))?;
    let country = part(|a| &a.country).map_or_else(|| home.map(str::to_owned), country_code).ok_or_else(|| lacks("country"))?;
    let postal_code = part(|a| &a.postal_code);
    if postal_code.is_none() && WITH_POSTCODES.contains(country.as_str()) {
        return Err(lacks("postalCode"));
    }
    Ok(json!({ "lines": lines, "city": city, "region": part(|a| &a.region), "postalCode": postal_code, "country": country }))
}
