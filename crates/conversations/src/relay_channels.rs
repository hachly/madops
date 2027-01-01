// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::response::Response;
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::json::stringify;
use madops_base::kit::twilio_signature;
use madops_base::seams::Seams;
use madops_base::seams::declared::brands::brands;
use madops_base::seams::declared::conversations::{ChannelProvider, ChannelSignIn, ChannelSignInPlace, channel_network};
use madops_base::seams::declared::platform::{RelayProvider, relay_link};
use madops_base::seams::declared::relay::{RelayEventReceiver, refused_unless_relayed};
use madops_base::seams::declared::twilio::number_secret;
use madops_base::seams::engine::{RelaySendOptions, SEND_LAYER_RELAY_CHANNEL, add_send_layer, relay_send_provider, send_layer_inner};
use madops_base::seams::networks::{RelayAuthorizeAsk, SignIn, SignInOptions, SignInPlace, create_sign_in, relay_authorize};
use madops_base::seams::relay::{RelayConnector, RelayError, Seam, SeamOptions, SignInFinish, SignInHandle, relay_connector_of, relay_sign_in};
use serde_json::{Value, json};

use crate::providers::{RelayChannelOptions, channel_either, channel_seam, channel_send_either, channel_send_handles, relay_channel_provider};
use crate::telegram::deliver;

pub const RELAY_CHANNELS: [&str; 3] = ["whatsapp", "facebook", "instagram"];
const META_SEND_TIMEOUT_MS: i64 = 20_000;
const RELAY_CHANNEL_RETURN: &str = "/relay/sign-in/channel";
const CONVERSATIONS_RECEIVE: &str = "/conversations/events/receive";

fn channel_sign_in(platform: &Platform) -> Result<Arc<dyn SignIn>, Error> {
    create_sign_in(
        &platform.seams,
        SignInOptions {
            key: platform.key("meta-sign-in")?.to_vec(),
            hook_base: platform.settings()?.hook_base.clone(),
            clock: platform.clock.clone(),
            purpose: Some("meta".to_owned()),
            path: Some(RELAY_CHANNEL_RETURN.to_owned()),
            result_key: Some("channel".to_owned()),
            confirmation: brands(&platform.seams).map(|b| b.sign_in_confirmation()),
        },
    )
}

fn place_of(place: &ChannelSignInPlace) -> SignInPlace {
    SignInPlace { sub_account_id: place.sub_account_id.clone(), user_id: place.user_id.clone(), started_by: None }
}

struct RelayChannelSignIn {
    platform: Platform,
    connector: Arc<dyn RelayConnector>,
    channel: String,
}

#[async_trait]
impl ChannelSignIn for RelayChannelSignIn {
    async fn authorize(&self, place: &ChannelSignInPlace, origin: Option<&str>) -> Result<Option<String>, Error> {
        let sign_in = channel_sign_in(&self.platform)?;
        let port = relay_sign_in(&self.connector);
        let ask = RelayAuthorizeAsk { place: place_of(place), network: channel_network(&self.channel), callback: Some(self.channel.clone()), origin: origin.map(str::to_owned), object: None };
        relay_authorize(port.as_ref(), sign_in.as_ref(), ask).await.map(Some).map_err(|e| Error::other(e.to_string()))
    }

    async fn check_state(&self, state: &str, place: &ChannelSignInPlace) -> bool {
        channel_sign_in(&self.platform).is_ok_and(|sign_in| sign_in.check(state, &place_of(place), &self.channel, None))
    }

    fn required(&self) -> bool {
        true
    }
}

fn relay_options(platform: &Platform, connector: &Arc<dyn RelayConnector>, channel: &str) -> RelayChannelOptions {
    let finishing = connector.clone();
    let ending = connector.clone();
    RelayChannelOptions {
        sign_in: Arc::new(RelayChannelSignIn { platform: platform.clone(), connector: connector.clone(), channel: channel.to_owned() }),
        finish: Arc::new(move |code, state| {
            let port = relay_sign_in(&finishing);
            Box::pin(async move { port.finish(&SignInFinish { code, state }).await })
        }),
        disconnect: Arc::new(move |handle| {
            let port = relay_sign_in(&ending);
            Box::pin(async move { port.disconnect(&SignInHandle { handle }).await.map(|ended| serde_json::to_value(ended).unwrap_or(Value::Null)) })
        }),
    }
}

pub fn with_relay_channels(platform: &Platform, mut providers: BTreeMap<String, Arc<dyn ChannelProvider>>) -> BTreeMap<String, Arc<dyn ChannelProvider>> {
    let (Ok(connector), Some(link)) = (relay_connector_of(&platform.seams), relay_link(&platform.seams)) else { return providers };
    for channel in RELAY_CHANNELS {
        let relayed = relay_channel_provider(connector.clone(), channel, relay_options(platform, &connector, channel));
        let link = link.clone();
        let seam = channel_seam(channel).name;
        let own = providers.get(channel).cloned();
        providers.insert(channel.to_owned(), channel_either(own, relayed, Arc::new(move || link.serves(RelayProvider::Networks, &seam))));
    }
    providers
}

struct ChannelConnector(Seams);

#[async_trait]
impl RelayConnector for ChannelConnector {
    async fn call(&self, seam: &Seam, method: &str, args: Vec<Value>, options: &SeamOptions) -> Result<Value, RelayError> {
        let connector = relay_connector_of(&self.0).map_err(|error| RelayError::Other(error.to_string()))?;
        connector.call(seam, method, args, options).await
    }
}

pub fn add_channel_senders(seams: &Seams) {
    let connector: Arc<dyn RelayConnector> = Arc::new(ChannelConnector(seams.clone()));
    for channel in RELAY_CHANNELS {
        let options = RelaySendOptions { timeout_ms: Some(META_SEND_TIMEOUT_MS), retry_without_receipt: Some(false), ..Default::default() };
        let relayed = relay_send_provider(&connector, channel, Some(channel_send_handles(channel)), options);
        let inner = seams.clone();
        let links = seams.clone();
        let name = channel_seam(channel).name;
        let provider = channel_send_either(
            Arc::new(move || send_layer_inner(&inner, channel, SEND_LAYER_RELAY_CHANNEL)),
            relayed,
            Arc::new(move || relay_link(&links).is_some_and(|link| link.serves(RelayProvider::Networks, &name))),
        );
        add_send_layer(seams, channel, SEND_LAYER_RELAY_CHANNEL, provider);
    }
}

fn js_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Array(items) => items.iter().map(js_text).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
        other => stringify(other),
    }
}

pub struct ChannelEvents {
    pub platform: Platform,
}

impl ChannelEvents {
    async fn take(&self, body: &str) -> Result<Response, Error> {
        let event = serde_json::from_str::<Value>(body).ok();
        let params = event
            .as_ref()
            .filter(|e| e.get("provider") == Some(&Value::String("twilio".to_owned())))
            .and_then(|e| e.get("payload").and_then(Value::as_str))
            .and_then(|payload| serde_json::from_str::<Value>(payload).ok());
        let params = match params {
            None | Some(Value::Null) => return Ok(deliver(&self.platform, CONVERSATIONS_RECEIVE, body.to_owned(), Vec::new()).await),
            Some(Value::Object(params)) => params,
            Some(Value::Array(_)) => return Ok(deliver(&self.platform, CONVERSATIONS_RECEIVE, body.to_owned(), Vec::new()).await),
            Some(_) => return Err(Error::other("Cannot use 'in' operator to search for 'MessageStatus'")),
        };
        let number = if params.contains_key("MessageStatus") { params.get("From") } else { params.get("To") };
        let Some(Value::String(number)) = number else {
            return Ok(deliver(&self.platform, CONVERSATIONS_RECEIVE, body.to_owned(), Vec::new()).await);
        };
        if let Some(refused) = refused_unless_relayed(&self.platform.seams, RelayProvider::Phone) {
            return Ok(refused);
        }
        let secret = number_secret(&self.platform.key("twilio-numbers")?, number);
        let base = self.platform.settings()?.hook_base.trim_end_matches('/').to_owned();
        let values: Vec<(String, String)> = params.iter().map(|(k, v)| (k.clone(), js_text(v))).collect();
        let pairs: Vec<(&str, &str)> = values.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let signature = twilio_signature(&secret, &format!("{base}{CONVERSATIONS_RECEIVE}"), &pairs);
        let wrapped = stringify(&json!({ "provider": "twilio", "connection": number, "payload": stringify(&Value::Object(params.clone())), "signature": signature }));
        Ok(deliver(&self.platform, CONVERSATIONS_RECEIVE, wrapped, Vec::new()).await)
    }
}

#[async_trait]
impl RelayEventReceiver for ChannelEvents {
    fn to(&self) -> &str {
        "conversations.events.receive"
    }

    async fn receive(&self, body: &str) -> Response {
        match self.take(body).await {
            Ok(answer) => answer,
            Err(error) => {
                madops_base::front::log::report_error("conversations.relay-events", &error.to_string());
                Response::builder().status(500).body(axum::body::Body::empty()).unwrap_or_default()
            }
        }
    }
}
