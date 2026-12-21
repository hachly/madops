// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::db::Database;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use madops_base_core::tenant::TenantContext;
use madops_base_core::tool::Surface;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchProgress {
    Ready { cursor: i64 },
    Finished,
    Reclaimed,
}

#[async_trait]
pub trait ScopedBatchJob: Send + Sync {
    fn id(&self) -> &str;
    fn entry_id(&self) -> &str;
    fn tenant(&self) -> &TenantContext;
    fn surface(&self) -> Surface;
    fn approved(&self) -> bool;
    async fn progress(&self) -> Result<BatchProgress, Error>;
    async fn renew(&self) -> Result<bool, Error>;
    async fn release(&self) -> Result<(), Error>;
    async fn fail(&self, cursor: i64, reason: &str) -> Result<(), Error>;
}

#[async_trait]
pub trait ScopedBatchSource: Send + Sync {
    fn operation_prefix(&self) -> &str;
    fn started_by(&self) -> &str;
    fn step_tool(&self) -> &str;
    async fn claim(&self, database: &Database, lease_seconds: i64) -> Result<Vec<Arc<dyn ScopedBatchJob>>, Error>;
}

pub fn add_scoped_batch_source(seams: &Seams, source: Arc<dyn ScopedBatchSource>) {
    seams.add::<dyn ScopedBatchSource>(source);
}

pub fn scoped_batch_sources(seams: &Seams) -> Vec<Arc<dyn ScopedBatchSource>> {
    seams.all::<dyn ScopedBatchSource>()
}
