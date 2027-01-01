// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};

use madops_base::json::JsonObject;
use madops_base::seams::copying::{Made, Placement, SetupCaller, SetupError, id_key};
use serde_json::{Value, json};

use crate::shape::{Fields, fields, non_null, object, select};

const PARTS: &[&str] = &[
    "greeting",
    "instructions",
    "model",
    "tools",
    "calendarIds",
    "workflowIds",
    "textActions",
    "settableFields",
    "afterCall",
    "settableTags",
    "visibleFields",
    "choices",
    "workingHours",
    "outsideHours",
    "mode",
    "followUps",
    "knowledgeBaseIds",
    "knowledgeOnly",
    "backAfterMinutes",
];

const VOICE: &[&str] = &[
    "on",
    "voiceId",
    "languages",
    "otherLanguages",
    "interruptions",
    "silence",
    "silenceOff",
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
    "thinking",
    "recordingNotice",
    "callOpening",
    "talker",
    "talkerVoiceId",
    "roomFirst",
    "callsAnyTime",
];

pub async fn export(c: &SetupCaller, agent: &Value) -> Result<JsonObject, SetupError> {
    let mut definition: JsonObject = PARTS.iter().map(|&part| (part.to_owned(), agent[part].clone())).collect();
    definition.extend(non_null(fields(agent), &["thinking"]));
    definition.insert("voice".into(), agent["voice"].clone());
    let (handoff, flow) = (&agent["handoff"], &agent["instructions"]["flow"]);
    let set_up = handoff["userId"].is_string() || handoff["ticket"].is_object() || !handoff.items("agentIds").is_empty();
    let by_steps = || flow["off"] != true && flow.items("steps").iter().any(|step| step["kind"] == "handoff");
    let on = handoff["on"].as_bool().or_else(|| set_up.then_some(true)).or_else(|| agent.strings("tools").any(|tool| tool == "live-ai-agents.handoff").then(by_steps));
    if let Some(on) = on {
        definition.insert("handoff".into(), json!({"on": on}));
    }
    let mut bases = vec![];
    for id in agent.strings("knowledgeBaseIds") {
        bases.push(c.call_value("knowledge-bases.export", json!({"id": id}), Some(&format!("kb:{id}"))).await?);
    }
    definition.insert("knowledgeBases".into(), Value::Array(bases));
    definition.insert("publish".into(), json!(agent.get("liveVersion") != Some(&Value::Null)));
    Ok(definition)
}

pub fn carried(d: &mut JsonObject) {
    if let Some(Value::Object(voice)) = d.get_mut("voice") {
        *voice = select(voice, VOICE);
    }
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
    for key in ["callsAnyTime", "silenceOff"] {
        input.insert(key.into(), json!(voice.field(key) == true));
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

pub async fn place(c: &SetupCaller, id: Option<&str>, name: &str, d: &JsonObject, at: &Placement, more: &JsonObject) -> Result<Made, SetupError> {
    let parts = bases(c, d, at).await?;
    let mut needs = more.items("needs").to_vec();
    let mut ask = |kind: &str, place: &str, detail: &str| {
        if !needs.iter().any(|need| need["name"] == place) {
            needs.push(json!({"kind": kind, "name": place, "detail": detail}));
        }
    };
    let mut input = object(match id {
        Some(id) => json!({"id": id, "name": name}),
        None => json!({"name": name}),
    });
    input.extend(select(d, PARTS));
    input.extend(non_null(d, &["thinking", "handoff"]));
    for key in ["knowledgeOnly", "backAfterMinutes"] {
        if d.field(key).is_null() {
            input.shift_remove(key);
        }
    }
    for (key, kind, tool, detail) in [
        ("calendarIds", "calendar", "calendars.get", "Choose the Calendars this agent books into here."),
        ("workflowIds", "workflow", "workflows.get", "Choose the workflows this agent enrols Contacts in here."),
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
                ask(kind, key, detail);
            }
        }
        input.insert(key.into(), json!(here));
    }
    if let Some(id) = d.field("afterCall")["workflowId"].as_str() {
        let here = at.ids.get(&id_key("workflow", id)).map_or(id, String::as_str);
        let there = exists(c, "workflows.get", here).await;
        if !there {
            ask("workflow", "afterCall.workflowId", "Choose which workflow this agent starts after a call here.");
        }
        input["afterCall"]["workflowId"] = json!(there.then_some(here));
    }
    input.entry("afterCall").or_insert(Value::Null);
    let kb_ids: Vec<_> = d.strings("knowledgeBaseIds").map(|id| parts.get(&format!("kb:{id}")).map_or(id, String::as_str)).collect();
    input.insert("knowledgeBaseIds".into(), json!(kb_ids));
    let enabled = needs.is_empty();
    input.insert("needs".into(), Value::Array(needs));
    let id = if let Some(id) = id {
        c.call_value("live-ai-agents.update", Value::Object(input), Some(&format!("update:{id}"))).await?;
        id.to_owned()
    } else {
        let got = c.call_value("live-ai-agents.create", Value::Object(input), Some(&format!("create:{name}"))).await?;
        got.text("id").unwrap_or_default().to_owned()
    };
    place_voice(c, &id, d).await?;
    if d.field("publish") == true && enabled && at.live != Some(false) {
        c.call_value("live-ai-agents.publish", json!({"id": id}), Some(&format!("publish:{id}"))).await?;
    }
    Ok(Made { id, enabled, parts, warnings: None })
}
