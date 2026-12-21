// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures::stream::FuturesUnordered;
use madops_base::front::code_mode::CALLS;
use madops_base::js::node_base64;
use madops_base::json::stringify;
use madops_base::seams::code_runtime::{
    CallTool, CallToolError, CodeLimits, FetchRequest, Reach, ReachError, ToolFailure, reach_out,
};
use madops_base::shared::js::len16;
use madops_base::tool::BoxFuture;
use madops_base::z::value_string;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::ChildStdin;
use tokio::sync::{Mutex as AsyncMutex, Semaphore, watch};

use crate::report::{Mask, Refusals};

pub type Input = Arc<AsyncMutex<ChildStdin>>;
pub type Calls = FuturesUnordered<BoxFuture<bool>>;

async fn reply(stdin: &Input, message: Value) {
    let mut text = stringify(&message);
    text.push('\n');
    let _ = stdin.lock().await.write_all(text.as_bytes()).await;
}

pub struct Tools {
    pub pending: Vec<Value>,
    pub calls: Calls,
    pub count: usize,
    pub script: bool,
    pub call_tool: CallTool,
}

impl Tools {
    pub fn dispatch(&mut self, stdin: &Input, mask: &Mask, stopped: &watch::Sender<bool>) {
        self.count += self.pending.len();
        let signal = if self.script && self.count > CALLS {
            watch::channel(true).1
        } else {
            stopped.subscribe()
        };
        for mut message in self.pending.drain(..) {
            let id = message["id"].take();
            let name = message
                .get("tool")
                .map(value_string)
                .unwrap_or_else(|| "undefined".into());
            let input = message
                .get_mut("input")
                .map(Value::take)
                .unwrap_or_default();
            let call = mask
                .input(input)
                .map(|value| (self.call_tool)(name, value, signal.clone()));
            let stdin = stdin.clone();
            self.calls.push(Box::pin(async move {
                let result = match call {
                    Ok(call) => call.await,
                    Err(e) => Err(ToolFailure::new("internal", e.to_string()).into()),
                };
                let failure = match result {
                    Ok(value) => {
                        reply(&stdin, json!({ "id": id, "ok": true, "value": value })).await;
                        return false;
                    }
                    Err(CallToolError::StopRun) => return true,
                    Err(CallToolError::Failure(failure)) => failure,
                    Err(CallToolError::Failed(e)) => ToolFailure::new("internal", e.to_string()),
                };
                let mut error = json!({ "code": failure.code, "message": failure.message });
                if let Some(fields) = failure.fields {
                    error["fields"] = json!(fields);
                }
                reply(&stdin, json!({ "id": id, "ok": false, "error": error })).await;
                false
            }));
        }
    }
}

pub struct Fetches {
    reach: Reach,
    limits: CodeLimits,
    mask: Arc<Mask>,
    refused: Mutex<Refusals>,
    places: Semaphore,
}

impl Fetches {
    pub fn new(reach: Reach, limits: CodeLimits, mask: Arc<Mask>) -> Self {
        Self {
            reach,
            limits,
            mask,
            refused: Mutex::default(),
            places: Semaphore::new(limits.fetches_at_once as usize),
        }
    }

    pub fn refusals(&self) -> Refusals {
        std::mem::take(&mut *self.refused.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn refuse(&self, request: &Value, reason: &str) {
        self.refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record(request, reason, &self.mask);
    }

    pub fn check(&self, request: &Value, held: u64) -> Option<String> {
        let l = self.limits;
        let message = if held >= l.fetches_at_once + l.fetches_waiting {
            format!(
                "Refused: this code has {held} requests going out or waiting already; await some before sending more."
            )
        } else if request["body"]
            .as_str()
            .is_some_and(|s| (len16(s) as f64 * 3.0) / 4.0 > l.request_bytes as f64)
        {
            format!(
                "Refused: a request body is at most {} KB.",
                (l.request_bytes as f64 / 1024.0).round()
            )
        } else {
            return None;
        };
        self.refuse(request, &message);
        Some(message)
    }

    pub async fn answer(&self, stdin: &Input, request: Value, refusal: Option<String>) -> bool {
        let id = &request["id"];
        if let Some(message) = refusal {
            reply(
                stdin,
                json!({ "id": id, "ok": false, "error": { "message": message } }),
            )
            .await;
            return false;
        }
        let Ok(_slot) = self.places.acquire().await else {
            return true;
        };
        let url = request["url"].as_str();
        let headers = request["headers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|pair| (value_string(&pair[0]), value_string(&pair[1])))
            .collect();
        let sent = FetchRequest {
            url: url.unwrap_or_default().to_owned(),
            method: request["method"].as_str().unwrap_or("GET").to_owned(),
            headers,
            body: request["body"].as_str().map(node_base64),
        };
        let message = match reach_out(&self.reach, sent).await {
            Ok(answer) => json!({ "id": id, "ok": true, "value": {
                "status": answer.status, "statusText": answer.status_text,
                "headers": answer.headers, "body": STANDARD.encode(answer.body)
            }}),
            Err(error) => {
                let message = match error {
                    ReachError::Refused(e) => {
                        self.refuse(&request, &e.message);
                        e.message
                    }
                    ReachError::Failed(e) => format!(
                        "The request to {} failed: {e}",
                        url.unwrap_or("its address")
                    ),
                };
                json!({ "id": id, "ok": false, "error": { "message": self.mask.text(message) } })
            }
        };
        reply(stdin, message).await;
        true
    }
}
