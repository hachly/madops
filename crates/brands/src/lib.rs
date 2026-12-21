// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod deps;
pub mod domain_store;
pub mod hosts;
pub mod images;
pub mod seams;
pub mod shapes;
pub mod store;
pub mod tools;

use std::sync::Arc;

use madops_base::Platform;
use madops_base::front::hosts::{BrandHostsSeam, PageHosts};
use madops_base::record::RecordUndoTarget;
use madops_base::seams::declared::brands::put_brands;

use crate::hosts::{HOSTS_POLL_MS, HostsWorker};

fn worker_of(platform: &Platform) -> Option<Arc<HostsWorker>> {
    platform.seams.find::<HostsWorker>()
}

pub fn module() -> madops_base::Module {
    let module = madops_base::Module::new("brands")
        .tools(tools::all())
        .provide(|platform| {
            deps::put_platform(platform);
            let worker = Arc::new(HostsWorker::new(platform.clone()));
            platform.seams.put(worker.clone());
            put_brands(&platform.seams, Arc::new(seams::BrandsSeam { platform: platform.clone() }));
            platform.seams.put::<dyn BrandHostsSeam>(Arc::new(seams::Hosts { worker }));
            platform.seams.put::<dyn PageHosts>(Arc::new(seams::Pages { platform: platform.clone() }));
            platform.seams.put::<dyn madops_base::kit::ApprovalHost>(Arc::new(seams::ApprovalLinks { platform: platform.clone() }));
        })
        .keyed::<dyn RecordUndoTarget>(store::BRAND_KIND, Arc::new(store::BrandUndo))
        .keyed::<dyn RecordUndoTarget>(store::DOMAIN_KIND, Arc::new(domain_store::DomainUndo))
        .keyed::<dyn RecordUndoTarget>(store::MENU_KIND, Arc::new(tools::menu::MenuUndo))
        .routes(images::routes)
        .every_role("brands.hosts", HOSTS_POLL_MS, |platform| async move {
            if let Some(worker) = worker_of(&platform) {
                worker.run().await;
            }
            Ok(())
        });
    #[cfg(feature = "harness")]
    let module = module.harness("settle", |platform, _input| async move {
        if let Some(worker) = worker_of(&platform) {
            worker.run().await;
        }
        Ok(serde_json::json!({}))
    });
    module
}
