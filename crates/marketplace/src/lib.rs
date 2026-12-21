// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Module;
use madops_base::record::RecordUndoTarget;

mod apps;
mod catalog;
mod listings;
mod resale;
mod shapes;
mod store;

pub fn module() -> Module {
    Module::new("marketplace")
        .provide(|p| p.seams.put(Arc::new(catalog::Catalog(p.database.clone()))))
        .tools(listings::tools())
        .tools(apps::tools())
        .tools(resale::tools())
        .keyed::<dyn RecordUndoTarget>(store::LISTING, Arc::new(store::Undo::Listing))
        .keyed::<dyn RecordUndoTarget>(store::BLOCK, Arc::new(store::Undo::Block))
        .keyed::<dyn RecordUndoTarget>(store::REVIEW, Arc::new(store::Undo::Review))
}
