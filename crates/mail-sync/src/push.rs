// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::Method;
use axum::response::Response;
use futures::future::join_all;
use madops_base::error::Error;
use madops_base::front::{MAX_BODY_BYTES, Reply, log::report_error, routes::via_front, start::url_host};
use madops_base::identity::crypto::{hex, hmac_sha256, random_bytes, same_bytes, sha256_hex};
use madops_base::js::node_base64;
use madops_base::json::stringify;
use madops_base::params;
use madops_base::seams::mail_sync::MailSync;
use madops_base::shared::js::trim;
use madops_base::url::form_urlencoded;
use regex::Regex;
use serde_json::{Value, json};

use crate::http::{Kind, list, nonempty};
use crate::service::{Service, SignIn};

impl Service {
    fn notice(&self, reference: &str) -> String {
        let payload = stringify(&json!({"id":format!("MN{}",hex(&random_bytes(12))),"type":"mailbox.changed"}));
        let signature = hex(&hmac_sha256(self.signing_secret(reference).as_bytes(), payload.as_bytes()));
        stringify(&json!({"provider":self.name(),"connection":reference,"payload":payload,"signature":signature}))
    }

    async fn notify(&self, reference: &str) -> Result<(), Error> {
        let base = self.platform.settings()?.hook_base.trim_end_matches('/');
        let request = Request::post(format!("{base}/email/events/receive"))
            .header("host", url_host(base).unwrap_or_default())
            .header("content-type", "application/json")
            .body(Body::from(self.notice(reference)))
            .map_err(|e| Error::other(e.to_string()))?;
        let response = via_front(&self.platform.seams)(request).await;
        if !response.status().is_success() {
            return Err(Error::other(format!("email.events.receive answered a mailbox notice with {}", response.status().as_u16())));
        }
        Ok(())
    }

    pub fn enqueue(&self, reference: &str) {
        let mut state = self.state.lock().unwrap();
        state.queue.insert(reference.to_owned());
        if state.pumping {
            return;
        }
        state.pumping = true;
        state.tasks.retain(|task| !task.is_finished());
        let service = self.clone();
        state.tasks.push(tokio::spawn(async move { service.pump().await }));
    }

    async fn pump(&self) {
        tokio::task::yield_now().await;
        loop {
            let batch = {
                let mut state = self.state.lock().unwrap();
                if state.queue.is_empty() {
                    state.pumping = false;
                    return;
                }
                let count = state.queue.len().min(8);
                let batch: Vec<_> = state.queue.drain(..count).collect();
                state.in_flight.extend(batch.iter().cloned());
                batch
            };
            join_all(batch.into_iter().map(|reference| async move {
                if let Err(e) = self.notify(&reference).await {
                    report_error("mail-sync", &e.to_string())
                }
                let mut state = self.state.lock().unwrap();
                state.in_flight.remove(&reference);
                if state.again.remove(&reference) {
                    state.queue.insert(reference);
                }
            }))
            .await;
        }
    }

    async fn verified_google(&self, headers: &axum::http::HeaderMap) -> bool {
        static BEARER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^Bearer\s+(.+)$").unwrap());
        let Some(google) = self.apps().google() else { return false };
        let auth = headers.get("authorization").and_then(|s| s.to_str().ok()).unwrap_or_default();
        let Some(captures) = BEARER.captures(auth) else { return false };
        let token = trim(&captures[1]);
        if token.is_empty() {
            return false;
        }
        let Ok(Some(payload)) = google.push_keys.verify(&google.http, token, &google.audience, self.now(), 0.).await else { return false };
        payload.get("email").and_then(Value::as_str) == Some(&google.service_account) && payload.get("email_verified") == Some(&Value::Bool(true))
    }

    async fn gmail_push(&self, body: &Value) -> Result<Response, Error> {
        let data = node_base64(body["message"]["data"].as_str().unwrap_or_default());
        let Ok(value) = serde_json::from_str::<Value>(&String::from_utf8_lossy(&data)) else { return Ok(Reply::default().empty(400)) };
        if let Some(address) = nonempty(&value["emailAddress"]) {
            let rows = self
                .system()
                .await?
                .query(
                    "SELECT ref FROM mail_sync.sign_ins WHERE provider = 'gmail' AND address = $1 AND status = 'live' AND tenancy.sub_account_live(account_id, sub_account_id)",
                    params![address.to_lowercase()],
                )
                .await?;
            for row in rows {
                self.enqueue(&row.string("ref"))
            }
        }
        Ok(Reply::default().empty(204))
    }

    async fn lifecycle(&self, row: SignIn) -> Result<(), Error> {
        match self.set_watch(&row).await {
            Ok(()) => self.enqueue(&row.reference),
            Err(e) if e.kind == Kind::Revoked => self.mark_revoked(&row.reference, &e.message).await?,
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    async fn graph_push(&self, body: &Value, lifecycle_only: bool) -> Result<Response, Error> {
        for n in list(&body["value"]) {
            let Some(id) = nonempty(&n["subscriptionId"]) else { continue };
            let row = self
                .system()
                .await?
                .query_opt(
                    "SELECT * FROM mail_sync.sign_ins WHERE watch_id = $1 AND provider = 'outlook' AND status = 'live' AND tenancy.sub_account_live(account_id, sub_account_id)",
                    params![id],
                )
                .await?;
            let Some(row) = row.map(SignIn::from) else { continue };
            let (Some(given), Some(hash)) = (n["clientState"].as_str(), row.client_state.as_ref()) else { continue };
            if !same_bytes(sha256_hex(given).as_bytes(), hash.as_bytes()) {
                continue;
            }
            match n["lifecycleEvent"].as_str() {
                Some("missed") => self.enqueue(&row.reference),
                Some(_) => {
                    let service = self.clone();
                    let mut state = self.state.lock().unwrap();
                    state.tasks.retain(|t| !t.is_finished());
                    state.tasks.push(tokio::spawn(async move {
                        if let Err(e) = service.lifecycle(row).await {
                            report_error("mail-sync", &e.to_string())
                        }
                    }));
                }
                None if !lifecycle_only => self.enqueue(&row.reference),
                None => {}
            }
        }
        Ok(Reply::default().empty(202))
    }

    pub async fn handle_push(&self, request: Request) -> Result<Response, Error> {
        let reply = Reply::default();
        let query = request.uri().query().unwrap_or_default();
        if let Some((_, token)) = form_urlencoded::parse(query.as_bytes()).find(|(name, _)| name == "validationToken") {
            return Ok(reply.body(200, Some("text/plain; charset=utf-8"), token.as_bytes().to_vec()));
        }
        if request.method() != Method::POST {
            return Ok(reply.empty(405));
        }
        let path = request.uri().path().trim_end_matches('/');
        let gmail = path.ends_with("/gmail");
        let lifecycle = path.ends_with("/graph/lifecycle");
        if !gmail && !lifecycle && !path.ends_with("/graph") {
            return Ok(reply.empty(404));
        }
        if gmail && !self.verified_google(request.headers()).await {
            return Ok(reply.empty(401));
        }
        let Ok(bytes) = to_bytes(request.into_body(), MAX_BODY_BYTES).await else { return Ok(reply.empty(400)) };
        let text = String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes));
        let Ok(body) = serde_json::from_str(&text) else { return Ok(reply.empty(400)) };
        if gmail { self.gmail_push(&body).await } else { self.graph_push(&body, lifecycle).await }
    }
}
