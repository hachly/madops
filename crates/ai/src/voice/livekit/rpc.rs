// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::clock::SharedClock;
use madops_base::error::Error;
use madops_base::front::http_client::{FetchError, FetchOptions, Response};
use madops_base::identity::{
    crypto::{hmac_sha256, same_bytes, sha256},
    jwt::{b64url, b64url_decode},
};
use madops_base::ids::random_uuid;
use madops_base::json::stringify;
use madops_base::url::Url;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::provider_http::SendRequest;

pub(super) struct Client {
    pub origin: String,
    pub key: String,
    pub secret: String,
    pub clock: SharedClock,
    pub send: SendRequest,
    pub regions: Mutex<(i64, Vec<Url>)>,
}

fn url(text: &str) -> Option<Url> {
    if let Some(suffix) = text.strip_prefix("ws") {
        Url::parse(&format!("http{suffix}")).ok()
    } else {
        Url::parse(text).ok()
    }
}

fn failure(answer: &Response, dialing: bool) -> Error {
    if answer.header("content-type") != Some("application/json") {
        return Error::other(answer.text());
    }
    let body: Value = serde_json::from_str(&answer.text()).unwrap_or_default();
    let meta = &body["meta"];
    if dialing && let Some(status) = meta["sip_status_code"].as_str().filter(|s| !s.is_empty()) {
        let mut msg = format!("SIP call failed: {status}");
        if let Some(reason) = meta["sip_status"].as_str().filter(|s| !s.is_empty()) {
            msg.push_str(&format!(" {reason}"));
        }
        if let Some(code) = body["code"].as_str().filter(|s| !s.is_empty()) {
            msg.push_str(&format!(" ({code})"));
        }
        let extra: Vec<_> = meta
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| !matches!(k.as_str(), "sip_status_code" | "sip_status" | "error_details"))
            .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or_default()))
            .collect();
        if !extra.is_empty() {
            msg.push_str(&format!(" [{}]", extra.join(", ")));
        }
        return Error::other(msg);
    }
    Error::other(body["msg"].as_str().unwrap_or("Unknown internal error"))
}

impl Client {
    fn sign(&self, mut claims: Value, ttl: i64, subject: Option<&str>) -> String {
        let now = self.clock.now().div_euclid(1000);
        claims["iss"] = json!(self.key);
        claims["exp"] = json!(now + ttl);
        claims["nbf"] = json!(now);
        if let Some(subject) = subject {
            claims["sub"] = json!(subject);
        }
        let input = format!("{}.{}", b64url(br#"{"alg":"HS256"}"#), b64url(stringify(&claims).as_bytes()));
        let mac = hmac_sha256(self.secret.as_bytes(), input.as_bytes());
        format!("{input}.{}", b64url(&mac))
    }

    pub fn join(&self, room: &str, identity: &str, agent: bool) -> Result<String, Error> {
        if identity.is_empty() {
            return Err(Error::other("identity is required for join but not set"));
        }
        let mut video = json!({"roomJoin":true,"room":room,"canPublish":true,"canSubscribe":true});
        if agent {
            video["canPublishData"] = json!(true);
        }
        Ok(self.sign(json!({"video":video}), if agent { 14400 } else { 600 }, Some(identity)))
    }

    pub fn event(&self, body: &str, jwt: &str) -> Option<Value> {
        let (input, signature) = jwt.rsplit_once('.')?;
        let (header, payload) = input.split_once('.')?;
        let header: Value = serde_json::from_slice(&b64url_decode(header)?).ok()?;
        if header["alg"] != "HS256" || header.get("crit").is_some() || payload.contains('.') {
            return None;
        }
        let expected = hmac_sha256(self.secret.as_bytes(), input.as_bytes());
        if !same_bytes(&expected, &b64url_decode(signature)?) {
            return None;
        }
        let claims: Value = serde_json::from_slice(&b64url_decode(payload)?).ok()?;
        let now = self.clock.now().div_euclid(1000) as f64;
        if claims["iss"] != self.key
            || claims["exp"].as_f64()? <= now - 10.0
            || claims.get("nbf").is_some_and(|n| n.as_f64().is_none_or(|n| n > now + 10.0))
            || claims.get("iat").is_some_and(|n| !n.is_number())
            || claims["sha256"] != STANDARD.encode(sha256(body.as_bytes()))
        {
            return None;
        }
        let event: Value = serde_json::from_str(body).ok()?;
        event.is_object().then_some(event)
    }

    async fn discover(&self, origin: &Url, authorization: &str) -> Option<(i64, Vec<Url>)> {
        let options = FetchOptions {
            headers: vec![("authorization".into(), authorization.into())],
            timeout_ms: Some(2000),
            ..Default::default()
        };
        let response = (self.send)(origin.join("/settings/regions").ok()?.into(), options).await.ok()?;
        if !(200..300).contains(&response.status) {
            return None;
        }
        let age = response
            .header("cache-control")
            .unwrap_or_default()
            .split(',')
            .find_map(|s| {
                s.trim()
                    .to_ascii_lowercase()
                    .strip_prefix("max-age=")
                    .map(|v| madops_base::js::parse_int(v, 10) as i64)
            })
            .unwrap_or_default();
        let body: Value = serde_json::from_str(&response.text()).ok()?;
        let mut origins = Vec::new();
        for item in body["regions"].as_array().into_iter().flatten() {
            if let Some(v) = item["url"].as_str().filter(|s| !s.is_empty()) {
                origins.push(Url::parse(&url(v)?.origin().ascii_serialization()).ok()?);
            }
        }
        Some((age, origins))
    }

    async fn alternatives(&self, origin: &Url, authorization: &str) -> Vec<Url> {
        let mut saved = self.regions.lock().await;
        if saved.0 <= self.clock.now()
            && let Some((age, urls)) = self.discover(origin, authorization).await
        {
            if age <= 0 {
                return urls;
            }
            *saved = (self.clock.now().saturating_add(age.saturating_mul(1000)), urls);
        }
        saved.1.clone()
    }

    pub async fn rpc(&self, method: &str, body: Value) -> Result<Value, Error> {
        self.request(method, body, false).await
    }
    pub async fn request(&self, method: &str, body: Value, missing_ok: bool) -> Result<Value, Error> {
        let dialing = method == "CreateSIPParticipant";
        let (service, grant) = if method.contains("SIP") {
            (
                "SIP",
                json!({"video":{},"sip":if dialing { json!({"call":true}) } else {json!({"admin":true})}}),
            )
        } else {
            let video = match method {
                "CreateRoom" | "DeleteRoom" => json!({"roomCreate":true}),
                _ => json!({"roomAdmin":true,"room":body["room"]}),
            };
            ("RoomService", json!({"video":video}))
        };
        let origin = url(&self.origin).ok_or_else(|| Error::other("Invalid URL"))?;
        let path = format!("/twirp/livekit.{service}/{method}");
        let authorization = format!("Bearer {}", self.sign(grant, 600, None));
        let headers = vec![
            ("authorization".into(), authorization.clone()),
            ("content-type".into(), "application/json;charset=UTF-8".into()),
            ("user-agent".into(), "livekit-server-sdk-node/2.19.2".into()),
            ("x-livekit-request-id".into(), random_uuid()),
        ];
        let body = stringify(&body).into_bytes();
        let cloud = origin.host_str().is_some_and(|h| h.ends_with(".livekit.cloud"));
        let mut current = origin.clone();
        let mut tried = Vec::new();
        let mut regions = None;
        loop {
            tried.push((current.host_str().unwrap_or_default().to_owned(), current.port()));
            let address = current.join(&path).map_err(|_| Error::other("Invalid URL"))?;
            let result = (self.send)(
                address.into(),
                FetchOptions {
                    method: Some("POST".into()),
                    headers: headers.clone(),
                    body: Some(body.clone()),
                    timeout_ms: Some(10000),
                    ..Default::default()
                },
            )
            .await;
            let retry = match &result {
                Ok(r) => r.status >= 500,
                Err(e) => *e != FetchError::Terminated,
            };
            if retry && cloud && tried.len() < 3 {
                if regions.is_none() {
                    regions = Some(self.alternatives(&origin, &authorization).await);
                }
                if let Some(next) = regions
                    .iter()
                    .flatten()
                    .find(|u| !tried.iter().any(|(host, port)| Some(host.as_str()) == u.host_str() && *port == u.port()))
                {
                    current = next.clone();
                    tokio::time::sleep(Duration::from_millis(200 << (tried.len() - 1))).await;
                    continue;
                }
            }
            let answer = result.map_err(|e| Error::other(e.to_string()))?;
            if answer.status == 404 && missing_ok {
                return Ok(Value::Null);
            }
            if !(200..300).contains(&answer.status) {
                return Err(failure(&answer, dialing));
            }
            return serde_json::from_str(&answer.text()).map_err(|e| Error::other(e.to_string()));
        }
    }
}
