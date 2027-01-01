// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex};

use madops_base_core::context::CallResult;
use madops_base_core::db::{Database, TxOptions};
use madops_base_core::error::Error;
use madops_base_core::outside::{in_turns, wait_turn};
use madops_base_core::tenant::TenantContext;
use madops_base_core::tool::Surface;
use serde_json::Value;

use crate::call::{BeforeRelease, CallOptions, Fail, Kept, Prepared, Scope, WalletRefusal, lock};
use crate::outside::{close, open_transaction};
use crate::runtime::{boxed, Origin, Runtime};

pub const WRITES_PER_TRANSACTION: usize = 50;

#[derive(Clone, Default)]
pub struct BatchCall {
    pub name: String,
    pub input: Value,
    pub operation_id: Option<Value>,
    pub approval_id: Option<String>,
    pub caused_at: Option<String>,
    pub before_release: Option<BeforeRelease>,
    pub wallet_refused: Option<WalletRefusal>,
    pub for_approval: Option<String>,
    pub confirmed: bool,
    pub started_with: Option<String>,
}

enum Settled {
    Ran(CallResult),
    Failed(Fail, String),
}

struct Write {
    index: usize,
    call: Prepared,
    before_release: Option<BeforeRelease>,
}

impl Write {
    fn anew(&self) -> Self {
        Self { index: self.index, call: self.call.anew(), before_release: self.before_release.clone() }
    }
}

impl Runtime {
    pub async fn run_batch(&self, calls: Vec<BatchCall>, tenant: &TenantContext, surface: Surface) -> Result<Vec<CallResult>, Error> {
        let this = self.clone();
        let tenant = tenant.clone();
        let host = madops_base_core::db::request_host();
        let task = tokio::spawn(madops_base_core::db::REQUEST_HOST.scope(host, async move { this.run_batch_here(calls, &tenant, surface).await }));
        match task.await {
            Ok(results) => results,
            Err(joined) => Err(Error::Other(joined.try_into_panic().ok().and_then(|p| p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned()))).unwrap_or_else(|| "the call stopped".into()))),
        }
    }

    async fn run_batch_here(&self, calls: Vec<BatchCall>, tenant: &TenantContext, surface: Surface) -> Result<Vec<CallResult>, Error> {
        let Some(database) = self.0.database.clone() else {
            return Err(Error::other("runBatch runs its calls in one tenant transaction, so the runtime needs a database"));
        };
        let mut results: Vec<Option<CallResult>> = calls.iter().map(|_| None).collect();
        let mut reads: Vec<(usize, String, Prepared)> = Vec::new();
        let mut writes: Vec<Write> = Vec::new();
        let mut guide = None;
        for (index, one) in calls.into_iter().enumerate() {
            guide = self.guide_of(&one.name, tenant, guide.as_ref()).await;
            let mut options = CallOptions::new(tenant.clone(), surface);
            if one.caused_at.is_some() {
                options.tenant.caused_at = one.caused_at.clone();
            }
            options.operation_id = one.operation_id.clone();
            options.approval_id = one.approval_id.clone();
            options.confirmed = one.confirmed;
            options.started_with = one.started_with.clone();
            match self.prepare(&one.name, &one.input, &options, Origin { guide: guide.clone(), ..Origin::default() }) {
                Ok(mut prepared) => {
                    if one.wallet_refused.is_some() {
                        prepared.wallet_refused = one.wallet_refused;
                    }
                    if one.for_approval.is_some() {
                        prepared.for_approval = one.for_approval;
                    }
                    if prepared.operation.is_none() && prepared.bad_operation_id.is_none() {
                        reads.push((index, one.name, prepared));
                    } else {
                        writes.push(Write { index, call: prepared, before_release: one.before_release });
                    }
                }
                Err(fail) => results[index] = Some(self.failure(fail, &one.name)),
            }
        }
        let mut writes = writes.into_iter().peekable();
        while writes.peek().is_some() {
            let chunk: Vec<Write> = writes.by_ref().take(WRITES_PER_TRANSACTION).collect();
            for (index, settled) in self.write_batch(&database, tenant, chunk).await? {
                results[index] = Some(match settled {
                    Settled::Ran(result) => result,
                    Settled::Failed(fail, tool) => self.failure(fail, &tool),
                });
            }
        }
        for (index, name, call) in reads {
            results[index] = Some(match boxed(|| self.in_transaction_or(call, None, None)).await {
                Ok(result) => result,
                Err(fail) => self.failure(fail, &name),
            });
        }
        Ok(results.into_iter().map(|result| result.unwrap_or_else(|| CallResult::Err(madops_base_core::error::ToolError::new(madops_base_core::error::ErrorCode::Internal, "Something went wrong on our side.")))).collect())
    }

    async fn write_batch(&self, database: &Database, tenant: &TenantContext, writes: Vec<Write>) -> Result<Vec<(usize, Settled)>, Error> {
        in_turns(&self.0.provider_places, async {
            loop {
                match self.write_batch_once(database, tenant, writes.iter().map(Write::anew).collect()).await {
                    Err(error) if error.waits_turn() => {
                        if !wait_turn().await {
                            return Ok(writes.iter().map(|write| (write.index, Settled::Failed(Fail::Error(error.clone()), write.call.tool.name.to_owned()))).collect());
                        }
                    }
                    done => return done,
                }
            }
        })
        .await
    }

    async fn write_batch_once(&self, database: &Database, tenant: &TenantContext, writes: Vec<Write>) -> Result<Vec<(usize, Settled)>, Error> {
        let mut out = Vec::new();
        if writes.is_empty() {
            return Ok(out);
        }
        let one = writes.len() == 1;
        let kept_writes: Arc<Mutex<Vec<Kept>>> = Arc::new(Mutex::new(Vec::new()));
        let mut kept: Vec<(usize, Settled)> = Vec::new();
        let db = match open_transaction(database, tenant, &TxOptions::on_request()).await {
            Ok(db) => db,
            Err(error) => {
                for write in writes {
                    let tool = write.call.tool.name.to_owned();
                    let refusal = self.refusal_for(write.call, Fail::Error(error.clone())).await;
                    out.push((write.index, Settled::Failed(refusal, tool)));
                }
                let taken: Vec<Kept> = std::mem::take(&mut *lock(&kept_writes));
                self.run_kept(taken).await;
                return Ok(out);
            }
        };
        let scope = Scope::new(Some(&db), kept_writes.clone());
        let total = writes.len();
        let ran = async {
            if !one {
                db.batch("SAVEPOINT tool_call").await?;
            }
            for (n, write) in writes.iter().enumerate() {
                let last = n == total - 1;
                let index = write.index;
                let before_release = write.before_release.clone();
                let tool = write.call.tool.name.to_owned();
                let attempt = async {
                    let result = self.perform(write.call.clone(), &scope, None).await?;
                    if let (CallResult::Ok { data, .. }, Some(before_release)) = (&result, &before_release) {
                        let counted = lock(&scope.counted).clone();
                        before_release(db.clone(), data.clone(), counted).await?;
                    }
                    Ok::<CallResult, Fail>(result)
                }
                .await;
                let result = match attempt {
                    Ok(result) => result,
                    Err(error) if one || error.waits_turn() => return Err(error),
                    Err(error) => {
                        db.batch("ROLLBACK TO SAVEPOINT tool_call").await?;
                        match error {
                            Fail::Propagated(propagated, body) => {
                                let mut filer = *propagated;
                                CallResult::Err(boxed(|| self.refile(&mut filer, body, &scope)).await?)
                            }
                            other => {
                                kept.push((index, Settled::Failed(other, tool)));
                                continue;
                            }
                        }
                    }
                };
                if !one && !last {
                    db.batch("RELEASE SAVEPOINT tool_call; SAVEPOINT tool_call").await?;
                }
                kept.push((index, Settled::Ran(result)));
            }
            Ok::<(), Fail>(())
        }
        .await;
        scope.db.unbind();
        let closed = close(db, ran).await;
        if let Err(error) = closed {
            if error.waits_turn() {
                return Err(error.into_error());
            }
            kept.clear();
            let first = writes.first().map(|write| write.index);
            match (one, error) {
                (true, Fail::Propagated(filer, body)) => {
                    let mut filer = *filer;
                    let refiled = database
                        .with_tenant(tenant, &TxOptions::on_request(), |db| {
                            let this = self.clone();
                            async move {
                                let scope = Scope::new(Some(&db), Arc::new(Mutex::new(Vec::new())));
                                this.refile(&mut filer, body, &scope).await.map_err(Fail::into_error)
                            }
                        })
                        .await;
                    let body = match refiled {
                        Ok(body) => body,
                        Err(error) => {
                            let taken: Vec<Kept> = std::mem::take(&mut *lock(&kept_writes));
                            self.run_kept(taken).await;
                            return Err(error);
                        }
                    };
                    if let Some(index) = first {
                        out.push((index, Settled::Ran(CallResult::Err(body))));
                    }
                }
                (_, error) => {
                    for write in &writes {
                        out.push((write.index, Settled::Failed(error.clone(), write.call.tool.name.to_owned())));
                    }
                }
            }
        }
        let taken: Vec<Kept> = std::mem::take(&mut *lock(&kept_writes));
        self.run_kept(taken).await;
        out.extend(kept);
        Ok(out)
    }
}
