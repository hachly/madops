// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod broker;
pub mod connect;
pub mod events;
pub mod files;
mod rates;
pub mod service;
pub mod upload;

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request};
use madops_base::error::Error;
use madops_base::front::{
    Answer, Incoming, Reply,
    log::report_error,
    routes::{HostTest, routes},
    start::url_host,
};
use madops_base::seams::declared::brands::brands;
use madops_base::seams::declared::conversations::{NumberSecrets, NumberUrls, put_number_secrets, put_relay_number_urls};
use madops_base::seams::declared::platform::{relay_connection_of, relay_link};
use madops_base::seams::declared::twilio::number_secret;
use madops_base::seams::declared::wallet::{PlatformEvents, put_relay_platform_events, put_relay_rates};
use madops_base::seams::engine::StageMedia;
use madops_base::seams::networks::{SignInOptions, create_sign_in};
use madops_base::seams::payment_providers::{OurPayments, OwnAtRelayPayments, RELAY_STRIPE};
use madops_base::seams::relay::{self, LiveOptions, RelayConnector, RelayFetch, live_connector, taken_events};
use madops_base::{Module, Platform};

use events::{RELAY_EVENT_PATH, relay_events};

const CHANNEL_RETURN: &str = "/relay/sign-in/channel";

struct NumberWebhooks {
    key: [u8; 32],
    base: String,
}

impl NumberSecrets for NumberWebhooks {
    fn secret(&self, number: &str) -> Option<String> {
        Some(number_secret(&self.key, number))
    }
}

#[async_trait]
impl NumberUrls for NumberWebhooks {
    async fn urls(&self, path: &str) -> Result<Vec<String>, Error> {
        Ok(vec![format!("{}{path}", self.base)])
    }
}

fn fetcher(_platform: &Platform) -> Arc<dyn RelayFetch> {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&_platform.seams) {
        return relay::bridged_fetch(bridge);
    }
    relay::reqwest_fetch()
}

fn provide(platform: &Platform) {
    let seams = &platform.seams;
    let fetch = fetcher(platform);
    let connector =
        live_connector(LiveOptions { connection: relay_connection_of(seams), fetch: fetch.clone(), now: Some(platform.clock.clone()), on_cost: None });
    seams.put::<dyn RelayFetch>(fetch.clone());
    seams.put::<dyn RelayConnector>(connector.clone());
    seams.put::<StageMedia>(Arc::new(upload::media(seams.clone(), connector, fetch)));
    put_relay_rates(seams, Arc::new(rates::Rates(platform.clone())));
    if let (Ok(key), Ok(settings)) = (platform.key("twilio-numbers"), platform.settings()) {
        let webhooks = Arc::new(NumberWebhooks { key, base: settings.hook_base.trim_end_matches('/').to_owned() });
        put_number_secrets(seams, webhooks.clone());
        put_relay_number_urls(seams, webhooks);
    }
}

async fn channel_return(platform: &Platform, incoming: Incoming) -> Result<Answer, Error> {
    let sign_in = create_sign_in(
        &platform.seams,
        SignInOptions {
            key: platform.key("meta-sign-in")?.to_vec(),
            hook_base: platform.settings()?.hook_base.clone(),
            clock: platform.clock.clone(),
            purpose: Some("meta".to_owned()),
            path: Some(CHANNEL_RETURN.to_owned()),
            result_key: Some("channel".to_owned()),
            confirmation: brands(&platform.seams).map(|b| b.sign_in_confirmation()),
        },
    )?;
    let mut request = Request::builder().method(incoming.method).uri(incoming.url.as_str()).body(Body::empty()).map_err(|e| Error::other(e.to_string()))?;
    *request.headers_mut() = incoming.headers;
    Ok(sign_in.callback(request).await)
}

async fn event(platform: &Platform, incoming: Incoming) -> Result<Answer, Error> {
    let key = relay_link(&platform.seams).and_then(|link| link.current()).map(|state| state.key);
    let taken = taken_events(&platform.seams)?;
    relay_events(&incoming, key.as_ref(), platform.now(), &platform.seams, Some(taken.as_ref())).await
}

fn failed(error: Error) -> Answer {
    report_error("relay", &error.to_string());
    Reply::default().empty(500)
}

fn web(platform: &Platform) -> axum::Router {
    let host = platform.settings().ok().and_then(|settings| url_host(&settings.hook_base));
    let serves: HostTest = Arc::new(move |given| host.as_deref() == Some(given));
    let events = platform.clone();
    let channels = platform.clone();
    routes(platform)
        .on(Method::POST, RELAY_EVENT_PATH, Some(serves.clone()), move |request| {
            let platform = events.clone();
            async move { event(&platform, request).await.unwrap_or_else(failed) }
        })
        .on(Method::GET, &format!("{CHANNEL_RETURN}/*"), Some(serves), move |request| {
            let platform = channels.clone();
            async move { channel_return(&platform, request).await.unwrap_or_else(failed) }
        })
        .done()
}

pub fn module() -> Module {
    Module::new("relay").provide(provide).routes(web).at_start("relay payment events", |platform| async move {
        let seams = &platform.seams;
        if seams.find::<OurPayments>().is_none()
            && let Some(own) = seams.find::<OwnAtRelayPayments>()
        {
            put_relay_platform_events(seams, PlatformEvents { provider: RELAY_STRIPE.to_owned(), secret: own.0.signing_secret(None) });
        }
        Ok(())
    })
}
