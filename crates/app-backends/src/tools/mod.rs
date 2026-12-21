// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod erasure;
pub mod functions;
pub mod rows;
pub mod tables;
pub mod users;

pub fn all() -> Vec<madops_base::tool::Tool> {
    [tables::tools(), rows::tools(), functions::tools(), users::tools(), erasure::tools()].into_iter().flatten().collect()
}
