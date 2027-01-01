// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use madops_base_core::seams::Seams;
use serde_json::json;

use super::platform::{RelayProvider, relay_link};

#[async_trait]
pub trait RelayEventReceiver: Send + Sync {
    fn to(&self) -> &str;
    async fn receive(&self, body: &str) -> Response;
}

pub fn add_relay_event_receiver(seams: &Seams, receiver: Arc<dyn RelayEventReceiver>) {
    seams.add::<dyn RelayEventReceiver>(receiver);
}

pub fn relay_event_receivers(seams: &Seams) -> Vec<Arc<dyn RelayEventReceiver>> {
    seams.all::<dyn RelayEventReceiver>()
}

pub fn relay_event_receiver(seams: &Seams, to: &str) -> Option<Arc<dyn RelayEventReceiver>> {
    relay_event_receivers(seams).into_iter().find(|receiver| receiver.to() == to)
}

pub fn refused_unless_relayed(seams: &Seams, provider: RelayProvider) -> Option<Response> {
    if relay_link(seams).is_some_and(|link| link.uses(provider)) {
        return None;
    }
    let what = if provider == RelayProvider::Email { "email does" } else { "texts do" };
    Some((StatusCode::FORBIDDEN, Json(json!({ "reason": format!("This install's {what} not go through the relay.") }))).into_response())
}
