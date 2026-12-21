// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub type M = i128;

pub const PER_UNIT: M = 1_000_000;

pub fn ceil_div(a: M, b: M) -> M {
    if b <= 0 {
        return a;
    }
    if a <= 0 {
        return -((-a) / b);
    }
    (a + b - 1) / b
}

pub fn round_down_to_minor(amount: M, decimals: u32) -> M {
    let step = 10_i128.pow(6 - decimals.min(6));
    if amount >= 0 { (amount / step) * step } else { -(((-amount + step - 1) / step) * step) }
}

pub fn format_minor(amount: M, decimals: u32, symbol: &str) -> String {
    let rounded = round_down_to_minor(amount.abs(), decimals);
    let units = rounded / PER_UNIT;
    let frac = format!("{:06}", rounded % PER_UNIT);
    let frac = &frac[..decimals as usize];
    format!("{}{symbol}{units}{}", if amount < 0 { "-" } else { "" }, if decimals > 0 { format!(".{frac}") } else { String::new() })
}

pub fn parse_m(text: &str) -> M {
    text.trim().parse::<M>().ok().or_else(|| text.trim().parse::<f64>().ok().map(|f| f as M)).unwrap_or(0)
}
