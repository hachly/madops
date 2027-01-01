// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::params;
use madops_base::record::{Place, place_currency};
use madops_base::shared::words::words;
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::common::{invalid, sql_one};
use crate::invoice_terms::discount_off;
use crate::money::{allot, format, is_whole_minor, sum, times};
use crate::schemas::money_schema;
use crate::store::{product_gift_card, selling_price, variant_unit};
use crate::tax::{Buyer, Rate, TaxBook, sale_tax, tax_of, with_tax};
use crate::util::{b, filled, get, is_null, js_join, js_values, n, num, numf, s, st};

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

pub fn counts(line: &Value) -> bool {
    !b(line, "optional") || get(line, "chosen") == &Value::Bool(true)
}

pub fn closes(line: &Value) -> bool {
    b(line, "closed")
}

pub fn taken(lines: &[Value]) -> Vec<Value> {
    lines
        .iter()
        .filter(|l| counts(l))
        .map(|l| {
            let mut line = l.clone();
            line["optional"] = json!(false);
            if let Some(line) = line.as_object_mut() {
                line.remove("pickOne");
            }
            line
        })
        .collect()
}

pub fn choice_open(lines: &[Value]) -> bool {
    lines.iter().any(|l| b(l, "optional") && get(l, "chosen").is_null())
}

pub fn one_picked(lines: &[Value]) -> bool {
    let options: Vec<&Value> = lines.iter().filter(|l| b(l, "pickOne")).collect();
    options.is_empty() || options.iter().filter(|l| counts(l)).count() == 1
}

pub fn several_to_pick(lines: &[Value], path: &str) -> Result<(), ToolError> {
    match lines.iter().position(|l| b(l, "pickOne")) {
        Some(i) if lines.iter().filter(|l| b(l, "pickOne")).count() == 1 => Err(invalid(format!("{path}.{i}.pickOne"), "The customer picks one of several: mark at least two lines.")),
        _ => Ok(()),
    }
}

pub fn choose(lines: &[Value], ids: &[Value], to: &str, what: &str) -> Result<Vec<Value>, ToolError> {
    let is = |l: &Value, id: &Value| b(l, "optional") && get(l, "id") == id;
    if let Some(i) = ids.iter().position(|id| !lines.iter().any(|l| is(l, id))) {
        return Err(invalid(format!("optionalLineIds.{i}"), format!("That is not one of the {what}'s optional lines.")));
    }
    let lines: Vec<Value> = lines
        .iter()
        .map(|l| {
            let mut line = l.clone();
            if b(l, "optional") {
                line["chosen"] = json!(ids.iter().any(|id| is(l, id)));
            }
            line
        })
        .collect();
    if !one_picked(&lines) {
        let options: Vec<String> = lines.iter().filter(|l| b(l, "pickOne")).map(|l| st(l, "description")).collect();
        return Err(invalid("optionalLineIds", format!("Pick one of these to {to} this {what}: {}.", options.join(", "))));
    }
    Ok(lines)
}

pub struct Least {
    pub micros: i64,
    pub depends: bool,
}

pub fn least(lines: &[Value]) -> Least {
    let total = |l: &Value| n(l, "totalMicros");
    let fixed: i64 = lines.iter().filter(|l| !b(l, "optional")).map(total).sum();
    if let Some(cheapest) = lines.iter().filter(|l| b(l, "pickOne")).map(total).min() {
        return Least { micros: fixed.saturating_add(cheapest), depends: true };
    }
    if lines.iter().any(|l| !b(l, "optional")) {
        return Least { micros: fixed, depends: false };
    }
    Least { micros: lines.iter().map(total).min().unwrap_or(0), depends: true }
}

pub struct Listed {
    pub subtotal: i64,
    pub tax_included: bool,
}

pub fn listed_amount(line: &Value) -> i64 {
    n(line, "unitMicros").saturating_mul(n(line, "quantity"))
}

pub fn listed(lines: &[Value], discount: i64, tax: i64, total: i64) -> Listed {
    let subtotal = lines.iter().filter(|l| counts(l)).map(listed_amount).sum();
    Listed { subtotal, tax_included: tax > 0 && subtotal - discount == total }
}

pub fn taxes_by_rate(lines: &[Value], currency: &str) -> Vec<Value> {
    let mut rates: std::collections::BTreeMap<Option<i64>, (i64, i64)> = std::collections::BTreeMap::new();
    for line in lines.iter().filter(|l| !closes(l)) {
        let taxed = n(line, "taxMicros") != 0;
        let (base, tax) = rates.entry(taxed.then(|| Rate::of_line(line).ppm())).or_default();
        *base += n(line, "totalMicros") - n(line, "taxMicros");
        *tax += n(line, "taxMicros");
    }
    if let Some(closed) = lines.iter().find(|l| closes(l)) {
        let (bases, taxes): (Vec<i64>, Vec<i64>) = rates.values().copied().unzip();
        let tax_off = n(closed, "taxMicros");
        let left = |amounts: &[i64], off: i64| allot(amounts.iter().sum::<i64>() + off, amounts, currency).unwrap_or_default();
        let shares = left(&bases, n(closed, "totalMicros") - tax_off).into_iter().zip(left(&taxes, tax_off));
        rates.values_mut().zip(shares).for_each(|(rate, share)| *rate = share);
    }
    let money = |amount: i64| json!({ "amountMicros": amount, "currency": currency });
    rates.into_iter().filter_map(|(ppm, (base, tax))| Some(json!({ "rate": madops_base::json::num(Rate::exact(ppm?).percent()), "base": money(base), "amount": money(tax) }))).collect()
}

pub fn tax_rows_schema() -> Schema {
    z::array(z::object([("rate", z::number()), ("base", money_schema()), ("amount", money_schema())]))
}

pub fn named_taxes(language: &str, taxes: Vec<Value>, included: bool) -> Vec<Value> {
    let name = words(language, if included { "server.money.taxIncluded" } else { "server.money.tax" }, &[]);
    taxes.into_iter().map(|t| json!({ "name": name, "rate": t["rate"], "base": t["base"], "amount": t["amount"] })).collect()
}

pub fn totals(lines: &[Value], currency: &str) -> Result<Priced, ToolError> {
    let counted: Vec<&Value> = lines.iter().filter(|l| counts(l)).collect();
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
    taxed: Option<Value>,
    whole: bool,
    gross: i64,
}

async fn rate_removed(db: &Db, place: &Place, id: &str) -> Result<bool, Error> {
    let found = sql_one(
        db,
        "SELECT 1 FROM payments.tax_rates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NOT NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    Ok(found.is_some())
}

pub async fn paid_once(db: &Db, place: &Place, lines: &[Value], path: &str, seller: &str) -> Result<(), Error> {
    let repeats = sql_one(
        db,
        "SELECT a.i::int - 1 AS i, pr.name, CASE WHEN p.every > 1 THEN p.every || ' ' || p.interval || 's' ELSE p.interval END AS period
           FROM jsonb_array_elements($3::jsonb) WITH ORDINALITY a(line, i)
           JOIN payments.prices p ON p.sub_account_id = $1 AND p.account_id = $2 AND p.id = (a.line ->> 'priceId')::uuid AND p.interval IS NOT NULL
           JOIN payments.products pr ON pr.sub_account_id = $1 AND pr.account_id = $2 AND pr.id = p.product_id ORDER BY a.i LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), json!(lines).to_string()],
    )
    .await?;
    let Some(of) = repeats else { return Ok(()) };
    let why = format!("{} is paid every {}, and {seller} can only have one-time prices. Pick a one-time price, or sell it with a payment link.", st(&of, "name"), st(&of, "period"));
    Err(invalid(format!("{path}.{}.priceId", n(&of, "i")), why).into())
}

pub async fn price_lines(db: &Db, place: &Place, given: &[Value], buyer: &Buyer, book: &TaxBook, path: &str, discount: Option<&Value>, given_currency: Option<&str>) -> Result<Priced, Error> {
    price_again(db, place, given, &Kept { lines: &[], taxed: false }, buyer, book, path, discount, given_currency).await
}

pub struct Kept<'a> {
    pub lines: &'a [Value],
    pub taxed: bool,
}

pub async fn price_again(db: &Db, place: &Place, given: &[Value], kept: &Kept<'_>, buyer: &Buyer, book: &TaxBook, path: &str, discount: Option<&Value>, given_currency: Option<&str>) -> Result<Priced, Error> {
    let mut found: Vec<Found> = Vec::new();
    let mut currency: Option<String> = None;
    for (i, line) in given.iter().enumerate() {
        let at = format!("{path}.{i}");
        let mut unit: i64;
        let line_currency: String;
        let stays = kept.lines.iter().find(|was| filled(line, "id").is_some() && ["id", "priceId", "variantId"].iter().all(|k| s(was, k) == s(line, k)));
        let mut product_id = s(stays.unwrap_or(line), "productId");
        let mut description = s(line, "description").or_else(|| stays.and_then(|was| s(was, "description")));
        let as_was = stays.map(|was| json!({ "amountMicros": n(was, "unitMicros"), "currency": given_currency }));
        let unit_amount = line.get("unitAmount").filter(|u| !u.is_null()).or(as_was.as_ref());
        if let Some(price_id) = s(line, "priceId").filter(|_| stays.is_none()) {
            let price = selling_price(db, place, &price_id).await?;
            let Some(price) = price.filter(|p| is_null(p, "product_trashed")) else { return Err(invalid(format!("{at}.priceId"), "That price is not in the catalogue.").into()) };
            if product_gift_card(&price) {
                return Err(invalid(format!("{at}.priceId"), "A gift card is sold in a store or by payment link, not on an invoice or an estimate.").into());
            }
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
                let options = js_values(get(&variant, "options"));
                let named = format!(" ({})", js_join(&options, ", "));
                let current = description.clone().unwrap_or_else(|| "undefined".to_owned());
                if !options.is_empty() && !current.ends_with(&named) {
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
            if let (Some(_), Some(was), Some(c)) = (s(line, "priceId"), given_currency, u.get("currency").and_then(Value::as_str))
                && was != c
            {
                return Err(invalid(format!("{at}.unitAmount"), format!("This line's catalogue price is in {was}, so its amount cannot be in {c}.")).into());
            }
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
            rate = book.rates.iter().find(|r| st(r, "id") == rate_id).cloned();
            if rate.is_none() && !rate_removed(db, place, &rate_id).await? {
                return Err(invalid(format!("{at}.taxRateId"), "No such tax rate in this Sub-account.").into());
            }
        }
        let gross = times((unit, &line_currency), numf(get(line, "quantity")), &format!("{at}.quantity"))?;
        let taxed = stays.filter(|was| kept.taxed && s(was, "taxRateId") == s(line, "taxRateId") && b(was, "noTax") == b(line, "noTax")).cloned();
        let whole = b(line, "wholePrice") || stays.is_some_and(|was| b(was, "wholePrice"));
        found.push(Found { line: line.clone(), at, unit, product_id, description: description.unwrap_or_else(|| "Item".to_owned()), rate, taxed, whole, gross });
    }
    let c = currency.unwrap_or_else(|| "USD".to_owned());
    let optional = |line: &Value| b(line, "optional") || b(line, "pickOne");
    let weights: Vec<i64> = found.iter().map(|f| if optional(&f.line) { 0 } else { f.gross }).collect();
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
        let (rate, tax) = match &f.taxed {
            Some(was) if listed_amount(was) - n(was, "discountMicros") == net => (Rate::of_line(was), n(was, "taxMicros")),
            Some(was) => (Rate::of_line(was), tax_of(net, Rate::of_line(was), book.inclusive, &c)?),
            None if b(&f.line, "noTax") || (f.whole && f.rate.is_none() && !book.inclusive) => (Rate::exact(0), 0),
            None => {
                let tax = sale_tax(book, f.product_id.as_deref(), net, &c, f.rate.as_ref(), buyer).await?;
                (tax.rate, tax.amount_micros)
            }
        };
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
            "taxMicros": tax,
            "totalMicros": with_tax(net, tax, book.inclusive, &c, &f.at)?,
            "optional": optional(&f.line),
        });
        if b(&f.line, "pickOne") {
            out["pickOne"] = json!(true);
        }
        if f.whole {
            out["wholePrice"] = json!(true);
        }
        if b(&f.line, "noTax") {
            out["noTax"] = json!(true);
        }
        rate.on_line(&mut out);
        if let Some(id) = f.rate.as_ref().and_then(|r| s(r, "id")).or_else(|| f.taxed.as_ref().and_then(|was| s(was, "taxRateId"))) {
            out["taxRateId"] = json!(id);
        }
        lines.push(out);
    }
    Ok(totals(&lines, &c)?)
}

pub fn inputs_of(lines: &[Value], currency: &str) -> Vec<Value> {
    lines
        .iter()
        .filter(|l| st(l, "kind") == "item" && !closes(l))
        .map(|l| {
            let mut out = Map::new();
            out.insert("id".into(), get(l, "id").clone());
            for key in ["productId", "priceId", "variantId"] {
                if !is_null(l, key) {
                    out.insert(key.into(), get(l, key).clone());
                }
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
            for key in ["pickOne", "noTax"] {
                if b(l, key) {
                    out.insert(key.into(), Value::Bool(true));
                }
            }
            Value::Object(out)
        })
        .collect()
}
