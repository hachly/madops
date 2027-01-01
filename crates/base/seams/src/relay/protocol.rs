// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use madops_base_core::error::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const RELAY_CALL_PATH: &str = "/v1/call";
pub const RELAY_KEY_HEADER: &str = "relay-key";

pub type MethodRule<T> = Arc<dyn Fn(&str, &[Value]) -> T + Send + Sync>;
pub type OpenRule = Arc<dyn Fn(&str, &RelayAnswer) -> bool + Send + Sync>;
pub type PutRule = Arc<dyn Fn(&str, &[Value], &dyn Fn(&str) -> String) -> Vec<Value> + Send + Sync>;

#[derive(Clone)]
pub enum NetworkOf {
    One(String),
    Many(Vec<String>),
    By(MethodRule<Vec<String>>),
}

#[derive(Clone)]
pub struct SeamHandles {
    pub network: NetworkOf,
    pub of: MethodRule<Vec<String>>,
    pub free: Option<Vec<String>>,
    pub account: Option<MethodRule<Option<String>>>,
    pub put: Option<PutRule>,
}

#[derive(Clone, Default)]
pub struct SeamRules {
    pub open: Option<OpenRule>,
    pub identity: Option<MethodRule<Value>>,
    pub handles: Option<SeamHandles>,
}

#[derive(Clone)]
pub struct Seam {
    pub name: String,
    pub methods: Vec<String>,
    pub open: Option<OpenRule>,
    pub identity: Option<MethodRule<Value>>,
    pub handles: Option<SeamHandles>,
    pub limit: Option<Duration>,
}

impl Seam {
    pub fn answers_within(mut self, limit: Duration) -> Self {
        self.limit = Some(limit);
        self
    }

    pub fn has(&self, method: &str) -> bool {
        self.methods.iter().any(|m| m == method)
    }
}

pub fn define_seam(name: &str, methods: &[&str], rules: SeamRules) -> Seam {
    Seam { name: name.to_owned(), methods: methods.iter().map(|m| (*m).to_owned()).collect(), open: rules.open, identity: rules.identity, handles: rules.handles, limit: None }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayCall {
    pub seam: String,
    pub method: String,
    pub args: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_account_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelayCost {
    pub micros: f64,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayFailure {
    pub name: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RelayAnswer {
    Ok { value: Value, cost: Option<RelayCost> },
    Failed(RelayFailure),
}

#[derive(Clone, Debug, PartialEq)]
pub enum RelayError {
    Refusal { status: u16, reason: String, code: Option<String> },
    Uncertain { message: String, before: bool },
    Failed(RelayFailure),
    Other(String),
}

impl RelayError {
    pub fn refusal(status: u16, reason: impl Into<String>, code: Option<String>) -> Self {
        Self::Refusal { status, reason: reason.into(), code }
    }

    pub fn uncertain(message: impl Into<String>, before: bool) -> Self {
        Self::Uncertain { message: message.into(), before }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Refusal { reason, .. } => reason,
            Self::Uncertain { message, .. } | Self::Other(message) => message,
            Self::Failed(failure) => &failure.message,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Refusal { .. } => "RelayRefusal",
            Self::Uncertain { .. } => "RelayUncertain",
            Self::Failed(failure) => &failure.name,
            Self::Other(_) => "Error",
        }
    }

    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Refusal { code, .. } => code.as_deref(),
            Self::Failed(failure) => failure.code.as_deref(),
            _ => None,
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Refusal { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub fn is_refusal(&self) -> bool {
        matches!(self, Self::Refusal { .. })
    }

    pub fn is_uncertain(&self) -> bool {
        matches!(self, Self::Uncertain { .. })
    }
}

impl std::fmt::Display for RelayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for RelayError {}

impl From<RelayError> for Error {
    fn from(error: RelayError) -> Self {
        Error::other(error.message().to_owned())
    }
}

pub fn refusal_passes(error: &RelayError) -> bool {
    match error {
        RelayError::Refusal { status, code, .. } => *status == 402 || *status == 401 || *status == 429 || (*status == 403 && matches!(code.as_deref(), Some("limit" | "suspended"))),
        _ => false,
    }
}

pub fn refusal_stands(error: &RelayError) -> bool {
    error.is_refusal() && !refusal_passes(error)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayKey {
    pub id: String,
    pub secret: String,
}

pub fn sign_relay(key: &RelayKey, id: &str, now_ms: i64, body: &str) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = madops_base_kit::sign_delivery(&key.secret, id, now_ms.div_euclid(1000), body).into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    headers.push((RELAY_KEY_HEADER.to_owned(), key.id.clone()));
    headers.push(("content-type".to_owned(), "application/json".to_owned()));
    headers
}
