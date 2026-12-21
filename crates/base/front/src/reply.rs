// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use axum::body::Body;
use axum::http::{HeaderName, HeaderValue, Response, StatusCode};
use madops_base_core::error::{OutsideToolError, ToolError};
use madops_base_core::json::{js_number, stringify};
use serde_json::{Value, json};

pub type Answer = Response<Body>;

#[derive(Default)]
pub struct Reply {
    headers: Vec<(String, String)>,
}

impl Reply {
    pub fn header(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        match self.headers.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            Some(slot) => slot.1 = value,
            None => self.headers.push((name.to_owned(), value)),
        }
    }

    pub fn append(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        match self.headers.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            Some(slot) => slot.1 = format!("{}, {value}", slot.1),
            None => self.headers.push((name.to_owned(), value)),
        }
    }

    pub fn json(self, status: u16, body: &Value) -> Answer {
        self.body(status, Some("application/json"), stringify(body).into_bytes())
    }

    pub fn empty(self, status: u16) -> Answer {
        self.raw(status, None)
    }

    pub fn body(mut self, status: u16, content_type: Option<&str>, bytes: Vec<u8>) -> Answer {
        if let Some(kind) = content_type {
            if !self.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("content-type")) {
                self.headers.push(("content-type".into(), kind.into()));
            }
        }
        self.raw(status, Some(bytes))
    }

    fn raw(self, status: u16, bytes: Option<Vec<u8>>) -> Answer {
        let mut response = Response::new(bytes.map_or_else(Body::empty, Body::from));
        *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        for (name, value) in self.headers {
            if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(&value)) {
                response.headers_mut().append(name, value);
            }
        }
        response
    }

    pub fn outside_error(mut self, error: &OutsideToolError) -> Answer {
        if let Some(seconds) = error.retry_after_seconds() {
            self.header("Retry-After", js_number(seconds));
        }
        self.json(error.status(), &json!({ "error": error.body() }))
    }

    pub fn error(mut self, error: &ToolError) -> Answer {
        if let Some(seconds) = error.retry_after_seconds() {
            self.header("Retry-After", js_number(seconds));
        }
        self.json(error.status(), &json!({ "error": error.body() }))
    }
}

pub fn text(status: u16, content: &str) -> Answer {
    Reply::default().body(status, Some("text/plain"), content.as_bytes().to_vec())
}
