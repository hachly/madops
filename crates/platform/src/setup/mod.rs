// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Module;

pub mod business_hours;
mod export_file;
mod export_jobs;
pub(crate) use export_jobs::forget_person;
mod exports;
pub mod privacy;
pub mod settings_tools;

pub fn wire(module: Module) -> Module {
    module
        .tools(settings_tools::tools())
        .tools(privacy::tools())
        .provide(|platform| madops_base::seams::engine::add_scoped_batch_source(&platform.seams, Arc::new(export_jobs::ExportJobs)))
        .routes(export_file::routes)
        .worker("platform.data-exports", 600_000, export_jobs::clear_expired)
}
