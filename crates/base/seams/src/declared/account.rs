// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::db::Db;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SwitchSetBy {
    Account,
    SubAccount,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSwitch {
    pub on: bool,
    pub set_by: SwitchSetBy,
}

#[async_trait]
pub trait AiSwitches: Send + Sync {
    async fn of(&self, account_id: &str, sub_account_id: &str) -> Result<BTreeMap<String, AiSwitch>, Error>;
}

pub fn put_ai_switches(seams: &Seams, switches: Arc<dyn AiSwitches>) {
    seams.put::<dyn AiSwitches>(switches);
}

pub fn ai_switches(seams: &Seams) -> Option<Arc<dyn AiSwitches>> {
    seams.find::<dyn AiSwitches>()
}

pub async fn first_run_account(migrator: &Db) -> Result<Option<String>, Error> {
    let found = migrator.query_opt("SELECT id::text FROM account_creations WHERE made_by = 'first-run' ORDER BY created_at LIMIT 1", &[]).await?;
    Ok(found.and_then(|row| row.str("id")))
}

#[async_trait]
pub trait RoutesToAgency: Send + Sync {
    async fn routes_to_agency(&self, host: &str) -> Result<bool, Error>;
}

pub fn put_routes_to_agency(seams: &Seams, check: Arc<dyn RoutesToAgency>) {
    seams.put::<dyn RoutesToAgency>(check);
}

pub fn routes_to_agency(seams: &Seams) -> Option<Arc<dyn RoutesToAgency>> {
    seams.find::<dyn RoutesToAgency>()
}
