// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::json::JsonObject;
use madops_base::seams::copying::{Exported, InPlace, Listed, Made, SetupCaller, SetupError, TouchedChange, setting_id};
use serde_json::{Value, json};

use crate::shape::{Fields, error, made, object};

pub const OWN_NAME: &str = "general.business-name";
const CONTACT: [(&str, &str, &str); 2] =
    [("contacts.duplicates", "duplicates", "Duplicate rules"), ("contacts.match-first", "matchFirst", "Match Contacts first by")];
const CONTACT_DEFAULTS: [&str; 2] = ["allowed", "email"];

const PLATFORM: [(&str, &str, &str); 11] = [
    ("general.time-zone", "time zone", "settings.general.set"),
    ("general.date-format", "date format", "settings.general.set"),
    ("general.number-format", "number format", "settings.general.set"),
    ("general.language", "language", "settings.general.set"),
    ("retention.activity-log", "activity log retention", "retention.set"),
    ("retention.message-events", "message events retention", "retention.set"),
    ("retention.message-bodies", "message bodies retention", "retention.set"),
    ("retention.recordings", "recordings retention", "retention.set"),
    ("retention.transcripts", "transcripts retention", "retention.set"),
    ("retention.workflow-history", "workflow history retention", "retention.set"),
    ("general.business-hours", "business hours", "settings.business-hours.set"),
];

fn settings() -> impl Iterator<Item = (&'static str, &'static str)> {
    CONTACT.into_iter().map(|(key, _, name)| (key, name)).chain(PLATFORM.into_iter().map(|(key, name, _)| (key, name)))
}

pub fn touched(sub: &str, change: &TouchedChange) -> Vec<String> {
    if change.record_kind != "contact-settings" {
        return vec![];
    }
    CONTACT.into_iter().filter(|(_, field, _)| change.fields.iter().any(|f| f == field)).map(|(key, _, _)| setting_id(sub, key)).collect()
}

pub fn lands_on(sub: &str, d: &JsonObject) -> Option<String> {
    let key = d.text("key")?;
    settings().any(|(k, _)| k == key).then(|| setting_id(sub, key))
}

pub fn list(sub: &str) -> Vec<Listed> {
    settings().map(|(key, name)| Listed { id: setting_id(sub, key), name: name.into() }).collect()
}

struct Read {
    key: &'static str,
    name: &'static str,
    value: Value,
    chosen: bool,
}

async fn read(c: &SetupCaller, id: &str) -> Result<Read, SetupError> {
    let (key, name) = settings().find(|(key, _)| setting_id(&c.sub_account_id, key) == id).ok_or_else(|| error(format!("no setting {id}")))?;
    if let Some((_, field, _)) = CONTACT.into_iter().find(|s| s.0 == key) {
        let value = c.call_value("contacts.settings.get", json!({}), Some("get")).await?[field].clone();
        let chosen = !CONTACT_DEFAULTS.iter().any(|usual| value == *usual);
        return Ok(Read { key, name, value, chosen });
    }
    let (got, field) = if let Some(kind) = key.strip_prefix("retention.") {
        let now = c.call_value("retention.get", json!({}), Some("get")).await?;
        (now.items("settings").iter().find(|s| s["kind"] == kind).cloned().ok_or_else(|| error(format!("no setting {id}")))?, "keep")
    } else {
        (c.call_value("settings.get", json!({"key": key}), Some(&format!("get:{key}"))).await?, "value")
    };
    Ok(Read { key, name, value: got[field].clone(), chosen: got["source"] == "sub-account" || got["locked"] == true })
}

pub async fn in_place(c: &SetupCaller, id: &str, wanted: &JsonObject) -> Result<InPlace, SetupError> {
    let now = read(c, id).await?;
    let old_default = matches!(now.key, "retention.recordings" | "retention.transcripts") && wanted.get("value") == Some(&json!(365));
    Ok(if Some(&now.value) == wanted.get("value") {
        InPlace::Same
    } else if now.chosen {
        InPlace::Chosen
    } else if old_default {
        InPlace::Same
    } else {
        InPlace::Unset
    })
}

pub async fn export(c: &SetupCaller, id: &str) -> Result<Exported, SetupError> {
    let Read { key, name, value, .. } = read(c, id).await?;
    Ok(Exported {
        kind: "setting".into(),
        source_id: id.into(),
        name: name.into(),
        definition: object(json!({"key": key, "value": value})),
        refs: vec![],
        bindings: vec![],
        left: vec![],
    })
}

pub async fn write(c: &SetupCaller, d: &JsonObject) -> Result<Made, SetupError> {
    let key = d.text("key").unwrap_or_default();
    let value = d.get("value");
    if let Some((_, _, tool)) = PLATFORM.into_iter().find(|s| s.0 == key) {
        let (mut input, field) = match tool {
            "settings.business-hours.set" => (json!({}), "hours"),
            "retention.set" => (json!({"kind": &key["retention.".len()..]}), "keep"),
            _ => (json!({"key": key}), "value"),
        };
        if let Some(value) = value {
            input[field] = value.clone();
        }
        c.call_value(tool, input, Some(&format!("set:{key}"))).await?;
    } else if let Some((_, field, _)) = CONTACT.into_iter().find(|s| s.0 == key) {
        let now = c.call_value("contacts.settings.get", json!({}), Some(&format!("get:{key}"))).await?;
        if now.get(field) != value {
            let input = value.map_or_else(|| json!({}), |v| json!({(field): v}));
            c.call_value("contacts.settings.update", input, Some(&format!("update:{key}"))).await?;
        }
    } else if key != OWN_NAME {
        return Err(error(format!("No tool changes the setting \"{key}\" yet, so it cannot be copied.")));
    }
    Ok(made(&setting_id(&c.sub_account_id, key)))
}
