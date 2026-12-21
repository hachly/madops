// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base_core::context::Ctx;
use madops_base_core::error::Error;
use madops_base_core::tenant::Principal;
use madops_base_core::visibility::RecordVisibility;

use crate::overlay::{Overlay, Reader};

pub const SEES_EVERYTHING: RecordVisibility = RecordVisibility { viewer_id: None, only_assigned: false, hidden_fields: Vec::new(), modules_off: None, record_ids: None, sub_accounts: None };
pub const SEES_NOTHING: RecordVisibility = RecordVisibility { viewer_id: None, only_assigned: true, hidden_fields: Vec::new(), modules_off: None, record_ids: None, sub_accounts: None };

pub fn sees_nothing(visibility: &RecordVisibility) -> bool {
    madops_base_core::visibility::is_blind(visibility)
}

pub async fn reader_as(ctx: &Ctx, principal: Principal, tool: &str) -> Result<Option<Ctx>, Error> {
    let visibility = ctx.services.sight_of(&principal, tool).await?;
    if sees_nothing(&visibility) {
        return Ok(None);
    }
    let reader = Reader { principal: principal.clone(), tool: tool.to_owned(), visibility: visibility.clone(), here: ctx.tenant.sub_account_id.clone() };
    let mut out = ctx.clone();
    out.tenant = ctx.tenant.as_principal(principal);
    out.visibility = visibility;
    out.services = Arc::new(Overlay { inner: ctx.services.clone(), reader: Some(reader), caller: None });
    Ok(Some(out))
}
