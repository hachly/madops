// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::db::{Database, Param, pool};
use madops_base::error::Error;
use madops_base::indexmap::IndexSet;
use madops_base::kit::outbox::{Connect, EventBody, OutboxEvent, Publish, RelayOptions, Signal, SnapshotRelay};
use madops_base::seams::live::{AccountWide, LIVE_RELAY, LiveFeed, LiveFeedOptions, LiveFeeds, changes_of, live_feed, publication_of};

pub struct Feeds {
    pub migrator: Option<String>,
}

struct Feed(SnapshotRelay);

#[async_trait]
impl LiveFeed for Feed {
    async fn settle(&self) {
        self.0.settle().await;
    }

    async fn stop(&self) {
        self.0.stop().await;
    }
}

async fn account_wide(database: &Database, events: &[OutboxEvent], kinds: &BTreeSet<String>) -> Result<Option<AccountWide>, Error> {
    let accounts: IndexSet<_> = events
        .iter()
        .filter_map(|event| {
            let EventBody::Change(change) = &event.body else { return None };
            (event.sub_account_id.is_none() && kinds.contains(&change.record_kind)).then_some(event.account_id.as_str())
        })
        .collect();
    if accounts.is_empty() {
        return Ok(None);
    }
    let db = Database::borrow(&database.migrator).await?;
    let rows = db
        .query(
            "SELECT account_id, id FROM sub_accounts WHERE account_id = ANY($1::uuid[]) AND deleted_at IS NULL AND purged_at IS NULL",
            &[Param::array(&accounts.into_iter().collect::<Vec<_>>())],
        )
        .await?;
    let mut wide = AccountWide {
        kinds: kinds.clone(),
        ..Default::default()
    };
    for row in rows {
        wide.sub_accounts_of.entry(row.string("account_id")).or_default().push(row.string("id"));
    }
    Ok(Some(wide))
}

async fn publish(
    database: &Database,
    options: &LiveFeedOptions,
    kinds: &BTreeSet<String>,
    events: &[OutboxEvent],
    mut signal: Signal,
) -> Result<(), Error> {
    let wide = account_wide(database, events, kinds).await?;
    let places = changes_of(events, wide.as_ref());
    let mut publications: Vec<_> = places
        .iter()
        .map(|place| publication_of(&live_feed(&place.sub_account_id), &place.changes, &place.event_ids, false))
        .collect();
    if let Some(own_feeds) = &options.own_feeds
        && !places.is_empty()
    {
        let events_of: BTreeMap<_, _> = places
            .iter()
            .map(|place| (place.sub_account_id.clone(), place.event_ids.clone()))
            .collect();
        for own in own_feeds(places).await? {
            if let Some(ids) = events_of.get(&own.sub_account_id)
                && !own.changes.is_empty()
            {
                publications.push(publication_of(&own.feed, &own.changes, ids, true));
            }
        }
    }
    if signal.aborted() {
        return Err(Error::other("This operation was aborted"));
    }
    if publications.is_empty() {
        return Ok(());
    }
    let (cancel, stopped) = tokio::sync::watch::channel(false);
    tokio::select! {
        result = options.publisher.publish(&publications, Some(stopped)) => result,
        _ = signal.wait() => {
            let _ = cancel.send(true);
            Err(Error::other("This operation was aborted"))
        }
    }
}

impl LiveFeeds for Feeds {
    fn start(&self, database: &Database, options: LiveFeedOptions) -> Arc<dyn LiveFeed> {
        let relay_pool = self
            .migrator
            .as_deref()
            .and_then(|url| pool(url, 1, "madops-live").ok())
            .unwrap_or_else(|| database.migrator.clone());
        let connect: Connect = Arc::new(move || {
            let pool = relay_pool.clone();
            Box::pin(async move {
                let db = Database::borrow(&pool).await?;
                db.query(
                    "INSERT INTO outbox_relay_positions (relay, base) VALUES ($1, pg_current_snapshot()) ON CONFLICT (relay) DO NOTHING",
                    &[Param::from(LIVE_RELAY)],
                )
                .await?;
                Ok(db)
            })
        });
        let database = database.clone();
        let kinds = Arc::new(options.account_wide.iter().cloned().collect::<BTreeSet<_>>());
        let publishing = Arc::new(options.clone());
        let send: Publish = Arc::new(move |events, signal| {
            let database = database.clone();
            let options = publishing.clone();
            let kinds = kinds.clone();
            Box::pin(async move { publish(&database, &options, &kinds, &events, signal).await })
        });
        let relay = SnapshotRelay::new(RelayOptions {
            changes_only: true,
            wake_on_changes: true,
            idle_ms: Some(options.idle_ms.unwrap_or(50)),
            retry_ms: Some(1000),
            log: options.log,
            on_error: options.on_error,
            ..RelayOptions::new(LIVE_RELAY, connect, send)
        })
        .expect("the default batch size is positive");
        relay.start();
        Arc::new(Feed(relay))
    }
}
