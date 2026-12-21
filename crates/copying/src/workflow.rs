// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::js::js_keys;
use madops_base::json::JsonObject;
use madops_base::seams::copying::{BindingKind::*, BindingNeed, Made, Placement, SetupCaller, SetupError, id_key};
use serde_json::{Value, json};

use crate::shape::{Fields, binding, fields, made};

fn need(key: &str) -> Option<BindingNeed> {
    Some(match key {
        "channelAccountId" => binding(ChannelAccount, "sender"),
        "phoneNumberId" => binding(PhoneNumber, "sending-number"),
        "paymentAccountId" => binding(PaymentAccount, "payment-account"),
        "userId" => binding(User, "user"),
        "calendarConnectionId" => binding(CalendarConnection, "calendar-connection"),
        _ => return None,
    })
}

fn collect(owner: &JsonObject, out: &mut Vec<BindingNeed>) {
    for key in js_keys(owner) {
        let value = &owner[key];
        if let Some(text) = value.as_str() {
            let found = if key == "kind" && text == "send" && owner.field("channel") == "sms" { need("phoneNumberId") } else { need(key) };
            if let Some(need) = found.filter(|n| !out.contains(n)) {
                out.push(need);
            }
        }
        collect_value(value, out);
    }
}

fn collect_value(value: &Value, out: &mut Vec<BindingNeed>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| collect_value(item, out)),
        Value::Object(map) => collect(map, out),
        _ => {}
    }
}

pub fn bindings(d: &JsonObject) -> Vec<BindingNeed> {
    let mut out = vec![];
    collect(d, &mut out);
    out
}

fn move_id(v: &mut Value, kind: &str, at: &Placement) {
    if let Value::String(id) = v
        && let Some(target) = at.ids.get(&id_key(kind, id))
    {
        id.clone_from(target);
    }
}

fn place_refs(value: &mut Value, holder: &str, at: &Placement) {
    match value {
        Value::Array(items) => {
            for item in items {
                place_refs(item, holder, at);
            }
        }
        Value::Object(owner) => {
            let kind = owner.text("kind").unwrap_or_default().to_owned();
            let email = owner.field("channel") == "email";
            owner.retain(|key, v| {
                if let Some(need) = need(key) {
                    let Some(chosen) = at.bound.get(&need.name) else {
                        return false;
                    };
                    *v = json!(chosen);
                    return true;
                }
                let target = match key.as_str() {
                    "pipelineId" => Some("pipeline"),
                    "calendarId" => Some("calendar"),
                    "formId" | "surveyId" | "quizId" => Some("form"),
                    "emailTemplateId" => Some("email-template"),
                    "snippetId" => Some("snippet"),
                    "linkId" => Some("trigger-link"),
                    "agentId" | "liveAgentId" => Some("live-ai-agent"),
                    "customValueId" => Some("custom-value"),
                    "workflowIds" => Some("workflow"),
                    "templateId" if kind == "send" => email.then_some("email-template"),
                    "templateId" if holder.starts_with("email.") => Some("email-template"),
                    "templateId" if holder.starts_with("document.") => Some("document-template"),
                    "stageId" if v.is_string() => Some("pipeline-part"),
                    _ => None,
                };
                if let Some(target) = target {
                    if let Value::Array(ids) = v {
                        for id in ids {
                            move_id(id, target, at);
                        }
                    } else {
                        move_id(v, target, at);
                    }
                }
                place_refs(v, &kind, at);
                true
            });
        }
        _ => {}
    }
}

fn placed(draft: &JsonObject, at: &Placement) -> Value {
    let mut out = Value::Object(draft.clone());
    place_refs(&mut out, "", at);
    if out["settings"]["senders"].is_object() {
        out["settings"]["senders"]["channelAccountIds"] = json!({});
    }
    if let Some(number) = at.bound.get("sending-number") {
        if !out["settings"].is_object() {
            out["settings"] = json!({});
        }
        if !out["settings"]["senders"].is_object() {
            out["settings"]["senders"] = json!({});
        }
        out["settings"]["senders"]["channelAccountIds"] = json!({"sms": number});
    }
    out
}

pub async fn place(c: &SetupCaller, id: Option<&str>, name: &str, d: &JsonObject, at: &Placement) -> Result<Made, SetupError> {
    let draft = fields(d.field("draft"));
    let definition = placed(draft, at);
    let mut was_published = false;
    let got = if let Some(id) = id {
        let was = c.call_value("workflows.get", json!({"id": id}), Some(&format!("get:{id}"))).await?;
        was_published = was["status"] == "published";
        c.call_value("workflows.update", json!({"id": id, "name": name, "definition": definition}), Some(&format!("update:{id}"))).await?
    } else {
        let input = json!({"name": name, "type": d.text("type").unwrap_or("marketing"), "from": definition});
        c.call_value("workflows.create", input, Some(&format!("create:{name}"))).await?
    };
    let id = got.text("id").unwrap_or_default();
    let enabled = at.live.unwrap_or(was_published) && bindings(draft).iter().all(|need| at.bound.contains_key(&need.name));
    if enabled {
        c.call_value("workflows.publish", json!({"id": id}), Some(&format!("publish:{id}"))).await?;
    }
    Ok(Made { enabled, ..made(id) })
}
