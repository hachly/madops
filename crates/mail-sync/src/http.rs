// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::db::DbError;
use madops_base::error::Error;
use madops_base::front::http_client::{FetchError, FetchOptions, Response, fetch};
use madops_base::js::date_parse;
use madops_base::json::{normalize_numbers, stringify};
use madops_base::outside::google_refused_us;
use madops_base::seams::mail_sync::SendOutcome;
use madops_base::shared::js::{number, slice};
use madops_base::url::form_urlencoded;
use regex::Regex;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    RateLimited,
    Unauthorized,
    Revoked,
    Gone,
    Refused,
    Ours,
    Unavailable,
    Other,
}

#[derive(Clone, Debug)]
pub struct Failure {
    pub kind: Kind,
    pub message: String,
    pub status: Option<u16>,
    pub retry_after: Option<f64>,
    pub unconnected: bool,
}

pub type Result<T> = std::result::Result<T, Failure>;

impl Failure {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), status: None, retry_after: None, unconnected: false }
    }

    pub fn refused(message: impl Into<String>) -> Self {
        Self::new(Kind::Refused, message)
    }

    pub fn ours(message: impl Into<String>) -> Self {
        Self { retry_after: Some(300_000.), ..Self::new(Kind::Ours, message) }
    }

    pub fn status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    pub fn wait_ms(&self, fallback: i64) -> i64 {
        self.retry_after.map_or(fallback, |ms| ms as i64)
    }

    pub fn throttled(&self) -> SendOutcome {
        SendOutcome::Throttled { retry_after_seconds: self.retry_after.map(|ms| (ms / 1000.).ceil() as i64) }
    }

    pub fn send_result(self, writing: bool) -> Result<SendOutcome> {
        match self.kind {
            Kind::Unauthorized | Kind::Ours | Kind::Other => Err(self),
            Kind::RateLimited => Ok(self.throttled()),
            Kind::Unavailable if writing => Ok(SendOutcome::Uncertain),
            Kind::Unavailable => Ok(SendOutcome::NotWritten),
            _ => Ok(SendOutcome::Refused { reason: self.message, code: self.status.map(|s| s.to_string()) }),
        }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::new(Kind::Other, error.to_string())
    }
}

impl From<DbError> for Failure {
    fn from(error: DbError) -> Self {
        Error::from(error).into()
    }
}

impl From<Failure> for Error {
    fn from(error: Failure) -> Self {
        Error::other(error.message)
    }
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}

pub fn numeric(value: &Value) -> f64 {
    match value {
        Value::Null => 0.,
        Value::Bool(b) => i32::from(*b) as f64,
        Value::String(s) => number(s),
        Value::Array(a) if a.is_empty() => 0.,
        Value::Array(a) if a.len() == 1 => numeric(&a[0]),
        _ => value.as_f64().unwrap_or(f64::NAN),
    }
}

fn retry_after(answer: &Response, text: &str, now: i64) -> Option<f64> {
    static RETRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)retry after ([0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z)").unwrap());
    if let Some(header) = answer.header("retry-after") {
        let seconds = number(header);
        if seconds.is_finite() {
            return Some((seconds * 1000.).max(0.));
        }
        if let Some(at) = date_parse(header) {
            return Some((at - now).max(0) as f64);
        }
    }
    date_parse(&RETRY.captures(text)?[1]).map(|at| (at - now).max(0) as f64)
}

fn parse(text: &str) -> Value {
    serde_json::from_str::<Value>(text).ok().filter(Value::is_object).map(normalize_numbers).unwrap_or_else(|| json!({}))
}

pub fn failure(answer: &Response, now: i64, what: &str) -> Failure {
    let status = answer.status;
    let text = answer.text();
    let body = parse(&text);
    let error = &body["error"];
    let reason =
        error["message"].as_str().or_else(|| body["error_description"].as_str()).or_else(|| error.as_str()).map(str::to_owned).unwrap_or_else(|| slice(&text, 0, Some(200)));
    let limited = status == 403 && list(&error["errors"]).iter().any(|e| e["reason"].as_str().is_some_and(|r| r.to_ascii_lowercase().contains("ratelimit")));
    let kind = match status {
        _ if limited || status == 429 => Kind::RateLimited,
        403 if google_refused_us(error) => return Failure::ours(format!("{what}: {status} {reason}")).status(status),
        401 => Kind::Unauthorized,
        404 | 410 => Kind::Gone,
        500.. => Kind::Unavailable,
        _ => Kind::Refused,
    };
    let mut failed = Failure::new(kind, format!("{what}: {status} {reason}")).status(status);
    if matches!(kind, Kind::RateLimited | Kind::Unavailable) {
        failed.retry_after = retry_after(answer, &text, now);
    }
    failed
}

pub fn form(fields: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish()
}

pub enum Client {
    Live,
    #[cfg(feature = "harness")]
    Bridged(madops_base::seams::mail_sync::bridged::BridgedFetch),
}

impl Client {
    pub fn call(&self) -> Call<'_> {
        Call { client: self, options: FetchOptions::default() }
    }

    pub fn token(&self, access: &str) -> Call<'_> {
        self.call().header("authorization", &format!("Bearer {access}"))
    }

    pub fn form(&self, fields: &[(&str, &str)]) -> Call<'_> {
        let mut call = self.call().header("content-type", "application/x-www-form-urlencoded");
        call.options.body = Some(form(fields).into_bytes());
        call
    }
}

pub struct Call<'a> {
    client: &'a Client,
    options: FetchOptions,
}

impl Call<'_> {
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.options.headers.push((name.into(), value.into()));
        self
    }

    pub fn method(mut self, method: &str) -> Self {
        self.options.method = Some(method.to_owned());
        self
    }

    pub fn json(mut self, body: Value) -> Self {
        self.options.body = Some(stringify(&body).into_bytes());
        self.header("content-type", "application/json")
    }

    pub async fn send(self, url: &str) -> Result<Response> {
        let Self { client, mut options } = self.header("accept", "application/json");
        if options.body.is_some() && options.method.is_none() {
            options.method = Some("POST".into());
        }
        let unavailable = |err: String| Failure::new(Kind::Unavailable, format!("{url}: {err}"));
        match client {
            Client::Live => fetch(url, options).await.map_err(|err| Failure { unconnected: err == FetchError::Unconnected, ..unavailable(err.to_string()) }),
            #[cfg(feature = "harness")]
            Client::Bridged(bridge) => {
                let method = options.method.as_deref().unwrap_or("GET");
                let answer = bridge.fetch(url, method, &options.headers, options.body.as_deref()).await.map_err(|err| unavailable(err.to_string()))?;
                Ok(Response { url: url.into(), status: answer.status, headers: answer.headers, body: answer.body })
            }
        }
    }

    pub async fn read(self, url: &str, now: i64, what: &str) -> Result<Value> {
        let answer = self.send(url).await?;
        if !(200..300).contains(&answer.status) {
            return Err(failure(&answer, now, what));
        }
        Ok(parse(&answer.text()))
    }
}
