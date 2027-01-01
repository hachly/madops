// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};

use crate::networks::Unreached;

const CONNECT_LIMIT: Duration = Duration::from_secs(5);
const ANSWER_LIMIT: Duration = Duration::from_secs(120);
pub const LONG_ANSWER_LIMIT: Duration = Duration::from_secs(12 * 60);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_base64: Option<String>,
    #[serde(skip)]
    pub limit: Option<Duration>,
}

impl FetchRequest {
    pub fn new(method: &str, url: impl Into<String>, headers: Vec<(String, String)>, body: Option<&[u8]>) -> Self {
        Self { method: method.to_owned(), url: url.into(), headers, body_base64: body.map(|b| STANDARD.encode(b)), limit: None }
    }

    pub fn body(&self) -> Vec<u8> {
        self.body_base64.as_deref().map(madops_base_core::js::node_base64).unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchResponse {
    pub status: u16,
    pub body: String,
}

#[async_trait]
pub trait RelayFetch: Send + Sync {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, Unreached>;
}

pub fn relay_fetch(seams: &Seams) -> Result<Arc<dyn RelayFetch>, Error> {
    seams.find::<dyn RelayFetch>().ok_or_else(|| Error::other("No relay fetch is registered: the relay crate provides it"))
}

pub struct ReqwestFetch {
    client: reqwest::Client,
}

pub fn reqwest_fetch() -> Arc<dyn RelayFetch> {
    Arc::new(ReqwestFetch { client: reqwest::Client::builder().connect_timeout(CONNECT_LIMIT).redirect(reqwest::redirect::Policy::limited(20)).build().unwrap_or_default() })
}

#[async_trait]
impl RelayFetch for ReqwestFetch {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, Unreached> {
        let method = reqwest::Method::from_bytes(request.method.as_bytes()).map_err(|e| Unreached::new(e.to_string(), true))?;
        madops_base_core::outside::leave().await;
        let mut asked = self.client.request(method, &request.url).timeout(request.limit.unwrap_or(ANSWER_LIMIT));
        for (name, value) in &request.headers {
            asked = asked.header(name, value);
        }
        if request.body_base64.is_some() {
            asked = asked.body(request.body());
        }
        let response = asked.send().await.map_err(|e| Unreached::new(e.to_string(), e.is_connect()))?;
        let status = response.status().as_u16();
        let body = response.text().await.map_err(|e| Unreached::new(e.to_string(), false))?;
        Ok(FetchResponse { status, body })
    }
}

#[cfg(feature = "harness")]
pub const BRIDGED_FETCH_PATH: &str = "fakes/relay/fetch";

#[cfg(feature = "harness")]
pub fn unanswered(error: impl std::fmt::Display) -> Unreached {
    let message = error.to_string();
    let before = crate::code_runtime::NetworkIssue::new("Error", message.as_str()).never_sent();
    Unreached::new(message, before)
}

#[cfg(feature = "harness")]
pub struct BridgedFetch {
    bridge: Arc<dyn madops_base_core::harness::HarnessBridge>,
}

#[cfg(feature = "harness")]
pub fn bridged_fetch(bridge: Arc<dyn madops_base_core::harness::HarnessBridge>) -> Arc<dyn RelayFetch> {
    Arc::new(BridgedFetch { bridge })
}

#[cfg(feature = "harness")]
#[async_trait]
impl RelayFetch for BridgedFetch {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, Unreached> {
        madops_base_core::harness::bridged(self.bridge.as_ref(), BRIDGED_FETCH_PATH, &request).await.map_err(unanswered)
    }
}
