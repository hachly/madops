// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, js_number};
use madops_base::seams::calendar_providers::{CopyChange, OutsideError, OutsideEvent};
use madops_base::seams::code_runtime::{Network, internet_network};
use madops_base::seams::networks::{Answer, Call, Method, Trouble, TroubleKind, caller_for, kind_of_status, num, retry_after, str};
use madops_base::shared::js::{is_space, slice};
use madops_base::url::{Url, form_urlencoded};
use serde_json::Value;
use std::sync::Arc;

use crate::{Access, Driver, Result};

pub fn refused(message: impl Into<String>) -> OutsideError {
    Trouble::new(TroubleKind::Refused, message).into()
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub fn link_on(url: &str, host: &str) -> Option<Url> {
    let link = Url::parse(url).ok()?;
    let name = link.host_str()?;
    (link.scheme() == "https" && (name == host || name.ends_with(&format!(".{host}")))).then_some(link)
}

pub fn iso(text: &str) -> Result<String> {
    Ok(iso_ms(date_parse(text).ok_or_else(|| Error::other("Invalid time value"))?))
}

pub fn basic(id: &str, secret: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{id}:{secret}")))
}

pub fn query(pairs: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish()
}

pub fn form(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
}

pub fn auth(method: Method, url: impl Into<String>, header: &str) -> Call {
    Call { headers: vec![("authorization".into(), header.into())], ..Call::new(method, url) }
}

pub fn big(call: Call) -> Call {
    Call { max_bytes: Some(16 * 1024 * 1024), timeout_ms: Some(30_000), ..call }
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Target {
    Calendar,
    Event,
}

pub fn trouble(answer: &Answer, what: &str, target: Option<Target>) -> OutsideError {
    let body = answer.json();
    let error = &body["error"];
    let reasons: Vec<_> = list(&error["errors"]).iter().map(|e| str(&e["reason"]).unwrap_or("")).collect();
    let code =
        error.as_str().or_else(|| str(&error["code"])).or_else(|| str(&error["status"])).map(String::from).or_else(|| body["code"].as_f64().map(js_number));
    let message = str(&error["message"])
        .or_else(|| str(&body["error_description"]))
        .or_else(|| str(&body["message"]))
        .or_else(|| error.as_str())
        .map(String::from)
        .unwrap_or_else(|| slice(&answer.text(), 0, Some(200)));
    let status = answer.status;
    if matches!(status, 400 | 401) && code.as_deref() == Some("invalid_client") {
        return Trouble::new(
            TroubleKind::Unavailable,
            format!("{what}: {status} this server's app was refused (invalid_client: {message}); fix its client id and secret"),
        )
        .with_code(code)
        .into();
    }
    let kind = if status == 400 && code.as_deref() == Some("invalid_grant") {
        TroubleKind::Revoked
    } else if status == 403 && reasons.iter().any(|s| s.to_ascii_lowercase().contains("ratelimit")) {
        TroubleKind::Throttled
    } else {
        kind_of_status(status)
    };
    let denied = |s: &str| {
        ["forbidden", "insufficientPermissions", "requiredAccessLevel", "PERMISSION_DENIED", "ErrorAccessDenied", "accessDenied"]
            .iter()
            .any(|v| s.eq_ignore_ascii_case(v))
    };
    let permission = if reasons.is_empty() { denied(code.as_deref().unwrap_or("forbidden")) } else { reasons.iter().any(|r| denied(r)) };
    let error = Trouble::new(kind, format!("{what}: {status} {message}")).with_code(code).with_retry_after(retry_after(answer));
    if (target == Some(Target::Calendar) && kind == TroubleKind::Gone) || (target.is_some() && status == 403 && kind != TroubleKind::Throttled && permission) {
        OutsideError::WriteRefused(error)
    } else {
        error.into()
    }
}

pub fn ok(status: u16) -> bool {
    (200..300).contains(&status)
}

pub fn copy_answer(answer: Answer, what: &str, target: Target) -> Result<Value> {
    if !ok(answer.status) {
        return Err(trouble(&answer, what, Some(target)));
    }
    Ok(answer.json())
}

impl Driver {
    fn network(&self) -> Result<Arc<dyn Network>> {
        #[cfg(feature = "harness")]
        if let Some(bridge) = madops_base::harness::bridge(&self.p.seams) {
            let calendar = crate::harness::CalendarBridge(bridge);
            return Ok(Arc::new(madops_base::seams::code_runtime::BridgedNetwork(Arc::new(calendar))));
        }
        Ok(internet_network(&self.p.seams)?)
    }

    pub async fn send(&self, call: Call) -> Result<Answer> {
        let hosts: &[&str] = match self.name {
            "google" | "google-meet" => &["oauth2.googleapis.com", "www.googleapis.com", "meet.googleapis.com"],
            "outlook" | "teams" => &["login.microsoftonline.com", "graph.microsoft.com"],
            "zoom" => &["zoom.us", "api.zoom.us"],
            _ => &crate::icloud::HOSTS.iter().map(String::as_str).collect::<Vec<_>>(),
        };
        Ok(caller_for(self.network()?, hosts)(call).await?)
    }

    pub async fn api(&self, call: Call, what: &str, also: &[u16]) -> Result<Answer> {
        let answer = self.send(call).await?;
        if ok(answer.status) || also.contains(&answer.status) {
            return Ok(answer);
        }
        Err(trouble(&answer, what, None))
    }

    pub async fn json(&self, call: Call, what: &str) -> Result<Value> {
        Ok(self.api(call, what, &[]).await?.json())
    }

    pub fn tokens(&self, body: &Value, what: &str) -> Result<Access> {
        let token = str(&body["access_token"]).ok_or_else(|| refused(format!("{what}: no access token")))?;
        let seconds = num(&body["expires_in"]).filter(|s| *s > 0.0).unwrap_or(3600.0);
        Ok(Access { header: format!("Bearer {token}"), until: self.p.now().saturating_add((seconds * 1000.0) as i64), rotated: None })
    }

    pub fn rotated(&self, body: &Value, what: &str, sealed: &str) -> Result<Access> {
        let mut access = self.tokens(body, what)?;
        access.rotated = str(&body["refresh_token"]).filter(|t| *t != sealed).map(String::from);
        Ok(access)
    }
}

pub fn scopes(body: &Value) -> Vec<&str> {
    str(&body["scope"]).unwrap_or("").split(|c| c == ',' || is_space(c)).filter(|s| !s.is_empty()).collect()
}

#[derive(Default)]
pub struct Events {
    busy: Vec<OutsideEvent>,
    copies: Vec<OutsideEvent>,
}

impl Events {
    pub fn add(&mut self, id: &str, calendar_id: &str, start: String, end: String, title: Option<&str>, copy: Option<CopyChange>) {
        let dest = if copy.is_some() { &mut self.copies } else { &mut self.busy };
        dest.push(OutsideEvent { id: id.into(), calendar_id: calendar_id.into(), start, end, title: copy.is_none().then(|| title.map(String::from)), copy });
    }

    pub fn all(mut self) -> Vec<OutsideEvent> {
        self.busy.append(&mut self.copies);
        self.busy
    }
}
