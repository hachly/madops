// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use axum::http::Method;
use madops_base_core::error::Error;
use madops_base_identity::authenticate::{KeyHomes, key_sent, sub_account_named};

use crate::Incoming;

pub struct SharedAddress {
    pub host: String,
    pub homes: Arc<dyn KeyHomes>,
}

pub fn host_under(neutral_domain: &str) -> String {
    format!("api.{neutral_domain}")
}

pub(crate) enum Home {
    Host(String),
    Page(String),
}

impl SharedAddress {
    pub(crate) async fn home(&self, request: &Incoming) -> Result<Option<Home>, Error> {
        if let Some(key) = key_sent(request) {
            return Ok(self.homes.of_key(&key, sub_account_named(request).as_deref()).await?.map(Home::Host));
        }
        if request.method != Method::GET && request.method != Method::HEAD {
            return Ok(None);
        }
        let Some(id) = request.url.path().strip_prefix("/s/").and_then(|rest| rest.split('/').next()) else { return Ok(None) };
        let host = self.homes.of_sub_account(id).await?;
        Ok(host.map(|host| Home::Page(format!("https://{host}{}{}", request.url.path(), request.url.query().map(|q| format!("?{q}")).unwrap_or_default()))))
    }
}
