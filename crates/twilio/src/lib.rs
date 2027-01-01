// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod billing;
mod carrier;
mod client;
mod fees;
mod front;
mod fx;
mod messages;
mod numbers;
mod own;
mod params;
mod paths;
mod pricing;
mod rates;
mod recordings;
mod reviews;
mod senders;
mod settings;
mod store;
mod tokens;
mod unheld;
mod usage;
mod voice;

use async_trait::async_trait;
use madops_base::db::Database;
use madops_base::error::Error;
use madops_base::front::erasing::{ERASE_EVERY_MS, Pass};
use madops_base::front::log::report_error;
use madops_base::kit::db::{ProviderConnection, find_provider_connection};
use madops_base::seams::declared::platform::{OwnProviderCheck, OwnProviderKind, OwnProviderVerdict, RelayProvider, add_own_provider_check, add_relay_own};
use madops_base::seams::declared::twilio::put_carrier_media;
use madops_base::{Module, Platform};
use settings::Settings;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use store::Store;
use tokio::sync::OnceCell;

struct Twilio {
    platform: Platform,
    settings: Settings,
    hook_base: String,
    store: Store,
    prices: pricing::Prices,
    reviews: reviews::Reviews,
    dialing: OnceCell<()>,
    parents: Mutex<HashMap<String, String>>,
    regions: Mutex<madops_base::indexmap::IndexMap<String, String>>,
}

impl Twilio {
    fn parents(&self) -> Vec<&str> {
        std::iter::once(self.settings.account_sid.as_str())
            .chain(self.settings.light.iter().map(|parent| parent.account_sid.as_str()))
            .collect()
    }

    fn remember(&self, account: &str) {
        self.parents.lock().unwrap().insert(account.to_owned(), account.to_owned());
    }

    async fn parent_of(&self, account: &str) -> Result<String, Error> {
        if self.parents().contains(&account) {
            return Ok(account.to_owned());
        }
        if let Some(known) = self.parents.lock().unwrap().get(account) {
            return Ok(known.clone());
        }
        let found = self.stored_parent(account).await?.unwrap_or_else(|| self.settings.account_sid.clone());
        self.parents.lock().unwrap().insert(account.to_owned(), found.clone());
        Ok(found)
    }

    async fn find_connection(&self, reference: &str) -> Result<Option<ProviderConnection>, Error> {
        let db = Database::borrow(&self.platform.database.app).await?;
        find_provider_connection(&db, "twilio", reference).await
    }
}

#[async_trait]
impl OwnProviderCheck for Twilio {
    fn claims(&self, kind: OwnProviderKind, provider: &str) -> bool {
        kind == OwnProviderKind::Phone && provider == "twilio"
    }
    async fn verify(&self, _provider: &str, keys: &BTreeMap<String, String>, _sub_account_id: Option<&str>) -> Result<OwnProviderVerdict, Error> {
        self.own_account(keys).await
    }
    async fn point_here(&self, keys: &BTreeMap<String, String>, numbers: &[String]) -> Result<(), Error> {
        self.point_own_numbers(keys, numbers).await
    }
}

fn provide(platform: &Platform) {
    let seams = &platform.seams;
    put_carrier_media(seams, Arc::new(Store::new(platform.database.clone())));
    if let Ok(Some(settings)) = settings::read(platform) {
        let Some(hook_base) = platform.settings().ok().map(|settings| settings.hook_base.trim_end_matches('/').to_owned()) else {
            return;
        };
        let twilio = Arc::new(Twilio {
            platform: platform.clone(),
            settings,
            hook_base,
            store: Store::new(platform.database.clone()),
            parents: Mutex::default(),
            dialing: OnceCell::new(),
            regions: Mutex::default(),
            reviews: reviews::Reviews::default(),
            prices: pricing::Prices::new(platform),
        });
        for channel in ["sms", "mms"] {
            madops_base::seams::engine::add_send_provider(seams, channel, twilio.clone());
        }
        madops_base::seams::declared::conversations::put_own_number_urls(seams, twilio.clone());
        add_relay_own(seams, RelayProvider::Phone);
        add_own_provider_check(seams, twilio.clone());
        madops_base::seams::declared::phone::put_own_carrier(seams, twilio.clone());
        seams.put(twilio);
    }
    billing::provide(platform, seams.find::<Twilio>());
}

const SWEEP_MS: u64 = 15 * 60_000;

async fn dialing(platform: Platform) -> Result<(), Error> {
    if let Some(twilio) = platform.seams.find::<Twilio>() {
        twilio
            .dialing
            .get_or_init(|| async {
                let mut wait = 15_000;
                while let Err(error) = twilio.inherit_dialing_all().await {
                    if wait > 15_000 {
                        report_error("twilio.dialing", &error.to_string());
                    }
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    wait = (wait * 2).min(10 * 60_000);
                }
            })
            .await;
    }
    Ok(())
}

async fn sweep(platform: Platform) {
    let Some(twilio) = platform.seams.find::<Twilio>() else { return };
    let (reviews, numbers) = tokio::join!(twilio.sweep_reviews(None), twilio.sweep_numbers());
    if let Err(error) = reviews {
        report_error("twilio.reviews", &error.to_string());
    }
    if let Err(error) = numbers {
        report_error("twilio.numbers", &error.to_string());
    }
}

async fn recordings(platform: Platform, pass: Pass) -> Result<(), Error> {
    match platform.seams.find::<Twilio>() {
        Some(twilio) => twilio.sweep_recordings(pass).await,
        None => Ok(()),
    }
}

async fn calls(platform: Platform) -> Result<(), Error> {
    if let Some(twilio) = platform.seams.find::<Twilio>() {
        twilio.sweep_calls().await?;
    }
    Ok(())
}

pub fn module() -> Module {
    let module = Module::new("twilio")
        .provide(provide)
        .routes(front::register)
        .worker("dialing", SWEEP_MS, dialing)
        .worker_after("sweep", SWEEP_MS, SWEEP_MS, |platform| async move {
            tokio::spawn(sweep(platform));
            Ok(())
        })
        .worker("recordings", ERASE_EVERY_MS, |platform| recordings(platform, Pass::Worker))
        .worker_after("calls", SWEEP_MS, SWEEP_MS, calls)
        .at_start("settings", |platform| async move { settings::read(&platform).map(|_| ()) });
    #[cfg(feature = "harness")]
    let module = module.harness("advance", |platform, _input| async move {
        dialing(platform.clone()).await?;
        sweep(platform.clone()).await;
        recordings(platform.clone(), Pass::Now).await?;
        calls(platform).await?;
        Ok(serde_json::json!({}))
    });
    module
}
