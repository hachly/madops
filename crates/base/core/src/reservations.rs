// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::tenant::TenantContext;
use crate::tool::GuidePrice;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Reserved {
    Reserved { id: String },
    Refused { reason: String, #[serde(default, skip_serializing_if = "Option::is_none")] message: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Money {
    pub amount_micros: i64,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeldItem {
    pub item: String,
    pub units: f64,
}

#[derive(Clone, Debug)]
pub struct ReserveAsk<'a> {
    pub tenant: &'a TenantContext,
    pub sub_account_id: Option<&'a str>,
    pub key: &'a str,
    pub item: &'a str,
    pub units: f64,
    pub hold_days: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct HoldRef<'a> {
    pub tenant: &'a TenantContext,
    pub sub_account_id: Option<&'a str>,
    pub key: &'a str,
    pub id: &'a str,
    pub item: &'a str,
}

pub trait ReservationRoutes: Send + Sync {
    fn route(&self, service: &str, to: &str, from: Option<&str>) -> Option<String>;
    fn imports(&self, prefix: &str) -> bool;
    fn imported(&self, _scope: &str) -> Option<bool> {
        None
    }
    fn leg_apart(&self, _item: &str, _at: &str) -> Option<bool> {
        None
    }
}

#[async_trait]
pub trait Reservations: Send + Sync {
    fn guide_price(&self) -> Option<GuidePrice> {
        None
    }
    async fn guide_for(&self, _account_id: &str) -> Option<Result<GuidePrice, Error>> {
        None
    }
    async fn reserve(&self, ask: ReserveAsk<'_>) -> Result<Reserved, Error>;
    async fn release(&self, hold: HoldRef<'_>) -> Result<(), Error>;
    async fn attempted(&self, tenant: &TenantContext, sub_account_id: Option<&str>, key: &str, id: &str) -> Result<(), Error>;
    async fn is_open(&self, tenant: &TenantContext, sub_account_id: Option<&str>, id: &str) -> Result<bool, Error>;
    async fn held(&self, _tenant: &TenantContext, _sub_account_id: Option<&str>, _id: &str) -> Option<Result<Option<HeldItem>, Error>> {
        None
    }
    async fn estimate(&self, _tenant: &TenantContext, _sub_account_id: Option<&str>, _item: &str, _units: f64) -> Option<Result<Option<Money>, Error>> {
        None
    }
    async fn cost(&self, _tenant: &TenantContext, _sub_account_id: Option<&str>, _item: &str, _quantity: f64, _quantity_out: f64) -> Option<Result<Option<Money>, Error>> {
        None
    }
    async fn shown(&self, _tenant: &TenantContext, _sub_account_id: &str, _asks: &[HeldItem]) -> Option<Result<Option<Vec<Option<Money>>>, Error>> {
        None
    }
    fn routes(&self) -> Option<&dyn ReservationRoutes> {
        None
    }
}
