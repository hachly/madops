// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Module;
use madops_base::record::hooks::{KindHooks, register_kind_hooks};

pub mod announcements;
pub mod menu;

pub fn wire(module: Module) -> Module {
    module
        .tools(menu::tools())
        .tools(announcements::tools())
        .provide(|_platform| {
            let logged_as: madops_base::record::hooks::AccountLoggedAsHook = Arc::new(|ctx, snapshot| Box::pin(announcements::announcement_logged_as(ctx, snapshot)));
            register_kind_hooks(&crate::store::line_kind(announcements::ANNOUNCEMENT), KindHooks { account_logged_as: Some(logged_as), ..KindHooks::default() }, "platform");
        })
}
