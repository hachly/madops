// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod accounts;
pub(crate) mod calls;
mod channels;
mod connect;
mod graph;
mod inbound;
mod media;
mod send;
mod store;
mod templates;

use madops_base::Platform;
use madops_base::seams::declared::{
    conversations::{add_own_channel, put_page_fields},
    phone::put_whats_app_calls,
    platform::{RelayProvider, add_relay_own},
};
use madops_base::seams::engine::add_send_provider;
use regex::Regex;
use serde_json::Value;
use std::sync::Arc;

use crate::setting;

pub struct Meta {
    platform: Platform,
    id: String,
    secret: String,
    previous: Option<String>,
    version: String,
    whatsapp: Option<String>,
    pages: Option<String>,
    leadgen: bool,
}

pub struct Webhook {
    platform: Platform,
    verify: String,
    messages: Option<Arc<Meta>>,
    leads: Vec<String>,
}

#[derive(Clone)]
struct Channel {
    meta: Arc<Meta>,
    name: &'static str,
}

fn label(channel: &str) -> &'static str {
    match channel {
        "whatsapp" => "WhatsApp",
        "facebook" => "Messenger",
        _ => "Instagram",
    }
}

fn valid_id(id: &str) -> bool {
    (1..=30).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}
fn digits(number: &str) -> String {
    number.chars().filter(char::is_ascii_digit).collect()
}
fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn provide(p: &Platform) {
    let read = |key| setting(p, key);
    let Some(verify) = read("MADOS_META_WEBHOOK_VERIFY_TOKEN") else {
        return;
    };
    let own = read("MADOS_META_APP_ID");
    let secret = if own.is_some() {
        read("MADOS_META_APP_SECRET")
    } else {
        read("MADOS_FACEBOOK_APP_SECRET")
    };
    let id = own.or_else(|| read("MADOS_FACEBOOK_APP_ID"));
    let ads = read("MADOS_META_ADS_APP_ID").zip(read("MADOS_META_ADS_APP_SECRET"));
    let leadgen = ads.as_ref().is_some_and(|(app, _)| Some(app) == id.as_ref());
    let mut leads: Vec<_> = ads.map(|(_, secret)| secret).into_iter().collect();
    let mut messages = None;
    if let Some((id, secret)) = id.zip(secret) {
        let previous = read("MADOS_META_APP_SECRET_PREVIOUS");
        if leadgen {
            leads.extend(previous.clone());
        }
        let valid = Regex::new(r"^v[0-9]{1,3}\.[0-9]{1,2}$").expect("Graph version");
        let meta = Arc::new(Meta {
            platform: p.clone(),
            id,
            secret,
            previous,
            leadgen,
            version: read("MADOS_META_GRAPH_VERSION")
                .filter(|v| valid.is_match(v))
                .unwrap_or_else(|| "v24.0".into()),
            whatsapp: read("MADOS_WHATSAPP_CONFIG_ID"),
            pages: read("MADOS_META_LOGIN_CONFIG_ID"),
        });
        p.seams.put(meta.clone());
        add_relay_own(&p.seams, RelayProvider::Networks);
        let sender = Arc::new(send::Sender::new(meta.clone()));
        for name in ["whatsapp", "facebook", "instagram"] {
            add_own_channel(&p.seams, name, Arc::new(Channel { meta: meta.clone(), name }));
            add_send_provider(&p.seams, name, sender.clone());
        }
        put_page_fields(&p.seams, meta.clone());
        if let Some(token) = read("MADOS_META_SYSTEM_USER_TOKEN") {
            put_whats_app_calls(&p.seams, Arc::new(calls::Calls { meta: meta.clone(), token }));
        }
        messages = Some(meta);
    }
    if messages.is_some() || !leads.is_empty() {
        p.seams.put(Arc::new(Webhook {
            platform: p.clone(),
            verify,
            messages,
            leads,
        }));
    }
}
