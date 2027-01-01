// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::error::{ErrorCode, ToolError};
use madops_base_core::tenant::PrincipalKind;
use madops_base_core::tool::{Exposure, Surface, Tool, may_call};

pub const NO_SUCH_TOOL: &str = "There is no such tool.";

pub fn internal_tool(tool: &Tool) -> bool {
    tool.principals.iter().all(|kind| matches!(kind, PrincipalKind::Operator | PrincipalKind::System))
}

pub fn hidden_from(tool: &Tool, kind: PrincipalKind) -> bool {
    internal_tool(tool) && !tool.principals.contains(&kind)
}

pub fn hidden_from_everyone(tool: &Tool) -> bool {
    internal_tool(tool)
}

pub fn offered_to(tool: &Tool, kind: PrincipalKind, surface: Surface) -> bool {
    if tool.nested_in.is_some() || hidden_from(tool, kind) {
        return false;
    }
    match &tool.exposure {
        Exposure::ClosedTo { surfaces, .. } if surfaces.contains(&surface) => return false,
        Exposure::Unlisted { .. } => return false,
        _ => {}
    }
    may_call(tool, kind, false)
}

pub fn open_to_apps(tool: &Tool) -> bool {
    let own_sensitive = tool.app_own && tool.sensitive.as_ref().is_some_and(|rule| rule.applies_to.is_none() && !rule.agents_only);
    offered_to(tool, PrincipalKind::App, Surface::Rest) && !tool.principals.contains(&PrincipalKind::Operator) && tool.ingress.is_none() && !tool.owner && tool.changes_sign_in.is_none() && !own_sensitive
}

pub fn unlisted(tool: &Tool) -> bool {
    matches!(tool.exposure, Exposure::Unlisted { .. })
}

pub fn hidden_from_kind(tool: &Tool, kind: Option<PrincipalKind>) -> bool {
    internal_tool(tool) && kind.is_none_or(|kind| !tool.principals.contains(&kind))
}

pub fn answers_as_missing(tool: &Tool, kind: Option<PrincipalKind>) -> bool {
    tool.nested_in.is_none() && hidden_from_kind(tool, kind)
}

fn no_tool_named(name: &str) -> String {
    format!("There is no tool named \"{name}\".")
}

pub fn unknown_tool(name: &str, suggestions: &[String]) -> ToolError {
    ToolError::new(ErrorCode::UnknownTool, format!("{} Closest: {}.", no_tool_named(name), suggestions.join(", "))).with_suggestions(suggestions.to_vec())
}

pub fn is_unknown_tool(error: &ToolError, name: &str) -> bool {
    error.code == ErrorCode::UnknownTool && error.message.starts_with(&no_tool_named(name))
}

pub fn no_such_tool() -> ToolError {
    ToolError::new(ErrorCode::UnknownTool, NO_SUCH_TOOL)
}
