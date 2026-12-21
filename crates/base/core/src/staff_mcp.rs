// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const LIST: &str = "cloud.accounts.list";
pub const GET: &str = "cloud.accounts.get";
pub const STUCK: &str = "cloud.stuck.list";
pub const PARTNERS: &str = "cloud.partners.list";

pub const READS: [&str; 4] = [LIST, GET, STUCK, PARTNERS];

pub fn enabled() -> bool {
    matches!(std::env::var("MADOS_STAFF_MCP").as_deref(), Ok("1" | "on"))
}
