// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::json::parse_instant_ms;
use madops_base::reservations::{HeldItem, HoldRef, Money, ReservationRoutes, Reservations, ReserveAsk, Reserved};
use madops_base::seams::declared::wallet::{Amount, BigInt, ClientUnitsAsk, RebillAsk, UnitsAsk, UsageAsk, UsageCost, UsagePricing};
use madops_base::shared::wallet_refusal::wallet_refused;
use madops_base::tenant::TenantContext;
use madops_base::tool::GuidePrice;

use crate::db::R;
use crate::deps::Deps;
use crate::follower::{ensure_wallet, shown_prices};
use crate::money::M;
use crate::prices::token_items;
use crate::slice::{ReserveRequest, ReserveResult, UsageReport};
use crate::tools::settings::cap_passed;
use crate::wallet::{Wallet, default_config, refusal_message};

const USD: &str = "USD";
const INBOUND_ITEMS: [&str; 2] = ["voice.in", "voice.tollfree.in"];
const HOLDS_AGAIN: i64 = 8;

fn inbound(item: &str) -> bool {
    item == "voice.in" || item.starts_with("voice.in.") || INBOUND_ITEMS.contains(&item)
}

fn big(units: f64) -> Result<M, Error> {
    if !units.is_finite() || units.fract() != 0.0 {
        return Err(Error::other(format!("The number {units} cannot be converted to a BigInt because it is not an integer")));
    }
    Ok(units as M)
}

fn holder(tenant: &TenantContext, sub_account_id: Option<&str>) -> String {
    sub_account_id.unwrap_or(&tenant.account_id).to_owned()
}

fn refused(reason: &str) -> Reserved {
    Reserved::Refused { reason: reason.to_owned(), message: Some(refusal_message(reason)) }
}

fn usd(amount: M) -> Money {
    Money { amount_micros: amount as i64, currency: USD.to_owned() }
}

pub struct WalletReservations {
    deps: Arc<Deps>,
}

impl WalletReservations {
    pub fn new(deps: Arc<Deps>) -> Self {
        Self { deps }
    }

    async fn prepared(&self, tenant: &TenantContext, named: Option<&str>) -> R<(Arc<Wallet>, String)> {
        let w = self.deps.service()?;
        let sub = holder(tenant, named);
        ensure_wallet(&w, &tenant.account_id, &sub).await?;
        w.reload_prices().await?;
        Ok((w, sub))
    }

    async fn reserve_in(&self, ask: &ReserveAsk<'_>) -> Result<Reserved, Error> {
        let deps = &self.deps;
        let account_id = ask.tenant.account_id.as_str();
        let named = ask.sub_account_id;
        let (w, sub) = self.prepared(ask.tenant, named).await?;
        let book = w.prices.now();
        let priced: R<()> = (|| {
            let version = book.version_at(deps.now())?;
            let items = match token_items(ask.item) {
                Some((a, b)) => vec![a.to_owned(), b.to_owned()],
                None => vec![ask.item.to_owned()],
            };
            for item in items {
                book.ours(&item, 1, version, None)?;
            }
            Ok(())
        })();
        if priced.is_err() {
            return Ok(Reserved::Refused { reason: "unpriced".to_owned(), message: Some(wallet_refused("unpriced", None)) });
        }
        if !w.holdable(ask.item, w.now()) {
            return Ok(refused("unpriced"));
        }
        let units = big(ask.units)?;
        let capped = named.is_some() && !inbound(ask.item);
        if capped {
            let adding = w.estimate(&sub, ask.item, units).await?;
            if let Some(over) = cap_passed(deps, account_id, &sub, adding).await? {
                return Ok(refused(over));
            }
        }
        let hold = |op_id: String| {
            let w = w.clone();
            let req = ReserveRequest {
                sub_account_id: sub.clone(),
                op_id,
                item: ask.item.to_owned(),
                units,
                use_floor: inbound(ask.item),
                hold_days: ask.hold_days.map(|d| d as f64),
                account_id: Some(account_id.to_owned()),
            };
            async move { w.reserve(req).await }
        };
        let mut op_id = ask.key.to_owned();
        let mut r = hold(op_id.clone()).await?;
        let mut again = 1;
        loop {
            let ReserveResult::Held { replay: true, reservation_id, .. } = &r else { break };
            if w.reservation_open(&sub, reservation_id).await?.is_some_and(|held| held.1) {
                break;
            }
            if again > HOLDS_AGAIN {
                return Err(Error::other(format!("the Wallet found {again} closed holds under {}", ask.key)));
            }
            op_id = format!("{}:after:{reservation_id}", ask.key);
            r = hold(op_id.clone()).await?;
            again += 1;
        }
        let id = match r {
            ReserveResult::Refused { reason, .. } => return Ok(refused(reason)),
            ReserveResult::Held { reservation_id, .. } => reservation_id,
        };
        if capped && let Some(passed) = cap_passed(deps, account_id, &sub, 0).await? {
            self.release(HoldRef { tenant: ask.tenant, sub_account_id: Some(&sub), key: &op_id, id: &id, item: ask.item }).await?;
            return Ok(refused(passed));
        }
        Ok(Reserved::Reserved { id })
    }
}

#[async_trait]
impl Reservations for WalletReservations {
    fn guide_price(&self) -> Option<GuidePrice> {
        let deps = self.deps.clone();
        Some(Arc::new(move |item: &str, units: f64| {
            let book = deps.guide().ok_or_else(|| "the price book is not read yet".to_owned())?;
            let units = big(units).map_err(|e| e.to_string())?;
            let version = book.version_at(deps.now()).map_err(|e| e.message())?;
            book.ours(item, units, version, None).map(|p| p as i64).map_err(|e| e.message())
        }))
    }

    async fn guide_for(&self, account_id: &str) -> Option<Result<GuidePrice, Error>> {
        let deps = self.deps.clone();
        Some(
            async {
                let margins = deps.service()?.margins_for(account_id).await?;
                let prices = deps.guide();
                let caps = default_config(Arc::new(|| 0)).ai;
                let account = account_id.to_owned();
                let clock = deps.clone();
                let guide: GuidePrice = Arc::new(move |item: &str, units: f64| {
                    let prices = prices.as_ref().ok_or_else(|| "the price book is not read yet".to_owned())?;
                    let at = clock.now();
                    let units = big(units).map_err(|e| e.to_string())?;
                    let version = prices.version_at(at).map_err(|e| e.message())?;
                    let item = if item == madops_base::pricing::NEON_ITEM && !prices.prices("ai.neon.in", version) { "ai" } else { item };
                    prices.estimate(&account, item, units, version, at, None, margins, caps).map(|e| e.0 as i64).map_err(|e| e.message())
                });
                Ok::<GuidePrice, crate::db::Fail>(guide)
            }
            .await
            .map_err(Error::from),
        )
    }

    async fn reserve(&self, ask: ReserveAsk<'_>) -> Result<Reserved, Error> {
        self.reserve_in(&ask).await
    }

    async fn release(&self, hold: HoldRef<'_>) -> Result<(), Error> {
        let w = self.deps.service()?;
        let sub = holder(hold.tenant, hold.sub_account_id);
        w.reload_prices().await?;
        let at = w.now();
        let book = w.prices.now();
        let priced = token_items(hold.item).map_or(hold.item, |(a, _)| a);
        let provider = book.provider(priced, book.version_at(at)?)?;
        w.settle(UsageReport {
            sub_account_id: sub,
            op_id: format!("{}:released", hold.key),
            provider,
            provider_ref: None,
            reservation_id: Some(hold.id.to_owned()),
            direction: Some("outbound".to_owned()),
            item: hold.item.to_owned(),
            quantity: 0,
            happened_at: Some(at),
            ..UsageReport::default()
        })
        .await?;
        Ok(())
    }

    async fn attempted(&self, tenant: &TenantContext, sub_account_id: Option<&str>, key: &str, id: &str) -> Result<(), Error> {
        let w = self.deps.service()?;
        let sub = holder(tenant, sub_account_id);
        if w.mark_attempted(&sub, key).await? {
            return Ok(());
        }
        if let Some((op_id, ..)) = w.reservation_open(&sub, id).await?
            && op_id != key
        {
            w.mark_attempted(&sub, &op_id).await?;
        }
        Ok(())
    }

    async fn is_open(&self, tenant: &TenantContext, sub_account_id: Option<&str>, id: &str) -> Result<bool, Error> {
        Ok(self.deps.service()?.reservation_open(&holder(tenant, sub_account_id), id).await?.is_some_and(|held| held.1))
    }

    async fn held(&self, tenant: &TenantContext, sub_account_id: Option<&str>, id: &str) -> Option<Result<Option<HeldItem>, Error>> {
        let found = async { Ok::<_, crate::db::Fail>(self.deps.service()?.reservation_open(&holder(tenant, sub_account_id), id).await?) }.await;
        Some(match found {
            Ok(Some((_, true, item, units))) => Ok(Some(HeldItem { item, units })),
            Ok(_) => Ok(None),
            Err(fail) => Err(fail.into()),
        })
    }

    async fn estimate(&self, tenant: &TenantContext, sub_account_id: Option<&str>, item: &str, units: f64) -> Option<Result<Option<Money>, Error>> {
        let found = async {
            let (w, sub) = self.prepared(tenant, sub_account_id).await?;
            if !w.holdable(item, w.now()) {
                return Ok(None);
            }
            Ok::<_, crate::db::Fail>(Some(usd(w.estimate(&sub, item, big(units)?).await?)))
        }
        .await;
        Some(found.map_err(Error::from))
    }

    async fn cost(&self, tenant: &TenantContext, sub_account_id: Option<&str>, item: &str, quantity: f64, quantity_out: f64) -> Option<Result<Option<Money>, Error>> {
        if quantity == 0.0 && quantity_out == 0.0 {
            return Some(Ok(Some(usd(0))));
        }
        let found = async {
            let (w, sub) = self.prepared(tenant, sub_account_id).await?;
            let (ours, _) = w.usage_cost(&sub, item, big(quantity)?, big(quantity_out)?).await?;
            Ok::<_, crate::db::Fail>(Some(usd(ours)))
        }
        .await;
        Some(found.map_err(Error::from))
    }

    async fn shown(&self, tenant: &TenantContext, sub_account_id: &str, asks: &[HeldItem]) -> Option<Result<Option<Vec<Option<Money>>>, Error>> {
        let found = async {
            let w = self.deps.service()?;
            let asks: Vec<_> = asks
                .iter()
                .map(|a| {
                    if token_items(&a.item).is_some() {
                        let calls = a.units * w.cfg.ai.loops as f64;
                        (a.item.clone(), calls * w.cfg.ai.in_tokens as f64, Some(calls * w.cfg.ai.out_tokens as f64))
                    } else {
                        (a.item.clone(), a.units, None)
                    }
                })
                .collect();
            shown_prices(&w, &tenant.account_id, sub_account_id, &asks).await
        }
        .await;
        Some(
            found
                .map(|shown| shown.map(|prices| prices.into_iter().map(|p| p.map(|(amount, currency)| Money { amount_micros: amount as i64, currency })).collect()))
                .map_err(Error::from),
        )
    }

    fn routes(&self) -> Option<&dyn ReservationRoutes> {
        Some(self)
    }
}

impl ReservationRoutes for WalletReservations {
    fn route(&self, service: &str, to: &str, from: Option<&str>) -> Option<String> {
        self.deps.guide()?.route_item(service, to, from, self.deps.now())
    }

    fn imports(&self, prefix: &str) -> bool {
        self.deps.guide().is_some_and(|book| book.imports_any(prefix, self.deps.now()))
    }

    fn imported(&self, scope: &str) -> Option<bool> {
        Some(self.deps.guide().is_some_and(|book| book.imported_scope(scope, self.deps.now())))
    }

    fn leg_apart(&self, item: &str, at: &str) -> Option<bool> {
        let at = parse_instant_ms(at).unwrap_or(i64::MIN);
        Some(self.deps.guide().is_some_and(|book| book.leg_apart(item, at)))
    }
}

pub struct WalletPricing {
    deps: Arc<Deps>,
}

impl WalletPricing {
    pub fn new(deps: Arc<Deps>) -> Self {
        Self { deps }
    }

    async fn loaded(&self) -> R<Arc<Wallet>> {
        let w = self.deps.service()?;
        w.reload_prices().await?;
        Ok(w)
    }
}

fn numbers(prices: Vec<Option<M>>) -> Vec<Option<f64>> {
    prices.into_iter().map(|p| p.map(|p| p as f64)).collect()
}

#[async_trait]
impl UsagePricing for WalletPricing {
    async fn convert_micros(&self, micros: i64, from: &str, to: &str) -> Result<Option<i64>, Error> {
        if from == to || micros == 0 {
            return Ok(Some(micros));
        }
        let wallet = self.deps.service()?;
        let Some(source) = wallet.conversion_rate(from).await? else { return Ok(None) };
        let Some(target) = wallet.conversion_rate(to).await? else { return Ok(None) };
        let numerator = BigInt::from(micros) * source.d * target.n;
        let denominator = BigInt::from(source.n) * target.d;
        let converted = (numerator + &denominator - 1_i32) / denominator;
        Ok(Some(i64::try_from(converted).unwrap_or(i64::MAX)))
    }

    async fn cost(&self, ask: &UsageAsk) -> Result<UsageCost, Error> {
        let w = self.deps.service()?;
        let sub = ask.sub_account_id.clone().unwrap_or_else(|| ask.account_id.clone());
        ensure_wallet(&w, &ask.account_id, &sub).await?;
        w.reload_prices().await?;
        let (ours, theirs) = w.usage_cost(&sub, &ask.item, big(ask.quantity)?, big(ask.quantity_out.unwrap_or(0.0))?).await?;
        Ok(UsageCost {
            ours: Amount { amount_micros: ours as i64, currency: USD.to_owned() },
            theirs: theirs.map(|(amount, currency)| Amount { amount_micros: amount as i64, currency }),
        })
    }

    async fn rebilled(&self, account_id: &str, asks: &[RebillAsk]) -> Result<Vec<Option<f64>>, Error> {
        let w = self.loaded().await?;
        let asks: Vec<(String, f64, String)> = asks.iter().map(|a| (a.item.clone(), a.markup_bps, a.currency.clone())).collect();
        Ok(numbers(w.markup_prices(account_id, &asks).await?))
    }

    async fn ours(&self, account_id: &str, asks: &[UnitsAsk]) -> Result<Vec<Option<f64>>, Error> {
        let w = self.loaded().await?;
        let mut priced = Vec::new();
        for a in asks {
            priced.push((a.item.clone(), big(a.units)?));
        }
        Ok(numbers(w.our_prices(account_id, &priced).await?))
    }

    async fn client(&self, account_id: &str, sub_account_id: &str, asks: &[ClientUnitsAsk]) -> Result<Option<Vec<Option<Amount>>>, Error> {
        let w = self.deps.service()?;
        let asks: Vec<(String, f64, Option<f64>)> = asks.iter().map(|a| (a.item.clone(), a.units, a.units_out)).collect();
        let shown = shown_prices(&w, account_id, sub_account_id, &asks).await?;
        Ok(shown.map(|prices| prices.into_iter().map(|p| p.map(|(amount, currency)| Amount { amount_micros: amount as i64, currency })).collect()))
    }
}
