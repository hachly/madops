// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::Error;
use madops_base::json::js_number;
use madops_base::seams::code_runtime::{Network, internet_network};
use madops_base::seams::networks::{
    Answer, Call, CallError, Method, Trouble, TroubleKind, app_secret_proof, caller_for, kind_of_status, num, retry_after, str,
};
use serde_json::Value;
use std::sync::Arc;

use super::Meta;
use crate::sign_in::params;

pub struct Failure {
    pub status: u16,
    pub code: Option<f64>,
    pub sub: Option<f64>,
    pub message: String,
    pub said: String,
    pub retry: Option<i64>,
}

pub fn failure(answer: &Answer) -> Option<Failure> {
    let body = answer.json();
    if (200..300).contains(&answer.status) && body.get("error").is_none() {
        return None;
    }
    let e = &body["error"];
    let message = str(&e["message"])
        .map(str::to_owned)
        .unwrap_or_else(|| format!("answered {}", answer.status));
    let said = str(&e["error_user_msg"])
        .or_else(|| str(&e["error_data"]["details"]))
        .unwrap_or(&message)
        .to_owned();
    Some(Failure {
        status: answer.status,
        code: num(&e["code"]),
        sub: num(&e["error_subcode"]),
        message,
        said,
        retry: retry_after(answer),
    })
}

impl Failure {
    pub fn code_text(&self) -> String {
        self.code.map(js_number).unwrap_or_else(|| self.status.to_string())
    }
    pub fn revoked(&self) -> bool {
        matches!(self.code, Some(190.0 | 102.0)) || matches!(self.sub, Some(458.0 | 459.0 | 460.0 | 463.0 | 464.0 | 467.0 | 492.0))
    }
    pub fn role_lost(&self) -> bool {
        self.sub == Some(492.0)
    }
    pub fn limited(&self) -> bool {
        matches!(
            self.code,
            Some(4.0 | 17.0 | 32.0 | 613.0 | 130429.0 | 131048.0 | 131056.0 | 80001.0..=80014.0)
        )
    }
    pub fn app_limited(&self) -> bool {
        matches!(self.code, Some(4.0 | 341.0)) || self.status == 429
    }
    pub fn fields_refused(&self) -> bool {
        (400..500).contains(&self.status) && !self.app_limited() && !self.revoked() && !self.limited() && !matches!(self.code, Some(1.0 | 2.0)) && self.sub != Some(33.0)
    }
    pub fn subscribe_trouble(&self, label: &str, what: &str) -> Trouble {
        if self.app_limited() {
            Trouble::new(TroubleKind::Throttled, format!("{label}'s rate limit was reached; it goes again later.")).with_code(Some(self.code_text())).with_retry_after(self.retry.or(Some(60)))
        } else if self.limited() {
            Trouble::new(TroubleKind::Unavailable, format!("{label} takes no more calls for this account for now: {}", self.said)).with_code(Some(self.code_text())).with_retry_after(self.retry)
        } else {
            self.trouble(label, what)
        }
    }
    pub fn trouble(&self, label: &str, what: &str) -> Trouble {
        use TroubleKind::*;
        let said = &self.said;
        let mut retry = self.retry;
        let (kind, message) = if self.role_lost() {
            (Revoked, format!("The person who connected this Page no longer has a role on it ({said}). Somebody who has one has to connect it."))
        } else if self.revoked() {
            (Revoked, format!("{label} no longer accepts this sign-in ({said}). Connect it again."))
        } else if self.limited() {
            retry = retry.or(Some(60));
            (Throttled, format!("{label}'s rate limit was reached; it goes again later."))
        } else if matches!(self.code, Some(2.0 | 131016.0 | 133004.0)) {
            retry = retry.or(Some(30));
            (Unavailable, format!("{label} is unavailable for now: {said}"))
        } else if self.code == Some(100.0) && self.sub == Some(33.0) {
            (Gone, format!("{label} no longer has it: {said}"))
        } else {
            (
                if self.code.is_none() { kind_of_status(self.status) } else { Refused },
                format!("{label} refused {what}: {said}"),
            )
        };
        Trouble::new(kind, message).with_code(Some(self.code_text())).with_retry_after(retry)
    }
}

pub struct Request {
    pub call: Call,
    pub query: Vec<(String, String)>,
}

impl Request {
    pub fn new(method: Method, path: impl Into<String>) -> Self {
        Self {
            call: Call::new(method, path),
            query: vec![],
        }
    }
    pub fn get(path: impl Into<String>) -> Self {
        Self::new(Method::Get, path)
    }
    pub fn post(path: impl Into<String>) -> Self {
        Self::new(Method::Post, path)
    }
    pub fn within(mut self, ms: u64) -> Self {
        self.call.timeout_ms = Some(ms);
        self
    }
    pub fn with(mut self, fields: &[(&str, &str)]) -> Self {
        self.query.extend(fields.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        self
    }
    pub fn form(mut self, key: &str, value: impl Into<String>) -> Self {
        self.call.form = Some(vec![(key.into(), value.into())]);
        self
    }
    pub fn json(mut self, body: Value) -> Self {
        self.call.json = Some(body);
        self
    }
}

impl Meta {
    pub async fn request_via(&self, network: Arc<dyn Network>, mut req: Request, token: Option<&str>) -> Result<Answer, CallError> {
        if let Some(token) = token {
            req.query.push(("appsecret_proof".into(), app_secret_proof(&self.secret, token)));
            req.call.headers.insert(0, ("authorization".into(), format!("Bearer {token}")));
        }
        let query = params(&req.query.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>());
        let mut call = req.call;
        call.url = format!("https://graph.facebook.com/{}{}", self.version, call.url);
        if !query.is_empty() {
            call.url.push('?');
            call.url.push_str(&query);
        }
        caller_for(network, &["graph.facebook.com"])(call).await
    }

    pub async fn request(&self, req: Request, token: &str) -> Result<Answer, CallError> {
        self.request_via(internet_network(&self.platform.seams)?, req, Some(token)).await
    }

    pub async fn object(&self, req: Request, token: Option<&str>, label: &str, what: &str) -> Result<Value, CallError> {
        let answer = self.request_via(internet_network(&self.platform.seams)?, req, token).await?;
        if let Some(failed) = failure(&answer) {
            return Err(failed.trouble(label, what).into());
        }
        Ok(answer.json())
    }

    pub async fn one_account(&self, req: Request, token: &str, what: &str) -> Result<Value, CallError> {
        let answer = self.request(req, token).await?;
        match failure(&answer) {
            Some(failed) => Err(failed.subscribe_trouble("WhatsApp", what).into()),
            None => Ok(answer.json()),
        }
    }

    pub async fn exchange(&self, code: &str, redirect: Option<&str>, label: &str) -> Result<String, CallError> {
        let mut req = Request::get("/oauth/access_token")
            .with(&[("client_id", &self.id), ("client_secret", &self.secret), ("code", code)])
            .within(30_000);
        if let Some(uri) = redirect {
            req = req.with(&[("redirect_uri", uri)]);
        }
        let got = self.object(req, None, label, "the sign-in").await?;
        str(&got["access_token"])
            .map(str::to_owned)
            .ok_or_else(|| Trouble::new(TroubleKind::Refused, format!("{label} handed back no token for the sign-in.")).into())
    }

    pub async fn long_lived(&self, token: String, label: &str) -> Result<String, CallError> {
        let req = Request::get("/oauth/access_token")
            .with(&[
                ("grant_type", "fb_exchange_token"),
                ("client_id", &self.id),
                ("client_secret", &self.secret),
                ("fb_exchange_token", &token),
            ])
            .within(30_000);
        let got = self.object(req, None, label, "the long-lived sign-in").await?;
        Ok(str(&got["access_token"]).map(str::to_owned).unwrap_or(token))
    }

    pub async fn granted(&self, token: &str, label: &str) -> Result<Vec<(String, Vec<String>)>, CallError> {
        let req = Request::get("/debug_token")
            .with(&[("input_token", token), ("access_token", &format!("{}|{}", self.id, self.secret))])
            .within(30_000);
        let got = self.object(req, None, label, "reading what the sign-in granted").await?;
        let data = &got["data"];
        if data["is_valid"] == false {
            return Err(Trouble::new(
                TroubleKind::Revoked,
                format!("{label} says the sign-in is no longer valid. Sign in again."),
            )
            .into());
        }
        let mut out = vec![];
        for g in super::items(&data["granular_scopes"]) {
            let targets = super::items(&g["target_ids"])
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            out.push((str(&g["scope"]).unwrap_or("").to_owned(), targets));
        }
        for scope in super::items(&data["scopes"]).iter().filter_map(Value::as_str) {
            if !out.iter().any(|(name, _)| name == scope) {
                out.push((scope.to_owned(), vec![]));
            }
        }
        Ok(out)
    }
}

pub fn error(e: CallError) -> Error {
    match e {
        CallError::Other(e) => e,
        other => Error::other(other.to_string()),
    }
}
