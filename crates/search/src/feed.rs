// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use madops_base::db::{Database, Db, pool};
use madops_base::error::Error;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::json::JsonObject;
use madops_base::kit::outbox::{Connect, EventBody, Hook, OutboxEvent, Publish, RelayOptions, SnapshotRelay};
use madops_base::record::{Place, hidden_anywhere};
use madops_base::seams::search::{
    Keyset, RELAY, SearchFeed, SearchFeedOptions, SearchFeeds, SearchPlace, SearchSource, SourceIndex, search_sources,
};
use tokio::sync::{Mutex as AsyncMutex, Notify, watch};
use tokio::task::JoinHandle;

use crate::index::{Index, Readiness};
use crate::records::RECORDS;

const PAGE: usize = 1_000;
const WRITE_WINDOW: usize = 8;

type Source = Arc<dyn SearchSource>;
type Groups = IndexMap<(String, String, String), (Source, IndexSet<String>)>;
type Hidden = IndexMap<String, Option<String>>;

fn group(groups: &mut Groups, source: &Source, sub: String, account: String, kind: String, id: String) {
    groups
        .entry((sub, account, kind))
        .or_insert_with(|| (source.clone(), IndexSet::new()))
        .1
        .insert(id);
}

#[derive(Default)]
struct Status {
    checked: Option<Instant>,
    built: HashSet<SourceIndex>,
    hidden: Hidden,
    polled: bool,
    standby: bool,
    refresh_messages: bool,
}

struct Work {
    database: Database,
    index: Arc<Index>,
    sources: Vec<Source>,
    options: SearchFeedOptions,
    status: Mutex<Status>,
    jobs: AsyncMutex<HashMap<SourceIndex, JoinHandle<()>>>,
    standby: Notify,
}

impl Work {
    fn status(&self) -> MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn prepare(&self, clear: bool, stopped: bool) {
        for name in [SourceIndex::Records, SourceIndex::Messages] {
            let building = !stopped && self.sources.iter().any(|source| source.index() == name);
            self.index.prepare(name, clear, building);
        }
    }

    fn log(&self, message: &str) {
        if let Some(log) = &self.options.log {
            log(message);
        }
    }

    async fn hidden_now(&self) -> Result<Hidden, Error> {
        let db = Database::borrow(&self.database.migrator).await?;
        let rows = db
            .query(
                "SELECT s.id AS sub, array_agg(DISTINCT k ORDER BY k) AS keys FROM roles r
             JOIN sub_accounts s ON s.account_id = r.account_id AND (r.sub_account_id IS NULL OR r.sub_account_id = s.id)
             CROSS JOIN LATERAL unnest(r.hidden_fields) k
             WHERE r.deleted_at IS NULL GROUP BY s.id",
                &[],
            )
            .await?;
        let mut fields = Hidden::new();
        for row in rows {
            fields.insert(row.string("sub"), Some(row.get::<Vec<String>>("keys")?.join(",")));
        }
        Ok(fields)
    }

    async fn documents(&self, db: &Db, source: &Source, place: &SearchPlace, kind: &str, ids: &[String]) -> Result<Vec<JsonObject>, Error> {
        let hidden = if source.index() == SourceIndex::Records {
            let sub = &place.sub_account_id;
            let hidden = hidden_anywhere(db, &Place::new(sub, &place.account_id)).await?;
            let mut status = self.status();
            let mixed = match status.hidden.get(sub) {
                None => !hidden.is_empty(),
                Some(Some(expected)) => *expected != hidden.join(","),
                Some(None) => false,
            };
            if mixed {
                status.hidden.insert(sub.clone(), None);
                status.checked = None;
            }
            hidden
        } else {
            Vec::new()
        };
        source.documents(db, place, kind, ids, &hidden).await
    }

    async fn apply(&self, events: Vec<OutboxEvent>) -> Result<(), Error> {
        let mut groups = Groups::new();
        for event in events {
            let (EventBody::Change(change), Some(sub)) = (event.body, event.sub_account_id) else {
                continue;
            };
            if let Some(source) = self.sources.iter().find(|s| s.takes(&change.record_kind)) {
                group(&mut groups, source, sub, event.account_id, change.record_kind, change.record_id);
            }
        }
        for ((sub_account_id, account_id, kind), (source, ids)) in groups {
            let place = SearchPlace {
                sub_account_id,
                account_id,
            };
            let ids: Vec<_> = ids.into_iter().collect();
            for page in ids.chunks(PAGE) {
                let db = Database::borrow(&self.database.migrator).await?;
                let docs = self.documents(&db, &source, &place, &kind, page).await?;
                drop(db);
                let kept: HashSet<_> = docs.iter().filter_map(|doc| doc.get("id")?.as_str()).collect();
                let gone: Vec<_> = page.iter().filter(|id| !kept.contains(id.as_str())).cloned().collect();
                self.index.write(source.index(), docs, &gone);
            }
        }
        Ok(())
    }

    async fn rebuild(&self, source: &Source, subs: Option<&[String]>) -> Result<(), Error> {
        let mut count = 0;
        let name = source.index();
        let scopes = subs.map_or_else(|| vec![None], |subs| subs.iter().map(|s| Some(s.as_str())).collect());
        for sub in scopes {
            let mut after = None;
            loop {
                let db = Database::borrow(&self.database.migrator).await?;
                self.index.begin_page(name);
                let page = source.every(&db, after.as_ref(), PAGE as i64, sub).await?;
                let full = page.len() == PAGE;
                after = page.last().map(|row| Keyset {
                    sub: row.sub.clone(),
                    acct: row.acct.clone(),
                    id: row.id.clone(),
                });
                let mut groups = Groups::new();
                for row in page {
                    group(&mut groups, source, row.sub, row.acct, row.kind, row.id);
                }
                let mut docs = Vec::new();
                for ((sub_account_id, account_id, kind), (_, ids)) in groups {
                    let place = SearchPlace {
                        sub_account_id,
                        account_id,
                    };
                    docs.extend(
                        self.documents(&db, source, &place, &kind, &ids.into_iter().collect::<Vec<_>>())
                            .await?,
                    );
                }
                drop(db);
                count += self.index.finish_page(name, docs);
                if !full {
                    break;
                }
            }
        }
        let scope = subs.map_or_else(String::new, |all| format!(" of {} Sub-accounts", all.len()));
        self.log(&format!("search: rebuilt {count} {} documents{scope} from Postgres", label(name)));
        Ok(())
    }

    async fn ensure(self: &Arc<Self>) -> Result<(), Error> {
        {
            let mut status = self.status();
            status.polled = true;
            if status.checked.is_some_and(|at| at.elapsed() < Duration::from_secs(5)) {
                return Ok(());
            }
            status.checked = Some(Instant::now());
        }
        let mut jobs = self.jobs.lock().await;
        for name in [SourceIndex::Records, SourceIndex::Messages] {
            if jobs.get(&name).is_some_and(|job| !job.is_finished()) {
                continue;
            }
            let mut due = Vec::new();
            let built = {
                let mut status = self.status();
                if name == SourceIndex::Messages && std::mem::take(&mut status.refresh_messages) {
                    status.built.remove(&name);
                }
                status.built.contains(&name)
            };
            for source in self.sources.iter().filter(|s| s.index() == name) {
                let short = if built {
                    let db = Database::borrow(&self.database.migrator).await?;
                    source.count(&db).await?.is_some_and(|count| {
                        let indexed = self.index.len(name);
                        (indexed == 0 && count > 0) || (indexed as f64) < count as f64 / 2.0 - 1000.0
                    })
                } else {
                    true
                };
                if short {
                    due.push(source.clone());
                }
            }
            let mut subs = None;
            if name == SourceIndex::Records {
                let mut fields = self.hidden_now().await?;
                let mut status = self.status();
                if due.is_empty() {
                    let changed: Vec<_> = fields
                        .keys()
                        .chain(status.hidden.keys())
                        .collect::<IndexSet<_>>()
                        .into_iter()
                        .filter(|sub| fields.get(*sub) != status.hidden.get(*sub))
                        .take(PAGE)
                        .cloned()
                        .collect();
                    if changed.is_empty() {
                        continue;
                    }
                    for sub in &changed {
                        match fields.swap_remove(sub) {
                            Some(value) => {
                                status.hidden.insert(sub.clone(), value);
                            }
                            None => {
                                status.hidden.swap_remove(sub);
                            }
                        }
                    }
                    subs = Some(changed);
                    due.push(RECORDS.clone());
                } else {
                    status.hidden = fields;
                }
            }
            if due.is_empty() {
                continue;
            }
            self.status().built.remove(&name);
            let full = subs.is_none();
            if full {
                self.index.set_readiness(name, Readiness::Building);
            }
            let work = self.clone();
            jobs.insert(
                name,
                tokio::spawn(async move {
                    let result: Result<(), Error> = async {
                        for source in due {
                            work.rebuild(&source, subs.as_deref()).await?;
                        }
                        Ok(())
                    }
                    .await;
                    match result {
                        Ok(()) => {
                            if full {
                                work.index.set_readiness(name, Readiness::Ready);
                            }
                            let mut status = work.status();
                            status.built.insert(name);
                            status.checked = None;
                        }
                        Err(error) => {
                            if full {
                                work.index.set_readiness(name, Readiness::Failed);
                            }
                            work.status().checked = Some(Instant::now());
                            work.log(&format!("search: rebuilding {}: {error}", label(name)));
                            if let Some(report) = &work.options.on_error {
                                report(&error);
                            }
                        }
                    }
                }),
            );
        }
        Ok(())
    }

    async fn follow_removals(&self) {
        let Some(removals) = &self.index.removals else {
            return std::future::pending().await;
        };
        let mut retry = false;
        loop {
            let result = removals
                .listen(&self.index, || {
                    if retry {
                        let mut status = self.status();
                        status.refresh_messages = true;
                        status.checked = None;
                    }
                })
                .await;
            if let Err(error) = result
                && let Some(report) = &self.options.on_error
            {
                report(&error);
            }
            retry = true;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn finish(&self, cancel: bool) {
        let mut jobs = self.jobs.lock().await;
        for (_, job) in jobs.drain() {
            if cancel {
                job.abort();
            }
            let _ = job.await;
        }
    }
}

fn label(index: SourceIndex) -> &'static str {
    match index {
        SourceIndex::Records => "records",
        SourceIndex::Messages => "messages",
    }
}

pub struct Feeds {
    pub index: Arc<Index>,
    pub migrator: Option<String>,
    pub current: Mutex<Option<Arc<Feed>>>,
}

pub struct Feed {
    work: Arc<Work>,
    relay: watch::Receiver<Option<SnapshotRelay>>,
    quit: watch::Sender<bool>,
    task: AsyncMutex<Option<JoinHandle<()>>>,
}

#[async_trait]
impl SearchFeed for Feed {
    async fn settle(&self) {
        let mut current = self.relay.clone();
        loop {
            let relay = current.wait_for(Option::is_some).await.ok().and_then(|r| r.clone());
            let Some(relay) = relay else { break };
            relay.settle().await;
            let standby = self.work.status().standby;
            if !standby && !current.has_changed().unwrap_or(false) {
                break;
            }
            if current.changed().await.is_err() {
                break;
            }
        }
    }

    async fn stop(&self) {
        self.quit.send_replace(true);
        if let Some(task) = self.task.lock().await.take() {
            let _ = task.await;
        }
    }

    async fn drop_index(&self) -> Result<(), Error> {
        self.work.finish(true).await;
        self.work.prepare(true, *self.quit.borrow());
        *self.work.status() = Status::default();
        Ok(())
    }
}

fn relay(work: &Arc<Work>, connect: Connect, name: String) -> SnapshotRelay {
    let publisher = work.clone();
    let publish: Publish = Arc::new(move |events, mut quit| {
        let work = publisher.clone();
        Box::pin(async move {
            tokio::select! {
                result = work.apply(events) => result,
                _ = quit.wait() => Err(Error::other("This operation was aborted")),
            }
        })
    });
    let settling = work.clone();
    let wait: Hook = Arc::new(move |_| {
        let work = settling.clone();
        Box::pin(async move {
            work.finish(false).await;
            Ok(())
        })
    });
    let errors = work.clone();
    let before = work.clone();
    let after = work.clone();
    SnapshotRelay::new(RelayOptions {
        changes_only: true,
        batch_size: Some((PAGE * WRITE_WINDOW) as i64),
        wake_on_changes: true,
        idle_ms: Some(work.options.idle_ms.unwrap_or(50)),
        retry_ms: Some(1000),
        log: work.options.log.clone(),
        on_error: Some(Arc::new(move |error| {
            errors.index.fail_pending();
            if let Some(report) = &errors.options.on_error {
                report(error);
            }
        })),
        before_settle: Some(wait.clone()),
        after_settle: Some(wait),
        before_poll: Some(Arc::new(move |_| {
            let work = before.clone();
            Box::pin(async move { work.ensure().await })
        })),
        after_pass: Some(Arc::new(move |_| {
            let work = after.clone();
            Box::pin(async move {
                let mut status = work.status();
                if !std::mem::take(&mut status.polled) && !status.standby {
                    status.standby = true;
                    work.standby.notify_one();
                }
                Ok(())
            })
        })),
        ..RelayOptions::new(name, connect, publish)
    })
    .expect("positive search batch size")
}

impl SearchFeeds for Feeds {
    fn start(&self, database: &Database, options: SearchFeedOptions) -> Arc<dyn SearchFeed> {
        let mut current_feed = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(feed) = current_feed.as_ref().filter(|feed| !*feed.quit.borrow()) {
            return feed.clone();
        }
        let relay_pool = self
            .migrator
            .as_deref()
            .and_then(|url| pool(url, 1, "madops-search").ok())
            .unwrap_or_else(|| database.migrator.clone());
        let mut sources = vec![RECORDS.clone()];
        sources.extend(search_sources().into_iter().filter(|s| !Arc::ptr_eq(s, &RECORDS)));
        let work = Arc::new(Work {
            database: database.clone(),
            index: self.index.clone(),
            options,
            sources,
            status: Mutex::default(),
            jobs: AsyncMutex::default(),
            standby: Notify::new(),
        });
        work.prepare(work.options.fresh == Some(true), false);
        let connecting = work.clone();
        let connect: Connect = Arc::new(move || {
            let pool = relay_pool.clone();
            let work = connecting.clone();
            Box::pin(async move {
                work.finish(true).await;
                work.status().checked = None;
                Ok(Database::borrow(&pool).await?)
            })
        });
        let (quit, mut stopped) = watch::channel(false);
        let (send, current) = watch::channel(None);
        let running = work.clone();
        let task = tokio::spawn(async move {
            let notices = running.follow_removals();
            tokio::pin!(notices);
            // Each server needs its own cursor while another server holds the first one.
            for slot in 1.. {
                let name = format!("madops.{RELAY}.{slot}");
                let relay = relay(&running, connect.clone(), name);
                relay.start();
                send.send_replace(Some(relay.clone()));
                tokio::select! {
                    _ = stopped.changed() => {
                        relay.stop().await;
                        running.finish(true).await;
                        running.index.fail_pending();
                        break;
                    }
                    _ = &mut notices => unreachable!(),
                    _ = running.standby.notified() => {
                        send.send_replace(None);
                        relay.stop().await;
                        running.finish(true).await;
                        *running.status() = Status::default();
                    }
                }
            }
        });
        let feed = Arc::new(Feed {
            work,
            relay: current,
            quit,
            task: AsyncMutex::new(Some(task)),
        });
        *current_feed = Some(feed.clone());
        feed
    }
}
