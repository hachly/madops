// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::error::{Error, ToolError};
use madops_base::js::js_keys;
use madops_base::json::{JsonObject, stringify};
use madops_base::seams::copying::{BindingKind, BindingNeed, CallFailed, Change, Made, Ref, SetupCaller, SetupError, SetupKind, canonical};
use madops_base::shared::js::trim;
use serde_json::Value;

use crate::Kind;
pub use madops_base::json::object_of as object;

pub trait Fields {
    fn field(&self, key: &str) -> &Value;
    fn text(&self, key: &str) -> Option<&str> {
        self.field(key).as_str()
    }
    fn items(&self, key: &str) -> &[Value] {
        self.field(key).as_array().map_or(&[], Vec::as_slice)
    }
    fn strings(&self, key: &str) -> impl Iterator<Item = &str> {
        self.items(key).iter().filter_map(Value::as_str)
    }
}

impl Fields for JsonObject {
    fn field(&self, key: &str) -> &Value {
        self.get(key).unwrap_or(&Value::Null)
    }
}

impl Fields for Value {
    fn field(&self, key: &str) -> &Value {
        &self[key]
    }
}

pub fn fields(value: &Value) -> &JsonObject {
    static EMPTY: LazyLock<JsonObject> = LazyLock::new(JsonObject::new);
    value.as_object().unwrap_or(&EMPTY)
}

pub fn select(from: &JsonObject, keys: &[&str]) -> JsonObject {
    keys.iter().filter_map(|&k| from.get(k).map(|v| (k.to_owned(), v.clone()))).collect()
}

pub fn non_null(from: &JsonObject, keys: &[&str]) -> JsonObject {
    let mut out = select(from, keys);
    out.retain(|_, v| !v.is_null());
    out
}

pub fn holds(v: &Value) -> bool {
    match v {
        Value::Array(list) => !list.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::String(s) => !trim(s).is_empty(),
        _ => false,
    }
}

pub fn differences(current: &JsonObject, wanted: &JsonObject) -> Vec<Change> {
    let mut out = Vec::new();
    for key in js_keys(current).into_iter().chain(js_keys(wanted).into_iter().filter(|k| !current.contains_key(k.as_str()))) {
        let before = current.field(key);
        let after = wanted.field(key);
        if canonical(before) != canonical(after) {
            out.push(Change { path: key.clone(), description: format!("{key} goes back from {} to {}", stringify(before), stringify(after)) });
        }
    }
    out
}

pub fn binding(kind: BindingKind, name: &str) -> BindingNeed {
    BindingNeed { kind, name: name.to_owned() }
}

pub fn reference(kind: &str, id: &str) -> Ref {
    Ref { kind: kind.to_owned(), id: id.to_owned() }
}

pub fn made(id: &str) -> Made {
    Made { id: id.to_owned(), enabled: true, parts: Default::default(), warnings: None }
}

pub async fn goes_live(kind: Kind, c: &SetupCaller, out: &mut Made) -> Result<(), SetupError> {
    let went = kind.switch_on(c, &out.id).await;
    out.enabled = went.is_ok();
    match went {
        Err(SetupError::Failed(failed)) => out.warnings.get_or_insert_default().push(format!("Its new version is not live yet: {}", failed.error.message)),
        Err(error) => return Err(error),
        Ok(()) => {}
    }
    Ok(())
}

pub fn warnings(got: &Value) -> Option<Vec<String>> {
    let warnings: Vec<_> = got.strings("warnings").map(str::to_owned).collect();
    (!warnings.is_empty()).then_some(warnings)
}

pub fn missing(tool: &str, what: &str) -> SetupError {
    CallFailed { tool: tool.to_owned(), error: ToolError::not_found(format!("There is no {what} with that id here.")) }.into()
}

pub fn error(message: String) -> SetupError {
    Error::other(message).into()
}
