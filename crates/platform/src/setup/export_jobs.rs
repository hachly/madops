// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::db::{Database, Db, Param, Row};
use madops_base::error::Error;
use madops_base::seams::engine::{BatchProgress, ScopedBatchJob, ScopedBatchSource};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use serde_json::{Value, json};

use super::privacy::{EXPORT_START, EXPORT_STEP};

const RUNNING: &str = "account_id = $1 AND id = $2 AND data ->> 'claimedUntil' = $3 AND data ->> 'status' = 'running'";

pub fn asked_by(ctx: &Ctx) -> Value {
    let who = &ctx.tenant.principal;
    json!({
        "kind": who.kind.as_str(),
        "id": who.id,
        "onBehalfOf": who.on_behalf_of,
        "permissionVersion": ctx.tenant.permission_version.to_string(),
        "surface": ctx.surface.as_str(),
        "approved": ctx.approved,
    })
}

struct ExportJob {
    database: Database,
    id: String,
    tenant: TenantContext,
    surface: Surface,
    approved: bool,
    lease: Mutex<String>,
    seconds: i64,
}

impl ExportJob {
    fn key(&self) -> Vec<Param> {
        let lease = self.lease.lock().map(|lease| lease.clone()).unwrap_or_default();
        vec![Param::from(self.tenant.account_id.as_str()), Param::from(self.id.as_str()), Param::from(lease)]
    }

    async fn run(&self, sql: String, more: Vec<Param>) -> Result<Option<Row>, Error> {
        let mut key = self.key();
        key.extend(more);
        self.database.system(|db| async move { Ok(db.query_opt(&sql, &key).await?) }).await
    }
}

#[async_trait]
impl ScopedBatchJob for ExportJob {
    fn id(&self) -> &str {
        &self.id
    }

    fn entry_id(&self) -> &str {
        &self.id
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
        let state = self
            .run("SELECT data ->> 'status' = 'running' AS running, data ->> 'claimedUntil' = $3 AS held, coalesce(data ->> 'step', '0')::bigint AS step FROM platform_objects WHERE account_id = $1 AND id = $2".into(), vec![])
            .await?
            .filter(|state| state.bool("running") == Some(true));
        Ok(match state {
            None => BatchProgress::Finished,
            Some(state) if state.bool("held") == Some(true) => BatchProgress::Ready { cursor: state.i64("step").unwrap_or(0) },
            Some(_) => BatchProgress::Reclaimed,
        })
    }

    async fn renew(&self) -> Result<bool, Error> {
        let sql = format!(
            "UPDATE platform_objects SET data = data || jsonb_build_object('claimedUntil', (clock_timestamp() + make_interval(secs => $4))::text) WHERE {RUNNING} RETURNING data ->> 'claimedUntil' AS lease"
        );
        let Some(next) = self.run(sql, vec![Param::from(self.seconds)]).await? else { return Ok(false) };
        if let Ok(mut lease) = self.lease.lock() {
            *lease = next.string("lease");
        }
        Ok(true)
    }

    async fn release(&self) -> Result<(), Error> {
        self.run("UPDATE platform_objects SET data = data - 'claimedUntil' WHERE account_id = $1 AND id = $2 AND data ->> 'claimedUntil' = $3 RETURNING id".into(), vec![]).await?;
        Ok(())
    }

    async fn fail(&self, _cursor: i64, reason: &str) -> Result<(), Error> {
        let sql = format!("UPDATE platform_objects SET data = data - 'walk' || jsonb_build_object('status', 'failed', 'error', $4::text) WHERE {RUNNING} RETURNING id");
        self.run(sql, vec![Param::from(reason)]).await?;
        Ok(())
    }
}

fn job_of(database: &Database, row: &Row, seconds: i64) -> Option<Arc<dyn ScopedBatchJob>> {
    let by = row.value("by");
    let text = |key: &str| by.get(key).and_then(Value::as_str).map(str::to_owned);
    let principal = Principal { kind: PrincipalKind::parse(&text("kind")?)?, id: text("id")?, on_behalf_of: text("onBehalfOf") };
    let version = text("permissionVersion")?.parse().ok()?;
    Some(Arc::new(ExportJob {
        database: database.clone(),
        id: row.string("id"),
        tenant: TenantContext::new(row.string("account_id"), row.str("sub_account_id"), principal, version),
        surface: Surface::parse(&text("surface")?)?,
        approved: by.get("approved") == Some(&Value::Bool(true)),
        lease: Mutex::new(row.string("lease")),
        seconds,
    }))
}

pub struct ExportJobs;

#[async_trait]
impl ScopedBatchSource for ExportJobs {
    fn operation_prefix(&self) -> &str {
        "data-export"
    }

    fn started_by(&self) -> &str {
        EXPORT_START
    }

    fn step_tool(&self) -> &str {
        EXPORT_STEP
    }

    async fn claim(&self, database: &Database, lease_seconds: i64) -> Result<Vec<Arc<dyn ScopedBatchJob>>, Error> {
        let seconds = lease_seconds.max(300);
        let found = database
            .system(|db| async move {
                Ok(db
                    .query(
                        "WITH waiting AS (
         SELECT x.account_id, x.id FROM platform_objects x WHERE x.kind = 'data-export' AND x.data ->> 'status' = 'running'
         UNION
         SELECT x.account_id, x.id FROM activity_log_open o JOIN platform_objects x ON x.account_id = o.account_id AND x.id = o.entry_id WHERE x.kind = 'data-export'
       )
       UPDATE platform_objects j SET data = j.data || jsonb_build_object('claimedUntil', (clock_timestamp() + make_interval(secs => $1))::text)
        WHERE (j.account_id, j.id) IN (
          SELECT x.account_id, x.id FROM waiting w JOIN platform_objects x USING (account_id, id)
           WHERE x.deleted_at IS NULL AND x.data ? 'by' AND coalesce((x.data ->> 'claimedUntil')::timestamptz, '-infinity') < now()
           ORDER BY x.created_at LIMIT 4 FOR UPDATE OF x SKIP LOCKED)
        RETURNING j.account_id, j.id, j.sub_account_id, j.data -> 'by' AS by, j.data ->> 'claimedUntil' AS lease",
                        &[Param::from(seconds)],
                    )
                    .await?)
            })
            .await?;
        Ok(found.iter().filter_map(|row| job_of(database, row, seconds)).collect())
    }
}

pub async fn forget_person(db: &Db, account_id: &str, sub_account_id: Option<&str>, contact_id: &str) -> Result<Vec<Row>, Error> {
    let gone = db
        .query(
            "UPDATE platform_objects o SET data = o.data - 'walk' || jsonb_build_object('status', 'failed', 'error', 'Someone in this export was erased, so it was deleted. Make a new one.'), version = o.version + 1, updated_at = now()
              WHERE o.account_id = $1 AND o.kind = 'data-export' AND o.deleted_at IS NULL AND (o.sub_account_id IS NULL OR o.sub_account_id = $2::uuid) AND o.data ->> 'status' IN ('running', 'ready')
                AND NOT EXISTS (SELECT 1 FROM records r WHERE r.account_id = $1 AND r.sub_account_id = $2::uuid AND r.id = $3::uuid AND o.data ->> 'status' = 'ready' AND r.created_at > o.updated_at)
          RETURNING o.id, o.sub_account_id, o.data ->> 'requestedBy' AS asked_by",
            &[Param::from(account_id), Param::from(sub_account_id), Param::from(contact_id)],
        )
        .await?;
    db.execute("DELETE FROM data_export_parts WHERE account_id = $1 AND export_id = ANY ($2::uuid[])", &[Param::from(account_id), Param::array(&gone.iter().map(|row| row.string("id")).collect::<Vec<_>>())]).await?;
    Ok(gone)
}

pub async fn clear_expired(platform: Platform) -> Result<(), Error> {
    platform
        .database
        .system(|db| async move {
            db.execute(
                "DELETE FROM data_export_parts p WHERE NOT EXISTS (
                   SELECT 1 FROM platform_objects o WHERE o.account_id = p.account_id AND o.id = p.export_id AND o.deleted_at IS NULL
                      AND (o.data ->> 'status' = 'running' OR (o.data ->> 'status' = 'ready' AND (o.data ->> 'expiresAt')::timestamptz > now())))",
                &[],
            )
            .await?;
            Ok(())
        })
        .await
}
