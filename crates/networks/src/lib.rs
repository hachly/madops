// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod github;
mod meta;
mod page;
mod sign_in;

pub use meta::calls::Calls as MetaCalls;

use axum::{
    body::Body,
    http::{Method, Request},
};
use madops_base::front::{
    Answer,
    routes::{HostTest, routes, via_front},
    start::url_host,
};
use madops_base::seams::networks::put_network_helpers;
use madops_base::shared::js::trim;
use madops_base::{Module, Platform, error::Error};
use std::sync::Arc;

const META_WEBHOOK_PATH: &str = "/meta/webhook";

fn setting(p: &Platform, key: &str) -> Option<String> {
    p.env(key).map(trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn harness(_p: &Platform) -> bool {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&_p.seams).is_some() {
        return true;
    }
    false
}

async fn deliver(p: &Platform, path: &str, body: String, signature: &str, event: Option<&str>) -> Result<Answer, Error> {
    let base = p.settings()?.hook_base.trim_end_matches('/');
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(format!("{base}{path}"))
        .header("host", url_host(base).unwrap_or_default())
        .header("content-type", "application/json")
        .header("x-hub-signature-256", signature);
    if let Some(event) = event {
        req = req.header("x-github-event", event);
    }
    Ok(via_front(&p.seams)(req.body(Body::from(body)).map_err(|e| Error::other(e.to_string()))?).await)
}

pub fn module() -> Module {
    Module::new("networks")
        .provide(|p| {
            put_network_helpers(&p.seams, Arc::new(sign_in::Networks));
            if harness(p) {
                return;
            }
            meta::provide(p);
            github::provide(p);
        })
        .at_start("GitHub settings", github::check_settings)
        .routes(|p| {
            let mut table = routes(p);
            #[cfg(feature = "harness")]
            if let Some(bridge) = madops_base::harness::bridge(&p.seams) {
                let platform = p.clone();
                return table
                    .post(META_WEBHOOK_PATH, move |req| meta::Webhook::harness(platform.clone(), bridge.clone(), req))
                    .done();
            }
            let Some(host) = p.settings().ok().and_then(|s| url_host(&s.hook_base)) else {
                return table.done();
            };
            let test: HostTest = Arc::new(move |h| h == host);
            if let Some(webhook) = p.seams.find::<meta::Webhook>() {
                for method in [Method::GET, Method::POST] {
                    let hook = webhook.clone();
                    table = table.on(method, META_WEBHOOK_PATH, Some(test.clone()), move |req| {
                        let hook = hook.clone();
                        async move { hook.fetch(req).await }
                    });
                }
            }
            if let Some(meta) = p.seams.find::<meta::Meta>() {
                table = table.on(Method::GET, "/meta/connect/:channel", Some(test.clone()), move |req| {
                    let meta = meta.clone();
                    async move { meta.page(req).await }
                });
            }
            if let Some(app) = p.seams.find::<github::Github>() {
                table = table.on(Method::POST, "/github/events", Some(test), move |req| {
                    let app = app.clone();
                    async move { app.webhook(req).await }
                });
            }
            table.done()
        })
        .worker("conversations.meta-sweep", 3_600_000, |p| async move {
            if let Some(meta) = p.seams.find::<meta::Meta>() {
                meta.sweep().await?;
            }
            Ok(())
        })
}
