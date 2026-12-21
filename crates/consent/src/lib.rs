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
use madops_base::front::Incoming;
use madops_base::front::reply::text;
use madops_base::record::state::RecordUndoTarget;

use crate::deps::Deps;
use crate::tools::confirmations::{CONFIRM_PATH, confirm_page};

async fn confirm(platform: madops_base::Platform, request: Incoming) -> madops_base::front::Answer {
    match platform.seams.find::<Deps>() {
        Some(deps) => confirm_page(platform, deps, request).await,
        None => text(404, "Not found"),
    }
}

pub fn module() -> Module {
    let module = Module::new("consent")
        .tools(tools::all())
        .provide(|platform| platform.seams.put(Arc::new(Deps::new(platform))))
        .keyed::<dyn RecordUndoTarget>(businesses::BUSINESS_KIND, Arc::new(businesses::BusinessUndo))
        .keyed::<dyn RecordUndoTarget>(businesses::USE_KIND, Arc::new(businesses::UseUndo))
        .keyed::<dyn RecordUndoTarget>(settings::SETTINGS_KIND, Arc::new(settings::SettingsUndo))
        .routes(|platform| {
            let (get, post) = (platform.clone(), platform.clone());
            madops_base::front::routes::routes(platform)
                .get(CONFIRM_PATH, move |request| confirm(get.clone(), request))
                .post(CONFIRM_PATH, move |request| confirm(post.clone(), request))
                .done()
        })
        .every_role("consent.erasures", 1000, |platform| async move { erasures::follow(&platform.database).await });
    #[cfg(feature = "harness")]
    let module = erasures::harness(module);
    module
}
