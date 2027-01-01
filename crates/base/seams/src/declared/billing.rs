// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::db::Db;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanMargins {
    pub usage: f64,
    pub ai: f64,
}

#[async_trait]
pub trait PlanMarginsRead: Send + Sync {
    async fn margins(&self, account_id: &str, db: &Db) -> Result<Option<PlanMargins>, Error>;
}

pub fn put_plan_margins(seams: &Seams, read: Arc<dyn PlanMarginsRead>) {
    seams.put::<dyn PlanMarginsRead>(read);
}

pub fn plan_margins(seams: &Seams) -> Option<Arc<dyn PlanMarginsRead>> {
    seams.find::<dyn PlanMarginsRead>()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlanStanding {
    pub paid: bool,
    pub ended_at: Option<i64>,
}

#[async_trait]
pub trait PlanStandingRead: Send + Sync {
    async fn standing(&self, account_id: &str, db: &Db) -> Result<PlanStanding, Error>;
}

pub fn put_plan_standing(seams: &Seams, read: Arc<dyn PlanStandingRead>) {
    seams.put::<dyn PlanStandingRead>(read);
}

pub fn plan_standing(seams: &Seams) -> Option<Arc<dyn PlanStandingRead>> {
    seams.find::<dyn PlanStandingRead>()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrialTerms {
    pub ends_at: i64,
    pub price_micros: i64,
    pub currency: String,
    pub every: String,
}

#[async_trait]
pub trait TrialTermsRead: Send + Sync {
    async fn trial_terms(&self, account_id: &str, db: &Db) -> Result<Option<TrialTerms>, Error>;
}

pub fn put_trial_terms(seams: &Seams, read: Arc<dyn TrialTermsRead>) {
    seams.put::<dyn TrialTermsRead>(read);
}

pub fn trial_terms(seams: &Seams) -> Option<Arc<dyn TrialTermsRead>> {
    seams.find::<dyn TrialTermsRead>()
}
