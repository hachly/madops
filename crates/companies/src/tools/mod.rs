// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod auto_link;
pub mod core;
pub mod io;
pub mod list;
pub mod merge;
pub mod settings;

use madops_base::tool::Tool;

pub fn all() -> Vec<Tool> {
    let mut tools = core::core_tools();
    tools.extend(list::list_tools());
    tools.extend(merge::merge_tools());
    tools.push(settings::update_tool());
    tools.push(settings::get_tool());
    tools.extend(auto_link::auto_link_tools());
    tools.extend(io::io_tools());
    tools
}
