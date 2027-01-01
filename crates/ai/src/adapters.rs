// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub(crate) mod direct;
pub(crate) mod google;
mod media;
mod prompt;
mod reply;
mod schema;
mod search;

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::js::js_keys;
use madops_base::json::stringify;
use madops_base::seams::declared::platform::{RelayProvider, relay_link};
use madops_base::seams::relay::{LONG_ANSWER_LIMIT, RelayError, Seam, SeamOptions, SeamRules, define_seam, relay_connector_of, relay_seam};
use serde_json::{Map, Value, json};

pub(crate) use prompt::{is_audio, reads};

use crate::ports::{MODEL_FAILURES, ModelError, ModelPort, ModelReply, ModelRequest, PortError, PortInfo};

pub static MODEL_SEAM: LazyLock<Seam> = LazyLock::new(|| define_seam("ai.model", &["generate"], SeamRules::default()).answers_within(LONG_ANSWER_LIMIT));

const NO_MODEL: &str = "No AI model is set up on this server (MADOS_RELAY_URL or VERTEX_PROJECT).";
const NO_CUSTOMER_KEY: &str = "Our own provider takes no customer key.";

pub struct RelayModel {
    platform: Platform,
}

impl RelayModel {
    pub fn new(platform: Platform) -> Self {
        Self { platform }
    }
}

#[async_trait]
impl ModelPort for RelayModel {
    async fn info(&self) -> Result<PortInfo, Error> {
        Ok(PortInfo { provider: "vertex".into(), regions: vec!["global".into()] })
    }

    async fn generate(&self, request: ModelRequest) -> Result<ModelReply, PortError> {
        let connector = relay_connector_of(&self.platform.seams)?;
        let options = SeamOptions {
            key: Some(Arc::new(|_method: &str, args: &[Value]| {
                let text = |name: &str| args.first().and_then(|r| r.get(name)).and_then(Value::as_str).unwrap_or_default().to_owned();
                Some(format!("ai.model:{}:{}", text("requestId"), text("region")))
            })),
            sub_account: Some(Arc::new(|_method: &str, args: &[Value]| args.first().and_then(|r| r.get("subAccountId")).and_then(Value::as_str).map(str::to_owned))),
        };
        let sent = serde_json::to_value(&request).map_err(|e| PortError::Other(Error::other(e.to_string())))?;
        relay_seam(&connector, &MODEL_SEAM, options).call("generate", vec![sent]).await.map(ModelReply).map_err(|error| match error {
            RelayError::Failed(failure) => {
                let code = failure.code.as_deref().filter(|c| MODEL_FAILURES.contains(c)).unwrap_or("rejected");
                PortError::Model(ModelError::new(code, failure.message))
            }
            RelayError::Uncertain { message, .. } => PortError::Model(ModelError::new("timeout", message)),
            RelayError::Refusal { reason, .. } => PortError::Model(ModelError::ours("rejected", reason)),
            RelayError::Other(message) => PortError::Other(Error::other(message)),
        })
    }

    async fn check_key(&self, _api_key: &str) -> Result<Option<String>, Error> {
        Ok(Some(NO_CUSTOMER_KEY.to_owned()))
    }
}

pub struct EitherModel {
    platform: Platform,
    relayed: Arc<dyn ModelPort>,
    own: Arc<dyn ModelPort>,
}

impl EitherModel {
    pub fn new(platform: Platform, relayed: Arc<dyn ModelPort>, own: Arc<dyn ModelPort>) -> Self {
        Self { platform, relayed, own }
    }

    fn now(&self) -> &Arc<dyn ModelPort> {
        if relay_link(&self.platform.seams).is_some_and(|link| link.uses(RelayProvider::Ai)) { &self.relayed } else { &self.own }
    }
}

#[async_trait]
impl ModelPort for EitherModel {
    async fn info(&self) -> Result<PortInfo, Error> {
        self.now().info().await
    }

    async fn generate(&self, request: ModelRequest) -> Result<ModelReply, PortError> {
        self.now().generate(request).await
    }

    async fn check_key(&self, api_key: &str) -> Result<Option<String>, Error> {
        self.now().check_key(api_key).await
    }
}

pub struct NoModel;

#[async_trait]
impl ModelPort for NoModel {
    async fn info(&self) -> Result<PortInfo, Error> {
        Err(Error::other(NO_MODEL))
    }

    async fn generate(&self, _request: ModelRequest) -> Result<ModelReply, PortError> {
        Err(PortError::Other(Error::other(NO_MODEL)))
    }

    async fn check_key(&self, _api_key: &str) -> Result<Option<String>, Error> {
        Err(Error::other(NO_MODEL))
    }
}

const SELF_DEPTH: i64 = 2;

pub fn for_models(schema: &Value) -> Value {
    let defs = schema.get("$defs").and_then(Value::as_object).cloned().unwrap_or_default();
    shaped(schema, 0, &defs)
}

fn shaped(part: &Value, followed: i64, defs: &Map<String, Value>) -> Value {
    if let Value::Array(list) = part {
        return Value::Array(list.iter().map(|p| shaped(p, followed, defs)).collect());
    }
    let Value::Object(part) = part else { return part.clone() };
    if let Some(named) = part.get("$ref").and_then(Value::as_str).and_then(|r| r.strip_prefix("#/$defs/")).filter(|n| !n.is_empty()) {
        return match defs.get(named) {
            Some(target) if followed < SELF_DEPTH => shaped(target, followed + 1, defs),
            _ => json!({ "type": "object", "description": "The same shape again, nested." }),
        };
    }
    let only_empty = part.get("enum").and_then(Value::as_array).is_some_and(|e| e.len() == 1 && e[0] == "");
    if part.get("const").is_some_and(|c| c == "") || only_empty {
        let mut rest = Map::new();
        for key in js_keys(part) {
            if key != "const" && key != "enum" {
                rest.insert(key.clone(), part[key.as_str()].clone());
            }
        }
        rest.insert("type".into(), json!("string"));
        rest.insert("maxLength".into(), json!(0));
        return Value::Object(rest);
    }
    let mut out = Map::new();
    for key in js_keys(part) {
        if key == "$defs" {
            continue;
        }
        let value = &part[key.as_str()];
        let name = if key == "oneOf" && !part.contains_key("anyOf") { "anyOf".to_owned() } else { key.clone() };
        let next = match value {
            Value::Array(list) if key == "enum" => Value::Array(list.iter().filter(|v| *v != "").cloned().collect()),
            _ => shaped(value, followed, defs),
        };
        out.insert(name, next);
    }
    let Some(Value::Array(places)) = out.get("prefixItems").cloned() else { return Value::Object(out) };
    if out.get("items").is_some_and(|i| *i != Value::Bool(false)) {
        return Value::Object(out);
    }
    let mut shapes: Vec<(String, Value)> = Vec::new();
    for place in &places {
        let key = stringify(place);
        match shapes.iter_mut().find(|(k, _)| *k == key) {
            Some(found) => found.1 = place.clone(),
            None => shapes.push((key, place.clone())),
        }
    }
    let mut fixed = Map::new();
    for key in js_keys(&out) {
        if key != "prefixItems" && key != "items" {
            fixed.insert(key.clone(), out[key.as_str()].clone());
        }
    }
    let said = fixed.get("description").and_then(Value::as_str).map(|d| format!("{d} ")).unwrap_or_default();
    let count = places.len();
    fixed.insert("description".into(), json!(format!("{said}Exactly {count} {}.", if count == 1 { "value" } else { "values, in order" })));
    fixed.insert(
        "items".into(),
        match shapes.len() {
            0 => json!({}),
            1 => shapes[0].1.clone(),
            _ => json!({ "anyOf": shapes.into_iter().map(|(_, v)| v).collect::<Vec<_>>() }),
        },
    );
    let min = fixed.get("minItems").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!(count));
    let max = fixed.get("maxItems").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!(count));
    fixed.insert("minItems".into(), min);
    fixed.insert("maxItems".into(), max);
    Value::Object(fixed)
}
