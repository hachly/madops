// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base_core::context::CallResult;
use madops_base_core::error::ToolError;
use madops_base_core::tenant::PrincipalKind;
use madops_base_core::tool::Tool;
use serde_json::{Value, json};

pub const PORTAL_PARTS_READ: &str = "memberships.portal.parts";

pub fn guard_portal_part(tool: Tool) -> Tool {
    let Some(part) = tool.portal_part else { return tool };
    let inner = tool.handler.clone();
    Tool {
        handler: Arc::new(move |input, ctx| {
            let inner = inner.clone();
            Box::pin(async move {
                if ctx.tenant.principal.kind == PrincipalKind::Member {
                    let read = ctx.tools().call(PORTAL_PARTS_READ, json!({})).await?;
                    let shown = match &read {
                        CallResult::Ok { data, .. } => data.get("parts").and_then(|parts| parts.get(part)) == Some(&Value::Bool(true)),
                        CallResult::Err(_) => false,
                    };
                    if !shown {
                        return Err(ToolError::not_found("Not found.").into());
                    }
                }
                inner(input, ctx).await
            })
        }),
        ..tool
    }
}
