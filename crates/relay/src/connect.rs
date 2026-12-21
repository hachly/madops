// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::http::Method;
use madops_base::clock::SharedClock;
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming, Reply, start::with_search_params};
use madops_base::identity::crypto::random_b64url;
use madops_base::seams::relay::{Connected, RELAY_CONNECT_PATH, RELAY_EXCHANGE_PATH, pkce_challenge, redirect_allowed};
use serde_json::{Value, json};

use crate::events::text;

const CODE_MS: i64 = 5 * 60_000;

pub fn new_verifier() -> String {
    random_b64url(32)
}

#[async_trait]
pub trait ConnectOptions: Send + Sync {
    async fn issue(&self, redirect_uri: &str) -> Result<Connected, Error>;
    async fn agree(&self, _redirect_uri: &str) -> Result<bool, Error> {
        Ok(true)
    }
}

struct Code {
    challenge: String,
    redirect_uri: String,
    until: i64,
}

pub struct Connect {
    clock: SharedClock,
    options: Arc<dyn ConnectOptions>,
    codes: Mutex<HashMap<String, Code>>,
}

fn unreserved(value: &str) -> bool {
    value.bytes().all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b))
}

pub(crate) fn query(request: &Incoming, name: &str) -> Option<String> {
    request.url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
}

fn no_store() -> Reply {
    let mut reply = Reply::default();
    reply.header("cache-control", "no-store");
    reply
}

pub(crate) fn redirect(url: &str, set: &[(&str, &str)]) -> Result<Answer, Error> {
    let mut reply = no_store();
    reply.header("location", with_search_params(url, set).ok_or_else(|| Error::other("Invalid URL"))?);
    Ok(reply.empty(302))
}

fn refusal(reason: &str) -> Answer {
    no_store().json(400, &json!({ "reason": reason }))
}

impl Connect {
    pub fn new(clock: SharedClock, options: Arc<dyn ConnectOptions>) -> Self {
        Self { clock, options, codes: Mutex::default() }
    }

    async fn start(&self, request: &Incoming) -> Result<Answer, Error> {
        let redirect_uri = query(request, "redirect_uri").unwrap_or_default();
        let state = query(request, "state").unwrap_or_default();
        let challenge = query(request, "code_challenge").unwrap_or_default();
        if !redirect_allowed(&redirect_uri) {
            return Ok(refusal("redirect_uri is not an address the relay sends a browser back to."));
        }
        if !(8..=512).contains(&state.len()) || !unreserved(&state) {
            return Ok(refusal("state is 8 to 512 characters of A-Z a-z 0-9 . _ ~ -."));
        }
        if query(request, "code_challenge_method").as_deref() != Some("S256")
            || challenge.len() != 43
            || !challenge.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            return Ok(refusal("code_challenge is the S256 challenge of a verifier."));
        }
        if !self.options.agree(&redirect_uri).await? {
            return redirect(&redirect_uri, &[("state", &state), ("error", "access_denied")]);
        }
        let code = random_b64url(32);
        let asked = Code { challenge, redirect_uri: redirect_uri.clone(), until: self.clock.now() + CODE_MS };
        self.codes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(code.clone(), asked);
        redirect(&redirect_uri, &[("state", &state), ("code", &code)])
    }

    async fn exchange(&self, request: &Incoming) -> Result<Answer, Error> {
        let body = serde_json::from_str::<Value>(&text(request.body.as_deref().unwrap_or_default())).unwrap_or_default();
        let code = body["code"].as_str().unwrap_or_default();
        let asked = self.codes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(code);
        let verifier = body["code_verifier"].as_str().unwrap_or_default();
        let Some(asked) = asked.filter(|c| {
            c.until >= self.clock.now()
                && body["redirect_uri"] == c.redirect_uri
                && (43..=128).contains(&verifier.len())
                && unreserved(verifier)
                && pkce_challenge(verifier) == c.challenge
        }) else {
            return Ok(refusal("The code is not one the relay gave for this connect, or it was used or is more than 5 minutes old. Click Connect again."));
        };
        let made = self.options.issue(&asked.redirect_uri).await?;
        Ok(no_store().json(200, &json!({ "install_id": made.install_id, "key": made.key, "level": made.level })))
    }

    pub async fn fetch(&self, request: &Incoming) -> Result<Option<Answer>, Error> {
        let path = request.url.path();
        if request.method == Method::GET && path.ends_with(RELAY_CONNECT_PATH) {
            return self.start(request).await.map(Some);
        }
        if request.method == Method::POST && path.ends_with(RELAY_EXCHANGE_PATH) {
            return self.exchange(request).await.map(Some);
        }
        Ok(None)
    }
}
