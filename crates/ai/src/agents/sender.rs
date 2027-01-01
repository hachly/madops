// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::kit::{untrusted_in, untrusted_reason};
use madops_base::shared::email::{SenderAuthentication, sender_proven};
use serde_json::{Value, json};

use crate::shapes::js_trim;

pub const ON_CALL: &str = "On a call, caller ID proves nothing about who is calling.";

pub const SOMEONE_ELSE: &str = "This email came from an address that is not one of the Contact's own, so someone else may have written it.";

pub const TASK_FROM_CHAT: &str = "This task comes from a website chat whose writer has not shown that they are this Contact.";

const CHAT_TYPED: &str = "The one writing does so from an address that is not one of the Contact's own (as a chat linked only by an email or phone the visitor typed), which proves nothing about who they are.";

pub fn unverified_sender(last: Option<&Value>, own: &[String]) -> Option<String> {
    let last = last?;
    let from = js_trim(last.get("from").and_then(Value::as_str).unwrap_or("")).to_lowercase();
    if !from.is_empty() && !own.iter().any(|a| js_trim(a).to_lowercase() == from) {
        return Some(if last["channel"] == "email" { SOMEONE_ELSE } else { CHAT_TYPED }.to_owned());
    }
    let forged = untrusted_in(&json!([last]));
    if forged.is_empty() { None } else { Some(untrusted_reason(&forged)) }
}

pub fn own_address_only(entries: &[Value], own: &[String]) -> bool {
    let mut inbound = entries.iter().filter(|m| m["direction"] == "inbound" && m["kind"] == "message").peekable();
    inbound.peek().is_some() && inbound.all(|m| match m["channel"].as_str() {
        Some("sms" | "whatsapp") => unverified_sender(Some(m), own).is_none(),
        Some("email") => unverified_sender(Some(m), own).is_none() && proven(m),
        _ => false,
    })
}

pub fn signed_in_member(last: Option<&Value>, contact_id: &str) -> bool {
    last.is_some_and(|l| l["direction"] == "inbound" && l["channel"] == "live-chat" && l["from"].as_str() == Some(&format!("member-{contact_id}")))
}

pub fn proven(m: &Value) -> bool {
    if m["channel"] != "email" {
        return false;
    }
    let Some(auth) = m.as_object().and_then(|o| o.get("authentication")) else { return false };
    let found: Option<SenderAuthentication> = if auth.is_null() { None } else { serde_json::from_value(auth.clone()).ok() };
    sender_proven(found.as_ref())
}

pub fn sender_thread(entries: &[Value], last: Option<&Value>) -> Vec<Value> {
    let Some(last) = last else { return Vec::new() };
    let Some(address) = last.get("from").and_then(Value::as_str).filter(|f| !f.is_empty()) else {
        return entries.iter().filter(|m| m["id"] == last["id"]).cloned().collect();
    };
    let account = |m: &Value| m.get("channelAccountId").cloned().unwrap_or(Value::Null);
    let mine: Vec<&Value> = entries
        .iter()
        .filter(|m| {
            account(m) == account(last)
                && m["channel"] == last["channel"]
                && if m["direction"] == "inbound" { m["from"].as_str() == Some(address) } else { m["to"].as_array().is_some_and(|to| to.iter().any(|t| t.as_str() == Some(address))) }
        })
        .collect();
    let cut = mine.iter().rposition(|m| m["direction"] == "inbound" && proven(m)).filter(|_| !proven(last));
    mine[cut.map_or(0, |c| c + 1)..].iter().map(|m| (*m).clone()).collect()
}
