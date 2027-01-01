// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const LIST: &str = "cloud.accounts.list";
pub const GET: &str = "cloud.accounts.get";
pub const STUCK: &str = "cloud.stuck.list";
pub const PARTNERS: &str = "cloud.partners.list";

pub const SIGNUPS: &str = "cloud.signups.list";

pub const READS: [&str; 5] = [LIST, GET, STUCK, PARTNERS, SIGNUPS];

pub fn granted(tools: &[String]) -> bool {
    tools == READS || tools == &READS[..4]
}

pub fn enabled() -> bool {
    matches!(std::env::var("MADOS_STAFF_MCP").as_deref(), Ok("1" | "on"))
}
