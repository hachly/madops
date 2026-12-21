// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Module;

pub mod holds;
pub mod own_providers;
pub mod queue;
pub mod relay;
pub mod relay_link;
pub mod restored_work;

pub fn wire(module: Module) -> Module {
    let module = module
        .tools(holds::tools())
        .tools(restored_work::tools())
        .tools(queue::tools())
        .tools(own_providers::tools())
        .tools(relay::tools())
        .provide(own_providers::wire_service);
    relay_link::wire(module)
}
