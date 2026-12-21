// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub fn reported_state(order: &[&str], current: &str, next: &str, settled: &[&str]) -> String {
    if settled.contains(&current) {
        return current.to_owned();
    }
    let at = order.iter().position(|s| *s == next);
    let now = order.iter().position(|s| *s == current);
    match (at, now) {
        (Some(a), Some(n)) if a < n => current.to_owned(),
        _ => next.to_owned(),
    }
}

pub fn refused_for_now(status: u16, code: Option<&str>) -> bool {
    status >= 500 || status == 429 || (status == 409 && code == Some("operation_in_progress"))
}

pub const UNREAD_FILE: &str = "A file the person sent could not be fetched from the network.";
pub const UNREAD_SENT_FILE: &str = "A file sent from the app could not be fetched from the network.";
