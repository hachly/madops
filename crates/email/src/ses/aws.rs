// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use madops_base::Platform;
use madops_base::identity::crypto::{hex, hmac_sha256, sha256_hex};
use madops_base::json::{iso_ms, normalize_numbers, stringify};
use madops_base::seams::declared::email::{AwsAnswer, AwsCall, AwsOutcome, AwsTransport, MayWrite, xml_text};
use madops_base::shared::js::{is_space, slice, trim};
use madops_base::url::form_urlencoded;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
}

pub struct Aws {
    pub region: String,
    pub credentials: Credentials,
    pub platform: Platform,
    pub transport: Arc<dyn AwsTransport>,
    pub china: bool,
}

#[derive(Clone, Debug)]
pub struct Failure {
    pub code: String,
    pub status: u16,
    pub message: String,
}

impl Failure {
    pub fn other(message: impl ToString) -> Self {
        Self { code: String::new(), status: 0, message: message.to_string() }
    }

    pub fn exists(&self) -> bool {
        matches!(self.code.as_str(), "AlreadyExistsException" | "AlreadyExists")
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.code.is_empty() {
            return f.write_str(&self.message);
        }
        write!(f, "{} ({}): {}", self.code, self.status, self.message)
    }
}

pub fn body_of(body: &str) -> Value {
    serde_json::from_str::<Value>(body).ok().filter(|v| v.is_object()).map(normalize_numbers).unwrap_or_else(|| json!({}))
}

pub fn error_code(answer: &AwsAnswer) -> String {
    if let Some(value) = answer.headers.get("x-amzn-errortype").filter(|s| !s.is_empty()) {
        return value.split(':').next().unwrap_or_default().to_owned();
    }
    let body = body_of(&answer.body);
    body["__type"].as_str().or_else(|| body["code"].as_str()).unwrap_or_default().rsplit('#').next().unwrap_or_default().to_owned()
}

pub fn error_message(answer: &AwsAnswer) -> String {
    let body = body_of(&answer.body);
    body["message"].as_str().or_else(|| body["Message"].as_str()).map(str::to_owned).unwrap_or_else(|| slice(&answer.body, 0, Some(300)))
}

const JSON: &str = "application/json";
const FORM: &str = "application/x-www-form-urlencoded; charset=utf-8";

impl Aws {
    fn headers(&self, service: &str, host: &str, method: &str, path: &str, content_type: &str, body: &str) -> BTreeMap<String, String> {
        let iso = iso_ms(self.platform.now());
        let stamp = format!("{}Z", iso[..19].replace(['-', ':'], ""));
        let day = &stamp[..8];
        let mut headers = BTreeMap::from([("host".to_owned(), host.to_owned()), ("x-amz-date".to_owned(), stamp.clone()), ("content-type".to_owned(), content_type.to_owned())]);
        if let Some(token) = self.credentials.session_token.as_ref().filter(|s| !s.is_empty()) {
            headers.insert("x-amz-security-token".into(), token.clone());
        }
        if service == "s3" {
            headers.insert("x-amz-content-sha256".into(), sha256_hex(body));
        }
        let signed = headers.keys().cloned().collect::<Vec<_>>().join(";");
        let lines = headers.iter().map(|(name, value)| format!("{name}:{}\n", value.split(is_space).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" "))).collect::<String>();
        let mut encoded = String::new();
        for b in path.bytes() {
            if b.is_ascii_alphanumeric() || b"/_.~-".contains(&b) { encoded.push(b as char) } else { encoded.push_str(&format!("%{b:02X}")) }
        }
        let canonical = format!("{method}\n{encoded}\n\n{lines}\n{signed}\n{}", sha256_hex(body));
        let scope = format!("{day}/{}/{service}/aws4_request", self.region);
        let to_sign = format!("AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}", sha256_hex(&canonical));
        let mut key = format!("AWS4{}", self.credentials.secret_access_key).into_bytes();
        for part in [day, &self.region, service, "aws4_request"] {
            key = hmac_sha256(&key, part.as_bytes());
        }
        let signature = hex(&hmac_sha256(&key, to_sign.as_bytes()));
        headers.insert("authorization".into(), format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}", self.credentials.access_key_id));
        headers
    }

    pub async fn send(&self, service: &str, method: &str, path: &str, body: &str, timeout_ms: u64, may_write: Option<MayWrite>) -> AwsOutcome {
        let name = if service == "ses" { "email" } else { service };
        let host = format!("{name}.{}.amazonaws.com{}", self.region, if self.china { ".cn" } else { "" });
        let headers = self.headers(service, &host, method, path, if path == "/" { FORM } else { JSON }, body);
        self.transport.send(AwsCall { host, method: method.to_owned(), path: path.to_owned(), headers, body: body.as_bytes().to_vec(), timeout_ms, may_write }).await
    }

    pub async fn object(&self, bucket: &str, key: &str) -> Result<Vec<u8>, Failure> {
        let host = format!("{bucket}.s3.{}.amazonaws.com{}", self.region, if self.china { ".cn" } else { "" });
        let path = format!("/{key}");
        for wait in [Some(500), Some(2000), None] {
            let headers = self.headers("s3", &host, "GET", &path, JSON, "");
            let call = AwsCall { host: host.clone(), method: "GET".into(), path: path.clone(), headers, body: vec![], timeout_ms: 30_000, may_write: None };
            let error = match self.transport.send(call).await {
                AwsOutcome::Answered(a) if a.status == 200 => return Ok(a.bytes),
                AwsOutcome::Answered(a) => Failure {
                    code: xml_text(&a.body, "Code").unwrap_or_else(|| "Error".into()),
                    status: a.status,
                    message: xml_text(&a.body, "Message").unwrap_or_else(|| slice(&a.body, 0, Some(300))),
                },
                _ => Failure { code: "NoAnswer".into(), status: 0, message: format!("S3 gave no answer for {key}") },
            };
            let Some(ms) = wait.filter(|_| matches!(error.status, 0 | 429 | 500..) || error.code == "SlowDown") else { return Err(error) };
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        unreachable!()
    }

    async fn managed(&self, service: &str, method: &str, path: &str, body: &str, what: &str) -> Result<String, Failure> {
        for wait in [Some(500), Some(2000), None] {
            let error = match self.send(service, method, path, body, 10_000, None).await {
                AwsOutcome::Answered(a) if (200..300).contains(&a.status) => return Ok(a.body),
                AwsOutcome::Answered(a) if path == "/" => Failure {
                    code: xml_text(&a.body, "Code").unwrap_or_else(|| "Error".into()),
                    status: a.status,
                    message: xml_text(&a.body, "Message").unwrap_or_else(|| slice(&a.body, 0, Some(300))),
                },
                AwsOutcome::Answered(a) => {
                    let code = error_code(&a);
                    Failure { code: if code.is_empty() { "Error".into() } else { code }, status: a.status, message: error_message(&a) }
                }
                _ => Failure { code: "NoAnswer".into(), status: 0, message: format!("{what}: AWS gave no answer") },
            };
            let retry = matches!(error.status, 0 | 429 | 500..)
                || matches!(error.code.as_str(), "Throttling" | "ThrottlingException" | "TooManyRequestsException" | "RequestLimitExceeded");
            let Some(ms) = wait.filter(|_| retry) else { return Err(error) };
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        unreachable!()
    }

    pub async fn json(&self, method: &str, path: &str, body: Value) -> Result<Value, Failure> {
        let data = if body.is_null() { String::new() } else { stringify(&body) };
        let answer = self.managed("ses", method, path, &data, &format!("{method} {path}")).await?;
        if trim(&answer).is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_str(&answer).map(normalize_numbers).map_err(Failure::other)
    }

    pub async fn query(&self, service: &str, action: &str, params: &[(&str, &str)]) -> Result<String, Failure> {
        let version = match service {
            "sns" => "2010-03-31",
            "sts" => "2011-06-15",
            _ => "2010-12-01",
        };
        let form = form_urlencoded::Serializer::new(String::new()).append_pair("Action", action).append_pair("Version", version).extend_pairs(params.iter().copied()).finish();
        self.managed(service, "POST", "/", &form, action).await
    }
}
