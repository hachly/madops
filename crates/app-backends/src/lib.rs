// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, OnceLock};

use madops_base::Platform;
use madops_base::record::RecordUndoTarget;

pub mod access;
pub mod deps;
pub mod principals;
pub mod schemas;
pub mod store;
pub mod tools;
pub mod values;

pub use tools::users::SESSION_TOOLS;

static PLATFORM: OnceLock<Platform> = OnceLock::new();

pub fn platform() -> Option<&'static Platform> {
    PLATFORM.get()
}

pub fn module() -> madops_base::Module {
    madops_base::Module::new("app-backends").tools(tools::all()).provide(|platform| {
        let _ = PLATFORM.set(platform.clone());
        principals::provide(platform);
        platform.add_keyed::<dyn RecordUndoTarget>(store::BACKEND_KIND, Arc::new(store::BackendUndo));
        platform.add_keyed::<dyn RecordUndoTarget>(store::ROW_KIND, Arc::new(store::RowUndo));
        platform.add_keyed::<dyn RecordUndoTarget>(store::USER_KIND, Arc::new(store::UserUndo));
    })
}
