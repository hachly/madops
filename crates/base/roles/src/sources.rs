// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::tenant::TenantContext;

pub use madops_base_core::permission::{
    AgentGrant, AppInstall, ApprovalSource, ApprovalStatus, Covered, GrantSpends, ImportJob, LiveAgent, MemberAccess, ModuleSwitches, OperatorAccess,
    OperatorSource, PrincipalSources, PublisherGrant, SendLimitSource, Source, StepGrant, WorkflowAiStep, WorkflowIdentity, WriteHolds,
};

pub type GrantSource = dyn Source<AgentGrant>;

type SwitchesNow = dyn Fn() -> Option<Arc<dyn ModuleSwitches>> + Send + Sync;

struct LaterSwitches(Box<SwitchesNow>);

#[async_trait]
impl ModuleSwitches for LaterSwitches {
    async fn off(&self, tenant: &TenantContext) -> Result<Vec<String>, Error> {
        match (self.0)() {
            Some(now) => now.off(tenant).await,
            None => Ok(Vec::new()),
        }
    }

    async fn off_across(&self, account_id: &str, sub_account_ids: &[String]) -> Result<Option<BTreeMap<String, Vec<String>>>, Error> {
        let Some(now) = (self.0)() else {
            return Ok(Some(sub_account_ids.iter().map(|id| (id.clone(), Vec::new())).collect()));
        };
        Ok(Some(now.off_across(account_id, sub_account_ids).await?.unwrap_or_default()))
    }
}

pub fn later_switches(source: impl Fn() -> Option<Arc<dyn ModuleSwitches>> + Send + Sync + 'static) -> Arc<dyn ModuleSwitches> {
    Arc::new(LaterSwitches(Box::new(source)))
}
