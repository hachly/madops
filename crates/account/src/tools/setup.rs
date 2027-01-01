// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::Ctx;
use madops_base::error::Error;
use serde_json::{Map, Value, json};

pub const STEPS: [&str; 7] = ["phoneNumber", "sendingDomainVerified", "calendar", "googleConnected", "metaConnected", "contactsImported", "workflowPublished"];
pub const GOOGLE: [&str; 4] = ["googleMailbox", "googleCalendar", "googleSocial", "googleAds"];
pub const META: [&str; 3] = ["metaMessaging", "metaSocial", "metaAds"];

pub const SOURCES: [(&str, &[&str]); 7] = [
    ("phone", &["phoneNumber"]),
    ("email", &["sendingDomainVerified", "googleConnected"]),
    ("calendars", &["calendar", "googleConnected"]),
    ("marketing", &["googleConnected", "metaConnected"]),
    ("conversations", &["metaConnected", "channel"]),
    ("contacts", &["contactsImported"]),
    ("workflows", &["workflowPublished"]),
];

pub fn complete(facts: &Value, step: &str) -> bool {
    match step {
        "googleConnected" => GOOGLE.iter().any(|k| facts[k] == true),
        "metaConnected" => META.iter().any(|k| facts[k] == true),
        _ => facts[step] == true,
    }
}

pub fn progress(facts: &Value, step: &str) -> Value {
    let (parts, waiting_for): (&[&str], &str) = match step {
        "googleConnected" => (&GOOGLE, "reconnect"),
        "metaConnected" => (&META, "reconnect"),
        "phoneNumber" => (&["phoneNumber"], "carrier"),
        "sendingDomainVerified" => (&["sendingDomainVerified"], "dns"),
        "contactsImported" => (&["contactsImported"], "import"),
        "workflowPublished" => (&["workflowPublished"], "publish"),
        _ => (&["calendar"], "setup"),
    };
    let first = |suffix: &str, wanted: fn(&Value) -> bool| {
        parts.iter().filter(|k| wanted(&facts[**k])).filter_map(|k| facts[format!("{k}{suffix}")].as_str()).min()
    };
    if complete(facts, step) {
        return json!({ "state": "done", "at": first("DoneAt", |on| on == true), "waitingFor": null });
    }
    match first("StartedAt", |_| true) {
        Some(at) => json!({ "state": "in-progress", "at": at, "waitingFor": waiting_for }),
        None => json!({ "state": "not-started", "at": null, "waitingFor": null }),
    }
}

pub fn milestones(facts: &Value) -> Value {
    Value::Object(STEPS.iter().map(|step| ((*step).to_owned(), json!(complete(facts, step)))).collect())
}

#[derive(Default)]
pub struct Checklist {
    checked: HashSet<&'static str>,
    fields: Map<String, Value>,
}

impl Checklist {
    pub async fn done(&mut self, ctx: &Ctx, kind: &str) -> Result<bool, Error> {
        let step = match kind {
            "phone-number" => "phoneNumber",
            "sending-domain" => "sendingDomainVerified",
            "google" => "googleConnected",
            "meta" => "metaConnected",
            "contacts" => "contactsImported",
            "workflow" => "workflowPublished",
            other if STEPS.contains(&other) || other == "channel" => other,
            _ => return Ok(false),
        };
        for (module, steps) in SOURCES {
            if steps.contains(&step) && self.checked.insert(module) {
                let answer = ctx.tools().call(&format!("{module}.setup"), json!({})).await?;
                if let Some(fields) = answer.data().and_then(Value::as_object) {
                    self.fields.extend(fields.clone());
                }
            }
        }
        Ok(complete(&Value::Object(self.fields.clone()), step))
    }
}
