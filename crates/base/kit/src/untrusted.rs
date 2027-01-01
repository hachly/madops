// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::tool::{InputTest, RoleAction, SensitiveKind, TakesAway, Tool};
use serde_json::Value;
use madops_base_core::js::truthy;

pub const OWN_FOR_MS: i64 = 3_600_000;

pub fn untrusted_write(tool: Option<&Tool>, input: &Value) -> bool {
    tool.is_some_and(|tool| takes_away(tool, |test| test(input)))
}

pub fn may_take_away(tool: &Tool) -> bool {
    takes_away(tool, |_| true)
}

fn takes_away(tool: &Tool, when: impl Fn(&InputTest) -> bool) -> bool {
    tool.changes()
        && (matches!(tool.permission.action, RoleAction::Delete | RoleAction::Refund)
            || match &tool.takes_away {
                TakesAway::No => false,
                TakesAway::Yes => true,
                TakesAway::When(test) => when(test),
            })
}

fn sender_proven(found: &Value) -> bool {
    if !truthy(found) {
        return false;
    }
    let verdict = |key: &str| found.get(key).and_then(Value::as_str);
    verdict("dmarc") == Some("pass") || (verdict("dmarc") != Some("fail") && verdict("spf") == Some("pass") && verdict("dkim") == Some("pass"))
}

pub fn untrusted_in(data: &Value) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    fn walk(value: &Value, depth: usize, found: &mut Vec<String>) {
        if depth > 6 || found.len() >= 50 {
            return;
        }
        match value {
            Value::Array(items) => {
                for item in items {
                    walk(item, depth + 1, found);
                }
            }
            Value::Object(record) => {
                if record.get("direction") == Some(&Value::from("inbound")) && record.get("channel") == Some(&Value::from("email")) {
                    if let (Some(Value::String(id)), Some(authentication)) = (record.get("id"), record.get("authentication")) {
                        if !sender_proven(authentication) && !found.contains(id) {
                            found.push(id.clone());
                        }
                        return;
                    }
                }
                for item in record.values() {
                    walk(item, depth + 1, found);
                }
            }
            _ => {}
        }
    }
    walk(data, 0, &mut found);
    found
}

pub fn because_of(message_ids: &[String]) -> (SensitiveKind, String) {
    (SensitiveKind::UntrustedMessage, untrusted_reason(message_ids))
}

pub fn untrusted_reason(message_ids: &[String]) -> String {
    let shown: Vec<&str> = message_ids.iter().take(3).map(String::as_str).collect();
    format!("It acts on an email whose sender was not proven (message {}): its From address may be forged, so a person must approve this.", shown.join(", "))
}
