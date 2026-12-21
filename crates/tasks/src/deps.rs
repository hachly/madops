// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, OnceLock};

use madops_base::Platform;
use madops_base::context::Ctx;

#[derive(Default)]
pub struct Deps {
    platform: OnceLock<Platform>,
}

impl Deps {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn set(&self, platform: &Platform) {
        let _ = self.platform.set(platform.clone());
    }

    pub fn now(&self, ctx: Option<&Ctx>) -> i64 {
        match (ctx, self.platform.get()) {
            (Some(ctx), _) => ctx.now(),
            (None, Some(platform)) => platform.now(),
            (None, None) => chrono::Utc::now().timestamp_millis(),
        }
    }
}
