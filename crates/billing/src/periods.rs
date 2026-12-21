// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::wall_clock::months_after;

pub fn month_from(anchor: i64, n: i64) -> i64 {
    months_after(anchor, n)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntervalStep {
    pub month: i64,
    pub months: i64,
}

pub fn period_at_steps(anchor: i64, at: i64, steps: &[IntervalStep]) -> (i64, i64) {
    let mut all = vec![IntervalStep {
        month: 0,
        months: 1,
    }];
    all.extend_from_slice(steps);
    all.sort_by_key(|s| s.month);
    let mut from = all[0];
    for step in &all {
        if month_from(anchor, step.month) <= at {
            from = *step;
        }
    }
    let span = 30.44 * 86_400_000.0 * from.months as f64;
    let jumps = (((at - month_from(anchor, from.month)) as f64) / span)
        .floor()
        .max(0.0) as i64;
    let mut k = from.month + jumps * from.months;
    while k > from.month && month_from(anchor, k) > at {
        k -= from.months;
    }
    while month_from(anchor, k + from.months) <= at {
        k += from.months;
    }
    (month_from(anchor, k), month_from(anchor, k + from.months))
}

pub fn months_from_anchor(anchor: i64, at: i64) -> i64 {
    let mut k = 0;
    while month_from(anchor, k) < at {
        k += 1;
    }
    k
}

pub fn period_end_from(anchor: i64, start: i64, months: i64) -> i64 {
    let mut k = 0;
    while month_from(anchor, k + 1) <= start {
        k += 1;
    }
    month_from(anchor, k + months)
}
