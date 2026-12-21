// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod affiliates;
pub mod clicks;
pub mod commissions;
pub mod payments;
pub mod payouts;
pub mod portal;
pub mod programs;
pub mod referrals;
pub mod trash;

use std::sync::Arc;

use madops_base::tool::Tool;

use crate::deps::Deps;

pub fn all(deps: &Arc<Deps>) -> Vec<Tool> {
    let mut out = programs::tools();
    out.extend(affiliates::tools(deps));
    out.extend(clicks::tools());
    out.extend(referrals::tools());
    out.extend(commissions::tools());
    out.extend(payments::tools());
    out.extend(payouts::tools());
    out.extend(portal::tools(deps));
    out.extend(trash::tools());
    out
}
