// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{LazyLock, RwLock};

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::json::stringify;
use crate::json::object_of as fields_of;

static SERVICE: RwLock<&'static str> = RwLock::new("api");
pub static VERSION: LazyLock<String> = LazyLock::new(|| std::env::var("MADOS_VERSION").unwrap_or_else(|_| "dev".into()));
static WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z]+(?:[-_.][a-z]+)*$").expect("words pattern"));

pub const REPORTED_ERROR_TYPE: &str = "type.googleapis.com/google.devtools.clouderrorreporting.v1beta1.ReportedErrorEvent";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

impl Severity {
    fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "INFO",
            Severity::Warning => "WARNING",
            Severity::Error => "ERROR",
        }
    }
}

pub fn js_space(c: char) -> bool {
    matches!(c, '\u{0009}'..='\u{000D}' | '\u{0020}' | '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}')
}

pub fn js_trim(text: &str) -> &str {
    text.trim_matches(js_space)
}

pub fn log_as(role: &str) {
    let service = match role {
        "worker" => "worker",
        "migrate" => "migrate",
        _ => "api",
    };
    *SERVICE.write().unwrap_or_else(std::sync::PoisonError::into_inner) = service;
}

fn service() -> &'static str {
    *SERVICE.read().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn logged_path(path: &str) -> String {
    let bare = path.split(['?', '#']).next().unwrap_or("");
    bare.split('/')
        .map(|segment| if segment.contains('@') || segment.contains("%40") || (segment.encode_utf16().count() >= 12 && !WORDS.is_match(segment)) { ":token" } else { segment })
        .collect::<Vec<_>>()
        .join("/")
}

pub struct Failed<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub status: Option<u16>,
}

pub fn error_line(message: &str, error: Option<&str>, request: Option<&Failed<'_>>, fields: Map<String, Value>) -> String {
    let mut out = fields;
    out.insert("severity".into(), json!("ERROR"));
    out.insert("message".into(), json!(message));
    if let Some(error) = error {
        out.insert("error".into(), json!(error));
    }
    out.insert("@type".into(), json!(REPORTED_ERROR_TYPE));
    out.insert("serviceContext".into(), json!({ "service": service(), "version": *VERSION }));
    let mut inner = Map::new();
    if let Some(request) = request {
        let mut http = Map::new();
        http.insert("method".into(), json!(request.method));
        http.insert("url".into(), json!(logged_path(request.path)));
        if let Some(status) = request.status {
            http.insert("responseStatusCode".into(), json!(status));
        }
        inner.insert("httpRequest".into(), Value::Object(http));
    }
    inner.insert("reportLocation".into(), json!({ "functionName": message }));
    out.insert("context".into(), Value::Object(inner));
    stringify(&Value::Object(out))
}

pub fn line(severity: Severity, message: &str, fields: Value) -> String {
    let mut out = Map::new();
    out.insert("severity".into(), json!(severity.as_str()));
    out.insert("message".into(), json!(message));
    for (key, value) in fields_of(fields) {
        out.insert(key, value);
    }
    stringify(&Value::Object(out))
}

pub fn blocking<T>(work: impl FnOnce() -> T) -> T {
    if tokio::runtime::Handle::try_current().is_ok_and(|rt| rt.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread) {
        tokio::task::block_in_place(work)
    } else {
        work()
    }
}

pub fn output(line: &str) {
    blocking(|| println!("{line}"));
}

pub fn log(severity: Severity, message: &str, fields: Value) {
    if severity != Severity::Error {
        output(&line(severity, message, fields));
        return;
    }
    let mut rest = fields_of(fields);
    let error = rest.remove("error").map(|error| match error {
        Value::String(text) => text,
        Value::Object(map) if map.get("message").is_some_and(Value::is_string) => map.get("message").and_then(Value::as_str).unwrap_or_default().to_owned(),
        other => stringify(&other),
    });
    output(&error_line(message, error.as_deref(), None, rest));
}

pub fn report_error(source: &str, error: &str) {
    let mut fields = Map::new();
    fields.insert("source".into(), json!(source));
    output(&error_line(&format!("{source} failed"), Some(error), None, fields));
}
