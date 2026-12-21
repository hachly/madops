// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const EMAIL_STATUSES: [&str; 4] = ["deliverable", "undeliverable", "risky", "unknown"];

pub fn status_of(result: &str) -> &'static str {
    match result {
        "valid" => "deliverable",
        "invalid" => "undeliverable",
        "risky" => "risky",
        _ => "unknown",
    }
}
