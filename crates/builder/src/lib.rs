// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod format;
mod projects;
mod publish;
mod reader;
mod render;
mod serve;
mod store;

use std::sync::Arc;

use madops_base::Module;
use madops_base::record::RecordUndoTarget;

struct SitesDomain(String);

pub fn module() -> Module {
    Module::new("builder")
        .tools(format::tools())
        .tools(projects::tools())
        .tools(render::tools())
        .tools(publish::tools())
        .provide(|platform| {
            let domain = platform.env("MADOS_SITES_DOMAIN").filter(|s| !s.is_empty());
            let origin = platform.env("MADOS_PREVIEW_ORIGIN").filter(|s| !s.is_empty());
            let key = platform.key("builder-previews").expect("builder preview key");
            #[cfg(feature = "harness")]
            let (domain, origin, key) = if madops_base::harness::bridge(&platform.seams).is_some() {
                (None, None, rand::random())
            } else {
                (domain, origin, key)
            };
            let domain = Arc::new(SitesDomain(domain.unwrap_or("sites.mados.localhost").to_owned()));
            let sites = Arc::new(serve::Sites {
                database: platform.database.clone(),
                domain: domain.clone(),
            });
            platform.seams.put(domain);
            platform.seams.put(sites.clone());
            platform.seams.add::<dyn madops_base::front::hosts::LiveHosts>(sites);
            let origin = origin.unwrap_or("https://preview.mados.localhost").to_owned();
            platform.seams.put(Arc::new(render::Previews {
                origin,
                key,
                clock: platform.clock.clone(),
            }));
            platform.add_keyed::<dyn RecordUndoTarget>(store::PROJECT_KIND, Arc::new(store::Undo(platform.clock.clone())));
        })
        .routes(serve::hosts)
}
