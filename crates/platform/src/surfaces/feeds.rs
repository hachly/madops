// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::seams::live::{LiveFeed, LiveFeedOptions, live_publisher, start_live_feed};
use madops_base::seams::search::{SearchFeed, SearchFeedOptions, search_index_of, start_search_feed};
use tokio::sync::Mutex;

use super::live::{live_config, own_feeds_of};
use super::scripts::{ALL_SCRIPTS, SCRIPT};
use crate::store::line_kind;

#[derive(Default)]
struct Started {
    search: Option<Option<Arc<dyn SearchFeed>>>,
    live: Option<Option<Arc<dyn LiveFeed>>>,
}

#[derive(Default)]
struct Feeds(Mutex<Started>);

fn report(error: &Error) {
    madops_base::front::log::report_error("platform.worker", &error.to_string());
}

fn harnessed(platform: &Platform) -> bool {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        return true;
    }
    let _ = platform;
    false
}

fn started_or_reported<T>(made: Result<T, Error>) -> Option<T> {
    match made {
        Ok(feed) => Some(feed),
        Err(error) => {
            report(&error);
            None
        }
    }
}

async fn started(platform: &Platform) -> (Option<Arc<dyn SearchFeed>>, Option<Arc<dyn LiveFeed>>) {
    let Some(feeds) = platform.seams.find::<Feeds>() else { return (None, None) };
    let mut started = feeds.0.lock().await;
    let harness = harnessed(platform);
    let on_error: Arc<dyn Fn(&Error) + Send + Sync> = Arc::new(report);
    if started.search.is_none() {
        let feed = if search_index_of(&platform.seams).is_some() {
            let options = SearchFeedOptions { fresh: harness.then_some(true), idle_ms: harness.then_some(50), on_error: Some(on_error.clone()), log: None };
            started_or_reported(start_search_feed(&platform.seams, &platform.database, options))
        } else {
            None
        };
        started.search = Some(feed);
    }
    if started.live.is_none() {
        match live_config(platform).await {
            Err(error) => report(&error),
            Ok(config) => {
                let feed = match (config, live_publisher(&platform.seams)) {
                    (Some(_), Some(publisher)) => {
                        let options = LiveFeedOptions {
                            publisher,
                            idle_ms: harness.then_some(50),
                            account_wide: vec![line_kind(SCRIPT), line_kind(ALL_SCRIPTS)],
                            own_feeds: Some(own_feeds_of(platform.clone(), on_error.clone())),
                            on_error: Some(on_error.clone()),
                            log: None,
                        };
                        started_or_reported(start_live_feed(&platform.seams, &platform.database, options))
                    }
                    _ => None,
                };
                if feed.is_some() && !harness {
                    madops_base::front::log::log(madops_base::front::log::Severity::Info, "live feed started", serde_json::json!({}));
                }
                started.live = Some(feed);
            }
        }
    }
    (started.search.clone().flatten(), started.live.clone().flatten())
}

pub async fn start(platform: Platform) -> Result<(), Error> {
    started(&platform).await;
    Ok(())
}

#[cfg(feature = "harness")]
pub async fn settle(platform: Platform, _input: serde_json::Value) -> Result<serde_json::Value, Error> {
    let (search, live) = started(&platform).await;
    if let Some(search) = search {
        search.settle().await;
    }
    if let Some(live) = live {
        live.settle().await;
    }
    Ok(serde_json::Value::Null)
}

#[cfg(feature = "harness")]
mod bridged {
    use std::sync::Arc;

    use async_trait::async_trait;
    use madops_base::harness::HarnessBridge;
    use madops_base::script::Stopped;
    use madops_base::error::Error;
    use madops_base::seams::live::{LivePublisher, Publication};
    use madops_base::seams::networks::bridge::call;

    pub struct BridgedPublisher(pub Arc<dyn HarnessBridge>);

    #[async_trait]
    impl LivePublisher for BridgedPublisher {
        async fn publish(&self, publications: &[Publication], _stopped: Option<Stopped>) -> Result<(), Error> {
            let args = vec![serde_json::to_value(publications).map_err(|error| Error::other(error.to_string()))?];
            call(&*self.0, "fakes/live/publisher/publish", args).await.map_err(|thrown| Error::other(thrown.message))?;
            Ok(())
        }
    }
}

pub fn provide(platform: &Platform) {
    platform.seams.put(Arc::new(Feeds::default()));
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        if live_publisher(&platform.seams).is_none() {
            madops_base::seams::live::register_live_publisher(&platform.seams, Arc::new(bridged::BridgedPublisher(bridge)));
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let platform = platform.clone();
            handle.spawn(async move {
                for _ in 0..500 {
                    if !platform.catalogue().is_empty() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                started(&platform).await;
            });
        }
    }
}
