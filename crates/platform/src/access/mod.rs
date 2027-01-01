// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod webhooks;

mod app_clients;
mod apps;
mod approval_words;
mod workflow_words;
pub(crate) mod common;
mod grant_spent;
mod grants;
mod key_tools;
mod seams;
mod send_limits;
mod subscriptions;

pub(crate) use grants::may_undo_grant;

use std::sync::Arc;

use madops_base::Module;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::{db_of, one};
use madops_base::seams::engine::{SendProvider, add_send_provider};
use madops_base::tenant::PrincipalKind;

pub async fn reaches_whole_account(ctx: &Ctx) -> Result<bool, Error> {
    let principal = &ctx.tenant.principal;
    if principal.kind != PrincipalKind::App {
        return common::user_reaches_whole_account(ctx).await;
    }
    let own = one(
        db_of(ctx)?,
        "SELECT data->'subAccountIds' IS NULL OR data->'subAccountIds' = 'null'::jsonb AS whole FROM platform_objects WHERE account_id = tenancy.account_id() AND id = $1 AND kind IN ('key', 'app') AND deleted_at IS NULL",
        &[principal.id.as_str().into()],
    )
    .await?;
    Ok(own.and_then(|r| r.bool("whole")) == Some(true))
}

fn webhook_provider(platform: &madops_base::Platform) -> Arc<dyn SendProvider> {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        return Arc::new(webhooks::WebhookProvider(Arc::new(webhooks::BridgedHookFetch(bridge))));
    }
    Arc::new(webhooks::WebhookProvider(Arc::new(webhooks::TenantFetch(platform.seams.clone()))))
}

pub fn wire(module: Module) -> Module {
    let module = module
        .tools(grants::tools())
        .tools(approval_words::tools())
        .tools(send_limits::tools())
        .tool(crate::keys::create_tool())
        .tools(key_tools::tools())
        .tools(apps::tools())
        .tools(subscriptions::tools())
        .tool(webhooks::prepare_tool())
        .tool(webhooks::settle_tool())
        .provide(|platform| {
            seams::provide(platform);
            add_send_provider(&platform.seams, webhooks::WEBHOOK_CHANNEL, webhook_provider(platform));
            webhooks::register_delivery_hooks();
            app_clients::provide(platform);
        })
        .worker("platform.app-clients", 5_000, app_clients::run);
    #[cfg(feature = "harness")]
    let module = module.harness("settle", |platform, _input| async move { Ok(app_clients::settle(platform).await) });
    module
}
