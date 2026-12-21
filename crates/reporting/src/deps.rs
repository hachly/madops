// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;
use std::sync::{Arc, OnceLock};

use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::attachments::FilePut;
use madops_base::seams::declared::brands::{SystemSender, brands};
use madops_base::seams::declared::reporting::{add_ordered_metrics, ordered_module_metrics};
use madops_base::shared::links::LinkHost;
use madops_base::tool::{Handler, handler};
use serde_json::Value;

use crate::facts::Facts;
use crate::registry::{Registry, built_in, create_registry};
use crate::rollups::Rollups;

#[derive(Clone)]
pub struct Links {
    pub key: Vec<u8>,
    pub origin: String,
    pub platform: Platform,
}

impl Links {
    pub fn host(&self) -> Option<Arc<dyn LinkHost>> {
        brands(&self.platform.seams).map(|b| b.link_host(true))
    }

    pub async fn sender(&self, account_id: &str, sub_account_id: Option<&str>) -> Result<Option<SystemSender>, Error> {
        match brands(&self.platform.seams) {
            Some(b) => b.sender(account_id, sub_account_id, None, false).await,
            None => Ok(None),
        }
    }
}

struct Registration {
    platform: Platform,
    built_in_at: usize,
}

pub struct Deps {
    registration: OnceLock<Registration>,
    registry: OnceLock<Arc<Registry>>,
    pub rollups: Arc<Rollups>,
    pub facts: Arc<Facts>,
}

impl Deps {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { registration: OnceLock::new(), registry: OnceLock::new(), rollups: Rollups::new(), facts: Facts::new() })
    }

    pub fn set(&self, platform: &Platform) {
        self.registration.get_or_init(|| {
            let built_in_at = ordered_module_metrics(&platform.seams).len();
            add_ordered_metrics(&platform.seams, built_in());
            Registration { platform: platform.clone(), built_in_at }
        });
        self.rollups.set(platform);
        self.facts.start(platform.now());
    }

    pub fn platform(&self) -> Result<&Platform, Error> {
        self.registration.get().map(|r| &r.platform).ok_or_else(|| Error::other("reporting is not ready"))
    }

    pub fn registry(&self) -> Arc<Registry> {
        self.registry
            .get_or_init(|| {
                let Some(registration) = self.registration.get() else { return Arc::new(create_registry(built_in())) };
                let mut groups = ordered_module_metrics(&registration.platform.seams);
                groups[..=registration.built_in_at].rotate_right(1);
                Arc::new(create_registry(groups.iter().flat_map(|group| group.0.iter().cloned())))
            })
            .clone()
    }

    pub fn links(&self) -> Option<Links> {
        let platform = self.platform().ok()?;
        let key = platform.key("report-links").ok()?;
        let origin = platform.settings().ok()?.link_origin.clone();
        Some(Links { key: key.to_vec(), origin, platform: platform.clone() })
    }

    pub fn files(&self) -> Result<Arc<dyn FilePut>, Error> {
        self.platform()?.seams.get::<dyn FilePut>()
    }
}

pub fn using<F, Fut>(deps: &Arc<Deps>, f: F) -> Handler
where
    F: Fn(Arc<Deps>, Value, Ctx) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, Error>> + Send + 'static,
{
    let deps = deps.clone();
    handler(move |input, ctx| f(deps.clone(), input, ctx))
}
