// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceContext {
    pub service: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestContext {
    pub method: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<RequestContext>,
}

static WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z]+(?:[-_.][a-z]+)*$").expect("words pattern"));

pub fn logged_path(path: &str) -> String {
    let bare = path.split(['?', '#']).next().unwrap_or("");
    bare.split('/')
        .map(|segment| if segment.contains('@') || segment.contains("%40") || (crate::js::len16(segment) >= 12 && !WORDS.is_match(segment)) { ":token" } else { segment })
        .collect::<Vec<_>>()
        .join("/")
}

pub const REPORTED_ERROR_TYPE: &str = "type.googleapis.com/google.devtools.clouderrorreporting.v1beta1.ReportedErrorEvent";

pub enum LoggedError<'a> {
    Error { message: &'a str, stack: Option<&'a str> },
    Text(&'a str),
    Value(&'a Value),
}

static STACK: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"\n{}+at ", crate::js::SPACE_CLASS)).expect("stack pattern"));

fn stack_of<'a>(error: Option<&LoggedError<'a>>) -> Option<&'a str> {
    match error {
        Some(LoggedError::Error { stack: Some(stack), .. }) if STACK.is_match(stack) => Some(stack),
        _ => None,
    }
}

fn words_of(error: &LoggedError<'_>) -> String {
    match error {
        LoggedError::Error { message, .. } => (*message).to_owned(),
        LoggedError::Text(text) => (*text).to_owned(),
        LoggedError::Value(value) => crate::js::stringify(value),
    }
}

pub fn error_entry(service: &ServiceContext, what: &str, error: Option<&LoggedError<'_>>, context: &ErrorContext, fields: &Map<String, Value>) -> Map<String, Value> {
    let stack = stack_of(error);
    let mut out = fields.clone();
    out.insert("severity".to_owned(), json!("ERROR"));
    out.insert("message".to_owned(), json!(what));
    match (stack, error) {
        (Some(stack), _) => {
            out.insert("stack_trace".to_owned(), json!(stack));
        }
        (None, Some(error)) => {
            out.insert("error".to_owned(), json!(words_of(error)));
        }
        (None, None) => {}
    }
    out.insert("@type".to_owned(), json!(REPORTED_ERROR_TYPE));
    out.insert("serviceContext".to_owned(), json!({ "service": service.service, "version": service.version }));
    let mut inner = Map::new();
    if let Some(request) = &context.request {
        let mut http = Map::new();
        http.insert("method".to_owned(), json!(request.method));
        http.insert("url".to_owned(), json!(logged_path(&request.path)));
        if let Some(status) = request.status {
            http.insert("responseStatusCode".to_owned(), json!(status));
        }
        inner.insert("httpRequest".to_owned(), Value::Object(http));
    }
    if stack.is_none() {
        inner.insert("reportLocation".to_owned(), json!({ "functionName": context.tool.as_deref().unwrap_or(what) }));
    }
    out.insert("context".to_owned(), Value::Object(inner));
    if let Some(tool) = &context.tool {
        out.insert("tool".to_owned(), json!(tool));
    }
    out
}
