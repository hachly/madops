// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::{ErrorCode, ToolError};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::Surface;

pub fn is_outside_agent(ctx: &Ctx) -> bool {
    let kind = ctx.tenant.principal.kind;
    kind == PrincipalKind::ConnectedAssistant || kind == PrincipalKind::App || (kind == PrincipalKind::User && matches!(ctx.surface, Surface::Rest | Surface::Cli))
}

pub fn closed_to_outside_agents(network: &str, what: Option<&str>) -> ToolError {
    let what = what.unwrap_or("this");
    ToolError::new(
        ErrorCode::ClosedToSurface,
        format!("{network} closes {what} to outside agents under its terms. A person can do it here, or the business can connect its own developer credentials for {network}."),
    )
}

pub fn hold_outside_agents(ctx: &Ctx, label: &str, closed: bool, own_credentials: bool, what: Option<&str>) -> Result<(), ToolError> {
    if closed && !own_credentials && is_outside_agent(ctx) {
        return Err(closed_to_outside_agents(label, what));
    }
    Ok(())
}

pub fn hold_automated_replies(ctx: &Ctx, label: &str, automated_replies: Option<bool>) -> Result<(), ToolError> {
    if automated_replies != Some(false) {
        return Ok(());
    }
    if ctx.tenant.principal.kind == PrincipalKind::User && !is_outside_agent(ctx) && !ctx.not_by_a_person() {
        return Ok(());
    }
    Err(ToolError::new(
        ErrorCode::ClosedToSurface,
        format!("{label} takes no automated replies under its terms: a person posts, edits or deletes a reply on the Reviews page. Save the words as the review's draft with reviews.reply.draft, or have AI write one with reviews.reply.suggest."),
    ))
}
