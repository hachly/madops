// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::harness::{HarnessBridge, bridged};
use serde::Serialize;

use super::send::{LookupOptions, LookupResult, SendOptions, SendProvider, SendRequest, SendResult};

pub const BRIDGED_SEND_PATH: &str = "fakes/engine/send";
pub const BRIDGED_LOOKUP_PATH: &str = "fakes/engine/lookup";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SendDeclared {
    pub timeout_ms: Option<i64>,
    pub retry_without_receipt: Option<bool>,
}

struct BridgedSend {
    bridge: Arc<dyn HarnessBridge>,
    send_path: String,
    lookup_path: String,
    declared: SendDeclared,
}

pub fn bridged_send_provider(bridge: Arc<dyn HarnessBridge>, channel: &str, declared: SendDeclared) -> Arc<dyn SendProvider> {
    Arc::new(BridgedSend { bridge, send_path: format!("{BRIDGED_SEND_PATH}/{channel}"), lookup_path: format!("{BRIDGED_LOOKUP_PATH}/{channel}"), declared })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SendArgs<'a> {
    request: &'a SendRequest,
    timeout_ms: i64,
    may_write: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LookupArgs<'a> {
    #[serde(rename = "ref")]
    reference: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<&'a LookupOptions>,
}

#[async_trait]
impl SendProvider for BridgedSend {
    fn retry_without_receipt(&self) -> Option<bool> {
        self.declared.retry_without_receipt
    }

    fn timeout_ms(&self) -> Option<i64> {
        self.declared.timeout_ms
    }

    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        bridged(self.bridge.as_ref(), &self.send_path, &SendArgs { request, timeout_ms: options.timeout_ms, may_write: (options.may_write)() }).await
    }

    async fn lookup(&self, reference: &str, options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        bridged(self.bridge.as_ref(), &self.lookup_path, &LookupArgs { reference, options }).await
    }
}
