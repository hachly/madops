// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod businesses;
pub mod channels;
pub mod check;
pub mod contacts;
pub mod deps;
pub mod erasures;
pub mod ledger;
pub mod schemas;
pub mod scope;
pub mod settings;
pub mod tools;
pub mod words;

use std::sync::Arc;

use madops_base::Module;
use madops_base::record::state::RecordUndoTarget;

use crate::deps::Deps;
use crate::tools::confirmations::confirm_recipient_link;

pub fn module() -> Module {
    let module = Module::new("consent")
        .tools(tools::all())
        .provide(|platform| {
            let deps = Arc::new(Deps::new(platform));
            platform.seams.add(Arc::new(confirm_recipient_link(platform.clone(), deps.clone())));
            platform.seams.put(deps);
        })
        .keyed::<dyn RecordUndoTarget>(businesses::BUSINESS_KIND, Arc::new(businesses::BusinessUndo))
        .keyed::<dyn RecordUndoTarget>(businesses::USE_KIND, Arc::new(businesses::UseUndo))
        .keyed::<dyn RecordUndoTarget>(settings::SETTINGS_KIND, Arc::new(settings::SettingsUndo))
        .every_role("consent.erasures", 1000, |platform| async move { erasures::follow(&platform.database).await });
    #[cfg(feature = "harness")]
    let module = erasures::harness(module);
    module
}
