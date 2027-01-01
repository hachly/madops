// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod activity;
mod agreement_pdf;
mod card;
mod cloud;
mod core;
mod deps;
mod emails;
#[cfg(feature = "harness")]
mod harness;
mod job;
mod margins;
mod partners;
mod periods;
mod plans;
mod shapes;
mod start_charge;
pub mod tools;
mod undo;

use std::sync::Arc;

use futures::FutureExt;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::{KindHooks, RecordUndoTarget, call_reach_of, register_kind_hooks};
use madops_base::seams::declared::billing::{put_plan_margins, put_plan_standing, put_trial_terms};
use madops_base::seams::declared::wallet::put_platform_payments;
use madops_base::{Module, Platform};
use serde_json::Value;

use crate::card::CardOnFile;
use crate::core::{DETAILS_KIND, INVOICE_KIND, SUBSCRIPTION_KIND, flush_mail, invoice_seen};
use crate::deps::{Billing, Deps, billing_of, deps_of, on_error, set_clock, setup};
use crate::margins::{MarginsByPlan, StandingOfPlan, TrialTermsOfPlan};
use crate::plans::check_plans;
use crate::undo::{DetailsUndo, SubscriptionUndo};

pub fn module() -> Module {
    let module = Module::new("billing")
        .tools(tools::all())
        .tools(partners::tools())
        .tools(cloud::tools())
        .provide(provide)
        .at_start("billing.plans", start)
        .worker("billing.job", 60_000, |platform| async move {
            let billing = billing_of(&platform)?;
            if !billing.is_set_up() {
                return Ok(());
            }
            let deps = deps_of(&billing)?;
            let _ = deps.ready().await;
            if let Err(error) = run(&deps, 0).await {
                on_error(&platform, "billing.job", &error.to_string());
            }
            Ok(())
        });
    #[cfg(feature = "harness")]
    let module = module
        .harness("settle", harness::settle)
        .harness("advance", harness::advance);
    module
}

fn invoice_logged_as(
    ctx: Ctx,
    snapshot: Value,
) -> futures::future::BoxFuture<'static, Result<Value, Error>> {
    async move {
        if !snapshot.get("lines").is_some_and(Value::is_array) {
            return Ok(snapshot);
        }
        let reach = call_reach_of(&ctx).await?;
        Ok(invoice_seen(snapshot, &reach))
    }
    .boxed()
}

fn provide(platform: &Platform) {
    let billing = Arc::new(Billing::new(platform.clone()));
    platform.seams.put::<Billing>(billing.clone());
    put_plan_margins(
        &platform.seams,
        Arc::new(MarginsByPlan::new(billing.clone())),
    );
    put_plan_standing(&platform.seams, Arc::new(StandingOfPlan));
    put_trial_terms(&platform.seams, Arc::new(TrialTermsOfPlan::new(billing.clone())));
    put_platform_payments(&platform.seams, Arc::new(CardOnFile::new(billing.clone())));
    platform.add_keyed::<dyn RecordUndoTarget>(
        SUBSCRIPTION_KIND,
        Arc::new(SubscriptionUndo(billing.clone())),
    );
    platform.add_keyed::<dyn RecordUndoTarget>(DETAILS_KIND, Arc::new(DetailsUndo(billing)));
    register_kind_hooks(
        SUBSCRIPTION_KIND,
        KindHooks {
            read_by: Some("billing.get".to_owned()),
            ..KindHooks::default()
        },
        "",
    );
    register_kind_hooks(
        DETAILS_KIND,
        KindHooks {
            read_by: Some("billing.get".to_owned()),
            ..KindHooks::default()
        },
        "",
    );
    register_kind_hooks(
        INVOICE_KIND,
        KindHooks {
            read_by: Some("billing.invoices.get".to_owned()),
            account_logged_as: Some(Arc::new(invoice_logged_as)),
            ..KindHooks::default()
        },
        "",
    );
}

async fn start(platform: Platform) -> Result<(), Error> {
    let billing = billing_of(&platform)?;
    let setup = setup(&platform).await?;
    if !setup.off {
        check_plans(&setup.plans)?;
    }
    billing.set_up(setup);
    let _ = deps_of(&billing)?.ready().await;
    Ok(())
}

pub(crate) async fn run(deps: &Deps, moved_ms: i64) -> Result<(), Error> {
    if deps.plans.is_some() {
        set_clock(deps).await?;
        activity::track(&deps.platform, deps.now() - moved_ms).await?;
        job::run_due(deps, deps.now()).await?;
        job::remind_trials(deps, deps.now()).await?;
        job::remind_endings(deps, deps.now()).await?;
    }
    deps.sql("SELECT partners.digests()", &[]).await?;
    deps.sql("SELECT partners.send_waiting_invites()", &[]).await?;
    flush_mail(deps).await
}
