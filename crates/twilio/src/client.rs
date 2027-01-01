// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::LazyLock;

use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::error::Error;
use madops_base::js::js_keys;
use madops_base::json::{normalize_numbers, stringify};
use madops_base::seams::declared::email::MayWrite;
use madops_base::seams::declared::twilio::StagedFile;
use madops_base::seams::twilio::{HttpRequest, TransportError, socket_transport};
use madops_base::shared::{
    js::{number, trim},
    with_details,
};
use madops_base::url::{Url, form_urlencoded};
use madops_base::z::value_string;
use regex::Regex;
use serde_json::Value;

use crate::{Twilio, settings::Parent};

static ACCOUNT_IN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/2010-04-01/Accounts/(AC[0-9a-f]{32})(?:[/.]|$)").unwrap());
static ACCOUNT_FILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/2010-04-01/Accounts/(AC[0-9a-f]{32})/(?:Messages/(?:MM|SM)[0-9a-f]{32}/Media/ME[0-9a-f]{32}|Recordings/RE[0-9a-f]{32}\.mp3)$").unwrap()
});
const TIMEOUT: u64 = 15_000;

#[derive(Clone, Debug)]
pub struct TwilioError {
    pub status: u16,
    pub message: String,
    pub code: Option<String>,
    pub retry_after_seconds: Option<f64>,
    pub not_written: bool,
    pub not_account_file: bool,
}

impl TwilioError {
    pub fn new(status: u16, message: impl Into<String>, code: Option<String>) -> Self {
        Self {
            status,
            message: message.into(),
            code,
            retry_after_seconds: None,
            not_written: false,
            not_account_file: false,
        }
    }
    fn transport(message: impl Into<String>) -> Self {
        Self::new(0, message, None)
    }
    fn not_written(message: impl Into<String>) -> Self {
        Self {
            not_written: true,
            ..Self::transport(message)
        }
    }
    pub fn unanswered(&self) -> bool {
        (self.status == 0 && !self.not_written) || self.status >= 500
    }
    fn not_account_file(message: &str) -> Self {
        Self {
            not_account_file: true,
            ..Self::transport(message)
        }
    }
}
impl std::fmt::Display for TwilioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for TwilioError {}
impl From<TransportError> for TwilioError {
    fn from(error: TransportError) -> Self {
        match error {
            TransportError::NotWritten(message) => Self::not_written(message),
            TransportError::Unanswered(message) => Self::transport(message),
        }
    }
}
impl From<Error> for TwilioError {
    fn from(error: Error) -> Self {
        Self::transport(error.to_string())
    }
}
impl From<TwilioError> for Error {
    fn from(error: TwilioError) -> Self {
        Error::other(error.message)
    }
}

pub fn carrier_words(error: &TwilioError, lead: Option<&str>) -> String {
    let start = lead.map(|s| format!("{s} ")).unwrap_or_default();
    if error.status == 0 {
        return format!("{start}The carrier could not be reached; try again.");
    }
    let plain = match error.code.as_deref() {
        Some("21421") => "The carrier does not take this number as written. Search again and pick one it offers.",
        Some("21422") => "This number was just taken by someone else, so it cannot be bought. Search again and pick another.",
        Some("21452") => "The carrier has no numbers in that area code right now. Try another area code, or search without one.",
        Some("21615") => "Numbers here need an address in the same country first. Give a local address, then try again.",
        Some("21631") => "The carrier needs the business's address before it sells numbers here. Add the address, then try again.",
        Some("21649") => "Numbers here need your business's papers approved first. Start them from Buy a number, then buy the number.",
        Some("21628") => {
            "The carrier could not find this address. Check the street, city and postal code (and, in the US, the state as its two-letter code), then save it again."
        }
        Some("21714") => "This texting registration holds as many numbers as the carrier allows. Register once more for this number.",
        Some("20003") => "The carrier did not accept the sign-in for this account. Contact support.",
        Some("20429") => "The carrier is busy right now. Wait a minute, then try again.",
        _ if error.status >= 500 => "The carrier could not do it just now; try again in a few minutes.",
        _ => "The carrier refused it. Check the details, then try again, or contact support if it happens again.",
    };
    let detail = error.code.as_ref().map(|code| format!("{code}: {}", error.message));
    with_details(&format!("{start}{plain}"), Some(detail.as_deref().unwrap_or(&error.message)))
}

pub fn registration_words(what: &str, code: Option<&str>) -> String {
    with_details(
        &format!("The carriers did not {what}. Add it to the campaign again, or contact support if it fails again."),
        code.map(|c| format!("Error {c}")).as_deref(),
    )
}

fn basic(username: &str, password: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{username}:{password}")))
}

fn encode_form(form: &Value) -> String {
    let mut encoded = form_urlencoded::Serializer::new(String::new());
    if let Some(obj) = form.as_object() {
        for name in js_keys(obj) {
            match &obj[name] {
                Value::Null => continue,
                Value::Array(list) => {
                    for item in list {
                        encoded.append_pair(name, &value_string(item));
                    }
                }
                value => {
                    encoded.append_pair(name, &value_string(value));
                }
            }
        }
    }
    encoded.finish()
}

fn crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n")
}

fn quote(text: &str) -> String {
    text.replace('\n', "%0A").replace('\r', "%0D").replace('"', "%22")
}

pub struct Call {
    host: &'static str,
    method: &'static str,
    path: String,
    query: String,
    content_type: Option<String>,
    body: Vec<u8>,
    parent: Option<String>,
    auth: Option<String>,
    timeout: u64,
    pub before_write: Option<MayWrite>,
}

impl Call {
    pub fn new(method: &'static str, path: impl Into<String>) -> Self {
        Self {
            host: "api",
            method,
            path: path.into(),
            query: String::new(),
            body: vec![],
            content_type: None,
            parent: None,
            auth: None,
            timeout: TIMEOUT,
            before_write: None,
        }
    }
    pub fn host(mut self, host: &'static str) -> Self {
        self.host = host;
        self
    }
    pub fn parent(mut self, parent: &str) -> Self {
        self.parent = Some(parent.into());
        self
    }
    pub fn auth(mut self, username: &str, password: &str) -> Self {
        self.auth = Some(basic(username, password));
        self
    }
    pub fn timeout(mut self, timeout: u64) -> Self {
        self.timeout = timeout;
        self
    }
    pub fn query(mut self, query: Value) -> Self {
        self.query = encode_form(&query);
        self
    }
    pub fn form(mut self, form: Value) -> Self {
        self.content_type = Some("application/x-www-form-urlencoded".into());
        self.body = encode_form(&form).into_bytes();
        self
    }
    pub fn json(mut self, json: Value) -> Self {
        self.content_type = Some("application/json".into());
        self.body = stringify(&json).into_bytes();
        self
    }
    pub fn multipart(mut self, fields: Value, file_field: &str, file_name: &str, content_type: &str, content: Vec<u8>) -> Self {
        let boundary = format!("----formdata-undici-0{:011}", rand::random::<u64>() % 100_000_000_000);
        let prefix = format!("--{boundary}\r\nContent-Disposition: form-data; name=");
        let mut header = String::new();
        if let Some(fields) = fields.as_object() {
            for name in js_keys(fields) {
                header.push_str(&format!("{prefix}\"{}\"\r\n\r\n{}\r\n", quote(&crlf(name)), crlf(&value_string(&fields[name]))));
            }
        }
        header.push_str(&format!("{prefix}\"{}\"", quote(&crlf(file_field))));
        if !file_name.is_empty() {
            header.push_str(&format!("; filename=\"{}\"", quote(file_name)));
        }
        let kind = if !content_type.is_empty() && content_type.bytes().all(|b| (32..=126).contains(&b)) {
            content_type.to_ascii_lowercase()
        } else {
            "application/octet-stream".into()
        };
        header.push_str(&format!("\r\nContent-Type: {kind}\r\n\r\n"));
        self.body = header.into_bytes();
        self.body.extend(content);
        self.body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        self.content_type = Some(format!("multipart/form-data; boundary={boundary}"));
        self
    }
}

impl Twilio {
    async fn auth_for(&self, account: Option<&str>) -> Result<String, TwilioError> {
        let sign_in = |p: &Parent| basic(&p.username, &p.password);
        let main = &self.settings.main;
        if let Some(account) = account
            && account != main.account_sid
        {
            let parent = self.parent_of(account).await?;
            if let Some(light) = &self.settings.light
                && parent == light.account_sid
            {
                return Ok(sign_in(light));
            }
            if parent == account {
                let connection = self.find_connection(account).await?;
                return match connection.as_ref().and_then(|c| c.secrets.first()) {
                    Some(token) => Ok(basic(account, token)),
                    None => Err(TwilioError::new(401, "This Twilio account is not connected any more.", Some("20003".into()))),
                };
            }
        }
        Ok(sign_in(main))
    }

    fn address(&self, host: &str) -> String {
        self.settings.api.replace("{host}", host)
    }

    pub async fn request(&self, mut call: Call) -> Result<Value, TwilioError> {
        let host = match call.host {
            "numbersUpload" => "numbers-upload",
            "api" | "messaging" | "trusthub" | "lookups" | "numbers" | "voice" | "events" | "pricing" => call.host,
            _ => return Err(TwilioError::not_written("Unknown carrier host")),
        };
        if !call.path.starts_with('/') {
            return Err(TwilioError::not_written("Invalid URL"));
        }
        let auth = match call.auth {
            Some(value) => value,
            None => {
                let account = call.parent.as_deref().or_else(|| ACCOUNT_IN.captures(&call.path)?.get(1).map(|m| m.as_str()));
                self.auth_for(account).await?
            }
        };
        let mut headers = BTreeMap::from([("authorization".into(), auth), ("accept".into(), "application/json".into())]);
        let body = call.content_type.map(|kind| {
            headers.insert("content-type".into(), kind);
            call.body
        });
        if !call.query.is_empty() {
            call.path.push('?');
            call.path.push_str(&call.query);
        }
        let answer = socket_transport(HttpRequest {
            method: call.method.into(),
            url: format!("{}{}", self.address(host), call.path),
            headers,
            body,
            timeout_ms: call.timeout,
            before_write: call.before_write,
            max_bytes: None,
        })
        .await?;
        let json = serde_json::from_str(&String::from_utf8_lossy(&answer.body)).map(normalize_numbers).unwrap_or(Value::Null);
        if (200..300).contains(&answer.status) {
            return Ok(json);
        }
        let code = match &json["code"] {
            v @ (Value::Number(_) | Value::String(_)) => Some(value_string(v)),
            _ => None,
        };
        let message = json["message"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("The carrier answered {}.", answer.status));
        let mut error = TwilioError::new(answer.status, message, code);
        error.retry_after_seconds = answer.headers.get("retry-after").map(|s| number(s)).filter(|n| n.is_finite() && *n > 0.0);
        Err(error)
    }

    pub async fn request_twice(&self, ask: impl Fn() -> Call) -> Result<Value, TwilioError> {
        match self.request(ask()).await {
            Err(error) if error.status >= 500 || error.status == 429 => {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                self.request(ask()).await
            }
            done => done,
        }
    }

    pub async fn fetch_file(&self, link: &str, max_bytes: usize, account: &str, token: &str) -> Result<StagedFile, TwilioError> {
        let mut target = Url::parse(link).map_err(|_| TwilioError::not_account_file("The file address is not a URL."))?;
        if target.origin().ascii_serialization() != "https://api.twilio.com"
            || !target.username().is_empty()
            || target.password().is_some()
            || target.query().is_some_and(|s| !s.is_empty())
            || target.fragment().is_some_and(|s| !s.is_empty())
            || ACCOUNT_FILE.captures(target.path()).and_then(|c| c.get(1)).map(|m| m.as_str()) != Some(account)
        {
            return Err(TwilioError::not_account_file(
                "The file address is not one of the posting account's own media or recordings.",
            ));
        }
        target = Url::parse(&format!("{}{}", self.address("api"), target.path())).map_err(|_| TwilioError::not_written("Invalid URL"))?;
        for hop in 0..2 {
            let headers = if hop == 0 {
                BTreeMap::from([("authorization".into(), basic(account, token))])
            } else {
                BTreeMap::new()
            };
            let response = socket_transport(HttpRequest {
                method: "GET".into(),
                url: target.to_string(),
                headers,
                body: None,
                timeout_ms: TIMEOUT,
                before_write: None,
                max_bytes: Some(max_bytes),
            })
            .await?;
            if hop == 0
                && (300..400).contains(&response.status)
                && let Some(next) = response.headers.get("location").filter(|s| !s.is_empty())
            {
                target = target.join(next).map_err(|_| TwilioError::new(0, "Invalid URL", Some("ERR_INVALID_URL".into())))?;
                if target.scheme() != "https" {
                    break;
                }
                continue;
            }
            if !(200..300).contains(&response.status) {
                return Err(TwilioError::new(
                    response.status,
                    format!("The carrier's file answered {}.", response.status),
                    None,
                ));
            }
            let chunked = response.headers.get("transfer-encoding").is_some_and(|v| v.trim_end().to_ascii_lowercase().ends_with("chunked"));
            if !chunked && !response.headers.contains_key("content-length") {
                return Err(TwilioError::new(502, "The carrier's file did not say where it ends.", None));
            }
            let content_type = trim(
                response
                    .headers
                    .get("content-type")
                    .map(String::as_str)
                    .unwrap_or("application/octet-stream")
                    .split(';')
                    .next()
                    .unwrap_or_default(),
            )
            .to_owned();
            return Ok(StagedFile {
                content_type,
                content: response.body,
            });
        }
        Err(TwilioError::new(502, "The carrier's file could not be reached.", None))
    }
}
