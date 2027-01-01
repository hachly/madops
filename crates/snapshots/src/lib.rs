// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod addresses;
pub mod define;
pub mod purchases;
pub mod reach;
pub mod schemas;
pub mod snapshot;
pub mod starters;
pub mod store;
pub mod tools;

use std::sync::{Arc, OnceLock};

use madops_base::Platform;
use madops_base::record::state::RecordUndoTarget;
use madops_base::record::{KindHooks, register_kind_hooks};

static PLATFORM: OnceLock<Platform> = OnceLock::new();

pub fn platform() -> Option<&'static Platform> {
    PLATFORM.get()
}

pub fn module() -> madops_base::Module {
    let imports = purchases::PurchaseImports::default();
    let worker = imports.clone();
    let module = madops_base::Module::new("snapshots")
        .tools(tools::all())
        .provide(|platform| {
            let _ = PLATFORM.set(platform.clone());
            platform.seams.put::<dyn madops_base::seams::copying::ProtectedSetup>(Arc::new(store::PlacedProtected(platform.clone())));
            register_kind_hooks(
                store::VERSION_KIND,
                KindHooks { account_logged_as: Some(Arc::new(|ctx, snapshot| Box::pin(store::version_logged_as(ctx, snapshot)))), ..KindHooks::default() },
                "",
            );
        })
        .keyed::<dyn RecordUndoTarget>(store::SNAPSHOT_KIND, Arc::new(store::SnapUndo))
        .keyed::<dyn RecordUndoTarget>(store::VERSION_KIND, Arc::new(store::VersionUndo))
        .keyed::<dyn RecordUndoTarget>(store::JOB_KIND, Arc::new(store::JobUndo))
        .keyed::<dyn RecordUndoTarget>(store::APPLIED_KIND, Arc::new(store::AppliedUndo))
        .keyed::<dyn RecordUndoTarget>(store::LINK_KIND, Arc::new(store::LinkUndo))
        .worker("snapshots.purchase-imports", 250, move |platform| {
            let imports = worker.clone();
            async move {
                imports.pass(&platform, &purchases::report).await;
                Ok(())
            }
        });
    harness(module, imports)
}

#[cfg(not(feature = "harness"))]
fn harness(module: madops_base::Module, _imports: purchases::PurchaseImports) -> madops_base::Module {
    module
}

#[cfg(feature = "harness")]
fn harness(module: madops_base::Module, imports: purchases::PurchaseImports) -> madops_base::Module {
    module.harness("settle", move |platform, _input| {
        let imports = imports.clone();
        async move {
            imports.pass(&platform, &|message| madops_base::front::harness::unexpected(&message, "snapshots.purchase-imports (worker)")).await;
            Ok(serde_json::json!({}))
        }
    })
}
