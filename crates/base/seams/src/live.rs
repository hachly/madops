// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use madops_base_core::db::Database;
use madops_base_core::error::Error;
use madops_base_core::json::{JsonObject, stringify};
use madops_base_core::script::Stopped;
use madops_base_core::seams::Seams;
use madops_base_core::tool::BoxFuture;
use madops_base_kit::outbox::{EventBody, OutboxEvent};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::copying::digest;

pub const LIVE_NAMESPACE: &str = "live";
pub const LIVE_RELAY: &str = "live.updates";
pub const MANY_AT_ONCE: usize = 100;
pub const LIVE_TOKEN_SECONDS: i64 = 300;

pub const NOTIFIED: &str = "platform.notified";
pub const NEEDS_ATTENTION: &str = "platform.needs-attention";
pub const CONVERSATION_READ: &str = "conversation-read";
const APART: [&str; 3] = [NOTIFIED, NEEDS_ATTENTION, CONVERSATION_READ];

pub fn live_feed(sub_account_id: &str) -> String {
    format!("{LIVE_NAMESPACE}:{sub_account_id}")
}

pub fn own_feed(sub_account_id: &str, user_id: &str) -> String {
    format!("{}.{user_id}", live_feed(sub_account_id))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveChange {
    pub kind: String,
    pub id: String,
    pub version: i64,
    pub tombstone: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveNotice {
    pub changes: Vec<LiveChange>,
    pub many: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apart: Vec<LiveChange>,
}

impl LiveNotice {
    pub fn sent(&self) -> Value {
        if self.changes.is_empty() && self.many.is_empty() && !self.apart.is_empty() { json!({ "apart": self.apart }) } else { json!(self) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Publication {
    pub feed: String,
    pub notice: LiveNotice,
    pub key: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountWide {
    pub kinds: BTreeSet<String>,
    pub sub_accounts_of: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceChanges {
    pub account_id: String,
    pub sub_account_id: String,
    pub changes: Vec<LiveChange>,
    pub event_ids: Vec<String>,
}

struct Place {
    account_id: String,
    changes: IndexMap<String, LiveChange>,
    event_ids: Vec<String>,
}

pub fn changes_of(events: &[OutboxEvent], account_wide: Option<&AccountWide>) -> Vec<PlaceChanges> {
    let mut by_sub: IndexMap<&String, Place> = IndexMap::new();
    for event in events {
        let EventBody::Change(change) = &event.body else { continue };
        let places = match &event.sub_account_id {
            Some(sub) => std::slice::from_ref(sub),
            None => match account_wide {
                Some(wide) if wide.kinds.contains(&change.record_kind) => wide.sub_accounts_of.get(&event.account_id).map(Vec::as_slice).unwrap_or_default(),
                _ => continue,
            },
        };
        for sub_account_id in places {
            let place = by_sub.entry(sub_account_id).or_insert_with(|| Place {
                account_id: event.account_id.clone(),
                changes: IndexMap::new(),
                event_ids: Vec::new(),
            });
            place.event_ids.push(event.event_id.clone());
            let id = format!("{}/{}", change.record_kind, change.record_id);
            let mut since = None;
            if let Some(was) = place.changes.get_mut(&id) {
                let first = was.since.unwrap_or(was.version).min(change.version);
                since = Some(first);
                if was.version > change.version || (was.version == change.version && was.tombstone) {
                    was.since = since;
                    continue;
                }
            }
            let next = LiveChange { kind: change.record_kind.clone(), id: change.record_id.clone(), version: change.version, tombstone: change.tombstone, since };
            place.changes.insert(id, next);
        }
    }
    by_sub
        .into_iter()
        .map(|(sub_account_id, place)| PlaceChanges {
            account_id: place.account_id,
            sub_account_id: sub_account_id.clone(),
            changes: place.changes.into_values().collect(),
            event_ids: place.event_ids,
        })
        .collect()
}

pub fn notice_of(changes: &[LiveChange]) -> LiveNotice {
    let mut per_kind: IndexMap<&str, Vec<&LiveChange>> = IndexMap::new();
    for change in changes {
        per_kind.entry(&change.kind).or_default().push(change);
    }
    let mut notice = LiveNotice::default();
    for (kind, list) in per_kind {
        if list.len() > MANY_AT_ONCE {
            notice.many.push(kind.to_owned());
        } else {
            let told = if APART.contains(&kind) { &mut notice.apart } else { &mut notice.changes };
            told.extend(list.into_iter().map(|change| LiveChange { since: None, ..change.clone() }));
        }
    }
    notice
}

pub fn publication_of(feed: &str, changes: &[LiveChange], event_ids: &[String], own: bool) -> Publication {
    let mut sorted: Vec<&String> = event_ids.iter().collect();
    sorted.sort_by(|a, b| madops_base_core::json::js_cmp(a, b));
    let ids = sorted.iter().map(|id| id.as_str()).collect::<Vec<_>>().join(",");
    let hashed = if own { digest::sha256_hex(&format!("{feed}|{ids}")) } else { digest::sha256_hex(&ids) };
    Publication { feed: feed.to_owned(), notice: notice_of(changes), key: hashed[..32].to_owned() }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveTokens {
    pub feed: String,
    pub connection_token: String,
    pub feed_token: String,
    pub expires_at: i64,
}

pub struct LiveTokensFor<'a> {
    pub secret: &'a str,
    pub subject: &'a str,
    pub feed: &'a str,
    pub now: i64,
    pub seconds: Option<i64>,
}

fn signed_jwt(secret: &str, mut claims: JsonObject, subject: &str, iat: i64, exp: i64) -> String {
    claims.insert("sub".into(), Value::String(subject.to_owned()));
    claims.insert("iat".into(), Value::from(iat));
    claims.insert("exp".into(), Value::from(exp));
    let header = digest::base64url(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload = digest::base64url(stringify(&Value::Object(claims)).as_bytes());
    let input = format!("{header}.{payload}");
    let signature = digest::base64url(&digest::hmac_sha256(secret.as_bytes(), input.as_bytes()));
    format!("{input}.{signature}")
}

pub fn live_tokens(input: LiveTokensFor<'_>) -> LiveTokens {
    let iat = input.now.div_euclid(1000);
    let exp = iat + input.seconds.unwrap_or(LIVE_TOKEN_SECONDS);
    let mut channel = JsonObject::new();
    channel.insert("channel".into(), Value::String(input.feed.to_owned()));
    LiveTokens {
        feed: input.feed.to_owned(),
        connection_token: signed_jwt(input.secret, JsonObject::new(), input.subject, iat, exp),
        feed_token: signed_jwt(input.secret, channel, input.subject, iat, exp),
        expires_at: exp * 1000,
    }
}

#[async_trait]
pub trait LivePublisher: Send + Sync {
    async fn publish(&self, publications: &[Publication], stopped: Option<Stopped>) -> Result<(), Error>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnFeedChanges {
    pub sub_account_id: String,
    pub feed: String,
    pub changes: Vec<LiveChange>,
}

pub type OwnFeeds = Arc<dyn Fn(Vec<PlaceChanges>) -> BoxFuture<Result<Vec<OwnFeedChanges>, Error>> + Send + Sync>;

#[derive(Clone)]
pub struct LiveFeedOptions {
    pub publisher: Arc<dyn LivePublisher>,
    pub idle_ms: Option<u64>,
    pub account_wide: Vec<String>,
    pub own_feeds: Option<OwnFeeds>,
    pub on_error: Option<Arc<dyn Fn(&Error) + Send + Sync>>,
    pub log: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

#[async_trait]
pub trait LiveFeed: Send + Sync {
    async fn settle(&self);
    async fn stop(&self);
}

pub trait LiveFeeds: Send + Sync {
    fn start(&self, database: &Database, options: LiveFeedOptions) -> Arc<dyn LiveFeed>;
}

pub fn register_live_publisher(seams: &Seams, publisher: Arc<dyn LivePublisher>) {
    seams.put::<dyn LivePublisher>(publisher);
}

pub fn live_publisher(seams: &Seams) -> Option<Arc<dyn LivePublisher>> {
    seams.find::<dyn LivePublisher>()
}

pub fn register_live_feeds(seams: &Seams, feeds: Arc<dyn LiveFeeds>) {
    seams.put::<dyn LiveFeeds>(feeds);
}

pub fn start_live_feed(seams: &Seams, database: &Database, options: LiveFeedOptions) -> Result<Arc<dyn LiveFeed>, Error> {
    let feeds = seams.find::<dyn LiveFeeds>().ok_or_else(|| Error::other("No live feed is registered: the live crate provides it"))?;
    Ok(feeds.start(database, options))
}
