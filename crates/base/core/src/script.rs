// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::FieldProblem;
use crate::json::JsonObject;
use crate::tool::BoxFuture;

#[derive(Clone, Debug, PartialEq)]
pub enum ScriptCallAnswer {
    Ok(Value),
    Failed { code: String, message: String, fields: Option<Vec<FieldProblem>> },
    Stop,
}

pub type Stopped = tokio::sync::watch::Receiver<bool>;

pub type ScriptCall = Arc<dyn Fn(String, Value, Stopped) -> BoxFuture<ScriptCallAnswer> + Send + Sync>;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptLimits {
    pub time_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heap_mb: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_bytes: Option<i64>,
}

#[derive(Clone)]
pub struct ScriptRun {
    pub tenant: String,
    pub source: String,
    pub inputs: JsonObject,
    pub shared: Option<Arc<BTreeMap<String, Vec<u8>>>>,
    pub call: ScriptCall,
    pub limits: ScriptLimits,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptLimit {
    Time,
    Memory,
    Output,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptRunResult {
    pub ok: bool,
    pub outputs: Option<JsonObject>,
    pub error: Option<String>,
    pub limit: Option<ScriptLimit>,
    pub printed: Vec<String>,
    pub cpu_ms: f64,
    pub wall_ms: f64,
    pub metered_ms: f64,
}

#[async_trait]
pub trait ScriptRunner: Send + Sync {
    async fn run(&self, run: ScriptRun) -> ScriptRunResult;
}
