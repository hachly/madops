// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Module;

pub mod from_source;
pub mod history;
pub mod out;
pub mod tools;

pub use history::IMPORT_KIND;

pub fn wire(module: Module) -> Module {
    module.tools(tools::tools()).tools(from_source::tools()).provide(history::provide_import_source)
}
