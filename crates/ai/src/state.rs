// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::seams::code_runtime::Network;
use madops_base::seams::declared::ai::SipLogin;
use tokio::sync::OnceCell;

use crate::gateway::Gateway;
use crate::ports::{BrowserPort, McpPort, McpServerSpec, RoomsPort};

/// What the module was composed with: the TS createAi options.
pub struct Ai {
    pub gateway: Gateway,
    pub platform: Platform,
    pub mcp: Option<Arc<dyn McpPort>>,
    servers: Arc<dyn Fn() -> futures::future::BoxFuture<'static, Result<Vec<McpServerSpec>, Error>> + Send + Sync>,
    servers_held: OnceCell<Vec<McpServerSpec>>,
    pub browsers: Option<Arc<dyn BrowserPort>>,
    network: Arc<dyn Fn(&Platform) -> Option<Arc<dyn Network>> + Send + Sync>,
    pub rooms: Option<Arc<dyn RoomsPort>>,
    pub room_login: Option<Arc<dyn Fn(&str) -> Option<SipLogin> + Send + Sync>>,
}

pub struct AiParts {
    pub gateway: Gateway,
    pub mcp: Option<Arc<dyn McpPort>>,
    pub servers: Arc<dyn Fn() -> futures::future::BoxFuture<'static, Result<Vec<McpServerSpec>, Error>> + Send + Sync>,
    pub browsers: Option<Arc<dyn BrowserPort>>,
    pub network: Arc<dyn Fn(&Platform) -> Option<Arc<dyn Network>> + Send + Sync>,
    pub rooms: Option<Arc<dyn RoomsPort>>,
    pub room_login: Option<Arc<dyn Fn(&str) -> Option<SipLogin> + Send + Sync>>,
}

impl Ai {
    pub fn new(platform: Platform, parts: AiParts) -> Self {
        Self {
            gateway: parts.gateway,
            platform,
            mcp: parts.mcp,
            servers: parts.servers,
            servers_held: OnceCell::new(),
            browsers: parts.browsers,
            network: parts.network,
            rooms: parts.rooms,
            room_login: parts.room_login,
        }
    }

    /// The reviewed MCP servers (TS deps.servers).
    pub async fn servers(&self) -> Result<Vec<McpServerSpec>, Error> {
        let make = self.servers.clone();
        self.servers_held.get_or_try_init(|| async move { make().await }).await.cloned()
    }

    /// The network AI reaches tenants' addresses over (TS deps.network), if any.
    pub fn network(&self) -> Option<Arc<dyn Network>> {
        (self.network)(&self.platform)
    }
}

/// The composed module, from a handler or any other place.
pub fn ai_of(ctx: &Ctx) -> Result<Arc<Ai>, Error> {
    ctx.services.seams().find::<Ai>().ok_or_else(|| Error::other("The ai module is not composed."))
}

static HELD: std::sync::RwLock<Option<Platform>> = std::sync::RwLock::new(None);

pub(crate) fn hold_platform(platform: &Platform) {
    if let Ok(mut held) = HELD.write() {
        *held = Some(platform.clone());
    }
}

pub(crate) fn held_platform() -> Option<Platform> {
    HELD.read().ok().and_then(|held| held.clone())
}

pub fn ai_in(platform: &Platform) -> Result<Arc<Ai>, Error> {
    platform.seams.find::<Ai>().ok_or_else(|| Error::other("The ai module is not composed."))
}
