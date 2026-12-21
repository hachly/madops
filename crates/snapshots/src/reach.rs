// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::{Place, call_reach, db_of, forbidden, may_do, not_found, rows};
use madops_base::tool::RoleAction;

pub async fn reach_of(ctx: &Ctx) -> Result<HashSet<String>, Error> {
    let found = rows(
        db_of(ctx)?,
        "SELECT r.id::text AS id FROM (SELECT unnest(tenancy.sub_account_ids()) AS id) r WHERE tenancy.sub_account_live((SELECT tenancy.account_id()), r.id)",
        &[],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

pub async fn require_reach(ctx: &Ctx, sub_account_ids: &[String]) -> Result<(), Error> {
    let in_reach = reach_of(ctx).await?;
    if sub_account_ids.iter().any(|id| !in_reach.contains(id)) {
        return Err(not_found().into());
    }
    Ok(())
}

pub async fn origins_reached(ctx: &Ctx, from: &[Option<String>]) -> Result<bool, Error> {
    let from: Vec<&String> = from.iter().flatten().collect();
    if from.is_empty() {
        return Ok(true);
    }
    let reach = call_reach(db_of(ctx)?).await?;
    Ok(from.iter().all(|id| reach.has(id)))
}

pub async fn require_origin(ctx: &Ctx, name: &str, from: &[Option<String>], doing: &str) -> Result<(), Error> {
    if origins_reached(ctx, from).await? {
        return Ok(());
    }
    Err(forbidden(format!("{name} was made from a Sub-account outside your reach, so you cannot {doing}."), Some("Ask someone who reaches that Sub-account, such as the Account's Owner.")).into())
}

const NO_SUB_ACCOUNT: &str = "00000000-0000-0000-0000-000000000000";

pub async fn account_may(ctx: &Ctx, module: &str, action: RoleAction) -> Result<bool, Error> {
    may_do(ctx, &Place::new(NO_SUB_ACCOUNT, ctx.tenant.account_id.clone()), module, action).await
}
