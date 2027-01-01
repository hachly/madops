// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::ToolError;
use madops_base::tenant::PrincipalKind;
use serde_json::{Value, json};

use crate::common::invalid;
use crate::money::{charge_step, format};
use crate::util::{get, num, st};

pub const FEE_BPS_MAX: i64 = 1000;
pub const FEE_CAP_BPS: i64 = 1000;
pub const FEE_METHODS: [&str; 5] = ["card", "apple-pay", "google-pay", "bank-debit", "pay-later"];

#[derive(Clone, Debug, PartialEq)]
pub struct ProcessingFee {
    pub on: bool,
    pub basis_points: i64,
    pub flat: Option<(i64, String)>,
    pub methods: Vec<String>,
}

pub fn no_fee() -> ProcessingFee {
    ProcessingFee { on: false, basis_points: 0, flat: None, methods: vec!["card".to_owned()] }
}

impl ProcessingFee {
    pub fn to_json(&self) -> Value {
        json!({
            "on": self.on,
            "basisPoints": self.basis_points,
            "flat": self.flat.as_ref().map(|(a, c)| json!({ "amountMicros": a, "currency": c })),
            "methods": self.methods,
        })
    }
}

fn int_in(v: Option<&Value>, low: i64, high: i64) -> Option<i64> {
    let f = v?.as_f64()?;
    (f.fract() == 0.0 && f >= low as f64 && f <= high as f64).then_some(f as i64)
}

fn currency_code(v: Option<&Value>) -> Option<String> {
    let c = v?.as_str()?;
    (c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase())).then(|| c.to_owned())
}

pub fn processing_fee_of(account: Option<&Value>) -> ProcessingFee {
    let kept = account.map(|a| get(a, "processing_fee")).unwrap_or(&Value::Null);
    let Value::Object(map) = kept else { return no_fee() };
    if map.is_empty() {
        return no_fee();
    }
    let on = map.get("on").and_then(Value::as_bool).unwrap_or(false);
    let basis_points = int_in(map.get("basisPoints"), 0, FEE_BPS_MAX).unwrap_or(0);
    let flat = map.get("flat").and_then(|f| {
        let amount = int_in(f.get("amountMicros"), 1, 9_007_199_254_740_991)?;
        Some((amount, currency_code(f.get("currency"))?))
    });
    let methods = match map.get("methods") {
        Some(Value::Array(items)) => {
            let names: Option<Vec<String>> = items.iter().map(|m| m.as_str().filter(|m| FEE_METHODS.contains(m)).map(str::to_owned)).collect();
            names.unwrap_or_else(|| vec!["card".to_owned()])
        }
        _ => vec!["card".to_owned()],
    };
    ProcessingFee { on, basis_points, flat, methods }
}

pub fn half_up_share(amount_micros: i64, numerator: i64, denominator: i64, currency: &str) -> i64 {
    if amount_micros <= 0 || numerator <= 0 || denominator <= 0 {
        return 0;
    }
    let unit = i128::from(charge_step(currency));
    let scaled = i128::from(denominator) * unit;
    let units = (i128::from(amount_micros) * i128::from(numerator) * 2 + scaled) / (scaled * 2);
    (units * unit) as i64
}

pub fn fee_on(fee: &ProcessingFee, base_micros: i64, currency: &str, method: &str) -> i64 {
    if !fee.on || base_micros <= 0 || !fee.methods.iter().any(|m| m == method) {
        return 0;
    }
    let flat = fee.flat.as_ref().filter(|(_, c)| c == currency).map_or(0, |(a, _)| *a);
    let worked = half_up_share(base_micros, fee.basis_points, 10_000, currency) + flat;
    worked.min(half_up_share(base_micros, FEE_CAP_BPS, 10_000, currency))
}

pub fn fee_base(p: &Value) -> i64 {
    (num(get(p, "amount_micros")) - num(get(p, "tip_micros")) - num(get(p, "fee_micros"))).max(0)
}

pub fn refunded_besides_fee(p: &Value) -> i64 {
    (num(get(p, "refunded_micros")) - num(get(p, "fee_refunded_micros"))).max(0)
}

pub fn refund_fee_share(p: &Value, part_micros: i64) -> i64 {
    let fee = num(get(p, "fee_micros"));
    if fee <= 0 || part_micros <= 0 {
        return 0;
    }
    let left = (fee - num(get(p, "fee_refunded_micros"))).max(0);
    let base = fee_base(p);
    let before = refunded_besides_fee(p).min(base);
    let after = (refunded_besides_fee(p) + part_micros).min(base);
    if after >= base {
        return left;
    }
    left.min(half_up_share(fee, after - before, base, &st(p, "currency")))
}

pub fn fee_in_refund(p: &Value, gross_micros: i64) -> i64 {
    let fee = num(get(p, "fee_micros"));
    if fee <= 0 || gross_micros <= 0 {
        return 0;
    }
    let left = (fee - num(get(p, "fee_refunded_micros"))).max(0);
    if num(get(p, "refunded_micros")) + gross_micros >= num(get(p, "amount_micros")) {
        return left;
    }
    left.min(gross_micros).min(half_up_share(fee, gross_micros, num(get(p, "amount_micros")) - num(get(p, "tip_micros")), &st(p, "currency")))
}

pub const SURCHARGE_NOTICE: &str = "Passing card fees on to payers is restricted or not allowed in some countries and states, and card networks set limits and ask for notice. Check the rules where you and your customers are before switching it on.";

pub fn surcharge_check(fee: &ProcessingFee) -> Vec<String> {
    if !fee.on {
        return Vec::new();
    }
    vec![SURCHARGE_NOTICE.to_owned()]
}

pub fn confirmed_fee(fee_micros: i64, currency: &str, confirm: Option<&Value>) -> Result<(), ToolError> {
    if fee_micros == 0 && confirm.is_none_or(|c| num(get(c, "amountMicros")) >= 0) {
        return Ok(());
    }
    let Some(confirm) = confirm else {
        return Err(invalid("confirmFee", format!("This payment carries a processing fee of {}: confirm it (confirmFee) to pay.", format(fee_micros, currency))));
    };
    if st(confirm, "currency") != currency || num(get(confirm, "amountMicros")) < fee_micros {
        return Err(invalid("confirmFee", format!("The processing fee is now {}. Confirm the new fee to pay.", format(fee_micros, currency))));
    }
    Ok(())
}

pub fn payer_on_page(ctx: &madops_base::context::Ctx) -> bool {
    ctx.tenant.principal.kind == PrincipalKind::Visitor
}

pub fn payer_fee(account: &Value, base_micros: i64, currency: &str, method: &str) -> i64 {
    let terms = processing_fee_of(Some(account));
    let fee = fee_on(&terms, base_micros, currency, method);
    if fee > 0 {
        surcharge_check(&terms);
    }
    fee
}

pub const CHECKOUT_FEE_METHODS: [&str; 1] = ["card"];

pub fn fee_shown(account: Option<&Value>, base_micros: i64, currency: &str, page_methods: &[&str]) -> Value {
    let terms = processing_fee_of(account);
    let methods: Vec<String> = terms.methods.iter().filter(|m| page_methods.contains(&m.as_str())).cloned().collect();
    let Some(method) = methods.first() else { return Value::Null };
    if !terms.on || (terms.basis_points == 0 && terms.flat.is_none()) {
        return Value::Null;
    }
    json!({
        "basisPoints": terms.basis_points,
        "flat": terms.flat.as_ref().map(|(a, c)| json!({ "amountMicros": a, "currency": c })),
        "methods": methods,
        "onDueNow": { "amountMicros": fee_on(&terms, base_micros, currency, method), "currency": currency },
    })
}
