// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use madops_base::db::{Database, Param, Row};
use madops_base::error::Error;
use madops_base::record::text;
use madops_base::seams::engine::{BatchProgress, ScopedBatchJob, ScopedBatchSource};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;

use crate::tools::import::{IMPORT_START, IMPORT_STEP};

const MATCH: &str = "sub_account_id = $1 AND account_id = $2 AND id = $3";
const ACTIVE: &str = "status IN ('queued', 'running')";

struct LeasedImport {
    database: Database,
    id: String,
    sub_account_id: String,
    account_id: String,
    entry_id: String,
    tenant: TenantContext,
    surface: Surface,
    approved: bool,
    lease: Mutex<String>,
    seconds: i64,
}

impl LeasedImport {
    fn lease(&self) -> String {
        self.lease.lock().map(|l| l.clone()).unwrap_or_default()
    }

    fn key(&self) -> Vec<Param> {
        vec![text(&self.sub_account_id), text(&self.account_id), text(&self.id), text(self.lease())]
    }
}

#[async_trait]
impl ScopedBatchJob for LeasedImport {
    fn id(&self) -> &str {
        &self.id
    }

    fn entry_id(&self) -> &str {
        &self.entry_id
    }

    fn tenant(&self) -> &TenantContext {
        &self.tenant
    }

    fn surface(&self) -> Surface {
        self.surface
    }

    fn approved(&self) -> bool {
        self.approved
    }

    async fn progress(&self) -> Result<BatchProgress, Error> {
        let key = self.key();
        let state = self
            .database
            .system(|db| async move {
                Ok(db
                    .query_opt(&format!("SELECT {ACTIVE} AS active, claimed_until = $4::timestamptz AS held, next_row FROM opportunity_imports WHERE {MATCH}"), &key)
                    .await?)
            })
            .await?;
        let Some(state) = state.filter(|s| s.bool("active") == Some(true)) else { return Ok(BatchProgress::Finished) };
        Ok(if state.bool("held") == Some(true) { BatchProgress::Ready { cursor: state.i64("next_row").unwrap_or(0) } } else { BatchProgress::Reclaimed })
    }

    async fn renew(&self) -> Result<bool, Error> {
        let mut key = self.key();
        key.push(text(self.seconds.to_string()));
        let next = self
            .database
            .system(|db| async move {
                Ok(db
                    .query_opt(
                        &format!(
                            "UPDATE opportunity_imports SET claimed_until = clock_timestamp() + make_interval(secs => $5)
          WHERE {MATCH} AND claimed_until = $4::timestamptz AND {ACTIVE} RETURNING claimed_until::text AS lease"
                        ),
                        &key,
                    )
                    .await?)
            })
            .await?;
        let Some(next) = next else { return Ok(false) };
        if let Ok(mut lease) = self.lease.lock() {
            *lease = next.string("lease");
        }
        Ok(true)
    }

    async fn release(&self) -> Result<(), Error> {
        let key = self.key();
        self.database
            .system(|db| async move {
                db.execute(&format!("UPDATE opportunity_imports SET claimed_until = NULL WHERE {MATCH} AND claimed_until = $4::timestamptz"), &key).await?;
                Ok(())
            })
            .await
    }

    async fn fail(&self, cursor: i64, reason: &str) -> Result<(), Error> {
        let mut key = self.key();
        key.push(text(cursor.to_string()));
        key.push(text(reason));
        self.database
            .system(|db| async move {
                db.execute(
                    &format!(
                        "UPDATE opportunity_imports SET status = 'finished', rejected = rejected + (rows - next_row), next_row = rows,
          error = $6, content = NULL, row_ends = NULL, finished_at = now()
          WHERE {MATCH} AND claimed_until = $4::timestamptz AND next_row = $5 AND {ACTIVE}"
                    ),
                    &key,
                )
                .await?;
                Ok(())
            })
            .await
    }
}

fn leased(database: &Database, row: &Row, seconds: i64) -> Option<Arc<dyn ScopedBatchJob>> {
    let kind = PrincipalKind::parse(&row.string("created_by_kind"))?;
    let surface = Surface::parse(&row.string("surface"))?;
    let principal = Principal { kind, id: row.string("created_by_id"), on_behalf_of: row.str("on_behalf_of") };
    let sub_account_id = row.string("sub_account_id");
    let account_id = row.string("account_id");
    let permission_version = row.string("permission_version").parse::<f64>().map_or(0, |v| v as i64);
    Some(Arc::new(LeasedImport {
        database: database.clone(),
        id: row.string("id"),
        tenant: TenantContext::new(account_id.clone(), Some(sub_account_id.clone()), principal, permission_version),
        sub_account_id,
        account_id,
        entry_id: row.string("entry_id"),
        surface,
        approved: row.bool("approved").unwrap_or(false),
        lease: Mutex::new(row.string("lease")),
        seconds,
    }))
}

pub struct OpportunityImportJobs;

#[async_trait]
impl ScopedBatchSource for OpportunityImportJobs {
    fn operation_prefix(&self) -> &str {
        "opportunities.import"
    }

    fn started_by(&self) -> &str {
        IMPORT_START
    }

    fn step_tool(&self) -> &str {
        IMPORT_STEP
    }

    async fn claim(&self, database: &Database, lease_seconds: i64) -> Result<Vec<Arc<dyn ScopedBatchJob>>, Error> {
        let seconds = lease_seconds.max(300);
        let found = database
            .system(|db| async move {
                Ok(db
                    .query(
                        "WITH candidates AS (
         SELECT x.sub_account_id, x.account_id, x.id FROM opportunity_imports x
          WHERE x.status IN ('queued', 'running') AND x.entry_id IS NOT NULL AND (x.claimed_until IS NULL OR x.claimed_until < now())
         UNION ALL
         SELECT x.sub_account_id, x.account_id, x.id FROM activity_log_open o
           JOIN opportunity_imports x ON x.account_id = o.account_id AND x.entry_id = o.entry_id
          WHERE x.status IN ('finished', 'cancelled') AND (x.claimed_until IS NULL OR x.claimed_until < now())
       )
       UPDATE opportunity_imports j SET claimed_until = clock_timestamp() + make_interval(secs => $1)
        WHERE (j.sub_account_id, j.account_id, j.id) IN (
          SELECT x.sub_account_id, x.account_id, x.id FROM candidates c JOIN opportunity_imports x USING (sub_account_id, account_id, id)
           WHERE x.claimed_until IS NULL OR x.claimed_until < now()
           ORDER BY x.created_at LIMIT 10 FOR UPDATE OF x SKIP LOCKED)
        RETURNING j.sub_account_id, j.account_id, j.id, j.entry_id, j.created_by_kind, j.created_by_id, j.on_behalf_of,
          j.permission_version::text, j.surface, j.approved, j.claimed_until::text AS lease",
                        &[text(seconds.to_string())],
                    )
                    .await?)
            })
            .await?;
        Ok(found.iter().filter_map(|row| leased(database, row, seconds)).collect())
    }
}
