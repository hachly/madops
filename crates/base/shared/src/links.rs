// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::domain_name::routable;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkPlace {
    pub account_id: String,
    pub sub_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand_id: Option<String>,
}

#[async_trait]
pub trait LinkHost: Send + Sync {
    async fn host(&self, place: &LinkPlace) -> Option<String>;
}

pub async fn link_origin(link_host: Option<&dyn LinkHost>, place: &LinkPlace, fallback: &str) -> String {
    let host = match link_host {
        Some(h) => h.host(place).await,
        None => None,
    };
    match host {
        Some(h) if routable(&h) => format!("https://{h}"),
        _ => fallback.strip_suffix('/').unwrap_or(fallback).to_owned(),
    }
}

pub fn neutral_portal_host(neutral_host: &str) -> String {
    match neutral_host.find('.') {
        None => format!("{neutral_host}-portal"),
        Some(dot) => format!("{}-portal{}", &neutral_host[..dot], &neutral_host[dot..]),
    }
}

pub const SIGNED_OUT: &str = "You are not signed in, or your session ended. Sign in again.";
pub const LINK_GONE: &str = "The address may be incomplete, or the link was replaced. Ask whoever sent it for a new one.";
