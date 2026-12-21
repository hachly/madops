// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod brands;
pub mod domains;
pub mod menu;
pub mod system_emails;

use madops_base::tool::Tool;

pub fn all() -> Vec<Tool> {
    let mut tools = brands::brand_tools();
    tools.extend(domains::domain_tools());
    tools.extend(menu::menu_tools());
    tools.extend(system_emails::system_email_tools());
    tools
}
