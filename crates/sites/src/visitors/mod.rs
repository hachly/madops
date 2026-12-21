// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod consent;
pub mod limits;
pub mod opt_in;
pub mod place;
pub mod site;

use madops_base::Module;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::Place;
use madops_base::record::hooks::RecordMerge;

pub const VISIT_KIND: &str = "sites-visit";

pub async fn follow_device_merge(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<(), Error> {
    crate::tools::tracking::follow_device_merge(ctx, place, merge).await
}

pub fn wire(module: Module) -> Module {
    module
}
