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
    fn new(brand: &[&str], service: &str, domain: &[&str]) -> Self {
        let title = brand.concat();
        let id = title.to_ascii_lowercase();
        let base = format!("https://{service}.{}.com", domain.concat().to_ascii_lowercase());
        Self { id, title, base }
    }
}

pub(super) static FUNNELS: LazyLock<Crm> = LazyLock::new(|| Crm::new(&["Go", "High", "Level"], "services", &["Lead", "Connector", "HQ"]));
pub(super) static HUBSPOT: LazyLock<Crm> = LazyLock::new(|| Crm::new(&["Hub", "Spot"], "api", &["Hub", "API"]));

pub static SOURCES: LazyLock<[&str; 2]> = LazyLock::new(|| [&FUNNELS.id, &HUBSPOT.id]);

pub fn source_title(name: &str) -> &'static str {
    if name == FUNNELS.id { &FUNNELS.title } else { &HUBSPOT.title }
}

pub struct SourceKeys {
    pub business_id: bool,
    pub parent_id: bool,
    pub hint: &'static str,
}

pub fn source_keys(name: &str) -> SourceKeys {
    if name == FUNNELS.id {
        SourceKeys {
            business_id: true,
            parent_id: true,
            hint: "A private integration token made in the sub-account's settings there, with that sub-account's id. A parent account's token works too, with the parent account's id: you then choose the sub-account.",
        }
    } else {
        SourceKeys { business_id: false, parent_id: false, hint: "A private app's access token, with read access to Contacts, Companies, deals, notes, tasks and owners." }
    }
}

pub const SOURCE_KINDS: [&str; 6] = ["company", "contact", "opportunity", "appointment", "note", "task"];
pub const SOURCE_FIELD_TYPES: [&str; 11] = ["text", "long-text", "number", "money", "date", "checkbox", "single-choice", "multiple-choice", "phone", "email", "link"];
pub const DND_CHANNELS: [&str; 5] = ["sms", "email", "call", "whatsapp", "facebook"];

#[derive(Debug)]
pub enum SourceError {
    Unavailable { message: String, retry_after_ms: i64 },
    Refusal(String),
    Other(Error),
}

impl SourceError {
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable { message: message.into(), retry_after_ms: 60_000 }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Unavailable { message, .. } | Self::Refusal(message) => message.clone(),
            Self::Other(error) => error.to_string(),
        }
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
