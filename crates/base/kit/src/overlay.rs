// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::context::{Caller, CheckFor, CheckedFor, KeptWrite, OutsideOptions, OutsideWork, Services};
use madops_base_core::db::Db;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use madops_base_core::tenant::{Principal, TenantContext};
use madops_base_core::tool::{CostEstimate, HeldReservation, ReserveRequest, RoleAction};
use madops_base_core::visibility::{RecordVisibility, sees_nothing};
use serde_json::Value;

pub(crate) struct Reader {
    pub(crate) principal: Principal,
    pub(crate) tool: String,
    pub(crate) visibility: RecordVisibility,
    pub(crate) here: Option<String>,
}

impl Reader {
    fn sight_in(&self, sub_account_id: &str) -> RecordVisibility {
        if self.here.as_deref() == Some(sub_account_id) { self.visibility.clone() } else { sees_nothing() }
    }
}

pub(crate) struct Overlay {
    pub(crate) inner: Arc<dyn Services>,
    pub(crate) reader: Option<Reader>,
    pub(crate) caller: Option<Caller>,
}

impl Overlay {
    async fn allowed(&self, reader: &Reader, module: &str, action: RoleAction) -> Result<bool, Error> {
        let decided = self.inner.check_for(CheckFor { tool: Some(reader.tool.clone()), permission: Some((module.to_owned(), action)), principal: Some(reader.principal.clone()), sight: true, ..CheckFor::default() }).await?;
        Ok(matches!(decided, CheckedFor::Allow(_)))
    }
}

#[async_trait]
impl Services for Overlay {
    fn now(&self) -> i64 {
        self.inner.now()
    }
    fn tenant(&self) -> TenantContext {
        self.inner.tenant()
    }
    fn seams(&self) -> Seams {
        self.inner.seams()
    }
    async fn visibility_in(&self, sub_account_id: &str) -> Result<RecordVisibility, Error> {
        match &self.reader {
            Some(reader) => Ok(reader.sight_in(sub_account_id)),
            None => self.inner.visibility_in(sub_account_id).await,
        }
    }
    async fn visibility_across(&self, sub_account_ids: &[String]) -> Result<BTreeMap<String, RecordVisibility>, Error> {
        match &self.reader {
            Some(reader) => Ok(sub_account_ids.iter().map(|id| (id.clone(), reader.sight_in(id))).collect()),
            None => self.inner.visibility_across(sub_account_ids).await,
        }
    }
    async fn sight_of(&self, principal: &Principal, tool: &str) -> Result<RecordVisibility, Error> {
        self.inner.sight_of(principal, tool).await
    }
    async fn check_for(&self, ask: CheckFor) -> Result<CheckedFor, Error> {
        match &self.reader {
            Some(reader) => {
                let principal = ask.principal.clone().or_else(|| Some(reader.principal.clone()));
                self.inner.check_for(CheckFor { principal, ..ask }).await
            }
            None => self.inner.check_for(ask).await,
        }
    }
    async fn callable(&self, tools: &[String]) -> Result<Vec<String>, Error> {
        self.inner.callable(tools).await
    }
    async fn reaches(&self, sub_account_id: &str) -> Result<bool, Error> {
        match &self.reader {
            Some(reader) => Ok(reader.here.as_deref() == Some(sub_account_id)),
            None => self.inner.reaches(sub_account_id).await,
        }
    }
    fn report(&self, problem: &str) {
        self.inner.report(problem);
    }
    async fn may_do(&self, module: &str, action: RoleAction) -> Result<bool, Error> {
        match &self.reader {
            Some(reader) => self.allowed(reader, module, action).await,
            None => self.inner.may_do(module, action).await,
        }
    }
    async fn may_do_to_record(&self, module: &str, action: RoleAction) -> Result<bool, Error> {
        match &self.reader {
            Some(reader) => self.allowed(reader, module, action).await,
            None => self.inner.may_do_to_record(module, action).await,
        }
    }
    async fn may_take(&self, module: &str, action: RoleAction) -> Result<bool, Error> {
        self.inner.may_take(module, action).await
    }
    async fn may_do_all(&self, rights: &[(String, RoleAction)]) -> Result<Vec<bool>, Error> {
        let Some(reader) = &self.reader else { return self.inner.may_do_all(rights).await };
        let mut out = Vec::with_capacity(rights.len());
        for (module, action) in rights {
            out.push(self.allowed(reader, module, *action).await?);
        }
        Ok(out)
    }
    fn keep(&self, write: KeptWrite) {
        self.inner.keep(write);
    }
    fn tools(&self) -> Caller {
        self.caller.clone().unwrap_or_else(|| self.inner.tools())
    }
    async fn enter_created_account(&self, account_id: &str) -> Result<(), Error> {
        self.inner.enter_created_account(account_id).await
    }
    async fn enter_signed_in_user(&self, ticket_sha256: &str) -> Result<Value, Error> {
        self.inner.enter_signed_in_user(ticket_sha256).await
    }
    async fn authorize_as(&self, tool: &str) -> Result<(), Error> {
        self.inner.authorize_as(tool).await
    }
    async fn authorize_change(&self, tools: &[String]) -> Result<(), Error> {
        self.inner.authorize_change(tools).await
    }
    async fn claim_in(&self, db: &Db) -> Result<(), Error> {
        self.inner.claim_in(db).await
    }
    async fn outside(&self, work: OutsideWork, options: Option<OutsideOptions>) -> Result<Value, Error> {
        self.inner.outside(work, options).await
    }
    async fn reserve(&self, ask: ReserveRequest) -> Result<Option<HeldReservation>, Error> {
        self.inner.reserve(ask).await
    }
    async fn costs(&self, cost: CostEstimate) -> Result<(), Error> {
        self.inner.costs(cost).await
    }
    async fn spends_on(&self, hold_id: &str, sub_account_id: Option<String>, so_far: CostEstimate, spent: bool, next: Option<CostEstimate>) -> Result<(), Error> {
        self.inner.spends_on(hold_id, sub_account_id, so_far, spent, next).await
    }
    async fn shown_prices(&self, asks: &[(String, f64)], ours: Vec<Option<(i64, String)>>) -> Result<Option<Vec<Option<(i64, String)>>>, Error> {
        self.inner.shown_prices(asks, ours).await
    }
    fn work_went_out(&self) -> bool {
        self.inner.work_went_out()
    }
    async fn count_attempt(&self, limit: &str, key: &str) -> Result<Value, Error> {
        self.inner.count_attempt(limit, key).await
    }
    async fn passed_attempt(&self, limit: &str, key: &str) -> Result<(), Error> {
        self.inner.passed_attempt(limit, key).await
    }
    async fn tell_once(&self, limit: &str, key: &str, notify: Option<KeptWrite>) -> Result<bool, Error> {
        self.inner.tell_once(limit, key, notify).await
    }
}
