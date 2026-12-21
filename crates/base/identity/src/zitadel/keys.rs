// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::http::{HeaderName, HeaderValue, Method};
use madops_base_core::error::Error;
use madops_base_core::urls;
use reqwest::Url;
use serde_json::Value;

use super::client::{Fetch, INSTANCE_HOST_HEADER, PUBLIC_HOST_HEADER, ReqwestFetch, instance_domain, starting_retry, zitadel_read};
use crate::jwt::{JwkSet, KeyError, VerifyKey};
use crate::provider::{JsonObject, OidcProvider};

struct State {
    local: Option<JwkSet>,
    fetched_at: Option<Instant>,
    generation: u64,
    last: Result<(), String>,
}

#[derive(Clone)]
pub struct RemoteJwkSet {
    url: Url,
    headers: Vec<(String, String)>,
    fetch: Arc<dyn Fetch>,
    cooldown: Duration,
    max_age: Duration,
    timeout: Duration,
    state: Arc<Mutex<State>>,
    reloading: Arc<tokio::sync::Mutex<()>>,
}

impl RemoteJwkSet {
    pub fn new(url: Url, headers: Vec<(String, String)>, fetch: Arc<dyn Fetch>, cooldown: Duration, max_age: Duration) -> Self {
        Self {
            url,
            headers,
            fetch,
            cooldown,
            max_age,
            timeout: Duration::from_secs(5),
            state: Arc::new(Mutex::new(State { local: None, fetched_at: None, generation: 0, last: Ok(()) })),
            reloading: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn fresh_for(&self, duration: Duration) -> bool {
        self.state().fetched_at.is_some_and(|at| at.elapsed() < duration)
    }

    pub fn fresh(&self) -> bool {
        self.fresh_for(self.max_age)
    }

    pub fn cooling_down(&self) -> bool {
        self.fresh_for(self.cooldown)
    }

    pub fn held(&self) -> Option<JwkSet> {
        self.state().local.clone()
    }

    async fn fetch_jwks(&self) -> Result<Value, String> {
        let mut request = reqwest::Request::new(Method::GET, self.url.clone());
        let headers = request.headers_mut();
        for (name, value) in &self.headers {
            if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value)) {
                headers.insert(name, value);
            }
        }
        if !headers.contains_key("user-agent") {
            headers.insert("user-agent", HeaderValue::from_static("jose/v6.2.13"));
        }
        if !headers.contains_key("accept") {
            headers.insert("accept", HeaderValue::from_static("application/json, application/jwk-set+json"));
        }
        let work = async {
            let response = self.fetch.fetch(request).await.map_err(|e| e.message)?;
            if response.status().as_u16() != 200 {
                return Err("Expected 200 OK from the JSON Web Key Set HTTP response".to_owned());
            }
            response.json::<Value>().await.map_err(|_| "Failed to parse the JSON Web Key Set HTTP response as JSON".to_owned())
        };
        match tokio::time::timeout(self.timeout, work).await {
            Ok(done) => done,
            Err(_) => Err("request timed out".to_owned()),
        }
    }

    pub async fn reload(&self) -> Result<(), Error> {
        let seen = self.state().generation;
        let _turn = self.reloading.lock().await;
        {
            let state = self.state();
            if state.generation != seen {
                return state.last.clone().map_err(Error::other);
            }
        }
        let outcome = match self.fetch_jwks().await {
            Ok(json) => JwkSet::parse(&json).map_err(|e| e.to_string()),
            Err(error) => Err(error),
        };
        let mut state = self.state();
        state.generation += 1;
        match outcome {
            Ok(set) => {
                state.local = Some(set);
                state.fetched_at = Some(Instant::now());
                state.last = Ok(());
                Ok(())
            }
            Err(error) => {
                state.last = Err(error.clone());
                Err(Error::other(error))
            }
        }
    }

    pub async fn key(&self, header: &JsonObject) -> Result<VerifyKey, KeyError> {
        if self.held().is_none() || !self.fresh() {
            self.reload().await?;
        }
        let local = self.held().ok_or(KeyError::NoMatchingKey)?;
        match local.select(header) {
            Err(KeyError::NoMatchingKey) if !self.cooling_down() => {
                self.reload().await?;
                self.held().ok_or(KeyError::NoMatchingKey)?.select(header)
            }
            other => other,
        }
    }

    pub async fn stale_while_reading(&self, header: &JsonObject) -> Result<VerifyKey, KeyError> {
        let held = self.held();
        let Some(held) = held.filter(|_| !self.fresh()) else { return self.key(header).await };
        let background = self.clone();
        tokio::spawn(async move {
            let _ = background.reload().await;
        });
        match held.select(header) {
            Err(KeyError::NoMatchingKey) => self.key(header).await,
            other => other,
        }
    }
}

pub struct ZitadelKeys {
    keys_url: Url,
    fetch: Arc<dyn Fetch>,
    sets: Mutex<HashMap<String, RemoteJwkSet>>,
}

pub fn zitadel_keys(zitadel_url: &str, fetch: Option<Arc<dyn Fetch>>) -> Result<ZitadelKeys, Error> {
    let base = Url::parse(zitadel_url).map_err(|e| Error::other(format!("Invalid URL: {e}")))?;
    let keys_url = urls::join(&base, "/oauth/v2/keys").map_err(|e| Error::other(format!("Invalid URL: {e}")))?;
    let send = fetch.unwrap_or_else(|| Arc::new(ReqwestFetch::new()));
    Ok(ZitadelKeys { keys_url, fetch: Arc::new(starting_retry(send, Some(zitadel_read), None)), sets: Mutex::new(HashMap::new()) })
}

impl ZitadelKeys {
    fn set_for(&self, issuer: &str) -> Result<RemoteJwkSet, KeyError> {
        let url = Url::parse(issuer).map_err(|e| KeyError::Failed(Error::other(format!("Invalid URL: {e}"))))?;
        let host = crate::request::js_host(&url);
        let mut sets = self.sets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let set = sets.entry(host.clone()).or_insert_with(|| {
            let headers = vec![(INSTANCE_HOST_HEADER.to_owned(), instance_domain(&host)), (PUBLIC_HOST_HEADER.to_owned(), host.clone())];
            RemoteJwkSet::new(self.keys_url.clone(), headers, self.fetch.clone(), Duration::from_secs(30), Duration::from_secs(600))
        });
        Ok(set.clone())
    }
}

#[async_trait]
impl OidcProvider for ZitadelKeys {
    async fn key(&self, issuer: &str, header: &JsonObject) -> Result<VerifyKey, KeyError> {
        self.set_for(issuer)?.stale_while_reading(header).await
    }
}
