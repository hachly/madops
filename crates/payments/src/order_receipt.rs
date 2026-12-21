// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::json::js_number;
use madops_base::params;
use madops_base::record::Place;
use serde_json::Value;

use crate::common::sql_one;
use madops_base::shared::money::format;
use crate::util::{arr, get, is_null, n, num, numf, s, st};

pub struct Words {
    pub subject: String,
    pub body: String,
}

fn percent(bps: i64) -> String {
    format!("{}%", js_number(bps as f64 / 100.0))
}

pub fn order_receipt_words(order: &Value, fee_micros: i64) -> Words {
    let c = st(order, "currency");
    let money = |micros: i64| format(micros, &c);
    let total = n(order, "total_micros");
    let discount = n(order, "discount_micros");
    let tax = n(order, "tax_micros");
    let shipping = if is_null(order, "shipping_micros") { None } else { Some(n(order, "shipping_micros")) };
    let lines = arr(order, "lines");
    let subtotal: i64 = lines.iter().map(|l| n(l, "totalMicros")).sum();
    let mut rows: Vec<String> = lines
        .iter()
        .map(|l| {
            let quantity = numf(get(l, "quantity"));
            let times = if quantity == 1.0 { String::new() } else { format!("{} × ", js_number(quantity)) };
            format!("{times}{}: {}", crate::util::js_string(get(l, "description")), money(n(l, "totalMicros")))
        })
        .collect();
    if discount > 0 || shipping.is_some() || tax > 0 {
        rows.push(format!("Subtotal: {}", money(subtotal)));
    }
    if discount > 0 {
        let code = s(order, "coupon_code").map_or_else(String::new, |c| format!(" ({c})"));
        rows.push(format!("Discount{code}: -{}", money(discount)));
    }
    if crate::util::b(order, "pickup") {
        rows.push("Pickup: no shipping".to_owned());
    } else if let Some(shipping) = shipping {
        rows.push(format!("Shipping: {}", if shipping == 0 { "free".to_owned() } else { money(shipping) }));
    }
    if tax > 0 {
        let included = total == subtotal - discount + shipping.unwrap_or(0);
        let mut by_rate: Vec<(String, i64)> = Vec::new();
        for l in lines {
            let line_tax = get(l, "tax");
            if !madops_base::js::truthy(line_tax) || num(get(line_tax, "amountMicros")) == 0 {
                continue;
            }
            let label = format!("{}, {}", crate::util::js_string(get(line_tax, "label")), percent(num(get(line_tax, "rateBps"))));
            let amount = num(get(line_tax, "amountMicros"));
            match by_rate.iter_mut().find(|(k, _)| *k == label) {
                Some((_, sum)) => *sum += amount,
                None => by_rate.push((label, amount)),
            }
        }
        let itemised = by_rate.iter().map(|(_, a)| a).sum::<i64>() == tax;
        let say = if included { "Includes tax" } else { "Tax" };
        if itemised {
            for (label, amount) in &by_rate {
                rows.push(format!("{say} ({label}): {}", money(*amount)));
            }
        } else {
            rows.push(format!("{say}: {}", money(tax)));
        }
    }
    rows.push(format!("Total: {}", money(total)));
    if fee_micros > 0 {
        rows.push(format!("Processing fee: {}", money(fee_micros)));
        rows.push(format!("Paid: {}", money(total + fee_micros)));
    }
    let number = st(order, "number");
    Words { subject: format!("Your receipt: order {number}"), body: format!("We received {} for order {number}.\n\n{}", money(total + fee_micros), rows.join("\n")) }
}

pub enum Receipt {
    Ready { contact_id: String, words: Words },
    Missing(&'static str),
}

pub async fn order_receipt(db: &Db, place: &Place, order_id: &str) -> Result<Receipt, Error> {
    let order = sql_one(
        db,
        "SELECT number, contact_id, lines, currency, shipping_micros, pickup, discount_micros, tax_micros, total_micros, coupon_code FROM payments.orders
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id],
    )
    .await?;
    let Some(order) = order else { return Ok(Receipt::Missing("The order is gone.")) };
    let Some(contact_id) = s(&order, "contact_id") else { return Ok(Receipt::Missing("The order names no Contact.")) };
    let fee = sql_one(
        db,
        "SELECT coalesce(sum(fee_micros), 0)::text AS fee FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND order_id = $3 AND status = 'succeeded' AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id],
    )
    .await?;
    let words = order_receipt_words(&order, fee.map_or(0, |f| n(&f, "fee")));
    Ok(Receipt::Ready { contact_id, words })
}
