// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base_core::seams::Seams;

#[derive(Clone)]
pub struct WorkApp {
    pub id: &'static str,
    pub name: &'static str,
    pub kind: &'static str,
    pub list: &'static str,
    pub starts: Option<&'static str>,
    pub events: Option<WorkAppEvents>,
}

#[derive(Clone)]
pub struct WorkAppEvents {
    pub path: String,
    pub signature: &'static str,
    pub timestamp: Option<&'static str>,
    pub hands_secret: Arc<dyn Fn(&[u8]) -> bool + Send + Sync>,
}

pub fn work_apps(seams: &Seams) -> Vec<Arc<WorkApp>> {
    seams.all::<WorkApp>()
}
