// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use madops_base::context::{CallResult, Caller, CheckFor, CheckedFor, Ctx, KeptWrite, NestedCallOptions, OutsideOptions, OutsideWork, Services};
use madops_base::db::{Db, Param};
use madops_base::error::{ErrorCode, ToolError};
use madops_base::error::Error;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::record::country::{place_language, reader_language};
use madops_base::record::{FilterEnv, Place, acting_user, db_of, invalid, may_do, may_do_in, not_found, one, rows, text};
use madops_base::seams::Seams;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{CostEstimate, HeldReservation, ReserveRequest, RoleAction};
use madops_base::visibility::{RecordVisibility, sees_nothing};
use serde_json::Value;
use tokio::sync::OnceCell;

use crate::registry::Registry;
use crate::rollups::{RollupState, Rollups};
use crate::words::{said, say};

pub const MODULE: &str = "reporting";
pub const QUERY_MANY: &str = "metrics.query-many";

#[derive(Clone, Debug, Default)]
pub struct Paths {
    pub metric: Option<String>,
    pub filter: Option<String>,
    pub breakdowns: Option<String>,
    pub period: Option<String>,
}

#[async_trait]
pub trait Access: Send + Sync {
    async fn visibility_in(&self, place: &Place) -> Result<RecordVisibility, Error>;
    async fn visibility_across(&self, _places: &[Place]) -> Option<Result<IndexMap<String, RecordVisibility>, Error>> {
        None
    }
    async fn may_view(&self, module: &str, place: &Place) -> Result<bool, Error>;
    async fn may_view_in(&self, _module: &str, _places: &[Place]) -> Option<Result<BTreeSet<String>, Error>> {
        None
    }
    fn looks_up(&self) -> bool {
        false
    }
    async fn lookup(&self, _tool: &str, _input: Value, _place: Option<&Place>) -> Result<CallResult, Error> {
        Err(Error::other("this reader looks nothing up"))
    }
    fn seen_with(&self, visibility: &RecordVisibility, place: &Place) -> Option<Ctx>;
}

pub struct ContextAccess {
    pub ctx: Ctx,
}

#[async_trait]
impl Access for ContextAccess {
    async fn visibility_in(&self, place: &Place) -> Result<RecordVisibility, Error> {
        self.ctx.services.visibility_in(&place.sub_account_id).await
    }

    async fn visibility_across(&self, places: &[Place]) -> Option<Result<IndexMap<String, RecordVisibility>, Error>> {
        let ids: Vec<String> = places.iter().map(|p| p.sub_account_id.clone()).collect();
        Some(self.ctx.services.visibility_across(&ids).await.map(|seen| {
            let mut out = IndexMap::new();
            for id in &ids {
                if let Some(v) = seen.get(id) {
                    out.insert(id.clone(), v.clone());
                }
            }
            out
        }))
    }

    async fn may_view(&self, module: &str, place: &Place) -> Result<bool, Error> {
        may_do(&self.ctx, place, module, RoleAction::View).await
    }

    async fn may_view_in(&self, module: &str, places: &[Place]) -> Option<Result<BTreeSet<String>, Error>> {
        Some(may_do_in(&self.ctx, places, module, RoleAction::View).await)
    }

    fn looks_up(&self) -> bool {
        true
    }

    async fn lookup(&self, tool: &str, input: Value, place: Option<&Place>) -> Result<CallResult, Error> {
        match place {
            Some(place) => self.ctx.tools().call_with(tool, input, NestedCallOptions { sub_account_id: Some(place.sub_account_id.clone()), ..NestedCallOptions::default() }).await,
            None => self.ctx.tools().call(tool, input).await,
        }
    }

    fn seen_with(&self, visibility: &RecordVisibility, _place: &Place) -> Option<Ctx> {
        let mut ctx = self.ctx.clone();
        ctx.visibility = visibility.clone();
        Some(ctx)
    }
}

pub enum Memo {
    Currency(String),
    Zone(String),
    Env(Box<FilterEnv>),
    State(RollupState),
    Live(i64),
    Views(BTreeSet<String>),
    Figure(Value),
    Names(Option<HashMap<String, String>>),
}

pub struct Reader {
    pub db: Db,
    pub visibility: RecordVisibility,
    pub registry: Arc<Registry>,
    pub now: i64,
    pub paths: Paths,
    pub rollups: Option<Arc<Rollups>>,
    pub only_contact: Option<String>,
    pub names: bool,
    pub access: Arc<dyn Access>,
    pub language: OnceCell<&'static str>,
    memo: Mutex<HashMap<String, Arc<Memo>>>,
    pub asked_opportunities: Mutex<HashMap<String, Option<String>>>,
}

impl Reader {
    #[allow(clippy::too_many_arguments)]
    pub fn new(db: Db, visibility: RecordVisibility, registry: Arc<Registry>, now: i64, access: Arc<dyn Access>) -> Self {
        Self {
            db,
            visibility,
            registry,
            now,
            paths: Paths::default(),
            rollups: None,
            only_contact: None,
            names: true,
            access,
            language: OnceCell::new(),
            memo: Mutex::new(HashMap::new()),
            asked_opportunities: Mutex::new(HashMap::new()),
        }
    }

    pub fn memo(&self, key: &str) -> Option<Arc<Memo>> {
        self.memo.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(key).cloned()
    }

    pub fn keep(&self, key: &str, value: Memo) -> Arc<Memo> {
        let value = Arc::new(value);
        self.memo.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key.to_owned(), value.clone());
        value
    }

    pub async fn visibility_in(&self, place: &Place) -> Result<RecordVisibility, Error> {
        self.access.visibility_in(place).await
    }

    pub async fn language(&self, places: &[Place]) -> Result<&'static str, Error> {
        let Some(first) = places.first() else { return Ok("en") };
        self.language.get_or_try_init(|| language_at(&self.db, &first.account_id, Some(first).filter(|_| places.len() == 1))).await.copied()
    }

    pub fn with_paths(&self, paths: Paths) -> Reader {
        let mut out = Reader::new(self.db.clone(), self.visibility.clone(), self.registry.clone(), self.now, self.access.clone());
        out.paths = paths;
        out.rollups = self.rollups.clone();
        out.only_contact = self.only_contact.clone();
        out.names = false;
        out.language = self.language.clone();
        out
    }
}

pub fn reader_of(ctx: &Ctx, registry: Arc<Registry>, rollups: Option<Arc<Rollups>>, paths: Option<Paths>) -> Result<Reader, Error> {
    let mut reader = Reader::new(db_of(ctx)?.clone(), ctx.visibility.clone(), registry, ctx.now(), Arc::new(ContextAccess { ctx: ctx.clone() }));
    reader.rollups = rollups;
    reader.names = ctx.chosen || ctx.via.last().is_none_or(|by| by == QUERY_MANY);
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        reader.only_contact = Some(ctx.tenant.principal.id.clone());
    }
    reader.paths = paths.unwrap_or_default();
    Ok(reader)
}

pub async fn language_at(db: &Db, account_id: &str, here: Option<&Place>) -> Result<&'static str, Error> {
    match here {
        Some(place) => place_language(db, place).await,
        None => reader_language(db, account_id, None, None).await,
    }
}

pub fn here_of(ctx: &Ctx) -> Option<Place> {
    ctx.tenant.sub_account_id.as_ref().map(|sub| Place { sub_account_id: sub.clone(), account_id: ctx.tenant.account_id.clone() })
}

pub async fn places_of(ctx: &Ctx, client_ids: Option<&[String]>) -> Result<Vec<Place>, Error> {
    let db = db_of(ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    if client_ids.is_some_and(<[String]>::is_empty) {
        return Err(invalid("clientIds", "Choose at least one Sub-account to run it for, or leave the choice out for all of them.").into());
    }
    if let Some(given) = client_ids.filter(|c| !c.is_empty()) {
        let ids: Vec<String> = given.iter().cloned().collect::<IndexSet<_>>().into_iter().collect();
        let found = rows(db, "SELECT id FROM sub_accounts WHERE account_id = $1 AND id = ANY ($2::uuid[])", &[text(&account_id), Param::array(&ids)]).await?;
        if found.len() != ids.len() {
            return Err(not_found().into());
        }
        return Ok(ids.into_iter().map(|id| Place { sub_account_id: id, account_id: account_id.clone() }).collect());
    }
    if let Some(sub) = &ctx.tenant.sub_account_id {
        return Ok(vec![Place { sub_account_id: sub.clone(), account_id }]);
    }
    let all = rows(db, "SELECT id FROM sub_accounts WHERE account_id = $1 ORDER BY created_at, id", &[text(&account_id)]).await?;
    Ok(all.iter().map(|r| Place { sub_account_id: r.string("id"), account_id: account_id.clone() }).collect())
}

pub fn schedule_subject(language: &str, report_name: &str) -> String {
    say(language, "Your report: {name}", &[("name", &said(language, report_name))])
}

pub fn me(ctx: &Ctx) -> Option<String> {
    acting_user(&ctx.tenant)
}

pub async fn is_reporting_admin(ctx: &Ctx, place: &Place) -> Result<bool, Error> {
    may_do(ctx, place, MODULE, RoleAction::ManageSettings).await
}

pub async fn role_id_of(db: &Db, place: &Place, user_id: &str) -> Result<Option<String>, Error> {
    let sub = one(
        db,
        "SELECT role_id FROM sub_account_user_roles WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(user_id)],
    )
    .await?;
    if let Some(sub) = sub {
        return Ok(sub.str("role_id"));
    }
    let account = one(db, "SELECT role_id FROM account_user_roles WHERE account_id = $1 AND user_id = $2", &[text(&place.account_id), text(user_id)]).await?;
    Ok(account.and_then(|a| a.str("role_id")))
}

pub async fn user_name(db: &Db, account_id: &str, user_id: &str) -> Result<String, Error> {
    Ok(one(db, "SELECT name FROM users WHERE account_id = $1 AND id = $2", &[text(account_id), text(user_id)]).await?.and_then(|r| r.str("name")).unwrap_or_default())
}

pub async fn sub_account_name(db: &Db, place: &Place) -> Result<String, Error> {
    Ok(one(db, "SELECT name FROM sub_accounts WHERE account_id = $1 AND id = $2", &[text(&place.account_id), text(&place.sub_account_id)]).await?.and_then(|r| r.str("name")).unwrap_or_default())
}

pub fn require_sub_account(ctx: &Ctx) -> Result<Place, ToolError> {
    here_of(ctx).ok_or_else(|| ToolError::new(ErrorCode::InvalidInput, "Choose a Sub-account: this works in one Sub-account."))
}

pub type MayDo = Arc<dyn Fn(&str, RoleAction) -> bool + Send + Sync>;

struct SeenAs {
    inner: Arc<dyn Services>,
    tenant: TenantContext,
    visibility: RecordVisibility,
    may: MayDo,
}

impl SeenAs {
    fn sight_in(&self, id: &str) -> RecordVisibility {
        if self.tenant.sub_account_id.as_deref() == Some(id) { self.visibility.clone() } else { sees_nothing() }
    }
}

#[async_trait]
impl Services for SeenAs {
    fn now(&self) -> i64 {
        self.inner.now()
    }
    fn tenant(&self) -> TenantContext {
        self.tenant.clone()
    }
    fn seams(&self) -> Seams {
        self.inner.seams()
    }
    async fn visibility_in(&self, sub_account_id: &str) -> Result<RecordVisibility, Error> {
        Ok(self.sight_in(sub_account_id))
    }
    async fn visibility_across(&self, sub_account_ids: &[String]) -> Result<BTreeMap<String, RecordVisibility>, Error> {
        Ok(sub_account_ids.iter().map(|id| (id.clone(), self.sight_in(id))).collect())
    }
    async fn sight_of(&self, principal: &Principal, tool: &str) -> Result<RecordVisibility, Error> {
        self.inner.sight_of(principal, tool).await
    }
    async fn check_for(&self, mut ask: CheckFor) -> Result<CheckedFor, Error> {
        ask.principal.get_or_insert_with(|| self.tenant.principal.clone());
        ask.sub_account_id.get_or_insert_with(|| self.tenant.sub_account_id.clone());
        self.inner.check_for(ask).await
    }
    async fn callable(&self, tools: &[String]) -> Result<Vec<String>, Error> {
        self.inner.callable(tools).await
    }
    async fn reaches(&self, sub_account_id: &str) -> Result<bool, Error> {
        Ok(self.tenant.sub_account_id.as_deref() == Some(sub_account_id))
    }
    fn report(&self, problem: &str) {
        self.inner.report(problem);
    }
    async fn may_do(&self, module: &str, action: RoleAction) -> Result<bool, Error> {
        Ok((self.may)(module, action))
    }
    async fn may_take(&self, module: &str, action: RoleAction) -> Result<bool, Error> {
        Ok((self.may)(module, action))
    }
    async fn may_do_all(&self, rights: &[(String, RoleAction)]) -> Result<Vec<bool>, Error> {
        Ok(rights.iter().map(|(module, action)| (self.may)(module, *action)).collect())
    }
    fn keep(&self, write: KeptWrite) {
        self.inner.keep(write);
    }
    fn tools(&self) -> Caller {
        self.inner.tools()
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

pub fn seen_as(ctx: &Ctx, visibility: &RecordVisibility, place: &Place, user_id: &str, db: Db, may: MayDo) -> Ctx {
    let mut out = ctx.clone();
    out.visibility = visibility.clone();
    out.db = Some(db);
    out.tenant.principal = Principal::new(PrincipalKind::User, user_id);
    out.tenant.sub_account_id = Some(place.sub_account_id.clone());
    out.services = Arc::new(SeenAs { inner: ctx.services.clone(), tenant: out.tenant.clone(), visibility: visibility.clone(), may });
    out
}
