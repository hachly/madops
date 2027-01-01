// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::error::Error;
use madops_base::identity::crypto::{hmac_sha256, same_bytes};
use madops_base::record::Place;
use madops_base::seams::declared::payments::SentPaymentLinks;
use uuid::Uuid;

use crate::common::page_links;
use crate::deps::Deps;

pub struct SentLinks(pub Arc<Deps>);

fn signed(deps: &Deps, token: &str, contact: &Uuid) -> Result<[u8; 25], Error> {
    let mac = hmac_sha256(&deps.platform.key("payment-links-sent")?, format!("{token}.{contact}").as_bytes());
    let mut out = [0; 25];
    out[..16].copy_from_slice(contact.as_bytes());
    out[16..].copy_from_slice(&mac[..9]);
    Ok(out)
}

pub fn sent_to(deps: &Deps, token: &str, mark: &str) -> Result<Option<String>, Error> {
    let Some((given, contact)) = URL_SAFE_NO_PAD.decode(mark).ok().filter(|g| g.len() == 25).and_then(|g| Uuid::from_slice(&g[..16]).ok().map(|id| (g, id))) else { return Ok(None) };
    Ok(same_bytes(&signed(deps, token, &contact)?, &given).then(|| contact.to_string()))
}

#[async_trait]
impl SentPaymentLinks for SentLinks {
    async fn marked(&self, account_id: &str, sub_account_id: &str, text: &str, contact_id: &str) -> Result<String, Error> {
        let Ok(contact) = Uuid::parse_str(contact_id) else { return Ok(text.to_owned()) };
        let place = Place { account_id: account_id.to_owned(), sub_account_id: sub_account_id.to_owned() };
        let shape = page_links(&self.0, &place).await?.payment_link("_");
        let start = shape.trim_end_matches('_');
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find(start) {
            let from = at + start.len();
            let token: String = rest[from..].chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
            let end = from + token.len();
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            let goes_on = rest.starts_with('/') || rest.strip_prefix('?').is_some_and(|q| q.starts_with(|c: char| c.is_ascii_alphanumeric()));
            if !goes_on && !token.is_empty() {
                out.push_str("?c=");
                out.push_str(&URL_SAFE_NO_PAD.encode(signed(&self.0, &token, &contact)?));
            }
        }
        out.push_str(rest);
        Ok(out)
    }
}
