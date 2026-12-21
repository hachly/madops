// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Module;
use madops_base::record::RecordUndoTarget;

mod audits;
mod crm;
mod import;
mod prospects;
mod provider;
mod serve;
mod store;
mod tools;

pub fn module() -> Module {
    Module::new("prospecting")
        .tools(tools::all())
        .routes(serve::audit_routes)
        .keyed::<dyn RecordUndoTarget>(store::KIND, Arc::new(store::ProspectUndo))
        .keyed::<dyn RecordUndoTarget>(store::DRAFT, Arc::new(store::DraftUndo))
}
