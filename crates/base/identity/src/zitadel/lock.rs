// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use madops_base_core::db::Database;
use madops_base_core::params;

use super::client::Fail;

const LOCK_WAIT: &str = "60s";

#[derive(Clone, Default)]
pub struct SignInLock {
    database: Option<Database>,
    turns: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl SignInLock {
    pub fn on(database: Database) -> Self {
        Self { database: Some(database), ..Self::default() }
    }

    pub async fn run<T, F, Fut>(&self, key: &str, work: F) -> Result<T, Fail>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, Fail>>,
    {
        let Some(database) = &self.database else { return work().await };
        let turn = self.turns.lock().unwrap_or_else(PoisonError::into_inner).entry(key.to_owned()).or_default().clone();
        let _turn = turn.lock().await;
        let held = Database::borrow(&database.migrator).await?;
        let mut broken = false;
        let result = async {
            held.batch(&format!("SET lock_timeout = '{LOCK_WAIT}'")).await?;
            held.execute("SELECT pg_advisory_lock(hashtextextended($1, 0))", params![key]).await?;
            let done = work().await;
            if held.execute("SELECT pg_advisory_unlock(hashtextextended($1, 0))", params![key]).await.is_err() {
                broken = true;
            }
            done
        }
        .await;
        if !broken && held.batch("RESET lock_timeout").await.is_err() {
            broken = true;
        }
        if broken {
            let _ = held.begin("SELECT 1").await;
        }
        result
    }
}
