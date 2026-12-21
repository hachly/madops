// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use super::events::OutboxEvent;

#[cfg(feature = "harness")]
mod harness;
#[cfg(feature = "harness")]
pub use harness::RelayHarness;
use super::snapshot::{RowPosition, Snapshot, parse_snapshot, range_start, xip_literal};

#[derive(Clone)]
pub struct Signal(watch::Receiver<bool>);

impl Signal {
    pub fn aborted(&self) -> bool {
        *self.0.borrow()
    }

    pub async fn wait(&mut self) {
        let _ = self.0.wait_for(|aborted| *aborted).await;
    }
}

pub type Publish = Arc<dyn Fn(Vec<OutboxEvent>, Signal) -> BoxFuture<'static, Result<(), Error>> + Send + Sync>;
pub type Hook = Arc<dyn Fn(Signal) -> BoxFuture<'static, Result<(), Error>> + Send + Sync>;
pub type Connect = Arc<dyn Fn() -> BoxFuture<'static, Result<Db, Error>> + Send + Sync>;

#[derive(Clone)]
pub struct RelayOptions {
    pub name: String,
    pub connect: Connect,
    pub publish: Publish,
    pub wake_on_changes: bool,
    pub batch_size: Option<i64>,
    pub changes_only: bool,
    pub idle_ms: Option<u64>,
    pub max_idle_ms: Option<u64>,
    pub retry_ms: Option<u64>,
    pub max_retry_ms: Option<u64>,
    pub save_empty_every_ms: Option<u64>,
    pub log: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    pub on_error: Option<Arc<dyn Fn(&Error) + Send + Sync>>,
    pub before_poll: Option<Hook>,
    pub after_pass: Option<Hook>,
    pub before_settle: Option<Hook>,
    pub after_settle: Option<Hook>,
}

impl RelayOptions {
    pub fn new(name: impl Into<String>, connect: Connect, publish: Publish) -> Self {
        Self {
            name: name.into(),
            connect,
            publish,
            wake_on_changes: false,
            batch_size: None,
            changes_only: false,
            idle_ms: None,
            max_idle_ms: None,
            retry_ms: None,
            max_retry_ms: None,
            save_empty_every_ms: None,
            log: None,
            on_error: None,
            before_poll: None,
            after_pass: None,
            before_settle: None,
            after_settle: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollResult {
    Published { count: usize, caught_up: bool },
    Standby,
}

#[derive(Clone)]
struct Position {
    base: Snapshot,
    base_text: String,
    target: Option<String>,
    after: RowPosition,
}

struct Session {
    client: Db,
    position: Position,
    saved_at: Instant,
}

const BEGINNING: &str = "3:3:";

fn poll_sql(changes_only: bool) -> String {
    let filter = if changes_only { "AND o.kind = 'change'" } else { "" };
    format!(
        "WITH t AS MATERIALIZED (SELECT coalesce($3::text::pg_snapshot, pg_current_snapshot()) AS s)
SELECT (SELECT s FROM t)::text AS target,
  u.txid::text AS txid, u.seq::text AS seq, u.event_id, u.account_id, u.sub_account_id, u.kind,
  u.record_kind, u.record_id, u.record_version::text AS record_version, u.tombstone, u.event_type,
  u.schema_version, u.data, u.activity_id, u.created_at
FROM t LEFT JOIN LATERAL (
  SELECT * FROM (
    (SELECT o.* FROM outbox_events o
      WHERE o.txid = ANY($1::text::xid8[]) AND (o.txid, o.seq) > ($4::text::xid8, $5::bigint)
        {filter} AND pg_visible_in_snapshot(o.txid, t.s)
      ORDER BY o.txid, o.seq LIMIT $6)
    UNION ALL
    (SELECT o.* FROM outbox_events o
      WHERE (o.txid, o.seq) > ($2::text::xid8, $7::bigint) AND o.txid < pg_snapshot_xmax(t.s)
        {filter} AND pg_visible_in_snapshot(o.txid, t.s)
      ORDER BY o.txid, o.seq LIMIT $6)
  ) v ORDER BY v.txid, v.seq LIMIT $6
) u ON true"
    )
}

struct Control {
    looping: Option<JoinHandle<()>>,
    stopping: bool,
    passes: u64,
    idle: bool,
    changed: bool,
    wake: Option<oneshot::Sender<()>>,
    waiters: Vec<(u64, oneshot::Sender<()>)>,
    quit: watch::Sender<bool>,
}

struct Inner {
    #[cfg(feature = "harness")]
    harness: std::sync::OnceLock<Arc<RelayHarness>>,
    name: String,
    options: RelayOptions,
    batch_size: i64,
    poll: String,
    session: tokio::sync::Mutex<Option<Session>>,
    standby: tokio::sync::Mutex<Option<Db>>,
    control: Mutex<Control>,
}

#[derive(Clone)]
pub struct SnapshotRelay(Arc<Inner>);

static RUNNING: Mutex<Vec<SnapshotRelay>> = Mutex::new(Vec::new());

pub async fn settle_relays() {
    let running: Vec<SnapshotRelay> = RUNNING.lock().unwrap_or_else(PoisonError::into_inner).clone();
    for relay in running {
        relay.settle().await;
    }
}

pub fn outbox_changed() {
    let running: Vec<SnapshotRelay> = RUNNING.lock().unwrap_or_else(PoisonError::into_inner).clone();
    for relay in running.into_iter().filter(|relay| relay.0.options.wake_on_changes) {
        let idle = {
            let mut control = relay.control();
            control.changed = true;
            control.idle
        };
        if idle {
            relay.wake();
        }
    }
}

fn describe(error: &Error) -> String {
    error.to_string()
}

async fn end(client: Db) {
    let _ = client.batch("SELECT pg_advisory_unlock_all()").await;
    drop(client);
}

enum Passed {
    Published,
    Nothing,
    Standby,
}

impl SnapshotRelay {
    pub fn new(options: RelayOptions) -> Result<Self, Error> {
        let batch_size = options.batch_size.unwrap_or(1000);
        if batch_size < 1 {
            return Err(Error::other("batchSize must be a positive integer"));
        }
        let (quit, _) = watch::channel(false);
        let relay = Self(Arc::new(Inner {
            #[cfg(feature = "harness")]
            harness: Default::default(),
            name: options.name.clone(),
            poll: poll_sql(options.changes_only),
            batch_size,
            options,
            session: tokio::sync::Mutex::new(None),
            standby: tokio::sync::Mutex::new(None),
            control: Mutex::new(Control { looping: None, stopping: false, passes: 0, idle: false, changed: false, wake: None, waiters: Vec::new(), quit }),
        }));
        #[cfg(feature = "harness")]
        if let Some(controls) = RelayHarness::attach(&relay) {
            let _ = relay.0.harness.set(controls);
        }
        Ok(relay)
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    fn control(&self) -> std::sync::MutexGuard<'_, Control> {
        self.0.control.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn signal(&self) -> Signal {
        Signal(self.control().quit.subscribe())
    }

    fn stopping(&self) -> bool {
        self.control().stopping
    }

    fn log(&self, message: &str) {
        if let Some(log) = &self.0.options.log {
            log(message);
        }
    }

    pub async fn poll_once(&self) -> Result<PollResult, Error> {
        let mut held = self.0.session.lock().await;
        if held.is_none() {
            *held = self.open().await?;
        }
        let Some(session) = held.as_mut() else { return Ok(PollResult::Standby) };
        if let Some(before) = &self.0.options.before_poll {
            before(self.signal()).await?;
        }
        let position = session.position.clone();
        let start = range_start(&position.base, position.after);
        let polled = session
            .client
            .query(
                &self.0.poll,
                &[
                    Param::Text(xip_literal(&position.base)),
                    Param::Text(start.txid.to_string()),
                    Param::from(position.target.clone()),
                    Param::Text(position.after.txid.to_string()),
                    Param::Text(position.after.seq.to_string()),
                    Param::from(self.0.batch_size),
                    Param::Text(start.seq.to_string()),
                ],
            )
            .await;
        let rows = match polled {
            Ok(rows) => rows,
            Err(error) => {
                let error = Error::from(error);
                drop(held);
                self.drop_session("poll", &error).await;
                return Err(error);
            }
        };
        let Some(first) = rows.first() else { return Err(Error::other("outbox poll returned no row")) };
        let target = first.string("target");
        let found: Vec<&madops_base_core::db::Row> = rows.iter().filter(|row| row.str("txid").is_some()).collect();
        let full = found.len() as i64 == self.0.batch_size;
        if !found.is_empty() {
            let events: Vec<_> = found.iter().map(|row| OutboxEvent::from_row(row)).collect();
            #[cfg(feature = "harness")]
            let events = match self.0.harness.get() {
                Some(controls) => controls.filter(events).await?,
                None => events,
            };
            if !events.is_empty() {
                (self.0.options.publish)(events, self.signal()).await?;
            }
        }
        let last = found.last();
        let next = match (full, last) {
            (true, Some(last)) => Position {
                target: Some(target.clone()),
                after: RowPosition { txid: last.str("txid").and_then(|t| t.parse().ok()).unwrap_or(0), seq: last.str("seq").and_then(|s| s.parse().ok()).unwrap_or(0) },
                ..position.clone()
            },
            _ => Position { base: parse_snapshot(&target)?, base_text: target.clone(), target: None, after: RowPosition { txid: 0, seq: 0 } },
        };
        let save_every = Duration::from_millis(self.0.options.save_empty_every_ms.unwrap_or(1000));
        if !found.is_empty() || session.saved_at.elapsed() >= save_every {
            let saved = session
                .client
                .query(
                    "UPDATE outbox_relay_positions SET base = $2::text::pg_snapshot, target = $3::text::pg_snapshot,
             after_txid = $4::text::xid8, after_seq = $5, updated_at = now() WHERE relay = $1",
                    &[Param::from(self.0.name.as_str()), Param::from(next.base_text.as_str()), Param::from(next.target.clone()), Param::Text(next.after.txid.to_string()), Param::Text(next.after.seq.to_string())],
                )
                .await;
            if let Err(error) = saved {
                let error = Error::from(error);
                drop(held);
                self.drop_session("save position", &error).await;
                return Err(error);
            }
            session.saved_at = Instant::now();
        }
        session.position = next;
        Ok(PollResult::Published { count: found.len(), caught_up: !full && position.target.is_none() })
    }

    pub async fn run(&self, mut signal: Signal) {
        self.start();
        if !signal.aborted() {
            signal.wait().await;
        }
        self.stop().await;
    }

    pub fn start(&self) {
        let mut control = self.control();
        if control.looping.is_some() {
            return;
        }
        control.stopping = false;
        if *control.quit.borrow() {
            control.quit = watch::channel(false).0;
        }
        {
            let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
            if !running.iter().any(|r| Arc::ptr_eq(&r.0, &self.0)) {
                running.push(self.clone());
            }
        }
        let relay = self.clone();
        control.looping = Some(tokio::spawn(async move { relay.run_loop().await }));
    }

    pub fn wake(&self) {
        if let Some(wake) = self.control().wake.take() {
            let _ = wake.send(());
        }
    }

    fn running(&self) -> bool {
        let control = self.control();
        control.looping.is_some() && !control.stopping
    }

    pub async fn settle(&self) {
        if !self.running() {
            return;
        }
        let signal = self.signal();
        self.hook(self.0.options.before_settle.clone()).await;
        if signal.aborted() {
            return;
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut control = self.control();
            let after = control.passes;
            control.waiters.push((after, tx));
        }
        self.wake();
        let _ = rx.await;
        if self.running() {
            self.hook(self.0.options.after_settle.clone()).await;
        }
    }

    pub async fn stop(&self) {
        let looping = {
            let mut control = self.control();
            control.stopping = true;
            let _ = control.quit.send(true);
            for (_, waiter) in control.waiters.drain(..) {
                let _ = waiter.send(());
            }
            control.looping.take()
        };
        self.wake();
        if let Some(looping) = looping {
            let _ = looping.await;
        }
        RUNNING.lock().unwrap_or_else(PoisonError::into_inner).retain(|r| !Arc::ptr_eq(&r.0, &self.0));
        self.close().await;
    }

    async fn run_loop(&self) {
        let options = &self.0.options;
        let idle_ms = options.idle_ms.unwrap_or(20);
        let max_idle_ms = idle_ms.max(options.max_idle_ms.unwrap_or(500));
        let retry_ms = options.retry_ms.unwrap_or(200);
        let max_retry_ms = retry_ms.max(options.max_retry_ms.unwrap_or(30_000));
        let mut failures: u32 = 0;
        let mut quiet = idle_ms;
        while !self.stopping() {
            let pass = {
                let mut control = self.control();
                control.changed = false;
                control.passes += 1;
                control.passes
            };
            let mut pause = idle_ms;
            match self.pass().await {
                Ok(passed) => {
                    match passed {
                        Passed::Standby => pause = retry_ms,
                        Passed::Published => quiet = idle_ms,
                        Passed::Nothing => {
                            pause = quiet;
                            quiet = (quiet * 2).min(max_idle_ms);
                        }
                    }
                    failures = 0;
                }
                Err(error) => {
                    if !self.stopping() {
                        self.log(&format!("relay {}: {}; retrying", self.0.name, describe(&error)));
                        if let Some(on_error) = &options.on_error {
                            on_error(&error);
                        }
                    }
                    failures += 1;
                    pause = (retry_ms.saturating_mul(1u64 << (failures - 1).min(20))).min(max_retry_ms);
                }
            }
            let has_session = self.0.session.lock().await.is_some();
            let wait = {
                let mut control = self.control();
                let waiters: Vec<(u64, oneshot::Sender<()>)> = control.waiters.drain(..).collect();
                for (after, waiter) in waiters {
                    if after < pass {
                        let _ = waiter.send(());
                    } else {
                        control.waiters.push((after, waiter));
                    }
                }
                if !control.stopping && control.waiters.is_empty() {
                    control.idle = pause > idle_ms && failures == 0 && has_session;
                    let ms = if control.idle && control.changed { idle_ms } else { pause };
                    let (tx, rx) = oneshot::channel();
                    control.wake = Some(tx);
                    Some((ms, rx))
                } else {
                    None
                }
            };
            if let Some((ms, rx)) = wait {
                let _ = tokio::time::timeout(Duration::from_millis(ms), rx).await;
                let mut control = self.control();
                control.wake = None;
                control.idle = false;
            }
        }
    }

    async fn pass(&self) -> Result<Passed, Error> {
        let mut published = false;
        loop {
            if self.stopping() {
                return Ok(if published { Passed::Published } else { Passed::Nothing });
            }
            let polled = self.poll_once().await?;
            if let PollResult::Published { count, .. } = polled {
                if count > 0 {
                    published = true;
                }
            }
            let done = match polled {
                PollResult::Standby => true,
                PollResult::Published { caught_up, .. } => caught_up,
            };
            if done {
                if let Some(after) = &self.0.options.after_pass {
                    after(self.signal()).await?;
                }
                return Ok(match polled {
                    PollResult::Standby => Passed::Standby,
                    _ if published => Passed::Published,
                    _ => Passed::Nothing,
                });
            }
        }
    }

    async fn hook(&self, hook: Option<Hook>) {
        let Some(hook) = hook else { return };
        if let Err(error) = hook(self.signal()).await {
            self.log(&format!("relay {}: settling: {}", self.0.name, describe(&error)));
            if let Some(on_error) = &self.0.options.on_error {
                on_error(&error);
            }
        }
    }

    pub async fn close(&self) {
        let session = self.0.session.lock().await.take();
        let standby = self.0.standby.lock().await.take();
        if let Some(session) = session {
            end(session.client).await;
        }
        if let Some(standby) = standby {
            end(standby).await;
        }
    }

    async fn open(&self) -> Result<Option<Session>, Error> {
        let kept = self.0.standby.lock().await.take();
        let fresh = kept.is_none();
        let client = match kept {
            Some(client) => client,
            None => (self.0.options.connect)().await?,
        };
        match self.open_on(&client, fresh).await {
            Ok(Some(position)) => Ok(Some(Session { client, position, saved_at: Instant::now() })),
            Ok(None) => {
                let mut standby = self.0.standby.lock().await;
                if self.stopping() || standby.is_some() {
                    drop(standby);
                    end(client).await;
                } else {
                    *standby = Some(client);
                }
                Ok(None)
            }
            Err(error) => {
                end(client).await;
                Err(error)
            }
        }
    }

    async fn open_on(&self, client: &Db, fresh: bool) -> Result<Option<Position>, Error> {
        if fresh {
            let recovery = client.query_opt("SELECT pg_is_in_recovery() AS standby", &[]).await?;
            if recovery.and_then(|r| r.bool("standby")) != Some(false) {
                return Err(Error::other("connected to a standby; the relay needs the primary"));
            }
        }
        let lease = client
            .query_opt("SELECT pg_try_advisory_lock(hashtextextended('mados.outbox-relay:' || current_schema() || ':' || $1, 0)) AS held", &[Param::from(self.0.name.as_str())])
            .await?;
        if lease.and_then(|r| r.bool("held")) != Some(true) {
            return Ok(None);
        }
        client
            .query("INSERT INTO outbox_relay_positions (relay, base) VALUES ($1, $2::text::pg_snapshot) ON CONFLICT (relay) DO NOTHING", &[Param::from(self.0.name.as_str()), Param::from(BEGINNING)])
            .await?;
        let saved = client
            .query_opt(
                "SELECT base::text AS base, target::text AS target, after_txid::text AS after_txid, after_seq::text AS after_seq
         FROM outbox_relay_positions WHERE relay = $1",
                &[Param::from(self.0.name.as_str())],
            )
            .await?;
        let Some(row) = saved else { return Err(Error::other(format!("no saved position for relay {}", self.0.name))) };
        let base = row.string("base");
        let target = row.str("target");
        let after_txid = row.string("after_txid");
        let after_seq = row.string("after_seq");
        let number = |text: &str| text.parse::<u64>().map_err(|_| Error::other(format!("Cannot convert {text} to a BigInt")));
        let position = Position { base: parse_snapshot(&base)?, base_text: base.clone(), target: target.clone(), after: RowPosition { txid: number(&after_txid)?, seq: number(&after_seq)? } };
        self.log(&format!("relay {}: loaded position base={base} target={} after={after_txid}/{after_seq}", self.0.name, target.as_deref().unwrap_or("-")));
        Ok(Some(position))
    }

    async fn drop_session(&self, what: &str, error: &Error) {
        self.log(&format!("relay {}: {what} failed: {}; reconnecting", self.0.name, describe(error)));
        self.close().await;
    }
}
