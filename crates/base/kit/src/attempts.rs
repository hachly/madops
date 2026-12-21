// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::tool::AttemptLimit;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttemptRule {
    pub slow_after: Option<i64>,
    pub pause_after: i64,
    pub pause_ms: i64,
    pub quiet_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counted {
    N(i64),
    Held { wait: i64 },
    Skipped { wait: i64 },
}

impl Counted {
    pub fn from_value(value: &Value) -> Option<Self> {
        let wait = || value.get("wait").and_then(Value::as_i64).unwrap_or(0);
        if value.get("skipped").is_some() {
            return Some(Self::Skipped { wait: wait() });
        }
        if value.get("held").is_some() {
            return Some(Self::Held { wait: wait() });
        }
        value.get("n").and_then(Value::as_i64).map(Self::N)
    }
}

fn valid_name(name: &str) -> bool {
    let mut parts = name.split('.');
    let part_ok = |part: &str| {
        let mut chars = part.chars();
        chars.next().is_some_and(|c| c.is_ascii_lowercase()) && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    let first = parts.next().is_some_and(part_ok);
    let rest: Vec<&str> = parts.collect();
    first && !rest.is_empty() && rest.iter().all(|p| part_ok(p))
}

pub fn rule_value(rule: &AttemptRule) -> Value {
    json!({ "slowAfter": rule.slow_after, "pauseAfter": rule.pause_after, "pauseMs": rule.pause_ms, "quietMs": rule.quiet_ms })
}

pub fn define_attempt_limit(name: &'static str, per: &'static str, rule: AttemptRule, past: &'static str, on_pass: &'static str, message: &'static str) -> AttemptLimit {
    const SAFE: i64 = 9_007_199_254_740_991;
    let whole = |n: i64| (1..=SAFE).contains(&n);
    assert!(valid_name(name), "attempt limit {name}: a name is \"<area>.<what>\", lower case");
    assert!(whole(rule.pause_after) && whole(rule.pause_ms) && whole(rule.quiet_ms), "attempt limit {name}: pauseAfter, pauseMs and quietMs are whole numbers above 0");
    if let Some(slow) = rule.slow_after {
        assert!(whole(slow) && slow < rule.pause_after, "attempt limit {name}: slowAfter is a whole number below pauseAfter, or null");
    }
    assert!(!message.trim().is_empty(), "attempt limit {name}: says what a refused attempt does instead");
    AttemptLimit { name, per, rule: rule_value(&rule), past, on_pass, message }
}

pub fn attempt_key_hash(name: &str, key: &str) -> String {
    let digest = Sha256::digest(format!("{name}\n{key}").as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn same_attempt_limit(a: &AttemptLimit, b: &AttemptLimit) -> bool {
    a == b
}
