// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::db::Database;
use madops_base::error::Error;
use madops_base::kit::{ProviderConnection, find_provider_connection};
use madops_base::record::attachments::FilePut;
use madops_base::reservations::Reservations;
use madops_base::seams::declared::conversations::{ChannelProvider, channel_provider_for, number_secret_of, number_urls};
use madops_base::seams::search::{SearchIndex, search_index_of};
use madops_base::tool::GuidePrice;

pub struct Deps {
    pub platform: Platform,
    #[cfg(feature = "harness")]
    harness_parts: std::sync::OnceLock<Option<crate::harness::HarnessParts>>,
}

static INGRESS: std::sync::RwLock<Option<Arc<Deps>>> = std::sync::RwLock::new(None);

pub fn keep_for_ingress(deps: Arc<Deps>) {
    if let Ok(mut kept) = INGRESS.write() {
        *kept = Some(deps);
    }
}

pub fn ingress_deps() -> Option<Arc<Deps>> {
    INGRESS.read().ok().and_then(|kept| kept.clone())
}

pub fn deps_of(ctx: &Ctx) -> Result<Arc<Deps>, Error> {
    ctx.services.seams().get::<Deps>()
}

impl Deps {
    pub fn new(platform: Platform) -> Self {
        Self {
            platform,
            #[cfg(feature = "harness")]
            harness_parts: std::sync::OnceLock::new(),
        }
    }

    #[cfg(feature = "harness")]
    pub fn harness(&self) -> Option<&crate::harness::HarnessParts> {
        self.harness_parts
            .get_or_init(|| {
                madops_base::harness::bridge(&self.platform.seams)
                    .map(crate::harness::HarnessParts::new)
            })
            .as_ref()
    }

    #[cfg(feature = "harness")]
    fn relayed_channels(&self) -> bool {
        madops_base::seams::declared::platform::relay_in_settings(&self.platform.seams, madops_base::seams::declared::platform::RelayProvider::Networks)
    }

    #[cfg(feature = "harness")]
    fn fake_numbers(&self) -> Option<&crate::harness::HarnessParts> {
        use madops_base::seams::declared::{phone::own_carrier, platform::{RelayProvider, relay_in_settings}};
        let seams = &self.platform.seams;
        self.harness().filter(|_| own_carrier(seams).is_none() && !relay_in_settings(seams, RelayProvider::Phone))
    }

    pub fn now(&self) -> i64 {
        self.platform.now()
    }

    pub async fn providers(&self) -> Result<BTreeMap<String, Arc<dyn ChannelProvider>>, Error> {
        #[cfg(feature = "harness")]
        if let Some(harness) = self.harness() {
            let stand_ins = harness.providers().await?;
            return Ok(if self.relayed_channels() { crate::relay_channels::with_relay_channels(&self.platform, stand_ins) } else { stand_ins });
        }
        Ok(crate::providers::composed(&self.platform))
    }

    pub async fn provider_for(
        &self,
        channel: &str,
        sub_account_id: &str,
    ) -> Result<Option<Arc<dyn ChannelProvider>>, Error> {
        Ok(channel_provider_for(
            &self.providers().await?,
            channel,
            sub_account_id,
        ))
    }

    pub async fn can(&self, channel: &str, method: &str) -> Result<bool, Error> {
        #[cfg(feature = "harness")]
        if let Some(harness) = self.harness()
            && !(self.relayed_channels() && crate::relay_channels::RELAY_CHANNELS.contains(&channel))
        {
            return harness.has(channel, method).await;
        }
        let _ = (channel, method);
        Ok(true)
    }

    pub async fn provider(&self, channel: &str) -> Result<Option<Arc<dyn ChannelProvider>>, Error> {
        Ok(self.providers().await?.get(channel).cloned())
    }

    pub fn guide_price(&self) -> Option<GuidePrice> {
        self.platform
            .seams
            .find::<dyn Reservations>()
            .and_then(|r| r.guide_price())
    }

    pub fn files(&self) -> Result<Arc<dyn FilePut>, Error> {
        self.platform.seams.find::<dyn FilePut>().ok_or_else(|| {
            Error::other("No file store is registered: the records crate provides it")
        })
    }

    pub fn search(&self) -> Option<Arc<dyn SearchIndex>> {
        search_index_of(&self.platform.seams)
    }

    pub async fn number_secret(&self, number: &str) -> Result<Option<String>, Error> {
        #[cfg(feature = "harness")]
        if let Some(harness) = self.fake_numbers() {
            return harness.number_secret(number).await;
        }
        Ok(number_secret_of(&self.platform.seams, number))
    }

    pub fn has_numbers(&self) -> bool {
        #[cfg(feature = "harness")]
        if self.fake_numbers().is_some() {
            return true;
        }
        self.platform
            .seams
            .find::<dyn madops_base::seams::declared::conversations::NumberSecrets>()
            .is_some()
    }

    pub async fn number_urls(&self, path: &str) -> Result<Vec<String>, Error> {
        #[cfg(feature = "harness")]
        if let Some(harness) = self.fake_numbers() {
            return harness.number_urls(&self.platform, path).await;
        }
        number_urls(&self.platform.seams, path).await
    }

    pub async fn find_connection(
        &self,
        provider: &str,
        reference: &str,
    ) -> Result<Option<ProviderConnection>, Error> {
        let db = Database::borrow(&self.platform.database.app).await?;
        find_provider_connection(&db, provider, reference).await
    }
}
