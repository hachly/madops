// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use madops_base_core::db::{Database, Db};
use madops_base_core::error::Error;
use madops_base_core::json::JsonObject;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};

pub const RELAY: &str = "search.index";

#[derive(Clone, Debug, Default)]
pub struct SearchFilter {
    pub subs: Vec<String>,
    pub free: Vec<String>,
    pub assigned: Vec<String>,
    pub viewer: Option<String>,
    pub channel: Option<String>,
    pub from: Option<i64>,
    pub to: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct IndexQuery {
    pub q: String,
    pub filter: SearchFilter,
    pub attributes_to_search_on: Vec<String>,
}

#[async_trait]
pub trait SearchIndex: Send + Sync {
    async fn search(&self, index: SourceIndex, queries: &[IndexQuery], limit: usize, retrieve: &[&str]) -> Result<Vec<JsonObject>, Error>;
    async fn delete_documents(&self, index: SourceIndex, ids: &[String]) -> Result<(), Error>;
}

pub fn register_search_index(seams: &Seams, index: Arc<dyn SearchIndex>) {
    seams.put::<dyn SearchIndex>(index);
}

pub fn search_index_of(seams: &Seams) -> Option<Arc<dyn SearchIndex>> {
    seams.find::<dyn SearchIndex>()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceIndex {
    Records,
    Messages,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPlace {
    pub sub_account_id: String,
    pub account_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keyset {
    pub sub: String,
    pub acct: String,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeysetKind {
    pub sub: String,
    pub acct: String,
    pub kind: String,
    pub id: String,
}

#[async_trait]
pub trait SearchSource: Send + Sync {
    fn index(&self) -> SourceIndex;
    fn takes(&self, kind: &str) -> bool;
    async fn documents(&self, db: &Db, place: &SearchPlace, kind: &str, ids: &[String], hidden: &[String]) -> Result<Vec<JsonObject>, Error>;
    async fn every(&self, db: &Db, after: Option<&Keyset>, limit: i64, sub: Option<&str>) -> Result<Vec<KeysetKind>, Error>;
    async fn count(&self, _db: &Db) -> Result<Option<i64>, Error> {
        Ok(None)
    }
}

static SOURCES: RwLock<Vec<Arc<dyn SearchSource>>> = RwLock::new(Vec::new());

pub fn register_search_source(source: Arc<dyn SearchSource>) {
    let mut held = SOURCES.write().unwrap_or_else(PoisonError::into_inner);
    if !held.iter().any(|s| Arc::ptr_eq(s, &source)) {
        held.push(source);
    }
}

pub fn search_sources() -> Vec<Arc<dyn SearchSource>> {
    SOURCES.read().unwrap_or_else(PoisonError::into_inner).clone()
}

#[derive(Clone, Default)]
pub struct SearchFeedOptions {
    pub fresh: Option<bool>,
    pub idle_ms: Option<u64>,
    pub on_error: Option<Arc<dyn Fn(&Error) + Send + Sync>>,
    pub log: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

#[async_trait]
pub trait SearchFeed: Send + Sync {
    async fn settle(&self);
    async fn stop(&self);
    async fn drop_index(&self) -> Result<(), Error>;
}

pub trait SearchFeeds: Send + Sync {
    fn start(&self, database: &Database, options: SearchFeedOptions) -> Arc<dyn SearchFeed>;
}

pub fn register_search_feeds(seams: &Seams, feeds: Arc<dyn SearchFeeds>) {
    seams.put::<dyn SearchFeeds>(feeds);
}

pub fn start_search_feed(seams: &Seams, database: &Database, options: SearchFeedOptions) -> Result<Arc<dyn SearchFeed>, Error> {
    let feeds = seams.find::<dyn SearchFeeds>().ok_or_else(|| Error::other("No search feed is registered: the search crate provides it"))?;
    Ok(feeds.start(database, options))
}
