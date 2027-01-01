// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::json::JsonObject;
use madops_base::seams::copying::{Change, Made, Placement, SetupCaller, SetupError, canonical};
use serde_json::{Value, json};

use crate::shape::{Fields, fields, made, non_null, select};

pub const OWN_PROBABILITY: &str = "ownProbability";

pub fn export(pipeline: &Value) -> Vec<JsonObject> {
    pipeline
        .items("stages")
        .iter()
        .map(|stage| {
            let mut out = JsonObject::new();
            out.insert("key".into(), stage["id"].clone());
            out.extend(select(fields(stage), &["name", "color"]));
            out.extend(non_null(fields(stage), &["probability"]));
            out.insert("inReports".into(), json!(stage["inReports"] != false));
            if stage["won"] == true {
                out.insert("won".into(), json!(true));
            }
            out
        })
        .collect()
}

fn stages(d: &JsonObject) -> impl Iterator<Item = (usize, &Value, &str)> {
    d.items("stages").iter().enumerate().filter_map(|(i, stage)| Some((i, stage, stage.text("name")?)))
}

pub async fn place(c: &SetupCaller, id: Option<&str>, name: &str, d: &JsonObject, at: &Placement) -> Result<Made, SetupError> {
    let mut ids = HashSet::new();
    let (tool, key, mut input) = if let Some(id) = id {
        let current = c.call_value("pipelines.get", json!({"id": id}), Some(&format!("get:{id}"))).await?;
        ids.extend(current.items("stages").iter().filter_map(|stage| stage.text("id").map(str::to_owned)));
        ("pipelines.update", format!("update:{id}"), json!({"id": id, "name": name}))
    } else {
        ("pipelines.create", format!("create:{name}"), json!({"name": name}))
    };
    let mut keys = vec![];
    let mut items = vec![];
    for (i, s, name) in stages(d) {
        let key = s.text("key").map(str::to_owned).unwrap_or_else(|| format!("stage-{}", i + 1));
        let mut stage = json!({});
        if let Some(kept) = at.parts.get(&key).or(Some(&key)).filter(|id| ids.contains(*id)) {
            stage["id"] = json!(kept);
        }
        stage["name"] = json!(name);
        if matches!(s.get("color"), Some(Value::Null | Value::String(_))) {
            stage["color"] = s["color"].clone();
        }
        if s["probability"].is_number() {
            stage["probability"] = s["probability"].clone();
        }
        if s["inReports"].is_boolean() {
            stage["inReports"] = s["inReports"].clone();
        }
        stage["won"] = json!(s["won"] == true);
        keys.push((key, name));
        items.push(stage);
    }
    input["stages"] = Value::Array(items);
    let result = c.call_value(tool, input, Some(&key)).await?;
    let mut out = made(result.text("id").unwrap_or_default());
    if d.field(OWN_PROBABILITY) == true && result[OWN_PROBABILITY] != true {
        c.call_value("pipelines.update", json!({"id": out.id, (OWN_PROBABILITY): true}), Some(&format!("probability:{}", out.id))).await?;
    }
    let saved = result.items("stages");
    let mut by_name = HashMap::new();
    for stage in saved {
        if let Some(name) = stage.text("name") {
            by_name.entry(name).or_insert(stage);
        }
    }
    for (i, (key, name)) in keys.into_iter().enumerate() {
        if let Some(id) = by_name.get(name).copied().or_else(|| saved.get(i)).and_then(|s| s.text("id")) {
            out.parts.insert(key, id.to_owned());
        }
    }
    Ok(out)
}

pub fn differences(current: &JsonObject, wanted: &JsonObject) -> Vec<Change> {
    let now: Vec<_> = stages(current).map(|(_, _, n)| n).collect();
    let want: madops_base::indexmap::IndexSet<_> = stages(wanted).map(|(_, _, n)| n).collect();
    let mut out = vec![];
    for name in &now {
        if !want.contains(*name) {
            out.push(Change { path: "stages".into(), description: format!("The stage '{name}' is removed.") });
        }
    }
    for name in want {
        if !now.contains(&name) {
            out.push(Change { path: "stages".into(), description: format!("The stage '{name}' comes back.") });
        }
    }
    if out.is_empty() && canonical(current.field("stages")) != canonical(wanted.field("stages")) {
        out.push(Change { path: "stages".into(), description: "The stages go back to the shared order and names.".into() });
    }
    out
}
