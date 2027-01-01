// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use async_trait::async_trait;
use madops_base_core::clock::SharedClock;
use madops_base_core::db::Database;
use madops_base_core::error::Error;
use madops_base_core::params;
use madops_base_core::seams::Seams;

use crate::{Answer, Incoming};

pub const WEB_HOST_MS: i64 = 30_000;
pub const NOT_WEB_HOST_MS: i64 = 3_000;

#[async_trait]
pub trait BrandHostsSeam: Send + Sync {
    async fn pending(&self, host: &str) -> Result<bool, Error>;
    async fn wake(&self) -> Result<(), Error>;
}

#[async_trait]
pub trait PageHosts: Send + Sync {
    async fn app_host(&self, host: &str) -> Result<Option<String>, Error>;
}

#[async_trait]
pub trait LiveHosts: Send + Sync {
    async fn live(&self, name: &str) -> Result<bool, Error>;
}

#[async_trait]
pub trait FrontFirst: Send + Sync {
    async fn answer(&self, request: &Incoming, host: &str) -> Option<Answer>;
}

pub async fn brand_host_live(database: &Database, name: &str) -> Result<bool, Error> {
    let db = Database::borrow(&database.migrator).await?;
    let row = db.query_opt("SELECT EXISTS (SELECT 1 FROM identity.hosts WHERE removed_at IS NULL AND split_part(host, ':', 1) = $1) AS live", params![name]).await?;
    Ok(row.and_then(|r| r.bool("live")) == Some(true))
}

pub struct Hosts {
    database: Database,
    clock: SharedClock,
    seams: Seams,
    install: BTreeSet<String>,
    web: Mutex<HashMap<String, (i64, bool)>>,
    pages: Mutex<HashMap<String, (i64, Option<String>)>>,
    products: Mutex<HashMap<String, (i64, Option<String>)>>,
}

impl Hosts {
    pub fn new(database: Database, clock: SharedClock, seams: Seams, app_hosts: &[String]) -> Self {
        Self { database, clock, seams, install: app_hosts.iter().map(|h| h.to_lowercase()).collect(), web: Mutex::new(HashMap::new()), pages: Mutex::new(HashMap::new()), products: Mutex::new(HashMap::new()) }
    }

    pub async fn web_host(&self, host: &str) -> Result<bool, Error> {
        let named = host.to_lowercase();
        let name = named.split(':').next().unwrap_or(&named).to_owned();
        if self.install.contains(&named) || self.install.contains(&name) {
            return Ok(true);
        }
        let now = self.clock.now();
        if let Some((at, yes)) = self.web.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&named).copied() {
            if now - at < if yes { WEB_HOST_MS } else { NOT_WEB_HOST_MS } {
                return Ok(yes);
            }
        }
        let yes = brand_host_live(&self.database, &name).await?;
        let mut web = self.web.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if web.len() > 10_000 {
            web.clear();
        }
        web.insert(named, (self.clock.now(), yes));
        Ok(yes)
    }

    pub async fn pending_host(&self, host: &str) -> Result<bool, Error> {
        let lower = host.to_lowercase();
        let name = lower.split(':').next().unwrap_or(host);
        match self.seams.find::<dyn BrandHostsSeam>() {
            Some(brands) => brands.pending(name).await,
            None => Ok(false),
        }
    }

    async fn link_domain_pages(&self, name: &str) -> Result<Option<String>, Error> {
        match self.seams.find::<dyn PageHosts>() {
            Some(pages) => pages.app_host(name).await,
            None => Ok(None),
        }
    }

    pub async fn page_host(&self, host: &str) -> Result<Option<String>, Error> {
        let name = host.to_lowercase();
        let now = self.clock.now();
        if let Some((at, to)) = self.pages.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&name).cloned() {
            if now - at < if to.is_none() { NOT_WEB_HOST_MS } else { WEB_HOST_MS } {
                return Ok(to);
            }
        }
        let to = self.link_domain_pages(&name).await?;
        let mut pages = self.pages.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if pages.len() > 10_000 {
            pages.clear();
        }
        pages.insert(name, (self.clock.now(), to.clone()));
        Ok(to)
    }

    pub async fn product(&self, host: &str) -> Result<Option<String>, Error> {
        let name = host.to_lowercase();
        let now = self.clock.now();
        if let Some((at, product)) = self.products.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&name).cloned() {
            if now - at < WEB_HOST_MS {
                return Ok(product);
            }
        }
        let db = Database::borrow(&self.database.migrator).await?;
        let row = db
            .query_opt(
                "SELECT b.name FROM identity.hosts h JOIN public.brands b ON b.account_id = h.account_id AND b.id = h.brand_id
                  WHERE h.removed_at IS NULL AND split_part(h.host, ':', 1) = $1 LIMIT 1",
                params![name.as_str()],
            )
            .await?;
        let product = row.and_then(|r| r.str("name"));
        self.products.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(name, (self.clock.now(), product.clone()));
        Ok(product)
    }

    pub async fn live_host(&self, name: &str) -> Result<bool, Error> {
        if brand_host_live(&self.database, name).await? {
            return Ok(true);
        }
        for live in self.seams.all::<dyn LiveHosts>() {
            if live.live(name).await? {
                return Ok(true);
            }
        }
        Ok(self.link_domain_pages(name).await?.is_some())
    }
}
