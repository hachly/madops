// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use axum::body::Body;
use axum::response::Response;
use hmac::{Hmac, KeyInit, Mac};
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::seams::declared::platform::relay_link;
use madops_base::seams::declared::relay::RelayEventReceiver;
use madops_base::seams::relay::{RelayError, Seam, SeamOptions, SeamRules, define_seam, refusal_passes, relay_connector_of, relay_seam};
use serde_json::{Value, json};
use sha2::Sha256;

use crate::ports::{RoomsError, RoomsPort};
use crate::voice::ports::sub_account_of_room;

pub const RELAY_ROOMS_PROVIDER: &str = "relay-rooms";
pub const RELAY_ROOMS_PROJECT: &str = "relay";
pub const ROOMS_RECEIVE: &str = "live-ai-agents.rooms.receive";
const ROOM_CALLS: [&str; 7] = ["createRoom", "token", "say", "invite", "remove", "recording", "close"];

pub static ROOMS_SEAM: LazyLock<Seam> = LazyLock::new(|| define_seam("ai.rooms", &ROOM_CALLS, SeamRules::default()));

pub fn rooms_secret(platform: &Platform) -> Result<String, Error> {
    use base64::Engine as _;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(platform.key("relay-rooms-events")?))
}

pub struct RelayRooms {
    platform: Platform,
    secret: String,
}

impl RelayRooms {
    pub fn new(platform: Platform, secret: String) -> Self {
        Self { platform, secret }
    }

    fn sip_domain(&self) -> Option<String> {
        let standing = relay_link(&self.platform.seams)?.standing_now()?;
        if !standing.seams.iter().any(|s| *s == ROOMS_SEAM.name) {
            return None;
        }
        standing.rooms.flatten().map(|rooms| rooms.sip_domain)
    }

    pub fn sip_address(&self, room: &str) -> String {
        format!("sip:{room}@{}", self.sip_domain().unwrap_or_else(|| "rooms.relay.invalid".to_owned()))
    }

    async fn asked(&self, method: &str, args: Vec<Value>) -> Result<Value, RoomsError> {
        if self.sip_domain().is_none() {
            return Err(RoomsError::Unavailable { message: "Voice AI rooms are not set up: this install has no LiveKit of its own and its relay serves no rooms.".into(), for_now: false });
        }
        let connector = relay_connector_of(&self.platform.seams)?;
        let options = SeamOptions {
            sub_account: Some(Arc::new(|_method: &str, args: &[Value]| args.first().and_then(Value::as_str).and_then(sub_account_of_room))),
            key: Some(Arc::new(|method: &str, args: &[Value]| match (method, args.first().and_then(Value::as_str)) {
                ("createRoom", Some(name)) => Some(format!("{}:createRoom:{name}", ROOMS_SEAM.name)),
                _ => None,
            })),
        };
        relay_seam(&connector, &ROOMS_SEAM, options).call(method, args).await.map_err(|error| match &error {
            RelayError::Refusal { reason, .. } => RoomsError::Unavailable { message: format!("The relay refused the voice room: {reason}"), for_now: refusal_passes(&error) },
            RelayError::Uncertain { .. } => RoomsError::Unavailable { message: "The relay did not answer for the voice room; try again in a moment.".into(), for_now: true },
            _ => RoomsError::Other(error.into()),
        })
    }
}

#[async_trait]
impl RoomsPort for RelayRooms {
    async fn provider(&self) -> Result<String, Error> {
        Ok(RELAY_ROOMS_PROVIDER.to_owned())
    }

    async fn url(&self) -> Result<Option<String>, Error> {
        Ok(None)
    }

    async fn has(&self, method: &str) -> Result<bool, Error> {
        Ok(method == "project" || method == "sipAddress" || ROOM_CALLS.contains(&method))
    }

    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, RoomsError> {
        match method {
            "project" => Ok(json!({ "project": RELAY_ROOMS_PROJECT, "secret": self.secret })),
            "sipAddress" => Ok(json!(self.sip_address(args.first().and_then(Value::as_str).unwrap_or_default()))),
            _ if ROOM_CALLS.contains(&method) => self.asked(method, args).await,
            _ => Err(RoomsError::Other(Error::other(format!("rooms.{method} is not a function")))),
        }
    }
}

pub fn relay_rooms_event(secret: &str, body: &str) -> String {
    let payload = serde_json::from_str::<Value>(body).ok().and_then(|v| v.get("payload").and_then(Value::as_str).map(str::to_owned));
    let Some(payload) = payload else { return body.to_owned() };
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
    mac.update(payload.as_bytes());
    let signature: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
    madops_base::json::stringify(&json!({ "provider": RELAY_ROOMS_PROVIDER, "connection": RELAY_ROOMS_PROJECT, "payload": payload, "signature": signature }))
}

pub struct RoomsEvents {
    pub platform: Platform,
    pub secret: String,
}

#[async_trait]
impl RelayEventReceiver for RoomsEvents {
    fn to(&self) -> &str {
        ROOMS_RECEIVE
    }

    async fn receive(&self, body: &str) -> Response {
        let hook_base = self.platform.settings().map(|s| s.hook_base.trim_end_matches('/').to_owned()).unwrap_or_default();
        let request = axum::http::Request::builder()
            .method("POST")
            .uri(format!("{hook_base}/live-ai-agents/rooms/receive"))
            .header("content-type", "application/json")
            .body(Body::from(relay_rooms_event(&self.secret, body)));
        match request {
            Ok(request) => madops_base::front::routes::via_front(&self.platform.seams)(request).await,
            Err(_) => Response::builder().status(400).body(Body::empty()).unwrap_or_default(),
        }
    }
}
