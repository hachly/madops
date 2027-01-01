// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::seams::code_runtime::Network;
use madops_base::seams::declared::ai::SipLogin;
use serde_json::Value;

use crate::gateway::Gateway;
use crate::ports::RoomsPort;

pub struct Ai {
    pub gateway: Gateway,
    pub platform: Platform,
    network: Arc<dyn Fn(&Platform) -> Option<Arc<dyn Network>> + Send + Sync>,
    pub rooms: Option<Arc<dyn RoomsPort>>,
    pub room_login: Option<Arc<dyn Fn(&str) -> Option<SipLogin> + Send + Sync>>,
}

pub struct AiParts {
    pub gateway: Gateway,
    pub network: Arc<dyn Fn(&Platform) -> Option<Arc<dyn Network>> + Send + Sync>,
    pub rooms: Option<Arc<dyn RoomsPort>>,
    pub room_login: Option<Arc<dyn Fn(&str) -> Option<SipLogin> + Send + Sync>>,
}

impl Ai {
    pub fn new(platform: Platform, parts: AiParts) -> Self {
        Self {
            gateway: parts.gateway,
            platform,
            network: parts.network,
            rooms: parts.rooms,
            room_login: parts.room_login,
        }
    }

    pub fn network(&self) -> Option<Arc<dyn Network>> {
        (self.network)(&self.platform)
    }
}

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

pub(crate) fn shown_input(tool: &str, input: &Value) -> Value {
    held_platform().map_or_else(|| input.clone(), |platform| platform.runtime().registry().shown(tool, input))
}

pub(crate) fn hide_card(card: &mut Value) {
    let shown = shown_input(card["tool"].as_str().unwrap_or_default(), &card["input"]);
    if shown != card["input"] {
        card["input"] = shown;
        if let Some(words) = card.get_mut("words").and_then(Value::as_object_mut) {
            words.insert("details".into(), Value::Array(Vec::new()));
        }
    }
}

pub fn ai_in(platform: &Platform) -> Result<Arc<Ai>, Error> {
    platform.seams.find::<Ai>().ok_or_else(|| Error::other("The ai module is not composed."))
}
