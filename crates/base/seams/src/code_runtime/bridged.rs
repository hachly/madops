// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base_core::{error::Error, harness::HarnessBridge};
use serde::Deserialize;
use serde_json::json;

use super::{Network, NetworkIssue, NetworkRequest, NetworkResponse, ReachError, ReachFailure};
use crate::networks::bridge::{Thrown, call};

pub struct BridgedNetwork(pub Arc<dyn HarnessBridge>);

fn failure(thrown: Thrown) -> ReachFailure {
    let mut issue = NetworkIssue::new(if thrown.is("Refused") { "Refused".to_owned() } else { thrown.name }, thrown.message);
    issue.code = thrown.fields.get("code").and_then(|code| code.as_str()).map(str::to_owned);
    issue.cause = thrown.fields.get("cause").and_then(|cause| serde_json::from_value(cause.clone()).ok());
    issue.into()
}

fn invalid(error: impl std::fmt::Display) -> ReachFailure {
    ReachError::Failed(Error::other(error.to_string())).into()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    status: u16,
    status_text: String,
    headers: Vec<(String, String)>,
    body: String,
}

#[async_trait]
impl Network for BridgedNetwork {
    async fn lookup(&self, host: &str) -> Result<Vec<String>, ReachError> {
        self.lookup_detailed(host).await.map_err(Into::into)
    }

    async fn send(&self, address: &str, request: NetworkRequest) -> Result<NetworkResponse, ReachError> {
        self.send_detailed(address, request).await.map_err(Into::into)
    }

    async fn lookup_detailed(&self, host: &str) -> Result<Vec<String>, ReachFailure> {
        let ips = call(self.0.as_ref(), "fakes/http/lookup", vec![json!(host)]).await.map_err(failure)?;
        serde_json::from_value(ips).map_err(invalid)
    }

    async fn send_detailed(&self, address: &str, request: NetworkRequest) -> Result<NetworkResponse, ReachFailure> {
        let sent = json!({
            "url": request.url,
            "method": request.method,
            "headers": request.headers,
            "body": request.body.map(|bytes| STANDARD.encode(bytes)),
        });
        let reply = call(self.0.as_ref(), "fakes/http/send", vec![json!(address), sent]).await.map_err(failure)?;
        let answer: Answer = serde_json::from_value(reply).map_err(invalid)?;
        let body = STANDARD.decode(answer.body).map_err(invalid)?;
        Ok(NetworkResponse::from_bytes(answer.status, answer.status_text, answer.headers, body))
    }
}
