// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method};
use madops_base::Module;
use madops_base::error::Error;
use madops_base::front::harness::unexpected;
use madops_base::front::routes::FrontHandle;
use madops_base::harness::{HarnessBridge, bridge};
use madops_base::seams::networks::bridge::call;
use serde_json::{Value, json};
use tokio::time::{Interval, MissedTickBehavior, interval_at};

use crate::{Apps, Service, failed};

pub struct CalendarBridge(pub Arc<dyn HarnessBridge>);

#[async_trait]
impl HarnessBridge for CalendarBridge {
    async fn post(&self, path: &str, body: &Value) -> Result<Value, Error> {
        self.0.post(&format!("calendar-providers/{path}"), body).await
    }
}

fn every(ms: u64) -> Interval {
    let period = Duration::from_millis(ms);
    let mut timer = interval_at(tokio::time::Instant::now() + period, period);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    timer
}

async fn sync_bookings(handle: Arc<FrontHandle>) {
    let mut timer = every(150);
    loop {
        timer.tick().await;
        let Some(front) = handle.front() else { return };
        let reply = front.dispatch(Method::POST, "/__harness/hook/calendars/settle", HeaderMap::new(), None, Body::empty()).await;
        if !reply.status().is_success() {
            let status = reply.status();
            let body = to_bytes(reply.into_body(), 65_536).await.unwrap_or_default();
            unexpected(&format!("{status} {}", String::from_utf8_lossy(&body)), "calendars.sync (worker)");
        }
    }
}

async fn poll_providers(service: Arc<Service>) {
    let mut timer = every(500);
    loop {
        timer.tick().await;
        let Ok(_running) = service.ticking.try_lock() else { continue };
        service.tick().await.unwrap_or_else(|e| service.on_error(e));
    }
}

pub fn install(module: Module) -> Module {
    module
        .at_start("calendar apps", |p| async move {
            if let Some(bridge) = bridge(&p.seams) {
                let answer = call(bridge.as_ref(), "fakes/calendar-providers/apps", vec![]).await.map_err(|e| Error::other(e.message))?;
                let apps: Apps = serde_json::from_value(answer).map_err(|e| Error::other(e.to_string()))?;
                let _ = p.seams.get::<Service>()?.apps.set(apps);
            }
            Ok(())
        })
        .harness("settle", |p, _| async move {
            let service = p.seams.get::<Service>()?;
            if !service.worker_started.swap(true, Ordering::Relaxed) {
                let handle = FrontHandle::of(&p.seams);
                tokio::spawn(async move {
                    tokio::select! {
                        _ = sync_bookings(handle) => (),
                        _ = poll_providers(service) => (),
                    }
                });
            }
            Ok(json!({}))
        })
        .harness("reconcile", |p, _| async move {
            p.seams.get::<Service>()?.reconcile().await.map_err(failed)?;
            Ok(json!({}))
        })
        .harness("advance", |p, _| async move {
            let service = p.seams.get::<Service>()?;
            let _running = service.ticking.lock().await;
            service.tick().await.unwrap_or_else(|e| service.on_error(e));
            Ok(json!({}))
        })
}
