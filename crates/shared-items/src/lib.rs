// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::record::state::RecordUndoTarget;

pub mod define;
pub mod item;
pub mod schemas;
pub mod store;
pub mod tools;

pub fn module() -> madops_base::Module {
    madops_base::Module::new("shared-items")
        .tools(tools::all())
        .keyed::<dyn RecordUndoTarget>(store::ITEM_KIND, Arc::new(store::ItemUndo))
        .keyed::<dyn RecordUndoTarget>(store::COPY_KIND, Arc::new(store::CopyUndo))
        .keyed::<dyn RecordUndoTarget>(store::PUSH_KIND, Arc::new(store::PushUndo))
}
