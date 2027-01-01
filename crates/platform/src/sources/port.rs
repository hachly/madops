// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::error::Error;
use serde_json::Value;

pub(super) struct Crm {
    pub id: String,
    pub title: String,
    pub base: String,
}

impl Crm {
    fn new(title: &str, service: &str, domain: &str) -> Self {
        let id = title.to_ascii_lowercase();
        let base = format!("https://{service}.{domain}.com");
        Self { id, title: title.to_owned(), base }
    }
}

pub(super) static FUNNELS: LazyLock<Crm> = LazyLock::new(|| Crm::new("GoHighLevel", "services", "leadconnectorhq"));
pub(super) static HUBSPOT: LazyLock<Crm> = LazyLock::new(|| Crm::new("HubSpot", "api", "hubapi"));

pub static SOURCES: LazyLock<[&str; 2]> = LazyLock::new(|| [&FUNNELS.id, &HUBSPOT.id]);

pub fn source_title(name: &str) -> &'static str {
    if name == FUNNELS.id { &FUNNELS.title } else { &HUBSPOT.title }
}

pub struct SourceKeys {
    pub business_id: bool,
    pub hint: &'static str,
}

pub fn source_keys(name: &str) -> SourceKeys {
    if name == FUNNELS.id {
        SourceKeys {
            business_id: true,
            hint: "A private integration token made in the sub-account's own settings there, with that sub-account's id. Let it view Contacts, Businesses, Opportunities, Calendars, Calendar Events, Users, Locations, Custom fields and Custom values, and Conversation Messages for the messages, calls and recordings.",
        }
    } else {
        SourceKeys { business_id: false, hint: "A private app's access token, with read access to Contacts, Companies, deals, notes, tasks and owners." }
    }
}

pub const SOURCE_KINDS: [&str; 9] = ["company", "contact", "opportunity", "appointment", "note", "task", "message", "call", RECORDINGS];
pub const RECORDINGS: &str = "recording";
pub const SOURCE_FIELD_TYPES: [&str; 12] = ["text", "long-text", "number", "money", "date", "datetime", "checkbox", "single-choice", "multiple-choice", "phone", "email", "link"];

#[derive(Debug)]
pub enum SourceError {
    Unavailable { message: String, retry_after_ms: i64 },
    Refusal(String),
    Lacks(String),
    Other(Error),
}

pub fn lacks(permission: &str) -> String {
    format!("the key lacks the permission \"{permission}\"")
}

impl SourceError {
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable { message: message.into(), retry_after_ms: 60_000 }
    }
}

impl From<Error> for SourceError {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

#[async_trait]
pub trait ImportSource: Send + Sync {
    fn name(&self) -> &'static str;
    async fn connect(&self, credential: &Value) -> Result<Value, SourceError>;
    async fn setup(&self, credential: &Value) -> Result<Value, SourceError>;
    async fn page(&self, credential: &Value, kind: &str, cursor: Option<&str>) -> Result<Value, SourceError>;
}

pub type ImportSources = BTreeMap<String, Arc<dyn ImportSource>>;
