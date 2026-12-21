// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::seams::declared::{Done, Nothing, phone::WhatsAppCalls};
use serde_json::json;
use std::sync::Arc;

use super::{
    Meta, digits,
    graph::{Request, error, failure},
};

pub struct Calls {
    pub(super) meta: Arc<Meta>,
    pub(super) token: String,
}

impl Calls {
    pub async fn enable(&self, business: &str, hostname: &str, port: Option<u16>) -> Result<Done<Nothing>, Error> {
        let Some(number) = self.meta.by_display(business).await? else {
            return Ok(Done::refused(format!("{business} is not a WhatsApp number connected here.")));
        };
        let mut server = json!({"hostname":hostname});
        if let Some(port) = port {
            server["port"] = json!(port);
        }
        let req = Request::post(format!("/{}/settings", number.id)).within(15_000).json(json!({
            "calling": {"status":"ENABLED", "call_icon_visibility":"DEFAULT", "sip":{"status":"ENABLED", "servers":[server]}}
        }));
        let answer = self.meta.request(req, &self.token).await.map_err(error)?;
        Ok(match failure(&answer) {
            None => Done::Ok(Nothing {}),
            Some(e) => Done::refused(format!("WhatsApp did not turn calling on for {business}: {}", e.said)),
        })
    }
}

#[async_trait]
impl WhatsAppCalls for Calls {
    async fn permission(&self, user: &str, business: &str) -> Result<bool, Error> {
        let Some(number) = self.meta.by_display(business).await? else {
            return Ok(false);
        };
        let req = Request::get(format!("/{}/call_permissions", number.id))
            .with(&[("user_wa_id", &digits(user))])
            .within(10_000);
        let answer = self.meta.request(req, &self.token).await.map_err(error)?;
        Ok(failure(&answer).is_none() && matches!(answer.json()["permission"]["status"].as_str(), Some("granted" | "temporary")))
    }
    async fn request(&self, user: &str, business: &str) -> Result<Done<Nothing>, Error> {
        let Some(number) = self.meta.by_display(business).await? else {
            return Ok(Done::refused(format!("{business} is not a WhatsApp number connected here.")));
        };
        let req=Request::post(format!("/{}/messages",number.id)).within(10_000).json(json!({
            "messaging_product":"whatsapp","recipient_type":"individual","to":digits(user),"type":"interactive",
            "interactive":{"type":"call_permission_request","action":{"name":"call_permission_request"},"body":{"text":"May we call you on WhatsApp?"}}
        }));
        let answer = self.meta.request(req, &self.token).await.map_err(error)?;
        Ok(match failure(&answer) {
            None => Done::Ok(Nothing {}),
            Some(e) => Done::refused(format!("WhatsApp did not send the call permission request: {}", e.said)),
        })
    }
}
