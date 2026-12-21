// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Tool, ToolScope, UndoRule};

pub const MODULE: &str = "shared-items";
pub const UNDO_TOOL: &str = "activity-log.undo";

pub const PRINCIPALS: [PrincipalKind; 5] = [PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App];

pub const EXAMPLE_ID: &str = "00000000-0000-4000-8000-000000000000";

pub fn not_copied() -> CopyRule {
    CopyRule::not_applicable("A Shared item is the link itself; its copies are made through it.")
}

pub fn defaults() -> Tool {
    Tool { scope: ToolScope::Account, principals: PRINCIPALS.to_vec(), copy: not_copied(), ..Tool::default() }
}

pub fn shared_tool(tool: Tool) -> Tool {
    let undo = match tool.action_class {
        ActionClass::Reversible => UndoRule::by(UNDO_TOOL),
        ActionClass::Read => UndoRule::none("Reads change nothing."),
        _ => UndoRule::none("Corrected by a new action."),
    };
    Tool { undo, ..tool }
}
