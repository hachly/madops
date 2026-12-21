// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base_core::{error::Error, harness::HarnessBridge, seams::Seams};
use serde::Deserialize;
use serde_json::json;

use super::mail_sync;
use crate::networks::bridge::call;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Google {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: Option<String>,
    pub app_name: Option<String>,
    pub topic: String,
    pub push: GooglePush,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GooglePush {
    pub audience: String,
    pub service_account: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Microsoft {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: Option<String>,
    pub tenant: Option<String>,
    pub notification_url: String,
    pub lifecycle_url: Option<String>,
}

pub struct Loopback {
    pub ca: Option<Vec<u8>>,
    pub direct_ports: Vec<u16>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    google: Google,
    microsoft: Microsoft,
    reconcile_every_ms: i64,
    imap: Imap,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Imap {
    tls_loopback: TlsLoopback,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TlsLoopback {
    ca: String,
    direct_ports: Vec<u16>,
}

pub struct Providers {
    pub google: Google,
    pub microsoft: Microsoft,
    pub reconcile_every_ms: i64,
    pub fetch: BridgedFetch,
}

pub async fn install(seams: &Seams) -> Result<(), Error> {
    let sync = mail_sync(seams)?;
    let bridge = seams.get::<dyn HarnessBridge>()?;
    let value = call(bridge.as_ref(), "fakes/mail-sync/config", vec![]).await.map_err(|e| Error::other(e.message))?;
    let config: Config = serde_json::from_value(value)?;
    sync.bind_providers(Providers {
        google: config.google,
        microsoft: config.microsoft,
        reconcile_every_ms: config.reconcile_every_ms,
        fetch: BridgedFetch(bridge),
    })?;
    let tls = config.imap.tls_loopback;
    seams.put(Arc::new(Loopback { ca: Some(tls.ca.into_bytes()), direct_ports: tls.direct_ports }));
    Ok(())
}

#[derive(Clone)]
pub struct BridgedFetch(Arc<dyn HarnessBridge>);

#[derive(Deserialize)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    #[serde(deserialize_with = "body_bytes")]
    pub body: Vec<u8>,
}

fn body_bytes<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Vec<u8>, D::Error> {
    STANDARD.decode(String::deserialize(input)?).map_err(serde::de::Error::custom)
}

impl BridgedFetch {
    pub async fn fetch(&self, url: &str, method: &str, headers: &[(String, String)], body: Option<&[u8]>) -> Result<Response, Error> {
        let request = json!({"url":url, "method":method, "headers":headers, "body":body.map(|b| STANDARD.encode(b))});
        let value = call(self.0.as_ref(), "fakes/mail-sync/fetch", vec![request]).await.map_err(|e| Error::other(e.message))?;
        Ok(serde_json::from_value(value)?)
    }
}
