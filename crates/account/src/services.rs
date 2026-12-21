// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::context::Ctx;

pub struct AccountPlatform(pub Platform);

pub fn put_platform(platform: &Platform) {
    platform.seams.put(Arc::new(AccountPlatform(platform.clone())));
}

pub fn platform_of(ctx: &Ctx) -> Option<Platform> {
    ctx.services.seams().find::<AccountPlatform>().map(|p| p.0.clone())
}
