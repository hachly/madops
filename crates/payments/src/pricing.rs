// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::params;
use madops_base::record::{Place, place_currency};
use serde_json::{Map, Value, json};

use crate::common::{invalid, sql_one};
use crate::invoice_terms::discount_off;
use crate::money::{allot, format, is_whole_minor, sum, times};
use crate::store::{selling_price, variant_unit};
use crate::tax::{Buyer, TaxBook, sale_tax, with_tax};
use crate::util::{b, get, is_null, js_join, js_values, n, num, numf, s, st};

#[derive(Clone, Debug)]
pub struct Priced {
    pub lines: Vec<Value>,
    pub currency: String,
    pub subtotal: i64,
    pub tax: i64,
    pub total: i64,
    pub discount: i64,
}

impl Priced {
    pub fn lines_json(&self) -> Value {
        Value::Array(self.lines.clone())
    }
}

pub fn totals(lines: &[Value], currency: &str) -> Result<Priced, madops_base::error::ToolError> {
    let counted: Vec<&Value> = lines.iter().filter(|l| !b(l, "optional") || get(l, "chosen") == &Value::Bool(true)).collect();
    let amounts = |key: &str| counted.iter().map(|l| (num(get(l, key)), currency)).collect::<Vec<_>>();
    let total = sum(currency, &amounts("totalMicros"), "lines")?;
    let tax = sum(currency, &amounts("taxMicros"), "lines")?;
    let discount = sum(currency, &amounts("discountMicros"), "lines")?;
    Ok(Priced { lines: lines.to_vec(), currency: currency.to_owned(), subtotal: total - tax, tax, total, discount })
}

pub fn with_line_currency(lines: &[Value], currency: &str) -> Vec<Value> {
    lines
        .iter()
        .map(|line| {
            let Value::Object(map) = line else { return line.clone() };
            let mut rest: Map<String, Value> = map.iter().filter(|(k, _)| k.as_str() != "unitAmount").map(|(k, v)| (k.clone(), v.clone())).collect();
            match map.get("unitAmount") {
                None => Value::Object(rest),
                Some(unit) => {
                    let unit_currency = unit.get("currency").and_then(Value::as_str).map_or_else(|| currency.to_owned(), str::to_owned);
                    rest.insert("unitAmount".into(), json!({ "amountMicros": get(unit, "amountMicros"), "currency": unit_currency }));
                    Value::Object(rest)
                }
            }
        })
        .collect()
}

struct Found {
    line: Value,
    at: String,
    unit: i64,
    product_id: Option<String>,
    description: String,
    rate: Option<Value>,
    gross: i64,
}

pub async fn price_lines(db: &Db, place: &Place, given: &[Value], buyer: &Buyer, book: &TaxBook, path: &str, discount: Option<&Value>, given_currency: Option<&str>) -> Result<Priced, Error> {
    let mut found: Vec<Found> = Vec::new();
    let mut currency: Option<String> = None;
    for (i, line) in given.iter().enumerate() {
        let at = format!("{path}.{i}");
        let mut unit: i64;
        let line_currency: String;
        let mut product_id = None;
        let mut description = s(line, "description");
        let unit_amount = line.get("unitAmount").filter(|u| !u.is_null());
        if let Some(price_id) = s(line, "priceId") {
            let price = selling_price(db, place, &price_id).await?;
            let Some(price) = price.filter(|p| is_null(p, "product_trashed")) else { return Err(invalid(format!("{at}.priceId"), "That price is not in the catalogue.").into()) };
            product_id = s(&price, "product_id");
            unit = n(&price, "amount_micros");
            line_currency = st(&price, "currency");
            if description.is_none() {
                description = s(&price, "product_name");
            }
            if let Some(variant_id) = s(line, "variantId") {
                let variant = sql_one(
                    db,
                    "SELECT * FROM payments.variants WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND product_id = $4 AND deleted_at IS NULL",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), variant_id.as_str(), st(&price, "product_id")],
                )
                .await?;
                let Some(variant) = variant else { return Err(invalid(format!("{at}.variantId"), "That variant is not one of the product's.").into()) };
                unit = variant_unit(&price, Some(&variant));
                let named = format!(" ({})", js_join(&js_values(get(&variant, "options")), ", "));
                let current = description.clone().unwrap_or_else(|| "undefined".to_owned());
                if !current.ends_with(&named) {
                    description = Some(format!("{current}{named}"));
                }
            }
            if let Some(u) = unit_amount {
                if let Some(c) = u.get("currency").and_then(Value::as_str) {
                    if c != line_currency {
                        return Err(invalid(format!("{at}.unitAmount"), format!("This line's catalogue price is in {line_currency}, so its amount cannot be in {c}.")).into());
                    }
                }
                unit = num(get(u, "amountMicros"));
            }
        } else {
            let Some(u) = unit_amount else { return Err(invalid(format!("{at}.unitAmount"), "A line without a catalogue price needs an amount.").into()) };
            unit = num(get(u, "amountMicros"));
            line_currency = match (u.get("currency").and_then(Value::as_str), &currency, given_currency) {
                (Some(c), _, _) => c.to_owned(),
                (None, Some(c), _) => c.clone(),
                (None, None, Some(c)) => c.to_owned(),
                (None, None, None) => place_currency(db, place).await?,
            };
        }
        if unit < 0 {
            return Err(invalid(format!("{at}.unitAmount"), format!("A line cannot cost less than nothing ({}).", format(unit, &line_currency))).into());
        }
        if !is_whole_minor(unit, &line_currency) {
            return Err(invalid(format!("{at}.unitAmount"), "A line amount must be a whole number of the currency's smallest unit, such as cents.").into());
        }
        if let Some(c) = &currency {
            if &line_currency != c {
                return Err(invalid(at.clone(), format!("Every line of one document is in one currency; this line is in {line_currency}, the others in {c}.")).into());
            }
        }
        currency = Some(line_currency.clone());
        let mut rate = None;
        if let Some(rate_id) = s(line, "taxRateId") {
            let Some(r) = book.rates.iter().find(|r| st(r, "id") == rate_id) else { return Err(invalid(format!("{at}.taxRateId"), "No such tax rate in this Sub-account.").into()) };
            rate = Some(r.clone());
        }
        let gross = times((unit, &line_currency), numf(get(line, "quantity")), &format!("{at}.quantity"))?;
        found.push(Found { line: line.clone(), at, unit, product_id, description: description.unwrap_or_else(|| "Item".to_owned()), rate, gross });
    }
    let c = currency.unwrap_or_else(|| "USD".to_owned());
    let weights: Vec<i64> = found.iter().map(|f| if b(&f.line, "optional") { 0 } else { f.gross }).collect();
    let base = sum(&c, &weights.iter().map(|w| (*w, c.as_str())).collect::<Vec<_>>(), path)?;
    let off = match discount {
        Some(d) if !d.is_null() => discount_off(d, base, &c, "discount")?,
        _ => 0,
    };
    let shares = allot(off, &weights, &c)?;
    let mut lines = Vec::new();
    for (i, f) in found.iter().enumerate() {
        let share = shares.get(i).copied().unwrap_or(0);
        let net = f.gross - share;
        let tax = sale_tax(book, f.product_id.as_deref(), net, &c, f.rate.as_ref(), buyer).await?;
        let mut out = json!({
            "id": s(&f.line, "id").unwrap_or_else(madops_base::ids::new_id),
            "kind": "item",
            "productId": f.product_id,
            "priceId": s(&f.line, "priceId"),
            "variantId": s(&f.line, "variantId"),
            "description": f.description,
            "quantity": get(&f.line, "quantity"),
            "unitMicros": f.unit,
            "discountMicros": if share == 0 { Value::Null } else { json!(share) },
            "taxRateBps": tax.rate_bps,
            "taxMicros": tax.amount_micros,
            "totalMicros": with_tax(net, tax.amount_micros, tax.inclusive, &c, &f.at)?,
            "optional": b(&f.line, "optional"),
        });
        if let Some(rate) = &f.rate {
            out["taxRateId"] = json!(st(rate, "id"));
        }
        lines.push(out);
    }
    Ok(totals(&lines, &c)?)
}

pub fn inputs_of(lines: &[Value], currency: &str) -> Vec<Value> {
    lines
        .iter()
        .filter(|l| st(l, "kind") == "item")
        .map(|l| {
            let mut out = Map::new();
            out.insert("id".into(), get(l, "id").clone());
            if !is_null(l, "priceId") {
                out.insert("priceId".into(), get(l, "priceId").clone());
            }
            if !is_null(l, "variantId") {
                out.insert("variantId".into(), get(l, "variantId").clone());
            }
            out.insert("unitAmount".into(), json!({ "amountMicros": get(l, "unitMicros"), "currency": currency }));
            out.insert("description".into(), get(l, "description").clone());
            out.insert("quantity".into(), get(l, "quantity").clone());
            if get(l, "taxRateId").is_string() {
                out.insert("taxRateId".into(), get(l, "taxRateId").clone());
            }
            if madops_base::js::truthy(get(l, "optional")) {
                out.insert("optional".into(), Value::Bool(true));
            }
            Value::Object(out)
        })
        .collect()
}
