// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::error::Error;
use madops_base::json::parse_instant_ms;
use madops_base::pricing::price_list_from;
use serde_json::Value;

use crate::money::M;
use crate::prices::PriceLine;
use crate::supplier::SupplierPricing;

#[derive(Clone, Debug)]
pub struct Book {
    pub version: i64,
    pub valid_from: i64,
    pub items: Vec<(String, PriceLine)>,
}

pub fn money_of(v: &Value) -> Option<M> {
    match v {
        Value::String(text) => text.parse().ok(),
        Value::Number(n) => n.as_i64().map(M::from),
        _ => None,
    }
}

fn whole(v: &Value) -> i64 {
    v.as_f64().map_or(0, |n| n as i64)
}

pub fn book_of(book: &Value) -> Book {
    let mut items = Vec::new();
    if let Some(all) = book["items"].as_object() {
        for (item, line) in all {
            items.push((
                item.clone(),
                PriceLine {
                    per: line.get("per").and_then(Value::as_f64).map(|n| n as i64),
                    price: money_of(&line["price"]).unwrap_or(0),
                    cost: money_of(&line["cost"]).unwrap_or(0),
                    provider: line["provider"].as_str().unwrap_or_default().to_owned(),
                },
            ));
        }
    }
    Book {
        version: book["version"].as_f64().map_or(1, |n| n as i64),
        valid_from: book["validFrom"].as_str().and_then(parse_instant_ms).unwrap_or(0),
        items,
    }
}

pub fn price_list(env: &BTreeMap<String, String>, environment: &str) -> Result<(Book, SupplierPricing), Error> {
    let list = price_list_from(env, environment, None)?;
    let supplier = &list.supplier;
    let or_usage = |kind: &str| whole(supplier["marginBps"].get(kind).filter(|v| !v.is_null()).unwrap_or(&supplier["marginBps"]["usage"]));
    let pricing = SupplierPricing {
        usage_bps: whole(&supplier["marginBps"]["usage"]),
        fees_bps: whole(&supplier["marginBps"]["fees"]),
        ai_bps: or_usage("ai"),
        texts_bps: or_usage("texts"),
        fresh_for_ms: whole(&supplier["freshForMs"]),
        every_ms: whole(&supplier["everyMs"]),
    };
    Ok((book_of(&list.book), pricing))
}
