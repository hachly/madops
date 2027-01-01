// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::seams::declared::wallet::{RateMargin, SupplierRead};
use madops_base::shared::text_segments::TEXT_ITEM;
use serde_json::{Value, json};

use crate::money::{M, ceil_div};
use crate::prices::Route;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SupplierPricing {
    pub usage_bps: i64,
    pub fees_bps: i64,
    pub ai_bps: i64,
    pub texts_bps: i64,
    pub fresh_for_ms: i64,
    pub every_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RatePart {
    pub amount: String,
    pub what: String,
    pub source: String,
    pub at: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RateDetail {
    pub unit: String,
    pub currency: String,
    pub label: String,
    pub scope: String,
    pub margin: String,
    pub margin_bps: i64,
    pub route: Option<Route>,
    pub parts: Vec<RatePart>,
}

impl RateDetail {
    pub fn to_json(&self) -> Value {
        let mut out = serde_json::Map::new();
        out.insert("unit".into(), json!(self.unit));
        out.insert("currency".into(), json!(self.currency));
        out.insert("label".into(), json!(self.label));
        out.insert("scope".into(), json!(self.scope));
        out.insert("margin".into(), json!(self.margin));
        out.insert("marginBps".into(), json!(self.margin_bps));
        if let Some(route) = &self.route {
            out.insert("route".into(), crate::prices::route_json(route));
        }
        out.insert("parts".into(), Value::Array(self.parts.iter().map(|p| json!({ "amount": p.amount, "what": p.what, "source": p.source, "at": p.at })).collect()));
        Value::Object(out)
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        let o = value.as_object()?;
        let s = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        Some(Self {
            unit: s("unit"),
            currency: s("currency"),
            label: s("label"),
            scope: s("scope"),
            margin: s("margin"),
            margin_bps: o.get("marginBps").and_then(Value::as_i64).unwrap_or(0),
            route: o.get("route").and_then(|r| serde_json::from_value(r.clone()).ok()),
            parts: o
                .get("parts")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts
                        .iter()
                        .map(|p| {
                            let t = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
                            RatePart { amount: t("amount"), what: t("what"), source: t("source"), at: t("at") }
                        })
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StagedRate {
    pub item: String,
    pub per: i64,
    pub price: M,
    pub cost: M,
    pub detail: RateDetail,
}

pub fn price_at(cost: M, margin_bps: i64) -> M {
    ceil_div(cost * M::from(10_000 + margin_bps), 10_000)
}

fn item_name(item: &str) -> bool {
    let b = item.as_bytes();
    !b.is_empty() && b.len() <= 96 && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit()) && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'.' || *c == b'-')
}

fn prefix(p: &str) -> bool {
    !p.is_empty() && p.len() <= 15 && p.bytes().all(|c| c.is_ascii_digit())
}

fn provider_name(p: &str) -> bool {
    let b = p.as_bytes();
    !b.is_empty() && b.len() <= 32 && b[0].is_ascii_lowercase() && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn js_trim_empty(text: &str) -> bool {
    madops_base::shared::js::trim(text).is_empty()
}

pub fn stage(read: &SupplierRead, pricing: SupplierPricing) -> Result<Vec<StagedRate>, String> {
    let mut faults: Vec<String> = Vec::new();
    let mut fault = |why: String| {
        if faults.len() < 20 {
            faults.push(why);
        }
    };
    if !provider_name(&read.provider) {
        fault(format!("the provider's name {} is not one", serde_json::to_string(&read.provider).unwrap_or_default()));
    }
    for (name, bps) in [("usage", pricing.usage_bps), ("fees", pricing.fees_bps)] {
        if bps < 0 {
            fault(format!("the {name} margin {bps} is not a whole number of basis points at or above 0"));
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut rates = Vec::new();
    for r in &read.rates {
        let at = format!("{}:", r.item);
        if !item_name(&r.item) {
            fault(format!("{at} not an item name"));
        }
        if !seen.insert(r.item.clone()) {
            fault(format!("{at} priced twice"));
        }
        if r.currency != "USD" {
            fault(format!("{at} priced in {}, not USD", r.currency));
        }
        let cost = M::from(r.cost);
        if cost <= 0 {
            fault(format!("{at} costs {cost}, nothing"));
        }
        let per = r.per.unwrap_or(1.0);
        if per.fract() != 0.0 || per < 1.0 {
            fault(format!("{at} per {} is not a whole number of units", madops_base::json::js_number(per)));
        }
        if js_trim_empty(&r.scope) {
            fault(format!("{at} names no scope"));
        }
        if js_trim_empty(&r.label) {
            fault(format!("{at} has no words"));
        }
        if r.parts.is_empty() {
            fault(format!("{at} names nothing its cost is made of"));
        }
        let sum: M = r.parts.iter().map(|p| M::from(p.amount)).sum();
        if sum != cost {
            fault(format!("{at} its parts add up to {sum}, not its cost {cost}"));
        }
        for p in &r.parts {
            if p.amount < 0 || js_trim_empty(&p.source) || js_trim_empty(&p.what) {
                fault(format!("{at} a part of its cost has no source or a negative amount"));
            }
        }
        if let Some(route) = &r.route {
            if route.destination_prefixes.is_empty() || !route.destination_prefixes.iter().all(|p| prefix(p)) {
                fault(format!("{at} its route's destination prefixes are not digits"));
            }
            if route.origination_prefixes.is_empty() || !route.origination_prefixes.iter().all(|p| p == "ALL" || prefix(p)) {
                fault(format!("{at} its route's caller prefixes are not digits or ALL"));
            }
        }
        let (margin, margin_bps) = match r.margin {
            RateMargin::Usage if r.item == TEXT_ITEM => ("usage", pricing.texts_bps),
            RateMargin::Usage => ("usage", pricing.usage_bps),
            RateMargin::Fees => ("fees", pricing.fees_bps),
            RateMargin::Ai => ("ai", pricing.ai_bps),
        };
        let price = price_at(cost, margin_bps);
        rates.push(StagedRate {
            item: r.item.clone(),
            per: per as i64,
            price,
            cost,
            detail: RateDetail {
                unit: r.unit.clone(),
                currency: r.currency.clone(),
                label: r.label.clone(),
                scope: r.scope.clone(),
                margin: margin.to_owned(),
                margin_bps,
                route: r.route.as_ref().map(|x| Route { service: x.service.clone(), destination_prefixes: x.destination_prefixes.clone(), origination_prefixes: x.origination_prefixes.clone() }),
                parts: r.parts.iter().map(|p| RatePart { amount: p.amount.to_string(), what: p.what.clone(), source: p.source.clone(), at: p.at.clone() }).collect(),
            },
        });
    }
    if !faults.is_empty() {
        return Err(faults.join("; "));
    }
    Ok(rates)
}

fn shape(d: &RateDetail) -> String {
    madops_base::json::stringify(&json!([
        d.unit,
        d.currency,
        d.label,
        d.scope,
        d.margin,
        d.margin_bps,
        d.route.as_ref().map(crate::prices::route_json).unwrap_or(Value::Null),
        d.parts.iter().map(|p| json!([p.amount, p.what, p.source])).collect::<Vec<_>>()
    ]))
}

pub fn same_price(a: &StagedRate, b_per: i64, b_price: M, b_cost: M, b_detail: Option<&RateDetail>) -> bool {
    let Some(bd) = b_detail else { return false };
    if a.per != b_per || a.price != b_price || a.cost != b_cost {
        return false;
    }
    shape(&a.detail) == shape(bd)
}

pub const IMPORT_VERSIONS_FROM: i64 = 1_000_000;
pub const MOST_WITHDRAWN_BPS: i64 = 5_000;
pub const WITHDRAW_GUARD_FROM: i64 = 10;
