// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use futures::future::BoxFuture;
use madops_base_core::error::Error;
use madops_base_core::js::js_keys;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{Module, Platform};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ShippedKind {
    pub handlers: Vec<i64>,
    pub newest: i64,
}

pub type Shipped = BTreeMap<String, ShippedKind>;

pub trait StepContracts: Send + Sync {
    fn newest(&self, kind: &str) -> i64;
    fn handles(&self, kind: &str, contract: i64) -> bool;
}

#[derive(Default)]
pub struct Contracts(RwLock<Shipped>);

impl StepContracts for Contracts {
    fn newest(&self, kind: &str) -> i64 {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(kind).map_or(1, |s| s.newest)
    }

    fn handles(&self, kind: &str, contract: i64) -> bool {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(kind).map_or(contract == 1, |s| s.handlers.contains(&contract))
    }
}

impl Contracts {
    pub fn current(&self) -> Shipped {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn merged(&self, shipped: &Shipped) -> Result<Shipped, Error> {
        self.merge(shipped.iter().map(|(kind, contract)| Ok((kind, contract.clone()))))
    }

    pub fn merged_object(&self, shipped: &Map<String, Value>) -> Result<Shipped, Error> {
        self.merge(js_keys(shipped).into_iter().map(|kind| Ok((kind, serde_json::from_value(shipped[kind].clone())?))))
    }

    fn merge<'a>(&self, entries: impl Iterator<Item = Result<(&'a String, ShippedKind), Error>>) -> Result<Shipped, Error> {
        let mut next = self.current();
        for entry in entries {
            let (kind, contract) = entry?;
            if !contract.handlers.contains(&contract.newest) {
                return Err(Error::other(format!("the deploy ships {kind} step contract {} as the newest, but no handler for it", contract.newest)));
            }
            next.insert(kind.clone(), contract);
        }
        Ok(next)
    }

    pub fn replace(&self, shipped: Shipped) {
        *self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner) = shipped;
    }
}

pub fn step_contracts(seams: &Seams) -> Arc<dyn StepContracts> {
    seams.find::<dyn StepContracts>().unwrap_or_else(|| Arc::new(Contracts::default()))
}

struct DeployCheck(Arc<dyn Fn(Platform, Shipped) -> BoxFuture<'static, Result<(), Error>> + Send + Sync>);

impl Module {
    pub fn deploy_check<F, Fut>(self, run: F) -> Self
    where
        F: Fn(Platform, Shipped) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), Error>> + Send + 'static,
    {
        let check = Arc::new(DeployCheck(Arc::new(move |platform, shipped| Box::pin(run(platform, shipped)))));
        self.provide(move |platform| platform.seams.add(check.clone()))
    }
}

impl Platform {
    pub async fn check_deploy(&self, shipped: &Shipped) -> Result<(), Error> {
        for check in self.seams.all::<DeployCheck>() {
            (check.0)(self.clone(), shipped.clone()).await?;
        }
        Ok(())
    }
}
