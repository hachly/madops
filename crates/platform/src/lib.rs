// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Module;
use madops_base::record::RecordUndoTarget;
use madops_base::record::hooks::{KindHooks, register_kind_hooks};

pub mod access;
pub mod app_seams;
pub mod auth;
pub mod imports;
pub mod keys;
pub mod menus;
pub mod notifications;
pub mod operations;
pub mod people;
pub mod settings;
pub mod setup;
pub mod sign_in;
pub mod sources;
pub mod store;
pub mod surfaces;
pub mod util;

const OBJECT_KINDS: [&str; 28] = [
    "setting",
    "custom-value",
    "invitation",
    "preferences",
    "notification-choices",
    "grant",
    "key",
    "developer-app",
    "app",
    "webhook-subscription",
    "data-export",
    "activity-export",
    "erasure-request",
    "operator-access",
    "own-provider",
    "script",
    "scripts-all",
    "script-source",
    "sign-in",
    "notification-text",
    "user-profile",
    "import",
    "import-connection",
    "menu-layout",
    "menu-assignments",
    "menu-pins",
    "announcement",
    "announcement-dismissals",
];

const PRIVATE_KINDS: [&str; 5] = ["notification", "notification-choices", "preferences", "menu-pins", "webhook-subscription"];

fn later_kind(name: &str) -> String {
    let parts: Vec<&str> = name.split('.').collect();
    format!("later-{}", parts[..parts.len().saturating_sub(1)].join("-"))
}

pub fn module() -> Module {
    let module = Module::new("platform").provide(|platform| {
        util::keep_platform(platform);
        app_seams::provide(platform);
        platform.seams.put::<dyn madops_base::seams::declared::platform::AccountTimeZone>(Arc::new(settings::AccountZone));
        platform.seams.put::<dyn madops_base::seams::declared::platform::BusinessHoursOf>(Arc::new(setup::settings_tools::HoursOfBusiness));
        for kind in PRIVATE_KINDS {
            register_kind_hooks(&store::line_kind(kind), KindHooks { private: true, ..KindHooks::default() }, "platform");
        }
    });
    let mut module = module;
    for kind in OBJECT_KINDS {
        module = module.keyed::<dyn RecordUndoTarget>(store::line_kind(kind), store::object_undo_target(kind));
    }
    let module = access::wire(module);
    let module = people::wire(module);
    let module = auth::wire(module);
    let module = surfaces::wire(module);
    let module = notifications::wire(module);
    let module = imports::wire(module);
    let module = sources::wire(module);
    let module = setup::wire(module);
    let module = menus::wire(module);
    let module = operations::wire(module);
    let mut kinds: Vec<String> = Vec::new();
    for tool in &module.tools {
        if tool.changes() {
            kinds.push(later_kind(tool.name));
        }
    }
    let mut module = module;
    for (kind, target) in store::undo_targets_for(&kinds) {
        module = module.keyed::<dyn RecordUndoTarget>(kind, target);
    }
    module
}
