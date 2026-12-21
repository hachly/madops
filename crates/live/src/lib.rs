// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod feed;
mod hub;
mod socket;

use std::sync::Arc;

use axum::extract::ws::WebSocketUpgrade;
use madops_base::front::config::installed_config;
use madops_base::front::routes::routes;
use madops_base::front::{Answer, Reply};
use madops_base::seams::live::{register_live_feeds, register_live_publisher};
use madops_base::secrets::local_master_key_bytes;
use madops_base::{Module, Platform};

use hub::Hub;
use socket::Socket;

pub const LIVE_SOCKET_PATH: &str = "/connection/websocket";

pub fn upgrade(platform: &Platform, ws: WebSocketUpgrade) -> Answer {
    let Some(socket) = platform.seams.find::<Socket>() else {
        return Reply::default().empty(404);
    };
    ws.max_message_size(64 * 1024).on_upgrade(move |stream| socket.follow(stream))
}

pub fn module() -> Module {
    let module = Module::new("live").provide(|platform| {
        let config = installed_config(&platform.seams);
        let migrator = config.as_ref().map(|config| config.database.migrator.clone());
        register_live_feeds(&platform.seams, Arc::new(feed::Feeds { migrator }));

        #[cfg(feature = "harness")]
        if madops_base::harness::bridge(&platform.seams).is_some() {
            return;
        }
        let (Some(config), Some(secret)) = (config, platform.env("LIVE_TOKEN_SECRET")) else {
            return;
        };
        let key = platform
            .key("live-notices")
            .and_then(|key| local_master_key_bytes(&key, "madops-live"))
            .expect("live notice key");
        let hub = Arc::new(Hub::new(
            platform.database.clone(),
            config.database.app.clone(),
            key,
            platform.clock.clone(),
        ));
        register_live_publisher(&platform.seams, hub.clone());
        platform.seams.put(Arc::new(Socket {
            hub,
            clock: platform.clock.clone(),
            secret: secret.to_owned(),
        }));
    });
    module.routes(|platform| {
        let serving = platform.clone();
        routes(platform)
            .websocket(LIVE_SOCKET_PATH, move |_, ws| upgrade(&serving, ws))
            .done()
    })
}
