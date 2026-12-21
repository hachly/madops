// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Module;

pub mod business_hours;
pub mod privacy;
pub mod settings_tools;

pub fn wire(module: Module) -> Module {
    module.tools(settings_tools::tools()).tools(privacy::tools())
}
