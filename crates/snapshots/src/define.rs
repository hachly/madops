// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Tool, ToolScope, UndoRule};

pub const MODULE: &str = "snapshots";
pub const UNDO_TOOL: &str = "activity-log.undo";
pub const EXAMPLE_ID: &str = "00000000-0000-4000-8000-000000000000";

pub const PRINCIPALS: [PrincipalKind; 5] = [PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App];

pub fn with_workflow() -> Vec<PrincipalKind> {
    let mut out = PRINCIPALS.to_vec();
    out.push(PrincipalKind::Workflow);
    out
}

pub fn undo_of(action_class: ActionClass) -> UndoRule {
    match action_class {
        ActionClass::Reversible => UndoRule::by(UNDO_TOOL),
        ActionClass::Read => UndoRule::none("Reads change nothing."),
        _ => UndoRule::none("Corrected by a new action, such as a refund."),
    }
}

pub fn snapshot_tool(tool: Tool) -> Tool {
    Tool {
        scope: if tool.scope == ToolScope::SubAccount { ToolScope::Account } else { tool.scope },
        principals: if tool.principals.is_empty() { PRINCIPALS.to_vec() } else { tool.principals.clone() },
        copy: CopyRule::not_applicable("A Snapshot is the copy itself."),
        undo: undo_of(tool.action_class),
        ..tool
    }
}
