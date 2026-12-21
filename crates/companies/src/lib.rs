// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::record::RecordUndoTarget;
use madops_base::record::attachments::FileOwner;

pub mod call;
pub mod company;
pub mod schemas;
pub mod store;
pub mod tools;
pub mod values;

pub fn module() -> madops_base::Module {
    madops_base::Module::new("companies")
        .tools(tools::all())
        .keyed::<dyn RecordUndoTarget>(store::KIND, Arc::new(store::CompanyUndo))
        .keyed::<dyn RecordUndoTarget>(tools::merge::PAIR_KIND, Arc::new(tools::merge::PairUndo))
        .keyed::<dyn RecordUndoTarget>(tools::settings::SETTINGS_KIND, Arc::new(tools::settings::SettingsUndo))
        .keyed::<dyn FileOwner>(tools::io::IMPORT_OWNER, tools::io::import_owner())
        .keyed::<dyn FileOwner>(tools::io::EXPORT_OWNER, tools::io::export_file_owner())
}
