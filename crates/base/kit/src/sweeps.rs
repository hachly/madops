// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use deadpool_postgres::Pool;
use madops_base_core::db::Database;
use madops_base_core::error::Error;
use madops_base_runtime::failures::sweep_failures;
use madops_base_runtime::operations::{sweep_attempts, sweep_inbound_requests, sweep_operations};
use tokio::task::JoinHandle;

pub struct OperationSweep(JoinHandle<()>);

impl OperationSweep {
    pub fn stop(&self) {
        self.0.abort();
    }
}

pub fn schedule_operation_sweep(pool: Pool, interval_ms: Option<u64>, on_error: Option<Arc<dyn Fn(&Error) + Send + Sync>>) -> OperationSweep {
    let every = Duration::from_millis(interval_ms.unwrap_or(60_000));
    OperationSweep(tokio::spawn(async move {
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        loop {
            ticks.tick().await;
            let report = |error: Error| {
                if let Some(on_error) = &on_error {
                    on_error(&error);
                }
            };
            let (operations, attempts, inbound, failures) = futures::join!(
                async {
                    let db = Database::borrow(&pool).await?;
                    sweep_operations(&db, None, None).await.map(|_| ())
                },
                async {
                    let db = Database::borrow(&pool).await?;
                    sweep_attempts(&db, None, None).await.map(|_| ())
                },
                async {
                    let db = Database::borrow(&pool).await?;
                    sweep_inbound_requests(&db).await.map(|_| ())
                },
                async {
                    let db = Database::borrow(&pool).await?;
                    sweep_failures(&db).await.map(|_| ())
                },
            );
            for done in [operations, attempts, inbound, failures] {
                if let Err(error) = done {
                    report(error);
                }
            }
        }
    }))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JournalGaps {
    pub tools: Vec<String>,
    pub unapplied: Vec<String>,
}

pub async fn journal_gaps(migrator: &Pool, registry: Option<&madops_base_runtime::Registry>) -> Result<JournalGaps, Error> {
    let db = Database::borrow(migrator).await?;
    let rows = db.query("SELECT event_type, (applier IS NOT NULL) AS applies FROM recovery.journal_types ORDER BY event_type", &[]).await?;
    let kept: std::collections::HashMap<String, bool> = rows.iter().map(|row| (row.string("event_type"), row.bool("applies") == Some(true))).collect();
    let mut tools = Vec::new();
    for tool in registry.map(|r| r.tools()).unwrap_or_default() {
        let Some(("journaled", journaled)) = tool.ends_access else { continue };
        match kept.get(journaled) {
            None => tools.push(format!("{} ends access with {journaled}, which recovery.journal_types does not list, so a restore brings that access back.", tool.name)),
            Some(false) => tools.push(format!("{} ends access with {journaled}, which the journal keeps with no applier, so a restore brings that access back.", tool.name)),
            Some(true) => {}
        }
    }
    let unapplied = rows.iter().filter(|row| row.bool("applies") != Some(true)).map(|row| row.string("event_type")).collect();
    Ok(JournalGaps { tools, unapplied })
}
