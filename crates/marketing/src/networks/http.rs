// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::{Value, json};

pub use madops_base::seams::networks::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, Unreached, caller_for, cut, fetch_once, kind_of_status, num, obj, pause, retry_after, str};

pub fn refusal_of(error: &CallError, label: &str) -> Value {
    match error {
        CallError::Trouble(trouble) => match trouble.kind {
            TroubleKind::Revoked => json!({ "ok": false, "revoked": true, "reason": trouble.message }),
            TroubleKind::Gone => json!({ "ok": false, "gone": true, "reason": trouble.message }),
            TroubleKind::Throttled => json!({ "ok": false, "throttled": true, "reason": trouble.message }),
            _ => json!({ "ok": false, "reason": trouble.message }),
        },
        CallError::Unreached(unreached) => json!({ "ok": false, "reason": format!("{label} could not be reached: {}", unreached.message) }),
        CallError::Other(error) => json!({ "ok": false, "reason": format!("{label} failed: {error}") }),
    }
}

pub fn thrown_of(error: CallError) -> crate::providers::Thrown {
    match error {
        CallError::Trouble(trouble) => {
            let mut out = crate::providers::Thrown::error(trouble.message.clone());
            out.name = "Trouble".into();
            out.class = "Trouble".into();
            out.fields.insert("kind".into(), json!(trouble.kind.as_str()));
            if let Some(code) = &trouble.code {
                out.fields.insert("code".into(), json!(code));
            }
            if let Some(after) = trouble.retry_after_seconds {
                out.fields.insert("retryAfterSeconds".into(), json!(after));
            }
            out
        }
        CallError::Unreached(unreached) => {
            let mut out = crate::providers::Thrown::error(unreached.message.clone());
            out.name = "Unreached".into();
            out.class = "Unreached".into();
            out.fields.insert("before".into(), json!(unreached.before));
            out
        }
        CallError::Other(error) => crate::providers::Thrown::from(error),
    }
}

pub fn plain(message: impl Into<String>) -> CallError {
    CallError::Other(madops_base::error::Error::other(message.into()))
}

pub fn trouble(kind: TroubleKind, message: impl Into<String>) -> CallError {
    CallError::Trouble(Trouble::new(kind, message))
}

pub fn kind_of(error: &CallError) -> Option<TroubleKind> {
    match error {
        CallError::Trouble(trouble) => Some(trouble.kind),
        _ => None,
    }
}

pub fn retry_later(error: &CallError) -> bool {
    matches!(error, CallError::Unreached(_)) || matches!(kind_of(error), Some(TroubleKind::Unavailable | TroubleKind::Throttled))
}

pub fn later_refusal(error: &CallError, label: &str) -> Value {
    let mut refusal = refusal_of(error, label);
    if retry_later(error) {
        refusal["retry"] = json!(true);
    }
    refusal
}

pub fn search_string(pairs: &[(String, String)]) -> String {
    let encode = |text: &str| {
        let mut out = String::new();
        for byte in text.as_bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => out.push(*byte as char),
                b' ' => out.push('+'),
                other => out.push_str(&format!("%{other:02X}")),
            }
        }
        out
    };
    pairs.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&")
}

pub fn set_pair(pairs: &mut Vec<(String, String)>, key: &str, value: String) {
    if let Some(at) = pairs.iter().position(|(k, _)| k == key) {
        pairs[at].1 = value;
        let mut i = at + 1;
        while i < pairs.len() {
            if pairs[i].0 == key { pairs.remove(i); } else { i += 1; }
        }
    } else {
        pairs.push((key.to_owned(), value));
    }
}

pub fn pairs(list: &[(&str, String)]) -> Vec<(String, String)> {
    list.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
}

pub fn into_error(error: CallError) -> madops_base::error::Error {
    match error {
        CallError::Other(error) => error,
        other => madops_base::error::Error::other(other.to_string()),
    }
}

pub fn lock_read<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
