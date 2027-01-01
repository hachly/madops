// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use madops_base::front::{
    config::installed_config,
    http_client::{FetchError, FetchOptions, Response},
};
use madops_base::json::{normalize_numbers, stringify};
use madops_base::kit::journal::TokenSource;
use madops_base::{Platform, error::Error};
use regex::Regex;
use serde_json::Value;

use super::{NO_CUSTOMER_KEY, NoModel};
use crate::ports::{GroundedSearchPort, ModelError, ModelPort, ModelReply, ModelRequest, PortError, PortInfo};
use crate::provider_http::{SendRequest, transport};
use crate::refusals::js_slice;

const MODEL_LIST_MS: u64 = 15_000;
const MODEL_PAGES: usize = 20;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Provider {
    OpenAi,
    Anthropic,
    Vertex,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Vertex => "vertex",
        }
    }
}

pub(crate) struct Direct {
    pub provider: Provider,
    pub regions: Vec<String>,
    pub project: String,
    pub token: Option<TokenSource>,
    pub send: SendRequest,
}

pub(crate) fn installation(platform: &Platform) -> (Arc<dyn ModelPort>, Option<Arc<dyn GroundedSearchPort>>) {
    let Some(config) = installed_config(&platform.seams).and_then(|c| c.vertex.clone()) else {
        return (Arc::new(NoModel), None);
    };
    let model = Arc::new(Direct {
        provider: Provider::Vertex,
        regions: config.regions,
        project: config.project,
        token: Some(super::google::credentials(platform)),
        send: transport(),
    });
    let search = model.regions.first().filter(|region| !region.is_empty()).map(|region| {
        Arc::new(super::search::Search {
            model: model.clone(),
            region: region.clone(),
            seams: platform.seams.clone(),
        }) as Arc<dyn GroundedSearchPort>
    });
    (model, search)
}

pub(crate) fn own_providers() -> std::collections::BTreeMap<String, Arc<dyn ModelPort>> {
    [Provider::OpenAi, Provider::Anthropic]
        .into_iter()
        .map(|provider| {
            let port = Direct {
                provider,
                regions: vec!["global".into()],
                project: String::new(),
                token: None,
                send: transport(),
            };
            (provider.name().to_owned(), Arc::new(port) as Arc<dyn ModelPort>)
        })
        .collect()
}

pub(super) fn unavailable(message: impl Into<String>) -> ModelError {
    ModelError::new("unavailable", message)
}
pub(super) fn rejected(message: impl Into<String>) -> ModelError {
    ModelError::new("rejected", message)
}
pub(super) fn parsed(response: &Response) -> Result<Value, ModelError> {
    serde_json::from_str(&response.text())
        .map(normalize_numbers)
        .map_err(|_| unavailable("Invalid JSON response"))
}

fn http_error(provider: Provider, r: &Response) -> ModelError {
    static TOO_LONG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("(?i)input token count|exceeds? the maximum number of tokens|maximum context length|context_length_exceeded|context window|prompt is too long|request_too_large|too many (input )?tokens").expect("pattern")
    });
    let body = r.text();
    let info: Value = serde_json::from_str(&body).unwrap_or_default();
    let valid = match provider {
        Provider::Anthropic => info["type"] == "error" && info["error"]["type"].is_string(),
        Provider::Vertex => info["error"]["status"].is_string() && info["error"].get("code").is_some_and(|c| c.is_number() || c.is_null()),
        Provider::OpenAi => true,
    };
    let message = info["error"]["message"].as_str().filter(|_| valid).unwrap_or_else(|| {
        axum::http::StatusCode::from_u16(r.status)
            .ok()
            .and_then(|s| s.canonical_reason())
            .unwrap_or_default()
    });
    let code = match r.status {
        403 if provider != Provider::Vertex => return ModelError::ours("rejected", message),
        401 if provider != Provider::Vertex => "invalid_key",
        413 => "too_long",
        400 | 422 if TOO_LONG.is_match(&format!("{message} {body}")) => "too_long",
        400 | 404 | 422 => "rejected",
        408 => "timeout",
        _ => "unavailable",
    };
    ModelError { wait: asked_to_wait(r), ..ModelError::new(code, message) }
}

fn asked_to_wait(r: &Response) -> Option<Duration> {
    r.header("retry-after")?.trim().parse().ok().map(Duration::from_secs)
}

pub(super) fn token_count(value: &Value) -> i64 {
    value.as_f64().unwrap_or(0.0) as i64
}

pub(super) fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub(super) enum Payload {
    Json(Value),
    Form(String, Vec<u8>),
}

impl Direct {
    fn key_headers(&self, key: &str) -> Vec<(String, String)> {
        match self.provider {
            Provider::Anthropic => vec![("x-api-key".into(), key.into()), ("anthropic-version".into(), "2026-10-21".into())],
            _ => vec![("authorization".into(), format!("Bearer {key}"))],
        }
    }

    async fn send_request(&self, req: &ModelRequest, method: &str, payload: Payload) -> Result<Response, ModelError> {
        let speech = self.provider == Provider::Vertex && method == "synthesize";
        let prefix = if req.region == "global" {
            String::new()
        } else {
            format!("{}-", req.region)
        };
        let url = match self.provider {
            Provider::OpenAi => format!("https://api.openai.com/v1/{method}"),
            Provider::Anthropic => format!("https://api.anthropic.com/v1/{method}"),
            Provider::Vertex if speech => format!("https://{prefix}texttospeech.googleapis.com/v1/text:synthesize"),
            Provider::Vertex if method == "interactions" => format!("https://aiplatform.googleapis.com/v1beta1/projects/{}/locations/global/interactions", self.project),
            Provider::Vertex => format!(
                "https://{prefix}aiplatform.googleapis.com/v1beta1/projects/{}/locations/{}/publishers/google/models/{}:{method}",
                self.project, req.region, req.model
            ),
        };
        let key = match &self.token {
            Some(token) => token().await.map_err(|e| unavailable(e.to_string()))?,
            None => req.api_key.clone().ok_or_else(|| ModelError::new("invalid_key", "No key was given."))?,
        };
        let mut headers = self.key_headers(&key);
        let (mime, body) = match payload {
            Payload::Json(v) => ("application/json".to_owned(), stringify(&v).into_bytes()),
            Payload::Form(boundary, bytes) => (format!("multipart/form-data; boundary={boundary}"), bytes),
        };
        headers.push(("content-type".into(), mime));
        if speech {
            headers.push(("x-goog-user-project".into(), self.project.clone()));
        }
        let result = (self.send)(
            url,
            FetchOptions {
                method: Some("POST".into()),
                body: Some(body),
                headers,
                ..Default::default()
            },
        )
        .await;
        let r = result.map_err(|e| match e {
            FetchError::Timeout | FetchError::Aborted => ModelError::new("timeout", e.to_string()),
            _ => unavailable(e.to_string()),
        })?;
        if (200..300).contains(&r.status) {
            return Ok(r);
        }
        if speech {
            let code = match r.status {
                400 | 404 => "rejected",
                408 | 504 => "timeout",
                _ => "unavailable",
            };
            return Err(ModelError {
                wait: asked_to_wait(&r),
                ..ModelError::new(code, format!("Text-to-Speech answered {}: {}", r.status, js_slice(&r.text(), 300)))
            });
        }
        Err(http_error(self.provider, &r))
    }

    pub(super) async fn post(&self, req: &ModelRequest, method: &str, body: Value) -> Result<Value, ModelError> {
        parsed(&self.send_request(req, method, Payload::Json(body)).await?)
    }

    pub(super) async fn form(&self, req: &ModelRequest, method: &str, body: Payload) -> Result<Value, ModelError> {
        parsed(&self.send_request(req, method, body).await?)
    }

    pub(super) async fn audio(&self, req: &ModelRequest, body: Value) -> Result<Vec<u8>, ModelError> {
        Ok(self.send_request(req, "audio/speech", Payload::Json(body)).await?.body)
    }

    async fn run(&self, req: &ModelRequest) -> Result<Value, ModelError> {
        if self.provider == Provider::Vertex {
            if !self.regions.contains(&req.region) {
                return Err(unavailable(format!("Vertex AI is not set up in {}.", req.region)));
            }
        } else if req.api_key.is_none() {
            return Err(ModelError::new("invalid_key", "No key was given."));
        }
        match req.kind.as_deref().unwrap_or("text") {
            "text" => self.text(req).await,
            "transcribe" => self.transcribe(req).await,
            "speech" if self.provider != Provider::Anthropic => self.speech(req).await,
            "image" if self.provider != Provider::Anthropic => self.image(req).await,
            "embed" if self.provider != Provider::Anthropic => self.embed(req).await,
            "video" if self.provider == Provider::Vertex => self.video(req).await,
            kind => Err(rejected(format!("This provider does not do {kind} here."))),
        }
    }
}

#[async_trait]
impl ModelPort for Direct {
    async fn info(&self) -> Result<PortInfo, Error> {
        Ok(PortInfo {
            provider: self.provider.name().into(),
            regions: self.regions.clone(),
        })
    }

    async fn generate(&self, request: ModelRequest) -> Result<ModelReply, PortError> {
        let result = match request.timeout {
            Some(duration) => tokio::time::timeout(duration, self.run(&request))
                .await
                .unwrap_or_else(|_| Err(ModelError::new("timeout", "The operation was aborted due to timeout"))),
            None => self.run(&request).await,
        };
        result.map(ModelReply).map_err(PortError::Model)
    }

    async fn check_key(&self, key: &str) -> Result<Option<String>, Error> {
        Ok(self.list_models(key).await?.err())
    }

    async fn list_models(&self, key: &str) -> Result<Result<Value, String>, Error> {
        if self.provider == Provider::Vertex {
            return Ok(Err(NO_CUSTOMER_KEY.into()));
        }
        let name = self.provider.name();
        let first = match self.provider {
            Provider::Anthropic => format!("https://api.{name}.com/v1/models?limit=1000"),
            _ => format!("https://api.{name}.com/v1/models"),
        };
        let mut url = first.clone();
        let mut listed = Value::Null;
        for _ in 0..MODEL_PAGES {
            let options = FetchOptions {
                headers: self.key_headers(key),
                timeout_ms: Some(MODEL_LIST_MS),
                ..Default::default()
            };
            let r = match (self.send)(url, options).await {
                Ok(r) => r,
                Err(e) => return Ok(Err(format!("{name} could not be reached: {e}"))),
            };
            let page = parsed(&r).ok();
            if !(200..300).contains(&r.status) {
                let said = page.as_ref().and_then(|v| v["error"]["message"].as_str());
                return Ok(Err(said.map_or_else(|| format!("{name} answered {}.", r.status), str::to_owned)));
            }
            let Some(mut page) = page else {
                return Ok(Err(format!("{name} sent a model list we could not read.")));
            };
            let next = page["last_id"].as_str().filter(|_| page["has_more"] == true).map(|id| format!("{first}&after_id={id}"));
            match (listed["data"].as_array_mut(), page["data"].as_array_mut()) {
                (Some(held), Some(more)) => held.append(more),
                _ => listed = page,
            }
            let Some(next) = next else { break };
            url = next;
        }
        Ok(Ok(listed))
    }
}
