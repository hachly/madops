// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const STILL_DUE_TOOLS: [&str; 5] = ["calendars.reminders.due", "calendars.notices.due", "calendars.waitlist.due", "conversations.scheduled.due", "payments.product-reviews.due"];

pub const STILL_DUE_UNLISTED: &str = "The sending path asks it as a waiting message leaves; no one calls it for that by hand.";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StillDue {
    pub tool: String,
    pub input: Map<String, Value>,
}

pub fn told_in_trash(still: Option<&Value>) -> bool {
    still.is_some_and(|still| still["tool"] == "calendars.notices.due" && still["input"]["kind"] == "cancelled")
}

pub async fn still_due_stop<F, Fut>(still: Option<&StillDue>, ask: F) -> Option<String>
where
    F: FnOnce(String, Map<String, Value>) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let still = still?;
    if !STILL_DUE_TOOLS.contains(&still.tool.as_str()) {
        return None;
    }
    match ask(still.tool.clone(), still.input.clone()).await {
        Err(message) => Some(format!("Not sent: whether it is still due could not be checked as it was leaving ({message}).")),
        Ok(answer) => {
            if answer.get("due") == Some(&Value::Bool(true)) {
                return None;
            }
            let reason = match answer.get("reason") {
                None | Some(Value::Null) => "it is no longer due".to_owned(),
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
            };
            Some(format!("Not sent: {reason}."))
        }
    }
}
