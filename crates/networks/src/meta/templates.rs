// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::Error;
use madops_base::indexmap::IndexSet;
use madops_base::seams::declared::{
    Done,
    conversations::{TemplateAsk, TemplateReviewed, TemplateStatus},
};
use madops_base::seams::networks::{CallError, str};
use madops_base::shared::js::SPACE_CLASS;
use madops_base::shared::whatsapp::template_rejection;
use madops_base::z::string_to_number;
use regex::{Captures, Regex};
use serde_json::{Value, json};
use std::sync::LazyLock;

use super::{
    Meta,
    graph::{Request, error, failure},
    items,
};

static VARIABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"\{{\{{{SPACE_CLASS}*([A-Za-z0-9_]+){SPACE_CLASS}*\}}\}}")).expect("template variable"));

fn same_template(listed: &Value, name: &Value, language: &Value) -> bool {
    listed["name"] == *name && listed["language"] == *language && !matches!(str(&listed["status"]), Some("DELETED" | "PENDING_DELETION"))
}

fn as_sent(body: &str) -> (IndexSet<String>, bool, String) {
    let mut used: IndexSet<String> = VARIABLE.captures_iter(body).map(|c| c[1].to_owned()).collect();
    let positional = used.iter().all(|s| s.bytes().all(|b| b.is_ascii_digit()));
    if positional {
        used.sort_by(|a, b| string_to_number(a).total_cmp(&string_to_number(b)));
    }
    let text = VARIABLE.replace_all(body, |c: &Captures| {
        let name = if positional { (used.get_index_of(&c[1]).unwrap_or_default() + 1).to_string() } else { c[1].into() };
        format!("{{{{{name}}}}}")
    });
    let text = text.into_owned();
    (used, positional, text)
}

fn same_content(listed: &Value, ours: &Value) -> bool {
    let part = |kind: &str| items(&listed["components"]).iter().find(|part| part["type"] == kind).unwrap_or(&Value::Null);
    let same = |theirs: &Value, ours: &str| str(theirs).unwrap_or_default().split_whitespace().eq(ours.split_whitespace());
    let digits = |phone: &Value| str(phone).unwrap_or_default().chars().filter(char::is_ascii_digit).collect::<String>();
    let (theirs, buttons) = (items(&part("BUTTONS")["buttons"]), items(&ours["buttons"]));
    same(&part("HEADER")["text"], str(&ours["header"]["text"]).unwrap_or_default())
        && same(&part("BODY")["text"], &as_sent(str(&ours["body"]).unwrap_or_default()).2)
        && same(&part("FOOTER")["text"], "")
        && theirs.len() == buttons.len()
        && theirs.iter().zip(buttons).all(|(b, own)| {
            same(&b["text"], str(&own["text"]).unwrap_or_default())
                && match str(&own["kind"]) {
                    Some("url") => b["type"] == "URL" && same(&b["url"], str(&own["value"]).unwrap_or_default()),
                    Some("phone") => b["type"] == "PHONE_NUMBER" && digits(&b["phone_number"]) == digits(&own["value"]),
                    _ => b["type"] == "QUICK_REPLY",
                }
        })
}

fn rejection(listed: &Value) -> &str {
    str(&listed["rejected_reason"]).filter(|reason| *reason != "NONE").unwrap_or("WhatsApp gave no reason.")
}

pub(super) fn template_changes(listed: &[Value], kept: &[Value]) -> Vec<Value> {
    let mut changes = vec![];
    for t in kept {
        let told = |event: &str, reason: Option<&str>| {
            json!({"field":"message_template_status_update","value":{"event":event,"message_template_name":t["name"],"message_template_language":t["language"],"reason":reason}})
        };
        let Some(now) = listed.iter().find(|l| same_template(l, &t["name"], &t["language"])) else {
            if t["lately"] == false && (t["status"] == "approved" || t["status"] == "pending") {
                changes.push(told("PAUSED", Some("WhatsApp no longer has this template.")));
            }
            continue;
        };
        if t["status"] != "approved" && !same_content(now, t) {
            continue;
        }
        let (event, status) = match str(&now["status"]) {
            Some("APPROVED") => ("APPROVED", "approved"),
            Some("REJECTED") => ("REJECTED", "rejected"),
            Some("PAUSED" | "ARCHIVED") => ("PAUSED", "paused"),
            Some("DISABLED") => ("DISABLED", "paused"),
            _ => continue,
        };
        if t["status"] != status {
            let reason = if now["status"] == "ARCHIVED" { Some("WhatsApp archived this template.") } else { (event == "REJECTED").then(|| rejection(now)) };
            changes.push(told(event, reason));
        }
        if str(&now["category"]).is_some_and(|category| t["category"] != category.to_lowercase()) {
            changes.push(json!({"field":"template_category_update","value":{"message_template_name":t["name"],"message_template_language":t["language"],"new_category":now["category"]}}));
        }
    }
    changes
}

impl Meta {
    pub(super) async fn templates(&self, waba: &str, key: &str) -> Result<Vec<Value>, CallError> {
        let mut found = vec![];
        let mut after: Option<String> = None;
        loop {
            let mut req = Request::get(format!("/{waba}/message_templates")).with(&[("fields", "name,language,status,category,rejected_reason,components"), ("limit", "100")]).within(30_000);
            if let Some(after) = &after {
                req = req.with(&[("after", after)]);
            }
            let got = self.one_account(req, key, "reading the templates").await?;
            let Some(data) = got["data"].as_array() else {
                return Err(Error::other("WhatsApp gave no list of templates.").into());
            };
            found.extend(data.iter().cloned());
            if str(&got["paging"]["next"]).is_none() {
                return Ok(found);
            }
            let next = str(&got["paging"]["cursors"]["after"]).map(str::to_owned);
            if next.is_none() || next == after {
                return Err(Error::other("WhatsApp gave only a part of the templates.").into());
            }
            after = next;
        }
    }

    pub async fn template(&self, request: &TemplateAsk) -> Result<Done<TemplateReviewed>, Error> {
        let t = &request.template;
        let Some(key) = request.key.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(Done::refused("WhatsApp has no sign-in for this number here; reconnect it."));
        };
        if t.category == "authentication" {
            return Ok(Done::refused(
                "Authentication templates take WhatsApp's one-time code buttons; make them in WhatsApp Manager for now.",
            ));
        }
        if !t.cards.is_empty() {
            return Ok(Done::refused(
                "Carousel templates cannot be sent for review from here yet; make them in WhatsApp Manager.",
            ));
        }
        if let Some(h) = &t.header {
            if h.kind != "text" {
                return Ok(Done::refused(
                    "Templates with a picture, video or document header cannot be sent for review from here yet; make them in WhatsApp Manager.",
                ));
            }
            if h.text.as_ref().is_some_and(|s| s.contains("{{")) {
                return Ok(Done::refused("A header with a variable cannot be sent for review from here yet."));
            }
        }
        let Some(number) = self.by_id(&request.account).await? else {
            return Ok(Done::refused("This number is not known as a WhatsApp number here; reconnect it."));
        };
        let (used, positional, body) = as_sent(&t.body);
        let sample = |name: &String| {
            t.variables
                .iter()
                .find(|v| v.name == *name)
                .and_then(|v| v.sample.clone())
                .unwrap_or_else(|| name.clone())
        };
        let mut components = vec![];
        if let Some(h) = &t.header {
            components.push(json!({"type":"HEADER","format":"TEXT","text":h.text.as_deref().unwrap_or("")}));
        }
        let mut part = json!({"type":"BODY","text":body});
        if !used.is_empty() {
            part["example"] = if positional {
                json!({"body_text":[used.iter().map(sample).collect::<Vec<_>>() ]})
            } else {
                json!({"body_text_named_params":used.iter().map(|s|json!({"param_name":s,"example":sample(s)})).collect::<Vec<_>>()})
            };
        }
        components.push(part);
        if !t.buttons.is_empty() {
            let buttons: Vec<Value> = t
                .buttons
                .iter()
                .map(|b| match b.kind.as_str() {
                    "url" => json!({"type":"URL","text":b.text,"url":b.value.as_deref().unwrap_or("")}),
                    "phone" => json!({"type":"PHONE_NUMBER","text":b.text,"phone_number":b.value.as_deref().unwrap_or("")}),
                    _ => json!({"type":"QUICK_REPLY","text":b.text}),
                })
                .collect();
            components.push(json!({"type":"BUTTONS","buttons":buttons}));
        }
        let mut data = json!({"name":t.name,"language":t.language,"category":t.category.to_uppercase()});
        if !positional {
            data["parameter_format"] = json!("NAMED");
        }
        data["components"] = Value::Array(components);
        let answer = self
            .request(
                Request::post(format!("/{}/message_templates", number.waba)).json(data).within(30_000),
                key,
            )
            .await
            .map_err(error)?;
        use TemplateStatus::*;
        let mut reason = "WhatsApp rejected the template at once.".to_owned();
        let status = if let Some(e) = failure(&answer) {
            if !e.said.to_lowercase().contains("already exists") && !e.message.to_lowercase().contains("already exists") {
                return Ok(Done::refused(format!("WhatsApp refused the template: {}", e.said)));
            }
            let listed = self.templates(&number.waba, key).await.map_err(error)?;
            let there = listed.iter().find(|l| same_template(l, &json!(t.name), &json!(t.language)));
            if there.is_some_and(|l| !same_content(l, &json!(t))) {
                return Ok(Done::refused("WhatsApp still has the earlier text under this name. Give this text a new name."));
            }
            if let Some(category) = there.and_then(|l| str(&l["category"])).map(str::to_lowercase).filter(|category| *category != t.category) {
                return Ok(Done::refused(format!("WhatsApp already has this template in the {category} category. Choose that category, or give it a new name.")));
            }
            match there.and_then(|l| str(&l["status"])) {
                Some("APPROVED") => Approved,
                Some("REJECTED") => {
                    reason = template_rejection(there.map(rejection), None, None).unwrap_or(reason);
                    Rejected
                }
                _ => Pending,
            }
        } else {
            match answer.json()["status"].as_str().unwrap_or("").to_uppercase().as_str() {
                "APPROVED" => Approved,
                "REJECTED" => Rejected,
                _ => Pending,
            }
        };
        Ok(Done::Ok(TemplateReviewed {
            status,
            reason: (status == Rejected).then_some(reason),
        }))
    }
}
