// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::tool::Tool;

use crate::deps::Deps;

pub mod client_schedules;
pub mod dashboards;
pub mod metrics;
pub mod reports;
pub mod schedule_runs;

pub fn all(deps: &Arc<Deps>) -> Vec<Tool> {
    let mut out = metrics::tools(deps);
    out.extend(dashboards::tools(deps));
    out.extend(reports::tools(deps));
    out.extend(client_schedules::tools(deps));
    out.extend(schedule_runs::tools(deps));
    out
}
