// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod batcher;
mod close;
mod db;
mod deps;
mod disputes;
mod expiry;
mod follower;
#[cfg(feature = "harness")]
mod harness;
mod ledger;
mod money;
mod price_list;
mod platform_jobs;
mod prices;
mod recon;
mod refill;
mod seam;
mod slice;
mod supplier;
mod tools;
mod wallet;

use std::sync::Arc;
use std::time::{Duration, Instant};

use madops_base::error::Error;
use madops_base::front::config::{Role, installed_config};
use madops_base::record::state::RecordUndoTarget;
use madops_base::reservations::Reservations;
use madops_base::seams::declared::wallet::put_usage_pricing;
use madops_base::{Module, Platform};

use crate::db::{Fail, R};
use crate::deps::Deps;
use crate::follower::{AfterPass, OnError, ServiceOf, UsageFollower};
use crate::tools::auto_recharge::AutoRecharger;
use crate::tools::settings::{ALERT_KIND, AUTO_RECHARGE_KIND, AlertUndo, AutoRechargeUndo, CAP_KIND, CapUndo};
use crate::tools::usage::{ReversalPass, apply_reversals};

const AUTO_SWEEP: Duration = Duration::from_secs(60);
const USAGE_POLL_MS: u64 = 1_000;

const EXPIRY_POLL_MS: u64 = 10 * 60_000;

struct Parts {
    deps: Arc<Deps>,
    recharge: Arc<AutoRecharger>,
    on_error: OnError,
}

fn on_error(deps: &Arc<Deps>) -> OnError {
    let deps = deps.clone();
    Arc::new(move |message: String| deps.report("wallet.usage", "wallet.usage (follower)", &message))
}

fn text(fail: Fail) -> String {
    Error::from(fail).to_string()
}

impl Parts {
    fn schedules_jobs(&self, platform: &Platform) -> bool {
        if self.deps.harnessed() {
            return true;
        }
        installed_config(&platform.seams).is_none_or(|config| !matches!(config.role, Role::Api))
    }

    async fn step(&self, work: impl Future<Output = R<()>>) {
        if let Err(fail) = work.await {
            (self.on_error)(text(fail));
        }
    }

    async fn after_pass(&self, platform: &Platform, account_ids: Vec<String>) {
        let deps = &self.deps;
        self.step(self.recharge.check(&account_ids)).await;
        self.step(tools::low_balance::check(deps, Some(&account_ids), &self.on_error)).await;
        self.step(apply_reversals(deps, self.on_error.as_ref(), ReversalPass::Follower)).await;
        if self.schedules_jobs(platform) {
            self.step(platform_jobs::run(deps)).await;
        }
        {
            let mut swept = deps.swept.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if swept.is_some_and(|at| at.elapsed() < AUTO_SWEEP) {
                return;
            }
            *swept = Some(Instant::now());
        }
        self.step(self.recharge.sweep()).await;
        self.step(tools::low_balance::check(deps, None, &self.on_error)).await;
        tools::pending::sweep_pending(deps, &self.on_error).await;
        self.step(tools::entries::sweep_entries(deps, &self.on_error)).await;
    }

    #[cfg(feature = "harness")]
    async fn sweep(&self) -> R<()> {
        let deps = &self.deps;
        apply_reversals(deps, self.on_error.as_ref(), ReversalPass::Sweep).await?;
        self.recharge.sweep().await?;
        tools::low_balance::check(deps, None, &self.on_error).await?;
        tools::pending::sweep_pending(deps, &self.on_error).await;
        tools::entries::sweep_entries(deps, &self.on_error).await?;
        platform_jobs::run(deps).await?;
        expiry::run(deps).await
    }

    fn follower(self: &Arc<Self>, platform: &Platform) -> Arc<UsageFollower> {
        let deps = self.deps.clone();
        let service: ServiceOf = Arc::new(move || {
            let deps = deps.clone();
            Box::pin(async move { deps.service() })
        });
        let parts = self.clone();
        let at = platform.clone();
        let after: AfterPass = Arc::new(move |account_ids, prices| {
            let parts = parts.clone();
            let at = at.clone();
            Box::pin(async move {
                parts.deps.set_guide(prices);
                parts.after_pass(&at, account_ids).await;
            })
        });
        UsageFollower::new(platform.database.clone(), service, Some(after), self.on_error.clone())
    }

    fn usage(&self) -> Result<Arc<UsageFollower>, Error> {
        self.deps.follower.get().cloned().ok_or_else(|| Error::other("The wallet is not ready yet."))
    }

    async fn ready(&self, platform: &Platform) -> Result<(), Error> {
        let deps = &self.deps;
        let listed = || {
            let environment = installed_config(&platform.seams).map_or_else(|| "local".to_owned(), |config| config.environment.clone());
            price_list::price_list(&platform.env, &environment)
        };
        #[cfg(feature = "harness")]
        if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
            let setup = harness::setup(bridge).await?;
            let supplier = platform.env.get("TWILIO_ACCOUNT_SID").map(|_| listed()).transpose()?.map(|(_, supplier)| supplier);
            deps.set_harnessed(setup.parts);
            deps.set_limits(setup.limits);
            deps.set_book(setup.book, supplier);
        }
        if !deps.harnessed() {
            let (book, supplier) = listed()?;
            deps.set_book(book, Some(supplier));
        }
        let w = deps.service()?;
        match deps.book() {
            Some(book) => w.publish_prices(book.version, book.valid_from, &book.items).await?,
            None => w.reload_prices().await?,
        }
        deps.set_guide(w.prices.now());
        Ok(())
    }
}

pub fn module() -> Module {
    let deps = Deps::new();
    let on_error = on_error(&deps);
    let parts = Arc::new(Parts { deps: deps.clone(), recharge: AutoRecharger::new(deps.clone(), on_error.clone()), on_error });
    let mut all = tools::balance::balance_tools(&deps);
    all.push(madops_base::cloud::batch("cloud.wallet.read", vec![madops_base::cloud::LIST, madops_base::cloud::GET],
        "SELECT id, balance::text, spent::text FROM public.cloud_wallet($1)".into(),
        vec![("balance", madops_base::z::string()), ("spent", madops_base::z::string())], false));
    all.extend(tools::topups::top_up_tools(&deps));
    all.extend(tools::usage::usage_tools(&deps));
    all.extend(tools::settings::settings_tools(&deps));
    all.extend(tools::events::event_tools(&deps));
    all.extend(tools::rebilling::rebilling_tools(&deps));
    all.extend(tools::rates::rate_tools(&deps));
    let provided = parts.clone();
    let starting = parts.clone();
    let following = parts.clone();
    let expiring = parts.clone();
    let module = Module::new("wallet")
        .tools(all)
        .provide(move |platform| {
            let deps = &provided.deps;
            deps.set(platform);
            tools::usage::register_reversal_hooks(deps);
            platform.seams.put::<dyn Reservations>(Arc::new(seam::WalletReservations::new(deps.clone())));
            put_usage_pricing(&platform.seams, Arc::new(seam::WalletPricing::new(deps.clone())));
            let _ = deps.follower.set(provided.follower(platform));
        })
        .keyed::<dyn RecordUndoTarget>(CAP_KIND, Arc::new(CapUndo))
        .keyed::<dyn RecordUndoTarget>(ALERT_KIND, Arc::new(AlertUndo))
        .keyed::<dyn RecordUndoTarget>(AUTO_RECHARGE_KIND, Arc::new(AutoRechargeUndo))
        .keyed::<dyn RecordUndoTarget>(tools::rebilling::REBILLING_KIND, Arc::new(tools::rebilling::RebillingUndo(deps.clone())))
        .at_start("wallet.ready", move |platform| {
            let parts = starting.clone();
            async move { parts.ready(&platform).await }
        })
        .worker("wallet.expiry", EXPIRY_POLL_MS, move |_platform| {
            let parts = expiring.clone();
            async move {
                if !parts.deps.harnessed() {
                    parts.step(expiry::run(&parts.deps)).await;
                }
                Ok(())
            }
        })
        .every_role("wallet.usage", USAGE_POLL_MS, move |_platform| {
            let parts = following.clone();
            async move {
                if let Err(fail) = parts.usage()?.run_once().await {
                    (parts.on_error)(text(fail));
                }
                Ok(())
            }
        });
    #[cfg(feature = "harness")]
    let module = harness_hooks(module, parts);
    module
}

#[cfg(feature = "harness")]
fn harness_hooks(module: Module, parts: Arc<Parts>) -> Module {
    let settling = parts.clone();
    let advancing = parts.clone();
    module
        .harness("settle", move |_platform, _input| {
            let parts = settling.clone();
            async move {
                if !parts.deps.poll_only() {
                    parts.usage()?.run_once().await?;
                }
                Ok(serde_json::json!({}))
            }
        })
        .harness("advance", move |_platform, input| {
            let parts = advancing.clone();
            async move {
                let held = input["holding"].as_array().is_some_and(|names| names.iter().any(|n| n == "wallet"));
                if !held {
                    parts.sweep().await?;
                }
                Ok(serde_json::json!({}))
            }
        })
        .harness("sweep", move |_platform, _input| {
            let parts = parts.clone();
            async move {
                parts.sweep().await?;
                Ok(serde_json::json!({}))
            }
        })
}
