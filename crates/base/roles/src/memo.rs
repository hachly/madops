// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use madops_base_core::db::Db;
use madops_base_core::error::Error;
use madops_base_core::permission::{
    ApprovalSource, ApprovalStatus, ApprovedWallet, GrantHolds, GrantSpend, GrantSpends, ModuleSwitches, OperatorAccess, OperatorSource,
    PermissionRequest, PrincipalSources, SendLimitSource, Source, WriteHolds,
};
use madops_base_core::tenant::TenantContext;
use madops_base_core::tool::CostEstimate;

#[derive(Default)]
pub(crate) struct Memo(Mutex<HashMap<String, Arc<dyn Any + Send + Sync>>>);

impl Memo {
    pub(crate) async fn once<T, F>(&self, key: String, run: F) -> Result<T, Error>
    where
        T: Clone + Send + Sync + 'static,
        F: Future<Output = Result<T, Error>>,
    {
        let hit = self.0.lock().ok().and_then(|seen| seen.get(&key).and_then(|v| v.downcast_ref::<T>().cloned()));
        if let Some(value) = hit {
            return Ok(value);
        }
        let value = run.await?;
        if let Ok(mut seen) = self.0.lock() {
            seen.insert(key, Arc::new(value.clone()));
        }
        Ok(value)
    }
}

pub(crate) fn request_key(r: &PermissionRequest) -> String {
    format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        r.tenant,
        r.surface,
        r.tool,
        r.switches_in,
        r.input,
        r.sensitive,
        r.sensitive_kind,
        r.count,
        r.asked,
        r.reason,
        r.for_approval,
        r.covers,
        r.takes,
        r.cost_estimate,
        r.within_hold,
        r.approval_id,
        r.operation_id,
        r.db.is_some(),
        r.via,
        r.visitor_may_call,
        r.queued,
        r.for_another,
        r.under_grant,
        r.through_code,
        r.in_created_account,
    )
}

struct OnceSource<T> {
    inner: Arc<dyn Source<T>>,
    memo: Arc<Memo>,
    name: &'static str,
}

#[async_trait]
impl<T: Clone + Send + Sync + 'static> Source<T> for OnceSource<T> {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<T>, Error> {
        self.memo.once(format!("{}.find({tenant:?})", self.name), self.inner.find(tenant)).await
    }
}

fn source<T: Clone + Send + Sync + 'static>(inner: &Option<Arc<dyn Source<T>>>, memo: &Arc<Memo>, name: &'static str) -> Option<Arc<dyn Source<T>>> {
    inner.as_ref().map(|inner| Arc::new(OnceSource { inner: inner.clone(), memo: memo.clone(), name }) as Arc<dyn Source<T>>)
}

struct OnceOperators {
    inner: Arc<dyn OperatorSource>,
    memo: Arc<Memo>,
}

#[async_trait]
impl Source<OperatorAccess> for OnceOperators {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<OperatorAccess>, Error> {
        self.memo.once(format!("operators.find({tenant:?})"), self.inner.find(tenant)).await
    }
}

#[async_trait]
impl OperatorSource for OnceOperators {
    async fn install_own(&self, account_id: &str) -> Result<bool, Error> {
        self.memo.once(format!("operators.installOwn({account_id:?})"), self.inner.install_own(account_id)).await
    }
}

struct OnceSwitches {
    inner: Arc<dyn ModuleSwitches>,
    memo: Arc<Memo>,
}

#[async_trait]
impl ModuleSwitches for OnceSwitches {
    async fn off(&self, tenant: &TenantContext) -> Result<Vec<String>, Error> {
        self.memo.once(format!("switches.off({tenant:?})"), self.inner.off(tenant)).await
    }

    async fn off_across(&self, account_id: &str, sub_account_ids: &[String]) -> Result<Option<BTreeMap<String, Vec<String>>>, Error> {
        self.memo
            .once(format!("switches.offAcross({account_id:?},{sub_account_ids:?})"), self.inner.off_across(account_id, sub_account_ids))
            .await
    }
}

struct OnceWriteHolds {
    inner: Arc<dyn WriteHolds>,
    memo: Arc<Memo>,
}

#[async_trait]
impl WriteHolds for OnceWriteHolds {
    async fn held(&self) -> Result<bool, Error> {
        self.memo.once("writeHolds.held()".to_owned(), self.inner.held()).await
    }
}

struct OnceSendLimits {
    inner: Arc<dyn SendLimitSource>,
    memo: Arc<Memo>,
}

#[async_trait]
impl SendLimitSource for OnceSendLimits {
    async fn on(&self, tenant: &TenantContext, grant_id: Option<&str>) -> Result<bool, Error> {
        self.memo.once(format!("sendLimits.on({tenant:?},{grant_id:?})"), self.inner.on(tenant, grant_id)).await
    }
}

struct OnceSpends {
    inner: Arc<dyn GrantSpends>,
    memo: Arc<Memo>,
}

#[async_trait]
impl GrantHolds for OnceSpends {
    async fn hold(&self, tenant: &TenantContext, spend: &GrantSpend, key: &str, cost: &CostEstimate, tool: &str) -> Result<Result<(), i64>, Error> {
        self.inner.hold(tenant, spend, key, cost, tool).await
    }

    async fn release(&self, tenant: &TenantContext, grant_id: &str, key: &str) -> Result<(), Error> {
        self.inner.release(tenant, grant_id, key).await
    }

    async fn settle(&self, tenant: &TenantContext, grant_id: &str, key: &str, amount_micros: i64) -> Result<Option<()>, Error> {
        self.inner.settle(tenant, grant_id, key, amount_micros).await
    }

    async fn hold_up_to(
        &self,
        tenant: &TenantContext,
        spend: &GrantSpend,
        key: &str,
        to_micros: i64,
        currency: &str,
        tool: &str,
        approved_wallet: Option<&ApprovedWallet>,
    ) -> Result<Option<Result<Option<i64>, i64>>, Error> {
        self.inner.hold_up_to(tenant, spend, key, to_micros, currency, tool, approved_wallet).await
    }

    async fn settle_key(
        &self,
        tenant: &TenantContext,
        sub_account_id: Option<Option<&str>>,
        key: &str,
        amount_micros: i64,
        currency: Option<&str>,
    ) -> Result<Option<i64>, Error> {
        self.inner.settle_key(tenant, sub_account_id, key, amount_micros, currency).await
    }

    async fn settle_raise(&self, tenant: &TenantContext, db: &Db, grant_id: &str, approval_id: &str, counted_micros: i64) -> Result<Option<()>, Error> {
        self.inner.settle_raise(tenant, db, grant_id, approval_id, counted_micros).await
    }

    async fn settle_raise_ended(&self, account_id: &str, grant_id: &str, approval_id: &str, counted_micros: i64) -> Result<Option<()>, Error> {
        self.inner.settle_raise_ended(account_id, grant_id, approval_id, counted_micros).await
    }
}

#[async_trait]
impl GrantSpends for OnceSpends {
    async fn spent(&self, tenant: &TenantContext, grant_id: &str, for_approval: Option<&str>) -> Result<i64, Error> {
        self.memo
            .once(format!("spends.spent({tenant:?},{grant_id:?},{for_approval:?})"), self.inner.spent(tenant, grant_id, for_approval))
            .await
    }

    async fn raise(&self, tenant: &TenantContext, db: Option<&Db>, grant_id: &str, approval_id: &str) -> Result<(), Error> {
        let key = format!("spends.raise({tenant:?},{},{grant_id:?},{approval_id:?})", db.is_some());
        self.memo.once(key, self.inner.raise(tenant, db, grant_id, approval_id)).await
    }
}

struct OnceApprovals {
    inner: Arc<dyn ApprovalSource>,
    memo: Arc<Memo>,
}

#[async_trait]
impl ApprovalSource for OnceApprovals {
    async fn request(&self, request: &PermissionRequest, reason: &str) -> Result<(String, Option<String>), Error> {
        self.memo.once(format!("approvals.request({},{reason:?})", request_key(request)), self.inner.request(request, reason)).await
    }

    async fn status(&self, approval_id: &str, request: &PermissionRequest) -> Result<ApprovalStatus, Error> {
        self.memo.once(format!("approvals.status({approval_id:?},{})", request_key(request)), self.inner.status(approval_id, request)).await
    }

    async fn approved_micros(&self, approval_id: &str, request: &PermissionRequest) -> Result<Option<Option<i64>>, Error> {
        let key = format!("approvals.approvedMicros({approval_id:?},{})", request_key(request));
        self.memo.once(key, self.inner.approved_micros(approval_id, request)).await
    }

    async fn decision(&self, approval_id: &str, request: &PermissionRequest) -> Result<Option<(Option<String>, Option<String>)>, Error> {
        let key = format!("approvals.decision({approval_id:?},{})", request_key(request));
        self.memo.once(key, self.inner.decision(approval_id, request)).await
    }
}

pub(crate) fn read_once(sources: &PrincipalSources, memo: &Arc<Memo>) -> PrincipalSources {
    PrincipalSources {
        switches: sources.switches.as_ref().map(|inner| Arc::new(OnceSwitches { inner: inner.clone(), memo: memo.clone() }) as Arc<dyn ModuleSwitches>),
        write_holds: sources.write_holds.as_ref().map(|inner| Arc::new(OnceWriteHolds { inner: inner.clone(), memo: memo.clone() }) as Arc<dyn WriteHolds>),
        send_limits: sources
            .send_limits
            .as_ref()
            .map(|inner| Arc::new(OnceSendLimits { inner: inner.clone(), memo: memo.clone() }) as Arc<dyn SendLimitSource>),
        grants: source(&sources.grants, memo, "grants"),
        grant_spends: sources.grant_spends.as_ref().map(|inner| Arc::new(OnceSpends { inner: inner.clone(), memo: memo.clone() }) as Arc<dyn GrantSpends>),
        apps: source(&sources.apps, memo, "apps"),
        workflows: source(&sources.workflows, memo, "workflows"),
        workflow_ai_steps: source(&sources.workflow_ai_steps, memo, "workflowAiSteps"),
        live_agents: source(&sources.live_agents, memo, "liveAgents"),
        operators: sources.operators.as_ref().map(|inner| Arc::new(OnceOperators { inner: inner.clone(), memo: memo.clone() }) as Arc<dyn OperatorSource>),
        imports: source(&sources.imports, memo, "imports"),
        members: source(&sources.members, memo, "members"),
        approvals: sources.approvals.as_ref().map(|inner| Arc::new(OnceApprovals { inner: inner.clone(), memo: memo.clone() }) as Arc<dyn ApprovalSource>),
    }
}
