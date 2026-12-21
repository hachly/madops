// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};

use madops_base::json::JsonObject;
use madops_base::seams::copying::{Made, Placement, SetupCaller, SetupError, id_key};
use serde_json::{Value, json};

use crate::shape::{Fields, object, select};

const PARTS: &[&str] = &[
    "greeting",
    "instructions",
    "model",
    "tools",
    "calendarIds",
    "workflowIds",
    "httpActions",
    "textActions",
    "settableFields",
    "settableTags",
    "visibleFields",
    "choices",
    "workingHours",
    "outsideHours",
    "mode",
    "followUps",
    "knowledgeBaseIds",
    "knowledgeOnly",
];

const VOICE: &[&str] = &[
    "on",
    "voiceId",
    "languages",
    "otherLanguages",
    "interruptions",
    "silence",
    "recording",
    "transcripts",
    "aiNotice",
    "maxMinutes",
    "voicemail",
    "engine",
    "hearing",
    "brain",
    "elevenVoiceId",
    "testDirection",
    "flow",
];

pub async fn export(c: &SetupCaller, agent: &Value) -> Result<JsonObject, SetupError> {
    let mut definition: JsonObject = PARTS.iter().map(|&part| (part.to_owned(), agent[part].clone())).collect();
    definition.insert("voice".into(), agent["voice"].clone());
    let mut bases = vec![];
    for id in agent.strings("knowledgeBaseIds") {
        bases.push(c.call_value("knowledge-bases.export", json!({"id": id}), Some(&format!("kb:{id}"))).await?);
    }
    definition.insert("knowledgeBases".into(), Value::Array(bases));
    definition.insert("publish".into(), json!(agent.get("liveVersion") != Some(&Value::Null)));
    Ok(definition)
}

async fn place_voice(c: &SetupCaller, id: &str, d: &JsonObject) -> Result<(), SetupError> {
    let Some(voice) = d.field("voice").as_object() else {
        return Ok(());
    };
    let mut input = object(json!({"id": id}));
    input.extend(select(voice, VOICE));
    for key in ["engine", "hearing", "brain"] {
        input.insert(key.into(), voice.field(key).clone());
    }
    if voice.field("otherLanguages").is_null() {
        input.insert("otherLanguages".into(), json!([]));
    }
    c.call_value("live-ai-agents.voice.set", Value::Object(input), Some(&format!("voice:{id}"))).await?;
    Ok(())
}

async fn exists(c: &SetupCaller, tool: &str, id: &str) -> bool {
    c.call_value(tool, json!({"id": id}), Some(&format!("exists:{tool}:{id}"))).await.is_ok()
}

async fn bases(c: &SetupCaller, d: &JsonObject, at: &Placement) -> Result<BTreeMap<String, String>, SetupError> {
    let mut parts = BTreeMap::new();
    for kb in d.items("knowledgeBases").iter().filter(|kb| kb.is_object()) {
        let source = kb.text("id").unwrap_or_default();
        let key = format!("kb:{source}");
        let before = at.parts.get(&key).or_else(|| at.ids.get(&id_key("knowledge-base", source))).map_or(source, String::as_str);
        let id = if exists(c, "knowledge-bases.get", before).await {
            before.to_owned()
        } else {
            let tables: Vec<_> = kb.items("tables").iter().filter(|t| t.is_object()).collect();
            let input = json!({"name": kb.text("name").unwrap_or("Knowledge base"),
                "definition": {"sources": kb.items("sources"), "tables": tables}});
            let got = c.call_value("knowledge-bases.copy", input, Some(&key)).await?;
            got.text("id").unwrap_or_default().to_owned()
        };
        parts.insert(key, id);
    }
    Ok(parts)
}

pub async fn place(c: &SetupCaller, id: Option<&str>, name: &str, d: &JsonObject, at: &Placement) -> Result<Made, SetupError> {
    let parts = bases(c, d, at).await?;
    let mut needs = vec![];
    let mut input = object(match id {
        Some(id) => json!({"id": id, "name": name}),
        None => json!({"name": name}),
    });
    input.extend(select(d, PARTS));
    if d.field("knowledgeOnly").is_null() {
        input.shift_remove("knowledgeOnly");
    }
    for (key, kind, tool, detail) in [
        ("calendarIds", "calendar", "calendars.get", "Choose which Calendar this agent books into here."),
        ("workflowIds", "workflow", "workflows.get", "Choose which workflow this agent enrols Contacts in here."),
    ] {
        let mapped: Vec<_> = d.strings(key).map(|id| at.ids.get(&id_key(kind, id)).map_or(id, String::as_str)).collect();
        let mut have = HashSet::new();
        for &id in &mapped {
            if exists(c, tool, id).await {
                have.insert(id);
            }
        }
        let mut here = vec![];
        for id in mapped {
            if have.contains(id) {
                here.push(id);
            } else {
                needs.push(json!({"kind": kind, "name": id, "detail": detail}));
            }
        }
        input.insert(key.into(), json!(here));
    }
    let kb_ids: Vec<_> = d.strings("knowledgeBaseIds").map(|id| parts.get(&format!("kb:{id}")).map_or(id, String::as_str)).collect();
    input.insert("knowledgeBaseIds".into(), json!(kb_ids));
    let enabled = needs.is_empty();
    let id = if let Some(id) = id {
        c.call_value("live-ai-agents.update", Value::Object(input), Some(&format!("update:{id}"))).await?;
        id.to_owned()
    } else {
        if !enabled {
            input.insert("needs".into(), Value::Array(needs));
        }
        let got = c.call_value("live-ai-agents.create", Value::Object(input), Some(&format!("create:{name}"))).await?;
        got.text("id").unwrap_or_default().to_owned()
    };
    place_voice(c, &id, d).await?;
    if d.field("publish") == true && enabled {
        c.call_value("live-ai-agents.publish", json!({"id": id}), Some(&format!("publish:{id}"))).await?;
    }
    Ok(Made { id, enabled, parts, warnings: None })
}
