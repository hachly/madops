// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::context::Ctx;
use madops_base_core::db::{Database, Db, TxOptions};
use madops_base_core::error::Error;
use madops_base_core::harness::RuntimeFault;
use madops_base_core::tool::Handler;
use madops_base_runtime::operations::{ClaimResult, MemoryOperationStore, OperationClaim, OperationKey, OperationStore, PostgresOperationStore};
use madops_base_runtime::Platform;
use serde_json::{Value, json};

struct RuntimeDatabase(Database);

pub(crate) fn install(platform: &Platform) -> Result<(), Error> {
    if let Some(name) = platform.env("MADOS_HARNESS_FAULT").filter(|s| !s.is_empty()) {
        RuntimeFault::install(name)?;
    }
    platform.seams.put(Arc::new(RuntimeDatabase(platform.database.clone())));
    Ok(())
}

pub async fn run_original(handler: &Handler, input: Value, mut ctx: Ctx, another_client: bool) -> Result<Value, Error> {
    if !another_client {
        return handler(input, ctx).await;
    }
    let database = ctx.services.seams().get::<RuntimeDatabase>()?;
    database.0.with_tenant(&ctx.tenant.clone(), &TxOptions::default(), |db| async move {
        ctx.db = Some(db);
        handler(input, ctx).await
    }).await
}

pub(super) async fn pooled_tenants(database: &Database) -> Result<Value, Error> {
    let mut clients = Vec::new();
    for _ in 0..database.app.status().max_size.min(8) {
        clients.push(Database::borrow(&database.app).await?);
    }
    let mut states = Vec::new();
    for db in &clients {
        let settings = db.query_opt("SELECT current_setting('tenancy.account_id', true) AS a, current_setting('tenancy.sub_account_ids', true) AS s", &[]).await?
            .ok_or_else(|| Error::other("The connection returned no tenant settings."))?;
        let row_count = if ["a", "s"].iter().any(|key| !settings.str(key).unwrap_or_default().is_empty()) {
            None
        } else {
            Some(db.query("SELECT 1 FROM notes LIMIT 1", &[]).await?.len())
        };
        states.push(json!({"a": settings.value("a"), "s": settings.value("s"), "rowCount": row_count}));
    }
    Ok(Value::Array(states))
}

pub(crate) fn operations() -> Arc<dyn OperationStore> {
    let fault = RuntimeFault::active();
    let store: Arc<dyn OperationStore> = match fault {
        RuntimeFault::ForgetOperations | RuntimeFault::ForgetEvents => Arc::new(PostgresOperationStore),
        RuntimeFault::OperationIdOnly | RuntimeFault::OperationWithoutPrincipal => Arc::new(MemoryOperationStore::default()),
        _ => return Arc::new(PostgresOperationStore),
    };
    Arc::new(FaultyOperations { fault, store })
}

struct FaultyOperations {
    fault: RuntimeFault,
    store: Arc<dyn OperationStore>,
}

impl FaultyOperations {
    fn key(&self, key: &OperationKey) -> Option<OperationKey> {
        let mut key = key.clone();
        match self.fault {
            RuntimeFault::ForgetOperations => return None,
            RuntimeFault::ForgetEvents if key.operation_id.starts_with("event:") => return None,
            RuntimeFault::OperationIdOnly | RuntimeFault::OperationWithoutPrincipal => {
                key.principal_kind.clear();
                key.principal_id.clear();
                if self.fault == RuntimeFault::OperationIdOnly {
                    key.account_id.clear();
                    key.sub_account_id = None;
                }
            }
            _ => {}
        }
        Some(key)
    }
}

#[async_trait]
impl OperationStore for FaultyOperations {
    async fn claim(&self, key: &OperationKey, record: &OperationClaim, tx: Option<&Db>) -> Result<ClaimResult, Error> {
        match self.key(key) {
            Some(key) => self.store.claim(&key, record, tx).await,
            None => Ok(ClaimResult::Claimed { took_over: false }),
        }
    }

    async fn complete(&self, key: &OperationKey, result: &Value, tx: Option<&Db>, _entry_id: Option<&str>, _holder: Option<&str>) -> Result<(), Error> {
        match self.key(key) {
            Some(key) => self.store.complete(&key, result, tx, None, None).await,
            None => Ok(()),
        }
    }

    async fn release(&self, key: &OperationKey, tx: Option<&Db>) -> Result<(), Error> {
        match self.key(key) {
            Some(key) => self.store.release(&key, tx).await,
            None => Ok(()),
        }
    }
}
