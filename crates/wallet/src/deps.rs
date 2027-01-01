// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex, OnceLock};

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::seams::declared::billing::{PlanMarginsRead, PlanStandingRead, plan_margins, plan_standing};
use madops_base::seams::declared::platform::relay_link;
use madops_base::seams::declared::wallet::{
    ClientCards, OWN_MACHINE, PlatformEvents, PlatformPayments, ProviderBilling, SupplierRates, bought_from_us, client_cards, platform_events, platform_payments, platform_payments_not_set_up, provider_billing,
    relayed_through, supplier_rates,
};
use madops_base::seams::payment_providers::pays_own;
use madops_base::seams::twilio::{Exchange, find_exchange};

use crate::db::{Fail, Pool, R};
use crate::follower::UsageFollower;
use crate::money::M;
use crate::price_list::Book;
use crate::prices::{BoughtFromUs, PriceBook, Prices};
use crate::supplier::SupplierPricing;
use crate::wallet::{Wallet, default_config};
use crate::db::lock;

#[derive(Clone, Copy, Debug)]
pub struct WalletLimits {
    pub top_up_daily: M,
    pub client_top_up_daily: M,
    pub top_up_tax_bps: i64,
}

pub const DEFAULT_LIMITS: WalletLimits = WalletLimits { top_up_daily: 1_000_000_000, client_top_up_daily: 5_000_000_000, top_up_tax_bps: 0 };

#[derive(Default)]
pub struct Harnessed {
    #[cfg(feature = "harness")]
    pub dispatch: bool,
    pub platform_payments: Option<Arc<dyn PlatformPayments>>,
    pub platform_events: Option<PlatformEvents>,
}

pub struct Deps {
    platform: OnceLock<Platform>,
    limits: Mutex<WalletLimits>,
    book: Mutex<Option<Book>>,
    supplier: Mutex<Option<SupplierPricing>>,
    harnessed: OnceLock<Harnessed>,
    pub follower: OnceLock<Arc<UsageFollower>>,
    guide: Mutex<Option<PriceBook>>,
    pub jobs: crate::platform_jobs::JobsState,
    pub expired_on: tokio::sync::Mutex<Option<i64>>,
    pub swept: Mutex<Option<std::time::Instant>>,
}

impl Deps {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            platform: OnceLock::new(),
            limits: Mutex::new(DEFAULT_LIMITS),
            book: Mutex::new(None),
            supplier: Mutex::new(None),
            harnessed: OnceLock::new(),
            follower: OnceLock::new(),
            guide: Mutex::new(None),
            jobs: crate::platform_jobs::JobsState::default(),
            expired_on: tokio::sync::Mutex::default(),
            swept: Mutex::new(None),
        })
    }

    pub fn set(&self, platform: &Platform) {
        let _ = self.platform.set(platform.clone());
    }

    pub fn platform(&self) -> Result<&Platform, Error> {
        self.platform.get().ok_or_else(|| Error::other("The wallet is not ready yet."))
    }

    pub fn now(&self) -> i64 {
        self.platform.get().map_or(0, Platform::now)
    }

    #[cfg(feature = "harness")]
    pub fn set_limits(&self, limits: WalletLimits) {
        *lock(&self.limits) = limits;
    }

    pub fn limits(&self) -> WalletLimits {
        *lock(&self.limits)
    }

    pub fn set_book(&self, book: Book, supplier: Option<SupplierPricing>) {
        *lock(&self.book) = Some(book);
        *lock(&self.supplier) = supplier;
    }

    pub fn book(&self) -> Option<Book> {
        lock(&self.book).clone()
    }

    #[cfg(feature = "harness")]
    pub fn set_harnessed(&self, parts: Harnessed) {
        let _ = self.harnessed.set(parts);
    }

    pub fn harnessed(&self) -> bool {
        self.harnessed.get().is_some()
    }

    #[cfg(feature = "harness")]
    pub fn poll_only(&self) -> bool {
        self.harnessed.get().is_some_and(|parts| !parts.dispatch)
    }

    pub fn guide(&self) -> Option<PriceBook> {
        lock(&self.guide).clone()
    }

    pub fn set_guide(&self, book: PriceBook) {
        *lock(&self.guide) = Some(book);
    }

    pub fn bought_from_us(&self) -> BoughtFromUs {
        if self.harnessed() {
            return Arc::new(|_| true);
        }
        let Some(platform) = self.platform.get() else { return Arc::new(|_| true) };
        if !platform.settings().is_ok_and(|s| s.self_hosted) {
            return Arc::new(|_| true);
        }
        let seams = platform.seams.clone();
        Arc::new(move |provider| match relay_link(&seams) {
            Some(link) => bought_from_us(link.as_ref(), provider),
            None => !OWN_MACHINE.contains(&provider) && relayed_through(provider).is_none(),
        })
    }

    pub fn exchange(&self) -> Option<Arc<dyn Exchange>> {
        if self.harnessed() {
            return None;
        }
        self.platform.get().and_then(|p| find_exchange(&p.seams))
    }

    pub fn margins(&self) -> Option<Arc<dyn PlanMarginsRead>> {
        if self.harnessed() {
            return None;
        }
        self.platform.get().and_then(|p| plan_margins(&p.seams))
    }

    pub fn plan_standing(&self) -> Option<Arc<dyn PlanStandingRead>> {
        let platform = self.platform.get()?;
        if platform.settings().is_ok_and(|s| s.self_hosted || s.billing_off) {
            return None;
        }
        plan_standing(&platform.seams)
    }

    pub fn service(&self) -> R<Arc<Wallet>> {
        let platform = self.platform()?.clone();
        let clock_of = platform.clone();
        let mut cfg = default_config(Arc::new(move || clock_of.now()));
        cfg.bought_from_us = self.bought_from_us();
        cfg.exchange = self.exchange();
        cfg.margins = self.margins();
        let prices = Arc::new(Prices::new(cfg.bought_from_us.clone()));
        Ok(Wallet::new(Pool::system(platform.database.clone()), Arc::new(cfg), prices))
    }

    fn payments_set_up(&self) -> Option<&Platform> {
        let platform = self.platform.get()?;
        if platform.settings().is_ok_and(|s| s.billing_off) || !pays_own(&platform.seams) {
            return None;
        }
        Some(platform)
    }

    pub fn platform_payments(&self) -> Arc<dyn PlatformPayments> {
        if let Some(parts) = self.harnessed.get() {
            return parts.platform_payments.clone().unwrap_or_else(platform_payments_not_set_up);
        }
        self.payments_set_up().map_or_else(platform_payments_not_set_up, |platform| platform_payments(&platform.seams))
    }

    pub fn client_cards(&self) -> Option<Arc<dyn ClientCards>> {
        self.platform.get().and_then(|p| client_cards(&p.seams))
    }

    pub fn platform_events(&self) -> Option<PlatformEvents> {
        if let Some(parts) = self.harnessed.get() {
            return parts.platform_events.clone();
        }
        self.platform.get().and_then(|p| platform_events(&p.seams))
    }

    pub fn provider_billing(&self) -> Option<Arc<dyn ProviderBilling>> {
        self.platform.get().and_then(|p| provider_billing(&p.seams))
    }

    pub fn supplier(&self) -> R<Option<(Vec<Arc<dyn SupplierRates>>, SupplierPricing)>> {
        let Some(pricing) = *lock(&self.supplier) else { return Ok(None) };
        let platform = self.platform()?;
        let rates = supplier_rates(&platform.seams, platform.settings()?.self_hosted).map_err(Fail::from)?;
        Ok(Some((rates, pricing)))
    }

    pub fn report(&self, source: &str, harness_source: &str, message: &str) {
        madops_base::front::log::report_error(source, message);
        #[cfg(feature = "harness")]
        madops_base::front::harness::unexpected(message, harness_source);
        #[cfg(not(feature = "harness"))]
        let _ = harness_source;
    }
}
