// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::front::{
    Incoming,
    log::report_error,
    routes::{HostTest, routes, via_front},
    start::url_host,
};
use madops_base::json::{normalize_numbers, stringify};
use madops_base::kit::{db::ProviderConnection, twilio_signature, twilio_signature_matches};
use madops_base::seams::declared::{
    conversations::NumberUrls,
    twilio::{CarrierMedia, staged_media},
};
use madops_base::shared::{js::slice, refused_for_now};
use madops_base::url::form_urlencoded;
use serde_json::{Map, Value, json};

use crate::{
    Twilio,
    messages::SENDER_REF,
    params::{for_conversations, lacking},
    paths::*,
};

pub struct Verified {
    pub params: Value,
    pub account: ProviderConnection,
}

pub fn form_params(body: &str) -> Option<Value> {
    let mut fields = Map::new();
    for (name, value) in form_urlencoded::parse(body.strip_prefix('?').unwrap_or(body).as_bytes()) {
        if fields.insert(name.into_owned(), Value::String(value.into_owned())).is_some() {
            return None;
        }
    }
    Some(Value::Object(fields))
}

fn same_place(a: &ProviderConnection, b: &ProviderConnection) -> bool {
    a.account_id == b.account_id && a.sub_account_id == b.sub_account_id
}

#[async_trait]
impl NumberUrls for Twilio {
    async fn urls(&self, _path: &str) -> Result<Vec<String>, Error> {
        Ok([TEXTS_PATH, TEXT_STATUS_PATH].iter().map(|path| format!("{}{path}", self.hook_base)).collect())
    }
}

impl Twilio {
    pub async fn deliver(&self, path: &str, body: Value) -> Result<(u16, Value), Error> {
        let target = format!("{}{path}", self.hook_base);
        let request = Request::post(&target)
            .header("content-type", "application/json")
            .body(Body::from(stringify(&body)))
            .map_err(|e| Error::other(e.to_string()))?;
        let answer = via_front(&self.platform.seams)(request).await;
        let status = answer.status().as_u16();
        let bytes = to_bytes(answer.into_body(), usize::MAX).await.map_err(|e| Error::other(e.to_string()))?;
        Ok((status, serde_json::from_slice(&bytes).map(normalize_numbers).unwrap_or(Value::Null)))
    }

    pub async fn verified_post(&self, request: &Incoming, path: &str) -> Result<Option<Verified>, Error> {
        let refuse = |reason: &str| {
            report_error("twilio", &format!("twilio: a post to {path} was refused: {}", slice(reason, 0, Some(500))));
            Ok(None)
        };
        let Some(signature) = request.header("x-twilio-signature").filter(|s| !s.is_empty()) else {
            return refuse("it is not signed");
        };
        if !request
            .header("content-type")
            .is_some_and(|s| s.to_ascii_lowercase().starts_with("application/x-www-form-urlencoded"))
        {
            return refuse("it is not a form");
        }
        let bytes = request.body.as_deref().unwrap_or_default();
        let body = String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes));
        let Some(mut params) = form_params(&body) else {
            return refuse("its form repeats a parameter or names no account");
        };
        let Some(sid) = params["AccountSid"].as_str() else {
            return refuse("its form repeats a parameter or names no account");
        };
        let Some(account) = self.find_connection(sid).await? else {
            return refuse(&format!("no connection holds its account {sid}"));
        };
        let mut url = format!("{}{path}", self.hook_base);
        if let Some(query) = request.url.query().filter(|s| !s.is_empty()) {
            url.push('?');
            url.push_str(query);
        }
        if !twilio_signature_matches(&params, &signature, &account.secrets, std::slice::from_ref(&url)) {
            return refuse("its signature does not match the URL we set with its account's token");
        }
        if let Some(name) = lacking(&mut params, path) {
            return refuse(&format!("it has no {name}"));
        }
        Ok(Some(Verified { params, account }))
    }

    async fn hand(&self, number: &str, params: Value, url: &str, connection: &ProviderConnection) -> Result<Response, Error> {
        let Some(secret) = connection.secrets.first() else {
            return Ok(StatusCode::FORBIDDEN.into_response());
        };
        let pairs: Vec<_> = params
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.as_str(), v.as_str().unwrap_or_default()))
            .collect();
        let signature = twilio_signature(secret, url, &pairs);
        let (status, answer) = self
            .deliver(
                "/conversations/events/receive",
                json!({"provider":"twilio","connection":number,"payload":stringify(&params),"signature":signature}),
            )
            .await?;
        if (200..300).contains(&status) {
            return Ok(([("content-type", "text/xml")], r#"<?xml version="1.0" encoding="UTF-8"?><Response></Response>"#).into_response());
        }
        if refused_for_now(status, answer["error"]["code"].as_str()) {
            return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
        }
        Ok(StatusCode::FORBIDDEN.into_response())
    }

    async fn with_media(&self, mut params: Value, account: &ProviderConnection) -> Value {
        let owner = params["AccountSid"].as_str().unwrap_or_default().to_owned();
        let token = account.secrets.first().map(String::as_str).unwrap_or_default();
        for i in 0..10 {
            let key = format!("MediaUrl{i}");
            let Some(link) = params[&key].as_str().map(str::to_owned) else { break };
            let mut file = self.fetch_file(&link, 5 * 1024 * 1024, &owner, token).await;
            if file.as_ref().is_err_and(|e| !e.not_account_file) {
                file = self.fetch_file(&link, 5 * 1024 * 1024, &owner, token).await;
            }
            params[&key] = match file {
                Ok(file) => {
                    let kind = params[format!("MediaContentType{i}")].as_str().unwrap_or(&file.content_type);
                    Value::String(format!("data:{kind};base64,{}", STANDARD.encode(file.content)))
                }
                Err(error) => {
                    report_error("twilio", &format!("twilio: a file of a text was not fetched: {error}"));
                    Value::String(String::new())
                }
            };
        }
        params
    }

    async fn named_report(&self, params: Value, reference: Option<String>) -> Value {
        let mut params = for_conversations(params, true);
        if let Some(reference) = reference {
            let named = |key: &str| params[key].as_str().unwrap_or_default();
            self.sent(&reference, named("AccountSid"), named("MessageSid")).await;
            params["Reference"] = Value::String(reference);
        }
        params
    }

    async fn text_route(&self, request: &Incoming) -> Result<Response, Error> {
        let path = request.url.path();
        let refused = || Ok(StatusCode::FORBIDDEN.into_response());
        let Some(Verified { params, account }) = self.verified_post(request, path).await? else {
            return refused();
        };
        let url = format!("{}{path}", self.hook_base);
        let status = path == TEXT_STATUS_PATH;
        let reference = request.url.query_pairs().find(|(k, _)| status && k == "ref").map(|(_, v)| v.into_owned());
        let Some(number) = params[if status { "From" } else { "To" }].as_str().map(str::to_owned) else {
            return refused();
        };
        let sid = params["AccountSid"].as_str().unwrap_or_default();
        if status {
            if let Some((_, sender)) = request.url.query_pairs().find(|(k, _)| k == "sender") {
                if !SENDER_REF.is_match(&sender) {
                    return refused();
                }
                let Some(named) = self.stored_sender(&sender).await? else { return refused() };
                let Some(connection) = self.find_connection(&sender).await? else {
                    return refused();
                };
                if number.starts_with('+') || named.account_sid != sid || !same_place(&connection, &account) {
                    return refused();
                }
                let mut filtered = self.named_report(params, reference).await;
                filtered["From"] = Value::String(sender.to_string());
                return self.hand(&sender, filtered, &url, &connection).await;
            }
            if !number.starts_with('+') {
                return refused();
            }
        }
        let Some(connection) = self.find_connection(&number).await? else {
            return refused();
        };
        if !same_place(&connection, &account) || self.number(&number).await?.is_some_and(|n| n.account_sid != sid) {
            return refused();
        }
        if status
            && params["ErrorCode"] == "30034"
            && let Some(held) = self.number(&number).await?
            && let Some(secret) = account.secrets.first()
        {
            let key = format!("unregistered:{}", params["MessageSid"].as_str().unwrap_or_default());
            self.phone_event(sid, secret, &key, "registration", json!({"numberRef":held.reference,"status":"unregistered"})).await?;
        }
        let params = if status { self.named_report(params, reference).await } else { self.with_media(for_conversations(params, false), &account).await };
        self.hand(&number, params, &url, &connection).await
    }
}

pub fn register(platform: &Platform) -> axum::Router {
    let mut routes = routes(platform);
    let Some(twilio) = platform.seams.find::<Twilio>() else {
        return routes.done();
    };
    let host = url_host(&twilio.hook_base).unwrap_or_default();
    let serves: HostTest = Arc::new(move |h| host == h);
    for path in [
        TEXTS_PATH,
        TEXT_STATUS_PATH,
        VOICE_PATH,
        VOICE_STATUS_PATH,
        RECORDING_PATH,
        TRANSCRIPTION_PATH,
        "/twilio/voice/tone",
        "/twilio/voice/notice",
        REVIEWS_PATH,
    ] {
        let service = twilio.clone();
        routes = routes.on(Method::POST, path, Some(serves.clone()), move |request| {
            let service = service.clone();
            async move {
                let result = match path {
                    TEXTS_PATH | TEXT_STATUS_PATH => service.text_route(&request).await,
                    REVIEWS_PATH => service.review_route(&request).await,
                    _ => service.voice_route(&request).await,
                };
                result.unwrap_or_else(|error| {
                    report_error("twilio", &error.to_string());
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                })
            }
        });
    }
    routes
        .on(Method::GET, &format!("{MEDIA_PATH}/*"), Some(serves), move |request| {
            let service = twilio.clone();
            async move {
                let token = request.url.path().get(MEDIA_PATH.len() + 1..).unwrap_or_default();
                service.store.media(token).await.map(staged_media).unwrap_or_else(|error| {
                    report_error("twilio", &error.to_string());
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                })
            }
        })
        .done()
}
