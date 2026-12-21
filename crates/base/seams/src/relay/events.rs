// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakenAnswer {
    pub status: u16,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TakenBegin {
    Run,
    Running,
    Different,
    Answered(TakenAnswer),
}

#[async_trait]
pub trait TakenEvents: Send + Sync {
    async fn begin(&self, id: &str, digest: &str) -> Result<TakenBegin, Error>;
    async fn finish(&self, id: &str, answer: Option<TakenAnswer>) -> Result<(), Error>;
}

pub fn taken_events(seams: &Seams) -> Result<Arc<dyn TakenEvents>, Error> {
    seams.find::<dyn TakenEvents>().ok_or_else(|| Error::other("No relay event store is registered: the platform crate provides it"))
}
