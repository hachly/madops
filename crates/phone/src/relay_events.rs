// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Method, Response, StatusCode, header};
use axum::response::Response as Answer;
use madops_base::Platform;
use madops_base::front::Incoming;
use madops_base::front::routes::FrontHandle;
use madops_base::seams::declared::relay::RelayEventReceiver;

pub const PHONE_RECEIVE: &str = "/phone/events/receive";

pub struct PhoneRelayEvents {
    pub platform: Platform,
}

fn failed(message: &str) -> Answer {
    Response::builder().status(StatusCode::INTERNAL_SERVER_ERROR).body(Body::from(message.to_owned())).unwrap_or_default()
}

#[async_trait]
impl RelayEventReceiver for PhoneRelayEvents {
    fn to(&self) -> &str {
        "phone.events.receive"
    }

    async fn receive(&self, body: &str) -> Answer {
        deliver(&self.platform, PHONE_RECEIVE, body).await
    }
}

pub async fn deliver(platform: &Platform, path: &str, body: &str) -> Answer {
    let Some(front) = FrontHandle::of(&platform.seams).front() else { return failed("the relay's event came before the API was composed") };
    let hook_base = match platform.settings() {
        Ok(settings) => settings.hook_base.trim_end_matches('/').to_owned(),
        Err(error) => return failed(&error.to_string()),
    };
    let Ok(url) = format!("{hook_base}{path}").parse() else { return failed("the hook base is not an address") };
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let mut request = Incoming::new(Method::POST, url, headers, None);
    request.body = Some(Bytes::from(body.to_owned()));
    front.answer(request).await
}
