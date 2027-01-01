// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use madops_base_core::db::Db;
use madops_base_core::error::Error;
use madops_base_core::js::js_keys;
use madops_base_core::json::same_value;
use regex::Regex;
use serde_json::{Map, Value};

use crate::fields::FieldDef;
use crate::hooks::{SaidChanges, hooks_of};
use crate::kinds::logged_seen;
use crate::util::Place;

fn skipped(key: &str) -> bool {
    key.ends_with("At") || matches!(key, "id" | "version" | "fields" | "sharedState")
}

pub fn changed_keys(before: &Value, after: &Value, defs: &[FieldDef]) -> Vec<String> {
    let empty = Map::new();
    let (was, now) = (before.as_object().unwrap_or(&empty), after.as_object().unwrap_or(&empty));
    let mut keys: Vec<String> = Vec::new();
    if now.get("sharedState") != Some(&Value::Bool(true)) {
        for key in js_keys(now) {
            let value = &now[key.as_str()];
            if !skipped(key) && !value.is_object() && !value.is_array() && !same_value(was.get(key).unwrap_or(&Value::Null), value) {
                keys.push(key.clone());
            }
        }
    }
    let key_of: HashMap<&str, &str> = defs.iter().map(|d| (d.id.as_str(), d.key.as_str())).collect();
    let was = was.get("fields").and_then(Value::as_object).unwrap_or(&empty);
    let now = now.get("fields").and_then(Value::as_object).unwrap_or(&empty);
    for id in js_keys(was).into_iter().chain(js_keys(now).into_iter().filter(|id| !was.contains_key(id.as_str()))) {
        if !same_value(was.get(id).unwrap_or(&Value::Null), now.get(id).unwrap_or(&Value::Null)) {
            keys.push(key_of.get(id.as_str()).map_or_else(|| id.clone(), |key| (*key).to_owned()));
        }
    }
    keys
}

static ENDING: LazyLock<Regex> = LazyLock::new(|| Regex::new("(FileId|Id|At)$").expect("a fixed pattern"));
static HUMP: LazyLock<Regex> = LazyLock::new(|| Regex::new("([a-z0-9])([A-Z])").expect("a fixed pattern"));

pub fn field_label(defs: &[FieldDef], key: &str) -> String {
    if let Some(def) = defs.iter().find(|d| d.key == key || d.id == key) {
        return def.name.clone();
    }
    if key == "companyName" {
        return "Company".to_owned();
    }
    let words = HUMP.replace_all(&ENDING.replace(key, ""), "$1 $2").to_lowercase();
    if words.is_empty() { key.to_owned() } else { capital(&words) }
}

fn capital(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map_or_else(String::new, |first| format!("{}{}", first.to_uppercase(), chars.as_str()))
}

#[derive(Clone, Copy)]
pub struct Logged<'a> {
    pub kind: &'a str,
    pub before: &'a Value,
    pub after: &'a Value,
}

pub async fn say_changes(db: &Db, place: &Place, line: Logged<'_>, defs: &[FieldDef], hidden: &BTreeSet<String>) -> Result<Vec<String>, Error> {
    let own = match hooks_of(line.kind).and_then(|h| h.said_changes.clone()) {
        Some(say) => say(db.clone(), place.clone(), line.before.clone(), line.after.clone(), hidden.clone()).await?,
        None => SaidChanges::default(),
    };
    let keys = changed_keys(line.before, line.after, defs);
    let snapshot: Map<String, Value> = keys.iter().map(|key| (key.clone(), Value::Bool(true))).collect();
    let shown = logged_seen(Some(line.kind), &Value::Object(snapshot), hidden, &BTreeSet::new());
    let plain = keys.iter().filter(|key| !own.told.contains(&key.as_str()) && !hidden.contains(*key) && shown.get(key.as_str()).is_some());
    Ok(own.words.iter().map(|words| capital(words)).chain(plain.map(|key| format!("{} changed", field_label(defs, key)))).collect())
}
