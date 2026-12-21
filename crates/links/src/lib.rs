// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Module;
use madops_base::record::RecordUndoTarget;

mod cards;
mod destinations;
mod links;
mod passes;
mod qr;
mod serve;
mod stats;
mod store;
mod tools;

struct ContactKey([u8; 32]);

pub fn module() -> Module {
    Module::new("links")
        .tools(tools::all())
        .routes(serve::public_routes)
        .provide(|p| {
            #[cfg(feature = "harness")]
            passes::connect(p);
            madops_base::record::register_kind_hooks(
                store::LINK_KIND,
                madops_base::record::KindHooks {
                    timeline: Some(Arc::new(|ctx, place, subject| {
                        Box::pin(stats::timeline(ctx, place, subject))
                    })),
                    ..Default::default()
                },
                "links",
            );
            if let Ok(key) = p.key("links-contacts") {
                p.seams.put(Arc::new(ContactKey(key)));
            }
            p.add_keyed::<dyn RecordUndoTarget>(
                cards::CARD_KIND,
                Arc::new(cards::CardUndo(p.clock.clone())),
            );
            p.add_keyed::<dyn RecordUndoTarget>(
                store::LINK_KIND,
                Arc::new(store::LinkUndo(p.clock.clone())),
            );
        })
}
