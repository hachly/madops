// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::objects::{Row, number};

pub fn bid_micros() -> Schema {
    z::number().int().positive()
}

pub fn bidding() -> Schema {
    z::discriminated_union(
        "strategy",
        vec![
            z::object([("strategy", z::literal(json!("maximize_clicks"))), ("maxCpcMicros", bid_micros().optional())]),
            z::object([("strategy", z::literal(json!("maximize_conversions"))), ("targetCpaMicros", bid_micros().optional())]),
            z::object([("strategy", z::literal(json!("manual_cpc")))]),
        ],
    )
}

pub fn network_bidding() -> Schema {
    z::union(vec![bidding(), z::object([("strategy", z::literal(json!("external"))), ("name", z::string())])])
}

pub fn default_bidding() -> Value {
    json!({ "strategy": "maximize_clicks" })
}

pub fn bidding_of(row: &Row) -> Value {
    match row.get("bidding") {
        None | Some(Value::Null) => default_bidding(),
        Some(v) => v.clone(),
    }
}

pub fn cpc_bid_of(row: &Row) -> Option<f64> {
    match row.get("cpc_bid_micros") {
        None | Some(Value::Null) => None,
        Some(v) => Some(number(v)),
    }
}
