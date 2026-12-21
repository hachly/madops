// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::access::account_role_allows;
use madops_base::record::one;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::RoleAction;

use crate::store::{is_sub_account_owner, may_do};

pub async fn can_manage_client_subscription(ctx: &Ctx, db: &Db, subscription_id: Option<&str>) -> Result<bool, Error> {
    let tenant = &ctx.tenant;
    if tenant.sub_account_id.is_none() {
        return may_do(ctx, db, "client-plans", RoleAction::Edit).await;
    }
    if is_sub_account_owner(db, tenant).await? || account_role_allows(db, tenant, "client-plans", RoleAction::Edit).await? {
        return Ok(true);
    }
    let Some(subscription_id) = subscription_id else { return Ok(false) };
    if tenant.principal.kind != PrincipalKind::User {
        return Ok(false);
    }
    let purchaser = one(
        db,
        "SELECT 1 FROM plan_subscriptions held
    JOIN plan_subscriptions p ON p.account_id = held.account_id AND p.sub_account_id = held.sub_account_id AND p.id = coalesce(held.restart_origin_id, held.id)
    JOIN plan_signups s ON s.account_id = p.account_id AND s.sub_account_id = p.sub_account_id AND s.checkout_id = p.signup_checkout_id
    JOIN platform_objects i ON i.account_id = s.account_id AND i.sub_account_id = s.sub_account_id AND i.id = s.purchaser_invitation_id
    WHERE p.account_id = tenancy.account_id() AND p.sub_account_id = tenancy.sub_account_id() AND held.id = $1
      AND s.paid_at IS NOT NULL AND i.kind = 'invitation' AND i.deleted_at IS NULL
      AND i.data ->> 'status' = 'accepted' AND i.data ->> 'userId' = $2",
        &[Param::from(subscription_id), Param::from(tenant.principal.id.as_str())],
    )
    .await?;
    Ok(purchaser.is_some())
}
