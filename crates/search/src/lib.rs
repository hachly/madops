// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod feed;
mod filter;
mod index;
mod records;
mod removals;
mod terms;

use std::sync::Arc;

use madops_base::Module;
use madops_base::error::Error;
use madops_base::front::config::{Role, installed_config};
use madops_base::seams::search::{
    SearchFeedOptions, register_search_feeds, register_search_index, register_search_source, start_search_feed,
};
use madops_base::secrets::local_master_key_bytes;

pub fn module() -> Module {
    Module::new("search")
        .provide(|platform| {
            let config = installed_config(&platform.seams);
            let migrator = config.as_ref().map(|config| config.database.migrator.clone());
            let removals = config.map(|config| removals::Removals {
                database: platform.database.clone(),
                address: config.database.app.clone(),
                key: local_master_key_bytes(&config.key("search-notices"), "madops-search").expect("search notice key"),
            });
            let index = Arc::new(index::Index::new(removals));
            register_search_source(records::RECORDS.clone());
            platform.seams.put(index.clone());
            register_search_index(&platform.seams, index.clone());
            register_search_feeds(
                &platform.seams,
                Arc::new(feed::Feeds {
                    index,
                    migrator,
                    current: Default::default(),
                }),
            );
        })
        .at_start("search index", |platform| async move {
            if let Some(config) = installed_config(&platform.seams) {
                let database = config
                    .database
                    .migrator
                    .parse::<tokio_postgres::Config>()
                    .map_err(|error| Error::other(error.to_string()))?;
                let prefix = database.get_dbname().unwrap_or_default();
                if prefix.is_empty() || !prefix.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')) {
                    return Err(Error::other(format!("the database's name ({prefix}) cannot name a search index")));
                }
                #[cfg(feature = "harness")]
                if madops_base::harness::bridge(&platform.seams).is_some() {
                    return Ok(());
                }
                if config.role == Role::Api {
                    let options = SearchFeedOptions {
                        on_error: Some(Arc::new(|error| {
                            madops_base::front::log::report_error("platform.worker", &error.to_string())
                        })),
                        ..Default::default()
                    };
                    start_search_feed(&platform.seams, &platform.database, options)?;
                    if let Some(index) = platform.seams.find::<index::Index>() {
                        index.warm_records().await;
                    }
                }
            }
            Ok(())
        })
}
