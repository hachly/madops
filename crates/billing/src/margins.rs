// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::seams::declared::billing::{PlanMargins, PlanMarginsRead, PlanStanding, PlanStandingRead, TrialTerms, TrialTermsRead};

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

pub struct StandingOfPlan;

#[async_trait]
impl PlanStandingRead for StandingOfPlan {
    async fn standing(&self, account_id: &str, db: &Db) -> Result<PlanStanding, Error> {
        let found = db
            .query(
                "SELECT b.status IN ('trialing', 'active', 'past_due') AND NOT billing.plan_is_free(b.plan_id) AS paid,
                        greatest(b.trial_ends_at, (SELECT max(i.period_end) FROM billing.invoices i WHERE i.account_id = b.account_id AND billing.plan_is_free(i.plan_id) IS NOT TRUE),
                                 (SELECT max(e.at) FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
                                   WHERE l.account_id = b.account_id AND l.record_kind = 'billing-subscription' AND l.record_id = b.subscription_id
                                     AND l.before->>'status' IN ('trialing', 'active', 'past_due') AND NOT billing.plan_is_free(l.before->>'planId'))) AS ended_at
                   FROM billing.accounts b WHERE b.account_id = $1",
                &[Param::from(account_id)],
            )
            .await?;
        Ok(found.first().map_or(PlanStanding { paid: false, ended_at: None }, |r| PlanStanding { paid: r.bool("paid") == Some(true), ended_at: r.ms("ended_at") }))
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
