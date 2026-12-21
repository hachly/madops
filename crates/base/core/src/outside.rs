// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, OnceLock};

use futures::future::BoxFuture;

pub type Gate = Arc<dyn Fn(&str) -> Option<BoxFuture<'static, ()>> + Send + Sync>;

static GATE: OnceLock<Gate> = OnceLock::new();

pub fn set_gate(gate: Gate) {
    let _ = GATE.set(gate);
}

pub async fn before(url: &str) {
    if GATE.get().is_none() {
        return;
    }
    let Ok(parsed) = reqwest::Url::parse(url) else { return };
    before_host(parsed.host_str().unwrap_or("")).await;
}

pub async fn before_host(host: &str) {
    let Some(gate) = GATE.get() else { return };
    if let Some(wait) = gate(host) {
        wait.await;
    }
}
