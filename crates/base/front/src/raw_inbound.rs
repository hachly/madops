// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, Method};
use base64::Engine;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use madops_base_core::db::{Database, Param};
use reqwest::Url;
use serde_json::{Map, Value, json};

use crate::log::{Severity, log, logged_path, report_error};

pub const WEBHOOK_PATHS: [&str; 11] = ["/twilio/", "/telnyx/", "/meta/webhook", "/hooks/", "/ses/sns", "/github/events", "/relay/v1/event", "/calendars/outlook/", "/calendars/zoom/", "/conversations/events/receive", "/slack/events/receive"];

pub const KEPT_HEADERS: [&str; 24] = [
    "content-type", "idempotency-key", "x-twilio-signature", "x-hub-signature", "x-hub-signature-256", "x-github-event", "x-github-delivery", "tiktok-signature", "stripe-signature", "telnyx-signature-ed25519", "telnyx-timestamp",
    "x-amz-sns-message-type", "x-amz-sns-message-id", "x-amz-sns-topic-arn", "x-zm-signature", "x-zm-request-timestamp", "x-slack-signature", "x-slack-request-timestamp", "webhook-id", "webhook-timestamp", "webhook-signature", "relay-key", "x-mados-signature", "x-routine-signature",
];

pub const MAX_RAW_BODY_BYTES: usize = 1024 * 1024;

const BODY_CREDENTIAL_PATHS: [&str; 1] = ["/hooks/google-ads/"];

#[derive(Clone)]
pub struct RawInbound {
    pool: Database,
    hook_host: String,
}

pub struct Kept {
    pool: Database,
    id: String,
    path: String,
    inserted: Shared<BoxFuture<'static, bool>>,
}

pub enum Outcome<'a> {
    Answered(u16, &'a [u8]),
    Failed(&'a str),
}

fn combined(headers: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<String> = headers.get_all(name).iter().map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).collect();
    if values.is_empty() { None } else { Some(values.join(", ")) }
}

impl RawInbound {
    pub fn new(pool: Database, hook_base: &str) -> Option<Self> {
        let url = Url::parse(hook_base).ok()?;
        Some(Self { pool, hook_host: madops_base_identity::request::js_host(&url) })
    }

    pub async fn keep(&self, method: &Method, url: &Url, headers: &HeaderMap, body: &Bytes) -> Option<Kept> {
        let pathname = url.path();
        if method != Method::POST || madops_base_identity::request::js_host(url) != self.hook_host || !WEBHOOK_PATHS.iter().any(|p| pathname.starts_with(p)) {
            return None;
        }
        let id = madops_base_core::ids::new_id();
        let path = format!("{pathname}{}", url.query().map(|q| format!("?{q}")).unwrap_or_default());
        let mut kept = Map::new();
        for name in KEPT_HEADERS {
            if let Some(value) = combined(headers, name) {
                kept.insert(name.to_owned(), json!(value));
            }
        }
        let stored = if body.len() > MAX_RAW_BODY_BYTES || BODY_CREDENTIAL_PATHS.iter().any(|p| pathname.starts_with(p)) {
            Param::Null
        } else {
            Param::Text(base64::engine::general_purpose::STANDARD.encode(body))
        };
        let params = vec![Param::Text(id.clone()), Param::Text(method.to_string()), Param::Text(self.hook_host.clone()), Param::Text(path.clone()), Param::json(&Value::Object(kept)), stored];
        let pool = self.pool.clone();
        let inserted = tokio::spawn(async move {
            let done = async {
                let db = Database::borrow(&pool.migrator).await?;
                db.execute("INSERT INTO inbound_requests (id, method, host, path, headers, body) VALUES ($1, $2, $3, $4, $5::jsonb, decode($6, 'base64'))", &params).await?;
                Ok::<(), madops_base_core::error::Error>(())
            };
            match done.await {
                Ok(()) => true,
                Err(error) => {
                    report_error("keeping an inbound request", &error.to_string());
                    false
                }
            }
        });
        let inserted = inserted.map(|done| done.unwrap_or(false)).boxed().shared();
        let _ = tokio::time::timeout(Duration::from_secs(1), inserted.clone()).await;
        Some(Kept { pool: self.pool.clone(), id, path, inserted })
    }
}

impl Kept {
    pub fn answered(self, outcome: Outcome<'_>) {
        let code = match outcome {
            Outcome::Answered(code, _) => Some(code),
            Outcome::Failed(_) => None,
        };
        let status = match code {
            None => "failed",
            Some(code) if (200..300).contains(&code) => "processed",
            Some(401 | 403) => "rejected",
            Some(_) => "failed",
        };
        if status == "failed" {
            log(Severity::Warning, "an inbound request failed", json!({ "id": self.id, "path": logged_path(&self.path), "status": code }));
        }
        let words = match outcome {
            Outcome::Failed(message) => Some(message.to_owned()),
            Outcome::Answered(_, body) if status == "failed" => Some(String::from_utf8_lossy(body).into_owned()),
            Outcome::Answered(..) => None,
        };
        let Kept { pool, id, inserted, .. } = self;
        tokio::spawn(async move {
            let ok = inserted.await;
            if !ok {
                return;
            }
            let error = words.map(|w| w.encode_utf16().take(2000).collect::<Vec<u16>>()).map(|units| String::from_utf16_lossy(&units));
            let done = async {
                let db = Database::borrow(&pool.migrator).await?;
                db.execute(
                    "UPDATE inbound_requests SET status = $2, response_status = $3::int, error = $4 WHERE id = $1",
                    &[Param::Text(id), Param::Text(status.to_owned()), code.map_or(Param::Null, |c| Param::Text(c.to_string())), error.map_or(Param::Null, Param::Text)],
                )
                .await?;
                Ok::<(), madops_base_core::error::Error>(())
            };
            if let Err(error) = done.await {
                report_error("marking an inbound request", &error.to_string());
            }
        });
    }
}
