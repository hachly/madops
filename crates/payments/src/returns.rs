// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::params;
use madops_base::record::Place;
use serde_json::{Value, json};

use crate::common::{db_of, invalid, sql_rows};
use crate::money::{add, allot, share};
use crate::tools::gift_cards::{SoldCards, uncut_sold};
use crate::tools::sales::{give_back_stock, order_locked, stock_held, write_order_lines};
use crate::util::{arr, b, filled, get, ids, js_string, n, st};

pub fn refunded_count(line: &Value) -> i64 {
    arr(line, "refunds").iter().filter(|r| !b(r, "failed")).map(|r| n(r, "quantity")).sum()
}

pub fn restocked_count(line: &Value) -> i64 {
    arr(line, "refunds").iter().map(|r| n(r, "restocked")).sum()
}

pub fn left_to_send(line: &Value) -> i64 {
    if b(line, "giftCard") || b(line, "booking") {
        return 0;
    }
    (n(line, "quantity") - refunded_count(line) - n(line, "fulfilled")).max(0)
}

fn tells_discount(order: &Value) -> bool {
    n(order, "discount_micros") == 0 || arr(order, "lines").iter().any(|l| l.get("discountMicros").is_some())
}

pub async fn coupon_products(db: &Db, place: &Place, orders: &[Value]) -> Result<HashMap<String, Vec<Value>>, Error> {
    let older: Vec<String> = orders.iter().filter(|o| !tells_discount(o)).map(|o| st(o, "id")).collect();
    if older.is_empty() {
        return Ok(HashMap::new());
    }
    let found = sql_rows(
        db,
        "SELECT DISTINCT ON (o.id) o.id, c.product_ids FROM payments.orders o
           JOIN payments.coupons c ON c.sub_account_id = o.sub_account_id AND c.account_id = o.account_id AND upper(c.code) = upper(o.coupon_code) AND c.created_at <= o.created_at
          WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = ANY ($3::uuid[]) ORDER BY o.id, c.created_at DESC",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&older)],
    )
    .await?;
    Ok(found.iter().map(|r| (st(r, "id"), arr(r, "product_ids").to_vec())).collect())
}

pub fn paid_by_line(order: &Value, coupon_products: &HashMap<String, Vec<Value>>) -> Result<Vec<i64>, ToolError> {
    let currency = st(order, "currency");
    let lines = arr(order, "lines");
    let totals: Vec<i64> = lines.iter().map(|l| n(l, "totalMicros")).collect();
    let off: Vec<i64> = if tells_discount(order) {
        lines.iter().map(|l| n(l, "discountMicros")).collect()
    } else {
        let limited = coupon_products.get(&st(order, "id")).map_or(&[][..], Vec::as_slice);
        let on: Vec<i64> = lines.iter().zip(&totals).map(|(l, total)| if limited.contains(get(l, "productId")) { *total } else { 0 }).collect();
        allot(n(order, "discount_micros"), if on.iter().any(|t| *t > 0) { &on } else { &totals }, &currency)?
    };
    let before_tax = totals.iter().sum::<i64>() - n(order, "discount_micros") + n(order, "shipping_micros");
    let tax_on_top = n(order, "total_micros") > before_tax;
    totals
        .iter()
        .zip(&off)
        .zip(lines)
        .map(|((total, off), line)| add(((total - off).max(0), &currency), (if tax_on_top { n(get(line, "tax"), "amountMicros") } else { 0 }, &currency), "items"))
        .collect()
}

pub struct Returning {
    order: Value,
    picked: Vec<(usize, i64)>,
    pub worth: i64,
}

pub fn returning(order: Value, items: &[Value], cards: &SoldCards, coupon_products: &HashMap<String, Vec<Value>>) -> Result<Returning, ToolError> {
    let paid = paid_by_line(&order, coupon_products)?;
    let currency = st(&order, "currency");
    let mut picked: Vec<(usize, i64)> = Vec::new();
    let mut worth = 0;
    for (i, item) in items.iter().enumerate() {
        let lines = arr(&order, "lines");
        let Some(at) = lines.iter().position(|l| get(l, "id") == get(item, "lineId")) else {
            return Err(invalid(format!("items.{i}.lineId"), "That item is not on this payment's order."));
        };
        if picked.iter().any(|(line, _)| *line == at) {
            return Err(invalid(format!("items.{i}.lineId"), "Name each item once, with how many come back."));
        }
        let (line, quantity) = (&lines[at], n(item, "quantity"));
        let (sold, before) = (n(line, "quantity"), refunded_count(line));
        if before + quantity > sold {
            let name = js_string(get(line, "description"));
            let message = match (before, sold - before) {
                (0, _) => format!("Only {sold} of {name} {} sold.", if sold == 1 { "was" } else { "were" }),
                (_, 0) => format!("{name} was refunded already."),
                (_, left) => format!("Only {left} of {name} {} left to refund.", if left == 1 { "is" } else { "are" }),
            };
            return Err(invalid(format!("items.{i}.quantity"), message));
        }
        worth += if b(line, "giftCard") {
            let Some(unspent) = cards.worth(&st(line, "id"), quantity) else {
                return Err(invalid(format!("items.{i}.quantity"), format!("{} is spent, so it can't be refunded.", js_string(get(line, "description")))));
            };
            unspent
        } else {
            share(paid[at], before + quantity, sold, &currency)? - share(paid[at], before, sold, &currency)?
        };
        picked.push((at, quantity));
    }
    Ok(Returning { order, picked, worth })
}

impl Returning {
    pub fn cards(&self) -> Vec<(String, i64)> {
        let lines = arr(&self.order, "lines");
        self.picked.iter().filter(|(at, _)| b(&lines[*at], "giftCard")).map(|(at, quantity)| (st(&lines[*at], "id"), *quantity)).collect()
    }
}

pub async fn give_back(ctx: &Ctx, place: &Place, returning: Returning, refund_id: &str, restock: bool) -> Result<(), Error> {
    let mut lines: Vec<Value> = arr(&returning.order, "lines").to_vec();
    if lines.iter().any(|l| arr(l, "refunds").iter().any(|r| st(r, "id") == refund_id)) {
        return Ok(());
    }
    let mut shelved: Vec<Value> = Vec::new();
    for (at, quantity) in returning.picked {
        let line = &mut lines[at];
        let mut refunds = arr(line, "refunds").to_vec();
        let mut back = 0;
        if restock && filled(line, "variantId").is_some() {
            for failed in refunds.iter_mut().filter(|r| b(r, "failed")) {
                let there = n(failed, "restocked").min(quantity - back);
                failed["restocked"] = json!(n(failed, "restocked") - there);
                back += there;
            }
            let held = stock_held(line);
            let now = held.min(quantity - back);
            shelved.push(json!({ "variantId": get(line, "variantId"), "stockTaken": now }));
            line["stockTaken"] = json!(held - now);
            back += now;
        }
        refunds.push(json!({ "id": refund_id, "quantity": quantity, "restocked": back }));
        line["refunds"] = Value::Array(refunds);
    }
    give_back_stock(ctx, place, &shelved).await?;
    write_order_lines(ctx, place, &st(&returning.order, "id"), lines).await
}

pub async fn refund_undone(ctx: &Ctx, place: &Place, payment: &Value, refund_id: &str) -> Result<(), Error> {
    let Some(order_id) = filled(payment, "order_id") else { return Ok(()) };
    uncut_sold(ctx, place, &order_id, refund_id).await?;
    let Some(order) = order_locked(db_of(ctx)?, place, &order_id).await? else { return Ok(()) };
    let mut lines: Vec<Value> = arr(&order, "lines").to_vec();
    let mut found = false;
    for line in &mut lines {
        for refund in line.get_mut("refunds").and_then(Value::as_array_mut).into_iter().flatten().filter(|r| st(r, "id") == refund_id) {
            refund["failed"] = json!(true);
            found = true;
        }
    }
    if found { write_order_lines(ctx, place, &order_id, lines).await } else { Ok(()) }
}
