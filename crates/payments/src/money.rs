// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::ToolError;
pub use madops_base::shared::money::{MICROS, charge_step, format, is_whole_minor};
use serde_json::{Value, json};

use crate::common::invalid;

const MAX_SAFE: i64 = 9_007_199_254_740_991;

pub fn safe(value: i64) -> bool {
    (-MAX_SAFE..=MAX_SAFE).contains(&value)
}

pub fn exact(amount_micros: i64, currency: &str, path: &str) -> Result<i64, ToolError> {
    if !safe(amount_micros) {
        return Err(invalid(path, format!("That amount is too large: amounts stay below {} {currency}.", MAX_SAFE / MICROS)));
    }
    Ok(amount_micros)
}

pub fn same_currency(a: &str, b: &str, path: &str) -> Result<(), ToolError> {
    if a != b {
        return Err(invalid(path, format!("Amounts in {a} and {b} cannot be put together; use one currency.")));
    }
    Ok(())
}

pub fn add(a: (i64, &str), b: (i64, &str), path: &str) -> Result<i64, ToolError> {
    same_currency(a.1, b.1, path)?;
    let total = exact(a.0, a.1, path)?.saturating_add(exact(b.0, b.1, path)?);
    exact(total, a.1, path)
}

pub fn subtract(a: (i64, &str), b: (i64, &str), path: &str) -> Result<i64, ToolError> {
    same_currency(a.1, b.1, path)?;
    let left = exact(a.0, a.1, path)?.saturating_sub(exact(b.0, b.1, path)?);
    exact(left, a.1, path)
}

pub fn times(a: (i64, &str), quantity: f64, path: &str) -> Result<i64, ToolError> {
    if quantity.fract() != 0.0 || quantity.abs() > MAX_SAFE as f64 {
        return Err(invalid(path, "A quantity is a whole number."));
    }
    let product = (exact(a.0, a.1, path)? as i128) * (quantity as i128);
    let product = if product.abs() > MAX_SAFE as i128 { MAX_SAFE + 1 } else { product as i64 };
    exact(product, a.1, path)
}

pub fn sum(currency: &str, amounts: &[(i64, &str)], path: &str) -> Result<i64, ToolError> {
    let mut total = 0;
    for a in amounts {
        total = add((total, currency), *a, path)?;
    }
    Ok(total)
}

pub fn share(amount_micros: i64, numerator: i64, denominator: i64, currency: &str) -> Result<i64, ToolError> {
    madops_base::shared::money::share(amount_micros, numerator, denominator, currency).map_err(|e| invalid(e.path, e.message))
}

pub fn allot(total_micros: i64, weights: &[i64], currency: &str) -> Result<Vec<i64>, ToolError> {
    let unit = i128::from(charge_step(currency));
    let total = i128::from(exact(total_micros, currency, "amount")?);
    let parts: Vec<i128> = weights.iter().map(|w| if safe(*w) && *w > 0 { i128::from(*w) } else { 0 }).collect();
    let whole: i128 = parts.iter().sum();
    if whole == 0 || total <= 0 {
        return Ok(weights.iter().map(|_| 0).collect());
    }
    let units = total / unit;
    let mut shares: Vec<i128> = parts.iter().map(|w| (units * w) / whole).collect();
    let mut rest: Vec<(usize, i128)> = parts.iter().enumerate().map(|(i, w)| (i, (units * w) % whole)).collect();
    let mut over = units - shares.iter().sum::<i128>();
    rest.sort_by(|a, b| if a.1 == b.1 { a.0.cmp(&b.0) } else { b.1.cmp(&a.1) });
    for (i, _) in rest {
        if over <= 0 {
            break;
        }
        shares[i] += 1;
        over -= 1;
    }
    let mut out: Vec<i64> = shares.iter().map(|s| (s * unit) as i64).collect();
    let loose = (total % unit) as i64;
    if loose != 0 {
        let mut most = 0;
        for i in 1..out.len() {
            if out[i] > out[most] {
                most = i;
            }
        }
        out[most] += loose;
    }
    Ok(out)
}

pub fn money(amount_micros: i64, currency: &str) -> Value {
    json!({ "amountMicros": amount_micros, "currency": currency })
}

pub fn money_of(amount: &Value, currency: &str) -> Value {
    money(crate::util::num(amount), currency)
}
