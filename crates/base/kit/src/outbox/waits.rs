// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base_core::error::{ErrorCode, ToolError};

struct Wait {
    first: i64,
    again: i64,
}

#[derive(Default)]
pub struct Waits(HashMap<String, Wait>);

impl Waits {
    pub fn not_yet(&self, now: i64) -> Vec<String> {
        self.0.iter().filter(|(_, wait)| wait.again > now).map(|(id, _)| id.clone()).collect()
    }

    pub fn put_off(&mut self, event_id: &str, error: &ToolError, now: i64, on_error: &(dyn Fn(String) + Send + Sync)) -> bool {
        let first = self.0.get(event_id).map_or(now, |wait| wait.first);
        let long = now - first >= 300_000;
        if error.code != ErrorCode::OperationInProgress && (error.code != ErrorCode::Internal || long) {
            return false;
        }
        if long {
            on_error(format!("event {event_id} still waits: {}", error.message));
        }
        self.0.insert(event_id.to_owned(), Wait { first, again: now + (now - first).clamp(1_000, 30_000) });
        true
    }

    pub fn done(&mut self, event_id: &str) {
        self.0.remove(event_id);
    }
}
