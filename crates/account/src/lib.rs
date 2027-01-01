// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod limits;
mod plan_changes;
mod partner_cloud;
mod partner_tracking;
pub mod plan_setup;
pub mod plan_store;
pub mod seat_renewal;
pub mod services;
pub mod shapes;
pub mod store;
pub mod subscription_access;
pub mod subscription_pages;
pub mod subscription_restart;
pub mod switches;
pub mod tools;
pub mod workspace_address;

use std::sync::Arc;

use madops_base::permission::{ModuleSwitches, Source, WorkflowIdentity};
use madops_base::record::state::RecordUndoTarget;
use madops_base::record::{KindHooks, register_kind_hooks};

pub fn module() -> madops_base::Module {
    let setup = plan_setup::PlanSetup::default();
    let worker = setup.clone();
    let module = madops_base::Module::new("account")
        .tools(tools::all())
        .routes(partner_tracking::routes_for)
        .routes(partner_cloud::web)
        .provide(|platform| {
            register_kind_hooks(
                tools::clients::CLIENT_EXPORT_KIND,
                KindHooks { account_logged_as: Some(Arc::new(|ctx, snapshot| Box::pin(tools::clients::client_export_logged_as(ctx, snapshot)))), ..KindHooks::default() },
                "",
            );
            services::put_platform(platform);
            tools::provide(platform);
            platform.seams.add::<dyn madops_base::front::hosts::LiveHosts>(Arc::new(partner_cloud::LinkHost(platform.clone())));
            platform.seams.put::<dyn ModuleSwitches>(Arc::new(switches::Switches(platform.clone())));
            platform.seams.put::<dyn Source<WorkflowIdentity>>(Arc::new(plan_setup::PlanPrincipals(platform.clone())));
            madops_base::seams::declared::account::put_ai_switches(&platform.seams, Arc::new(switches::Ai(platform.clone())));
        })
        .keyed::<dyn RecordUndoTarget>(store::CLIENT_KIND, Arc::new(store::ClientUndo))
        .keyed::<dyn RecordUndoTarget>(plan_store::PLAN_KIND, Arc::new(plan_store::PlanUndo))
        .worker("account.plan-setup", 250, move |platform| {
            let setup = worker.clone();
            async move {
                setup.pass(&platform, &plan_setup::report).await;
                Ok(())
            }
        })
        .worker("account.signup-steps", 3_600_000, |platform| async move { tools::creating::forget_old_steps(&platform).await });
    harness(tools::register(module), setup)
}

#[cfg(not(feature = "harness"))]
fn harness(module: madops_base::Module, _setup: plan_setup::PlanSetup) -> madops_base::Module {
    module
}

#[cfg(feature = "harness")]
fn harness(module: madops_base::Module, setup: plan_setup::PlanSetup) -> madops_base::Module {
    use std::sync::atomic::{AtomicI64, Ordering};
    static HELD_MS: AtomicI64 = AtomicI64::new(0);
    module
        .harness("settle", move |platform, _input| {
            let setup = setup.clone();
            async move {
                setup.pass(&platform, &|message| madops_base::front::harness::unexpected(&message, "account.plan-setup (worker)")).await;
                Ok(serde_json::json!({}))
            }
        })
        .harness("advance", |platform, input| async move {
            let ms = input.get("ms").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as i64;
            let holding = input.get("holding").and_then(serde_json::Value::as_array).is_some_and(|held| held.iter().any(|m| m.as_str() == Some("account")));
            if holding {
                HELD_MS.fetch_add(ms, Ordering::SeqCst);
                return Ok(serde_json::json!({}));
            }
            let ms = ms + HELD_MS.swap(0, Ordering::SeqCst);
            platform
                .database
                .system(|db| async move {
                    let by = "make_interval(secs => $1::double precision / 1000)";
                    let ms = madops_base::db::Param::from(ms);
                    db.query(&format!("UPDATE accounts SET closed_at = closed_at - {by} WHERE closed_at IS NOT NULL"), std::slice::from_ref(&ms)).await?;
                    db.query(&format!("UPDATE account_state SET closed_at = closed_at - {by}, purge_at = purge_at - {by} WHERE closed_at IS NOT NULL"), std::slice::from_ref(&ms)).await?;
                    db.query(&format!("UPDATE sub_accounts SET deleted_at = deleted_at - {by} WHERE deleted_at IS NOT NULL AND purged_at IS NULL"), std::slice::from_ref(&ms)).await?;
                    db.query(&format!("UPDATE client_settings SET deleted_at = deleted_at - {by} WHERE deleted_at IS NOT NULL"), std::slice::from_ref(&ms)).await?;
                    let there = db.query_opt("SELECT to_regclass('public.account_signups') IS NOT NULL AS there", &[]).await?.and_then(|r| r.bool("there")) == Some(true);
                    if there {
                        db.query(&format!("UPDATE account_signups SET created_at = created_at - {by}, expires_at = expires_at - {by}"), std::slice::from_ref(&ms)).await?;
                    }
                    Ok(())
                })
                .await?;
            Ok(serde_json::json!({}))
        })
}
