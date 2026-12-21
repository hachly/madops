// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::Error;
use madops_base::indexmap::IndexSet;
use madops_base::seams::declared::{
    Done,
    conversations::{TemplateAsk, TemplateReviewed, TemplateStatus},
};
use madops_base::shared::js::SPACE_CLASS;
use madops_base::z::string_to_number;
use regex::{Captures, Regex};
use serde_json::{Value, json};
use std::sync::LazyLock;

use super::{
    Meta,
    graph::{Request, error, failure},
};

static VARIABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"\{{\{{{SPACE_CLASS}*([A-Za-z0-9_]+){SPACE_CLASS}*\}}\}}")).expect("template variable"));

impl Meta {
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
        let mut used: IndexSet<_> = VARIABLE.captures_iter(&t.body).map(|c| c[1].to_owned()).collect();
        let positional = used.iter().all(|s| s.bytes().all(|b| b.is_ascii_digit()));
        let sample = |name: &String| {
            t.variables
                .iter()
                .find(|v| v.name == *name)
                .and_then(|v| v.sample.clone())
                .unwrap_or_else(|| name.clone())
        };
        if positional {
            used.sort_by(|a, b| string_to_number(a).total_cmp(&string_to_number(b)));
        }
        let body = VARIABLE.replace_all(&t.body, |c: &Captures| {
            let name = if positional {
                (used.get_index_of(&c[1]).unwrap_or_default() + 1).to_string()
            } else {
                c[1].into()
            };
            format!("{{{{{name}}}}}")
        });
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
        let status = if let Some(e) = failure(&answer) {
            if !e.said.to_lowercase().contains("already exists") && !e.message.to_lowercase().contains("already exists") {
                return Ok(Done::refused(format!("WhatsApp refused the template: {}", e.said)));
            }
            Pending
        } else {
            match answer.json()["status"].as_str().unwrap_or("").to_uppercase().as_str() {
                "APPROVED" => Approved,
                "REJECTED" => Rejected,
                _ => Pending,
            }
        };
        Ok(Done::Ok(TemplateReviewed {
            status,
            reason: (status == Rejected).then(|| "WhatsApp rejected the template at once.".into()),
        }))
    }
}
