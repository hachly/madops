// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::seams::declared::billing::{PlanMargins, PlanMarginsRead, TrialTerms, TrialTermsRead};

use crate::deps::{Billing, deps_of};

pub struct MarginsByPlan {
    billing: Arc<Billing>,
}

impl MarginsByPlan {
    pub fn new(billing: Arc<Billing>) -> Self {
        Self { billing }
    }
}

#[async_trait]
impl PlanMarginsRead for MarginsByPlan {
    async fn margins(&self, account_id: &str, db: &Db) -> Result<Option<PlanMargins>, Error> {
        let deps = deps_of(&self.billing)?;
        let by_id: Vec<(String, PlanMargins)> = deps
            .plans()
            .iter()
            .filter_map(|p| p.margins.map(|m| (p.id.clone(), m)))
            .collect();
        if by_id.is_empty() {
            return Ok(None);
        }
        let found = db.query("SELECT plan_id FROM billing.accounts WHERE account_id = $1 AND status IN ('trialing', 'active', 'past_due')", &[Param::from(account_id)]).await?;
        let Some(id) = found.first().and_then(|r| r.str("plan_id")) else {
            return Ok(None);
        };
        Ok(by_id.into_iter().find(|(p, _)| *p == id).map(|(_, m)| m))
    }
}

pub struct TrialTermsOfPlan {
    billing: Arc<Billing>,
}

impl TrialTermsOfPlan {
    pub fn new(billing: Arc<Billing>) -> Self {
        Self { billing }
    }
}

#[async_trait]
impl TrialTermsRead for TrialTermsOfPlan {
    async fn trial_terms(&self, account_id: &str, db: &Db) -> Result<Option<TrialTerms>, Error> {
        let deps = deps_of(&self.billing)?;
        if deps.plans.is_none() {
            return Ok(None);
        }
        let row = crate::core::read_row(db, account_id).await?;
        crate::core::trial_terms_of(&deps, db, &row, deps.now()).await
    }
}
