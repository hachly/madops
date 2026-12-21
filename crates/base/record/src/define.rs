// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::tool::{ActionClass, CopyRule, Tool, UndoRule};

use crate::util::{PRINCIPALS, record_data};

pub const UNDO_TOOL: &str = "activity-log.undo";

pub fn record_tool(mut tool: Tool) -> Tool {
    if tool.undo == UndoRule::none("Reads change nothing.") {
        tool.undo = match tool.action_class {
            ActionClass::Reversible => UndoRule::by(UNDO_TOOL),
            ActionClass::Read => UndoRule::none("Reads change nothing."),
            _ => UndoRule::none("Undo the changes it made through their own Activity log entries."),
        };
    }
    if tool.principals.is_empty() {
        tool.principals = PRINCIPALS.to_vec();
    }
    if tool.copy == CopyRule::not_applicable("") {
        tool.copy = record_data();
    }
    tool
}
