// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, VecDeque};
use std::future::poll_fn;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use async_trait::async_trait;
use madops_base::clock::SharedClock;
use madops_base::db::{Database, DbError, Param};
use madops_base::error::Error;
use madops_base::identity::jwt::{b64url, b64url_decode};
use madops_base::script::Stopped;
use madops_base::seams::live::{LiveNotice, LivePublisher, Publication};
use madops_base::secrets::MasterKey;
use tokio::sync::broadcast;
use tokio_postgres::{AsyncMessage, Client, NoTls};
use uuid::Uuid;

const CONTEXT: &[u8] = b"madops-live";
const HISTORY_SIZE: usize = 100;
const HISTORY_MS: i64 = 600_000;
const PER_REQUEST: usize = 500;
const PART_BYTES: usize = 5900;
const MAX_PACKET: usize = 8 * 1024 * 1024;

pub struct Hub {
    database: Database,
    address: String,
    key: Arc<dyn MasterKey>,
    clock: SharedClock,
    listener: tokio::sync::Mutex<Weak<Listener>>,
}

impl Hub {
    pub fn new(database: Database, address: String, key: Arc<dyn MasterKey>, clock: SharedClock) -> Self {
        Self {
            database,
            address,
            key,
            clock,
            listener: Default::default(),
        }
    }

    async fn send(&self, publications: &[Publication]) -> Result<(), Error> {
        let mut packets = Vec::new();
        for publication in publications {
            let sealed = self.key.wrap(&serde_json::to_vec(publication)?, CONTEXT).await?;
            if sealed.len() > MAX_PACKET {
                return Err(Error::other("the live notice is too large"));
            }
            let parts = sealed.chunks(PART_BYTES);
            let count = parts.len();
            for (i, part) in parts.enumerate() {
                let remaining = count - i - 1;
                packets.push(format!("{i}:{remaining}:{}", b64url(part)));
            }
        }
        let db = Database::borrow(&self.database.migrator).await?;
        db.query(
            "SELECT pg_notify('madops_live', part) FROM unnest($1::text[]) AS parts(part)",
            &[Param::array(&packets)],
        )
        .await?;
        Ok(())
    }

    pub async fn subscribe(&self, feed: &str) -> Result<Subscription, Error> {
        tokio::time::timeout(Duration::from_secs(5), self.follow(feed))
            .await
            .map_err(|_| Error::other("Timed out connecting to the live updates service."))?
    }

    async fn follow(&self, feed: &str) -> Result<Subscription, Error> {
        let mut current = self.listener.lock().await;
        if let Some(listener) = current.upgrade().filter(|listener| !listener.client.is_closed()) {
            return listener.follow(feed);
        }
        let (client, mut connection) = tokio_postgres::connect(&self.address, NoTls).await.map_err(DbError::from)?;
        tokio::select! {
            result = client.batch_execute("LISTEN madops_live") => result.map_err(DbError::from)?,
            _ = &mut connection => return Err(Error::other("the live updates service cannot be reached")),
        }
        let listener = Arc::new(Listener {
            client,
            channels: Mutex::new(Some(HashMap::new())),
        });
        let weak = Arc::downgrade(&listener);
        let key = self.key.clone();
        let clock = self.clock.clone();
        tokio::spawn(async move {
            let mut pending = Vec::new();
            while let Some(Ok(message)) = poll_fn(|cx| connection.poll_message(cx)).await {
                let AsyncMessage::Notification(note) = message else { continue };
                let Some(listener) = weak.upgrade() else { break };
                let mut fields = note.payload().split(':');
                let Some(index) = fields.next().and_then(|s| s.parse::<usize>().ok()) else {
                    continue;
                };
                let Some(left) = fields.next().and_then(|s| s.parse::<usize>().ok()) else {
                    continue;
                };
                let Some(part) = fields.next().and_then(b64url_decode) else { continue };
                if index == 0 {
                    pending.clear();
                }
                if index.checked_mul(PART_BYTES) != Some(pending.len()) || pending.len() + part.len() > MAX_PACKET {
                    pending.clear();
                    continue;
                }
                pending.extend_from_slice(&part);
                if left == 0 {
                    if let Ok(data) = key.unwrap(&pending, CONTEXT).await
                        && let Ok(publication) = serde_json::from_slice(&data)
                    {
                        listener.deliver(publication, clock.now());
                    }
                    pending.clear();
                }
            }
            if let Some(listener) = weak.upgrade() {
                listener.channels.lock().unwrap_or_else(PoisonError::into_inner).take();
            }
        });
        *current = Arc::downgrade(&listener);
        listener.follow(feed)
    }
}

#[async_trait]
impl LivePublisher for Hub {
    async fn publish(&self, publications: &[Publication], stopped: Option<Stopped>) -> Result<(), Error> {
        for chunk in publications.chunks(PER_REQUEST) {
            if stopped.as_ref().is_some_and(|stop| *stop.borrow()) {
                return Err(Error::other("This operation was aborted"));
            }
            tokio::time::timeout(Duration::from_secs(5), self.send(chunk))
                .await
                .map_err(|_| Error::other("The operation was aborted due to timeout"))??;
        }
        Ok(())
    }
}

struct Listener {
    client: Client,
    channels: Mutex<Option<HashMap<String, Channel>>>,
}

struct Channel {
    epoch: String,
    offset: u64,
    followers: usize,
    keys: VecDeque<(String, i64)>,
    sender: broadcast::Sender<(u64, Arc<LiveNotice>)>,
}

pub struct Subscription {
    listener: Arc<Listener>,
    pub feed: String,
    pub epoch: String,
    pub offset: u64,
    pub receiver: broadcast::Receiver<(u64, Arc<LiveNotice>)>,
}

impl Listener {
    fn follow(self: &Arc<Self>, feed: &str) -> Result<Subscription, Error> {
        let mut guard = self.channels.lock().unwrap_or_else(PoisonError::into_inner);
        let channels = guard.as_mut().ok_or_else(|| Error::other("the live updates service cannot be reached"))?;
        let channel = channels.entry(feed.to_owned()).or_insert_with(|| Channel {
            epoch: Uuid::new_v4().to_string(),
            offset: 0,
            followers: 0,
            keys: VecDeque::new(),
            sender: broadcast::channel(HISTORY_SIZE).0,
        });
        channel.followers += 1;
        Ok(Subscription {
            listener: self.clone(),
            feed: feed.into(),
            epoch: channel.epoch.clone(),
            offset: channel.offset,
            receiver: channel.sender.subscribe(),
        })
    }

    fn deliver(&self, publication: Publication, now: i64) {
        let mut guard = self.channels.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(channel) = guard.as_mut().and_then(|channels| channels.get_mut(&publication.feed)) else {
            return;
        };
        while channel.keys.front().is_some_and(|(_, at)| now - at >= HISTORY_MS) {
            channel.keys.pop_front();
        }
        if channel.keys.iter().any(|(key, _)| *key == publication.key) {
            return;
        }
        if channel.keys.len() == HISTORY_SIZE {
            channel.keys.pop_front();
        }
        channel.keys.push_back((publication.key, now));
        channel.offset += 1;
        let _ = channel.sender.send((channel.offset, Arc::new(publication.notice)));
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut guard = self.listener.channels.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(channels) = guard.as_mut()
            && let Some(channel) = channels.get_mut(&self.feed)
        {
            channel.followers -= 1;
            if channel.followers == 0 {
                channels.remove(&self.feed);
            }
        }
    }
}
