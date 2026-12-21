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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IndexName {
    Records,
    Messages,
    State,
}

impl IndexName {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Records => "records",
            Self::Messages => "messages",
            Self::State => "state",
        }
    }
}

pub const INDEXES: [IndexName; 3] = [IndexName::Records, IndexName::Messages, IndexName::State];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchIndexOptions {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub prefix: String,
}

pub fn index_uid(options: &SearchIndexOptions, name: IndexName) -> String {
    format!("{}_{}", options.prefix, name.as_str())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeiliError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl MeiliError {
    pub fn new(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { status, code: code.into(), message: message.into() }
    }

    pub fn is(&self, code: &str) -> bool {
        self.code == code
    }
}

impl std::fmt::Display for MeiliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Meilisearch {} {}: {}", self.status, self.code, self.message)
    }
}

impl std::error::Error for MeiliError {}

impl From<MeiliError> for Error {
    fn from(error: MeiliError) -> Self {
        Error::other(error.to_string())
    }
}

pub fn quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexQuery {
    pub q: String,
    pub filter: String,
    pub attributes_to_search_on: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OneSearch {
    pub q: String,
    pub filter: String,
    pub limit: usize,
    pub attributes_to_retrieve: Vec<String>,
    pub attributes_to_search_on: Vec<String>,
    pub matching_strategy: String,
}

#[async_trait]
pub trait SearchIndex: Send + Sync {
    async fn search(&self, name: IndexName, query: OneSearch) -> Result<Vec<JsonObject>, MeiliError>;
    async fn multi_search(&self, name: IndexName, queries: &[IndexQuery], limit: usize, retrieve: &[String]) -> Result<Vec<JsonObject>, MeiliError>;
    async fn delete_documents(&self, name: IndexName, ids: &[String]) -> Result<(), MeiliError>;
}

pub fn register_search_index(seams: &Seams, index: Arc<dyn SearchIndex>) {
    seams.put::<dyn SearchIndex>(index);
}

pub fn search_index_of(seams: &Seams) -> Option<Arc<dyn SearchIndex>> {
    seams.find::<dyn SearchIndex>()
}

pub async fn search_index(index: &dyn SearchIndex, name: IndexName, queries: &[IndexQuery], limit: usize, retrieve: &[String]) -> Result<Vec<JsonObject>, Error> {
    if queries.is_empty() {
        return Ok(Vec::new());
    }
    match index.multi_search(name, queries, limit, retrieve).await {
        Ok(hits) => Ok(hits),
        Err(error) if error.is("index_not_found") || error.is("invalid_search_filter") => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

pub async fn delete_documents(index: &dyn SearchIndex, name: IndexName, ids: &[String]) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    match index.delete_documents(name, ids).await {
        Err(error) if !error.is("index_not_found") => Err(error.into()),
        _ => Ok(()),
    }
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
