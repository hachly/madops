// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const KIND_TOOL_NAMES: [&str; 1] = ["opportunities.bulk.start"];

pub const UNDO_TOOLS: [&str; 2] = ["activity-log.undo", "opportunities.undo"];

pub fn is_kind_tool(name: &str) -> bool {
    KIND_TOOL_NAMES.contains(&name)
}

pub fn is_undo_tool(name: &str) -> bool {
    UNDO_TOOLS.contains(&name)
}
