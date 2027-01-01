// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod area_codes;
pub mod brands;
pub mod calls;
pub mod campaigns;
pub mod carrier;
pub mod common;
pub mod compose;
pub mod decisions;
pub mod hooks;
pub mod merge;
pub mod months;
pub mod leaving;
pub mod numbers;
pub mod places;
pub mod pool_script;
pub mod prices;
pub mod relay_carrier;
pub mod relay_events;
pub mod routes;
pub mod schemas;
pub mod store;
pub mod telnyx;
pub mod telnyx_messaging;
pub mod telnyx_routes;
pub mod telnyx_voice;
pub mod texting_countries;
pub mod tools;

use axum::body::Body;
use axum::http::{Method, Response, StatusCode};
use madops_base::Module;
use madops_base::front::erasing::{ERASE_EVERY_MS, Pass};
use madops_base::front::{Answer, Incoming};
use madops_base::seams::declared::platform::{PublicScript, require_script_host};
use madops_base::seams::engine::{SEND_LAYER_ROUTE, add_send_layer};

use crate::pool_script::POOL_SCRIPT;

async fn pool_script(platform: madops_base::Platform, request: Incoming) -> Answer {
    let prefix = format!("/{}/", POOL_SCRIPT.path());
    let file = request.url.path().strip_prefix(&prefix).unwrap_or("").to_owned();
    match require_script_host(&platform.seams) {
        Ok(host) => host.serve(&POOL_SCRIPT, &file).await,
        Err(error) => Response::builder().status(StatusCode::INTERNAL_SERVER_ERROR).body(Body::from(error.to_string())).unwrap_or_default(),
    }
}

fn production(_platform: &madops_base::Platform) -> bool {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&_platform.seams).is_some() {
        return false;
    }
    true
}

fn route_texts(platform: &madops_base::Platform) {
    for channel in ["sms", "mms"] {
        add_send_layer(&platform.seams, channel, SEND_LAYER_ROUTE, telnyx_messaging::text_route(platform, channel));
    }
}

pub fn module() -> Module {
    let module = Module::new("phone")
        .worker(tools::retention::AUDIO_WORKER, ERASE_EVERY_MS, |platform| tools::retention::erase_audio(platform, Pass::Worker));
    #[cfg(feature = "harness")]
    let module = module.harness("advance", |platform, _input| async move {
        tools::retention::erase_audio(platform, Pass::Now).await?;
        Ok(serde_json::json!({}))
    });
    let module = module.tools(madops_base::cloud::setup("phone", &["phoneNumber"], &[], &[], Some("pendingA2p"), false))
        .tools(tools::all())
        .provide(|platform| {
            common::set_platform(platform);
            hooks::kind_hooks();
            hooks::undo_targets(platform);
            madops_base::seams::declared::relay::add_relay_event_receiver(&platform.seams, std::sync::Arc::new(relay_events::PhoneRelayEvents { platform: platform.clone() }));
            if production(platform) {
                madops_base::seams::declared::platform::add_own_provider_check(&platform.seams, std::sync::Arc::new(telnyx::TelnyxCheck { telnyx: telnyx::Telnyx { platform: platform.clone() } }));
                route_texts(platform);
            }
        })
        .routes(|platform| {
            let serving = platform.clone();
            let hook_host: madops_base::front::routes::HostTest = {
                let platform = platform.clone();
                std::sync::Arc::new(move |host: &str| platform.settings().is_ok_and(|s| madops_base::front::start::url_host(&s.hook_base).as_deref() == Some(host)))
            };
            let (voice, events, media) = (platform.clone(), platform.clone(), platform.clone());
            let mut routes = madops_base::front::routes::routes(platform);
            if production(platform) {
                routes = routes
                    .on(Method::POST, "/telnyx/voice", Some(hook_host.clone()), move |request| telnyx_routes::voice(voice.clone(), request))
                    .on(Method::POST, "/telnyx/events", Some(hook_host.clone()), move |request| telnyx_routes::events(events.clone(), request))
                    .on(Method::GET, "/telnyx/media/*", Some(hook_host), move |request| telnyx_routes::media(media.clone(), request));
            }
            routes.get(&format!("/{}/*", POOL_SCRIPT.path()), move |request| pool_script(serving.clone(), request)).done()
        });
    #[cfg(feature = "harness")]
    let module = module.at_start("texts through the relay", |platform| async move {
        use madops_base::seams::declared::platform::{RelayProvider, starts_relayed};
        if !production(&platform) && starts_relayed(&platform.seams, RelayProvider::Phone).await? {
            route_texts(&platform);
        }
        Ok(())
    });
    module
}
