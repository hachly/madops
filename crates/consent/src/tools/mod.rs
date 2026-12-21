// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod businesses;
pub mod check;
pub mod confirmations;
pub mod ledger;
pub mod opt_out_stats;
pub mod settings;

use madops_base::tool::Tool;

use crate::deps::after_ready;

pub fn all() -> Vec<Tool> {
    [businesses::tools(), ledger::tools(), check::tools(), settings::tools(), confirmations::tools(), opt_out_stats::tools()]
        .into_iter()
        .flatten()
        .map(after_ready)
        .collect()
}
