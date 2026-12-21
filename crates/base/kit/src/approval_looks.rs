// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const APPROVAL_LOOK_FIRST_MS: i64 = 60_000;
pub const APPROVAL_LOOK_MOST_MS: i64 = 15 * 60_000;

pub fn approval_look_at(looks: i64, now: i64) -> i64 {
    let wait = (APPROVAL_LOOK_FIRST_MS as f64 * 2f64.powf(looks.max(0) as f64)).min(APPROVAL_LOOK_MOST_MS as f64);
    now + wait as i64
}
