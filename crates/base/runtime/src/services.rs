// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use madops_base_core::context::{CallResult, Caller, CheckFor, CheckedFor, KeptWrite, NestedCallOptions, OutsideOptions, OutsideWork, Services, ToolCaller};
use madops_base_core::db::{Db, Param};
use madops_base_core::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base_core::params;
use madops_base_core::permission::{CheckedTool, PermissionDecision, PermissionRequest, Right};
use madops_base_core::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base_core::tool::{AttemptLimit, CostEstimate, HeldReservation, ReserveRequest, RoleAction, may_call};
use madops_base_core::visibility::RecordVisibility;
use serde_json::Value;

use crate::call::{Allowed, Claim, Kept, Prepared, Recorder, Scope, lock};

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
use crate::places::Places;
use crate::spending::{Add, refused_hold};
use madops_base_core::reservations::{HeldItem, ReserveAsk, Reservations, Reserved};
use crate::runtime::{boxed, MAX_NESTED_DEPTH, Runtime, approved_by_person, describe_principal, run_by_platform};

pub(crate) struct CallServices {
    pub rt: Runtime,
    pub call: Prepared,
    pub allowed: Allowed,
    pub scope: Arc<Scope>,
    pub recorder: Option<Recorder>,
    pub caller: OnceLock<Caller>,
}

fn forbidden(message: impl Into<String>) -> Error {
    Error::Tool(ToolError::new(ErrorCode::Forbidden, message))
}

impl CallServices {
    async fn authorize(&self, name: &str, gate: bool, asked: bool) -> Result<(), Error> {
        let Some(target) = self.rt.registry().get(name) else { return Ok(()) };
        let call = &self.call;
        let kind = call.tenant().principal.kind;
        if gate && !may_call(&target, kind, false) {
            return Err(forbidden(format!("{} may not call {name}, so it may not undo what it did either.", describe_principal(kind))));
        }
        if call.through_code.is_some() {
            let scoped = call.code_scopes.as_ref().is_some_and(|s| s.iter().any(|one| *one == format!("{}.{}", target.permission.module, target.permission.action.as_str())));
            if !(call.via.is_empty() && call.code_scopes.is_none()) && !scoped {
                return Err(forbidden(format!("The script may not call {name}: it is outside the script's approved scopes.")));
            }
        }
        if let Some(what) = target.changes_sign_in {
            let tenant = call.tenant();
            let own = tenant.principal.kind == PrincipalKind::User
                && tenant.principal.on_behalf_of.is_none()
                && call.through_code.is_none()
                && call.via.is_empty()
                && call.under_grant.is_none()
                && matches!(call.surface, madops_base_core::tool::Surface::Web | madops_base_core::tool::Surface::Rest | madops_base_core::tool::Surface::Cli);
            if !own {
                return Err(forbidden(format!("{name} changes {what}, which only that person may change, themself, signed in to their own session.")));
            }
        }
        let sensitive = target.sensitive.is_some();
        let approved = call.sensitive || call.approved_with_outer;
        let by_person = approved_by_person(kind);
        let checked = CheckedTool {
            name: name.to_owned(),
            permission: Some(Right::from(target.permission)),
            action_class: Some(target.action_class),
            owner: target.owner,
            history: target.history,
            caller_own: target.caller_own,
            ..CheckedTool::default()
        };
        let mut request = PermissionRequest::new(call.tenant(), call.surface, checked);
        request.sensitive = sensitive && !by_person;
        request.db = self.scope.db().cloned();
        request.queued = call.held_to_rights_now;
        request.asked = asked;
        match self.rt.decide(call, &request).await? {
            PermissionDecision::Deny { as_: Some(madops_base_core::permission::DenyAs::NotFound), .. } => return Err(Error::Tool(ToolError::not_found("Not found."))),
            PermissionDecision::Deny { reason, .. } => return Err(forbidden(reason)),
            PermissionDecision::ApprovalRequired { .. } => return Err(forbidden(format!("{name} needs a person's approval; ask for this call with it."))),
            PermissionDecision::Allow { .. } => {}
        }
        if let Some(rule) = &target.sensitive {
            if by_person && !approved {
                return Err(Error::NeedsPerson(NeedsPerson { kind: rule.kind, message: format!("Undoing {name} needs a person's approval, as the change did."), count: None, cost: None, later: false }));
            }
        }
        if let Some(db) = self.scope.db() {
            if target.changes() {
                let claim = Claim::Call(name.to_owned());
                claim.apply(db).await?;
                lock(&call.live).claims.held_to.push(claim);
            }
        }
        Ok(())
    }

    fn places(&self) -> Places<'_> {
        Places { rt: &self.rt, call: &self.call, scope: &self.scope, own: &self.allowed.visibility }
    }

    fn attempt(&self, limit: &str, key: &str) -> Result<(AttemptLimit, String), Error> {
        let Some(own) = self.call.tool.attempt_limits.iter().find(|own| own.name == limit) else {
            return Err(Error::other(format!("{} touched the attempt limit {limit}, which its attemptLimits do not list", self.call.tool.name)));
        };
        Ok((own.clone(), attempt_key_hash(limit, key)))
    }

    async fn in_own<T, F, Fut>(&self, none: T, work: F) -> Result<T, Error>
    where
        F: FnOnce(Db) -> Fut,
        Fut: std::future::Future<Output = Result<T, Error>>,
    {
        let Some(database) = self.rt.database() else { return Ok(none) };
        match database.with_side_tenant(&self.call.tenant(), work).await {
            Err(Error::Db(error)) if error.is_tenant_access() => Ok(none),
            other => other,
        }
    }

    fn write_only(&self, what: &str) -> Result<(), Error> {
        if self.recorder.is_none() {
            return Err(Error::other(format!("{} {what}, which only a write may do", self.call.tool.name)));
        }
        Ok(())
    }
}

#[async_trait]
impl Services for CallServices {
    fn now(&self) -> i64 {
        self.call.as_of.unwrap_or_else(|| self.rt.now())
    }

    fn tenant(&self) -> TenantContext {
        self.call.tenant()
    }

    fn seams(&self) -> madops_base_core::seams::Seams {
        self.rt.seams().clone()
    }

    async fn visibility_in(&self, sub_account_id: &str) -> Result<RecordVisibility, Error> {
        self.places().visibility_in(sub_account_id).await
    }

    async fn visibility_across(&self, sub_account_ids: &[String]) -> Result<BTreeMap<String, RecordVisibility>, Error> {
        self.places().visibility_across(sub_account_ids).await
    }

    async fn sight_of(&self, principal: &Principal, tool: &str) -> Result<RecordVisibility, Error> {
        self.places().sight_of(principal, tool).await
    }

    async fn check_for(&self, ask: CheckFor) -> Result<CheckedFor, Error> {
        self.places().check_for(ask).await
    }

    async fn callable(&self, tools: &[String]) -> Result<Vec<String>, Error> {
        self.places().callable(tools).await
    }

    async fn reaches(&self, sub_account_id: &str) -> Result<bool, Error> {
        self.places().reaches(sub_account_id).await
    }

    fn report(&self, problem: &str) {
        self.rt.report(problem, self.call.tool.name);
    }

    async fn may_do(&self, module: &str, action: RoleAction) -> Result<bool, Error> {
        Ok(self.rt.may_do_all(&self.call, &self.scope, false, false, &[(module.to_owned(), action)]).await.map_err(crate::call::Fail::into_error)?.first() == Some(&true))
    }

    async fn may_do_to_record(&self, module: &str, action: RoleAction) -> Result<bool, Error> {
        Ok(self.rt.may_do_all(&self.call, &self.scope, false, true, &[(module.to_owned(), action)]).await.map_err(crate::call::Fail::into_error)?.first() == Some(&true))
    }

    async fn may_take(&self, module: &str, action: RoleAction) -> Result<bool, Error> {
        Ok(self.rt.may_do_all(&self.call, &self.scope, true, false, &[(module.to_owned(), action)]).await.map_err(crate::call::Fail::into_error)?.first() == Some(&true))
    }

    async fn may_do_all(&self, rights: &[(String, RoleAction)]) -> Result<Vec<bool>, Error> {
        self.rt.may_do_all(&self.call, &self.scope, false, false, rights).await.map_err(crate::call::Fail::into_error)
    }

    fn keep(&self, write: KeptWrite) {
        lock(&self.scope.kept).push(Kept { tenant: self.call.tenant(), tool: self.call.tool.name.to_owned(), claims: lock(&self.call.live).claims.all(), write });
    }

    fn tools(&self) -> Caller {
        self.caller.get_or_init(|| Caller(Arc::new(RuntimeCaller {
            rt: self.rt.clone(),
            outer: self.call.clone(),
            scope: self.scope.clone(),
            recorder: self.recorder.clone(),
            counts: Default::default(),
        }))).clone()
    }

    async fn enter_created_account(&self, account_id: &str) -> Result<(), Error> {
        let call = &self.call;
        let db = self.scope.db();
        let (false, Some(_), Some(db)) = (!call.via.is_empty(), &self.recorder, db) else {
            return Err(Error::other(format!("{}: only a top-level write enters the Account it created", call.tool.name)));
        };
        if lock(&call.live).created_from.is_some() {
            return Err(Error::other(format!("{} entered the Account it created already", call.tool.name)));
        }
        db.query("SELECT tenancy.enter_created($1)", params![account_id]).await?;
        let mut live = lock(&call.live);
        let before = live.tenant.clone();
        let entered = TenantContext::new(account_id.to_owned(), None, before.principal.clone(), before.permission_version);
        live.created_from = Some(before);
        live.tenant = entered;
        Ok(())
    }

    async fn enter_signed_in_user(&self, ticket_sha256: &str) -> Result<Value, Error> {
        let call = &self.call;
        let name = call.tool.name;
        let (false, Some(_), Some(db)) = (!call.via.is_empty(), &self.recorder, self.scope.db()) else {
            return Err(Error::other(format!("{name}: only a top-level write signs its visitor in")));
        };
        if !call.tool.visitor.as_ref().is_some_and(|v| v.host) {
            return Err(Error::other(format!("{name}: only a tool of a Brand's host page (visitor: {{ host: true }}) signs its visitor in")));
        }
        let tenant = call.tenant();
        let principal = &tenant.principal;
        if principal.kind != PrincipalKind::Visitor || !principal.id.starts_with("host:") || principal.on_behalf_of.is_some() || tenant.sub_account_id.is_some() {
            return Err(Error::other(format!("{name}: only a visitor of a Brand's host, at its Account scope, signs in")));
        }
        {
            let live = lock(&call.live);
            if live.signed_in_from.is_some() || live.created_from.is_some() {
                return Err(Error::other(format!("{name} signs its visitor in once, and never in an Account it created")));
            }
        }
        let ticket = (ticket_sha256.len() == 64 && ticket_sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))).then(|| ticket_sha256.to_owned());
        let row = db
            .query_opt("SELECT user_id, brand_id, auth_request, permission_version::text AS permission_version FROM tenancy.enter_signed_in($1)", params![ticket])
            .await?;
        let Some(signed) = row else {
            return Err(Error::Tool(ToolError::not_found("This sign-in has ended or was used already. Sign in again.")));
        };
        let user_id = signed.string("user_id");
        let brand_id = signed.string("brand_id");
        let permission_version = signed.str("permission_version").and_then(|v| v.parse::<i64>().ok()).unwrap_or_default();
        let mut entered = TenantContext::new(tenant.account_id.clone(), None, Principal::new(PrincipalKind::User, user_id.clone()), permission_version);
        entered.brand_id = Some(brand_id.clone());
        let mut live = lock(&call.live);
        live.signed_in_from = Some(tenant.clone());
        live.tenant = entered;
        Ok(serde_json::json!({ "userId": user_id, "brandId": brand_id, "authRequest": signed.value("auth_request") }))
    }

    async fn authorize_as(&self, tool: &str) -> Result<(), Error> {
        self.authorize(tool, true, true).await
    }

    async fn authorize_change(&self, tools: &[String]) -> Result<(), Error> {
        let registry = self.rt.registry();
        let mut known: Vec<String> = Vec::new();
        for name in tools {
            if registry.get(name).is_some() && !known.contains(name) {
                known.push(name.clone());
            }
        }
        let callers: Vec<String> = known.iter().filter(|name| !run_by_platform(registry.get(name).as_deref())).cloned().collect();
        let made: Vec<String> = callers
            .iter()
            .filter(|name| !callers.iter().any(|other| other != *name && registry.get(other).is_some_and(|t| t.includes(name))))
            .cloned()
            .collect();
        if made.is_empty() {
            if let Some(outermost) = known.first() {
                self.authorize(outermost, false, false).await?;
            }
            return Ok(());
        }
        for name in &made {
            self.authorize(name, true, false).await?;
        }
        let parts: Vec<String> = callers.iter().filter(|name| !made.contains(name)).cloned().collect();
        let Some(db) = self.scope.db() else { return Ok(()) };
        if parts.is_empty() {
            return Ok(());
        }
        let mut claims: Vec<Claim> = made.iter().map(|name| Claim::Included(name.clone())).collect();
        claims.extend(parts.iter().filter(|name| registry.get(name).is_some_and(|t| t.changes())).map(|name| Claim::Call(name.clone())));
        for claim in &claims {
            claim.apply(db).await?;
        }
        lock(&self.call.live).claims.held_to.extend(claims);
        Ok(())
    }

    async fn claim_in(&self, db: &Db) -> Result<(), Error> {
        if self.call.tool.changes() {
            let claims = lock(&self.call.live).claims.all();
            for claim in claims {
                claim.apply(db).await?;
            }
        }
        Ok(())
    }

    async fn outside(&self, work: OutsideWork, options: Option<OutsideOptions>) -> Result<Value, Error> {
        madops_base_core::outside::leave().await;
        let call = &self.call;
        let name = call.tool.name;
        {
            let live = lock(&call.live);
            if live.created_from.is_some() {
                return Err(Error::other(format!("{name} works outside its transaction after creating an Account, which only that transaction holds")));
            }
            if live.signed_in_from.is_some() {
                return Err(Error::other(format!("{name} works outside its transaction after signing its visitor in, which only that transaction holds")));
            }
        }
        let detach = self.scope.detacher().filter(|_| call.via.is_empty() || call.detached);
        let Some(detach) = detach else { return madops_base_core::outside::in_time(name, work(self.tools())).await };
        if self.recorder.as_ref().is_some_and(|recorder| recorder.held().recorded()) {
            return Err(Error::other(format!("{name} recorded a change before working outside its transaction; record changes after.")));
        }
        let caller = self.rt.detached_caller(call.clone(), self.recorder.as_ref().map(|recorder| recorder.activity.clone()));
        detach.ask(&self.scope, Box::new(move || work(caller)), options).await
    }

    async fn reserve(&self, ask: ReserveRequest) -> Result<Option<HeldReservation>, Error> {
        self.write_only("reserves Wallet money")?;
        madops_base_core::outside::leave().await;
        let Some(recorder) = &self.recorder else { return Ok(None) };
        let Some(reservations) = self.rt.0.seams.find::<dyn Reservations>() else { return Ok(None) };
        let tenant = self.call.tenant();
        let sub = ask.sub_account_id.clone().or_else(|| tenant.sub_account_id.clone());
        {
            let mut spending = recorder.spending();
            let first = spending.hand_back.as_ref().and_then(|hand_back| hand_back.front().cloned());
            let same = |hold: &HeldReservation| match hold {
                HeldReservation::Reserved { item, units, sub_account_id, .. } | HeldReservation::Refused { item, units, sub_account_id, .. } => {
                    *item == ask.item && *units == ask.units && *sub_account_id == sub
                }
            };
            if let Some(before) = first.filter(same) {
                if let Some(hand_back) = spending.hand_back.as_mut() {
                    hand_back.pop_front();
                }
                spending.reserved.push(before.clone());
                return Ok(Some(before));
            }
        }
        let name = self.call.tool.name;
        let key = format!("{name}:{}", madops_base_core::ids::new_id());
        let result = reservations.reserve(ReserveAsk { tenant: &tenant, sub_account_id: sub.as_deref(), key: &key, item: &ask.item, units: ask.units, hold_days: ask.hold_days }).await?;
        let id = match result {
            Reserved::Refused { reason, .. } => {
                let refused = refused_hold(&reason, &ask.item, ask.units, sub);
                recorder.spending().reserved.push(refused.clone());
                return Ok(Some(refused));
            }
            Reserved::Reserved { id } => id,
        };
        let held = HeldReservation::Reserved { id: id.clone(), key, item: ask.item.clone(), units: ask.units, sub_account_id: sub.clone() };
        recorder.spending().reserved.push(held.clone());
        let tally = recorder.spending().tally.clone();
        if let Some(tally) = tally {
            let cost = self.rt.wallet_price(&self.call, &ask.item, ask.units, sub.as_deref()).await?;
            let hold = self.rt.count_on_grant(&self.call, &self.scope, &tally, Add { cost, reservation: Some((id, sub)), ..Add::default() }).await?;
            if let Some(hold) = hold {
                recorder.spending().grant_holds.push(hold);
            }
        }
        Ok(Some(held))
    }

    async fn costs(&self, cost: CostEstimate) -> Result<(), Error> {
        self.write_only("says what it moves")?;
        if !(0..=MAX_SAFE_INTEGER).contains(&cost.amount_micros) {
            return Err(Error::other(format!("{} said it moves {}, not a whole amount of none or more", self.call.tool.name, cost.amount_micros)));
        }
        let Some(recorder) = &self.recorder else { return Ok(()) };
        let tally = recorder.spending().tally.clone();
        let Some(tally) = tally else { return Ok(()) };
        if self.scope.replaying_for(&self.call) {
            return Ok(());
        }
        let hold = self.rt.count_on_grant(&self.call, &self.scope, &tally, Add { cost: Some(cost), ..Add::default() }).await?;
        if let Some(hold) = hold {
            recorder.spending().grant_holds.push(hold);
        }
        Ok(())
    }

    async fn spends_on(&self, hold_id: &str, sub_account_id: Option<String>, so_far: CostEstimate, spent: bool, next: Option<CostEstimate>) -> Result<(), Error> {
        self.write_only("says what a Wallet hold's work costs")?;
        if !(0..=MAX_SAFE_INTEGER).contains(&so_far.amount_micros) {
            return Err(Error::other(format!("{} said a Wallet hold's work costs {}, not a whole amount of none or more", self.call.tool.name, so_far.amount_micros)));
        }
        let Some(recorder) = &self.recorder else { return Ok(()) };
        let tally = recorder.spending().tally.clone();
        let Some(tally) = tally else { return Ok(()) };
        if self.scope.replaying_for(&self.call) {
            return Ok(());
        }
        let sub = sub_account_id.or_else(|| self.call.tenant().sub_account_id);
        let holds = self.rt.count_up_to(&self.call, &self.scope, &tally, (hold_id.to_owned(), sub), so_far, spent, next).await?;
        let mut spending = recorder.spending();
        for one in holds {
            if !spending.grant_holds.iter().any(|had| had.grant_id == one.grant_id && had.key == one.key) {
                spending.grant_holds.push(one);
            }
        }
        Ok(())
    }

    async fn shown_prices(&self, asks: &[(String, f64)], ours: Vec<Option<(i64, String)>>) -> Result<Option<Vec<Option<(i64, String)>>>, Error> {
        let tenant = self.call.tenant();
        let Some(sub) = tenant.sub_account_id.clone().filter(|_| !self.call.our_prices) else { return Ok(Some(ours)) };
        let Some(reservations) = self.rt.0.seams.find::<dyn Reservations>() else { return Ok(Some(ours)) };
        let items: Vec<HeldItem> = asks.iter().map(|(item, units)| HeldItem { item: item.clone(), units: *units }).collect();
        let shown = match reservations.shown(&tenant, &sub, &items).await {
            None => return Ok(Some(ours)),
            Some(Err(_)) => Some(asks.iter().map(|_| None).collect()),
            Some(Ok(shown)) => shown.map(|prices| prices.into_iter().map(|price| price.map(|price| (price.amount_micros, price.currency))).collect()),
        };
        Ok(Some(shown.unwrap_or(ours)))
    }

    fn work_went_out(&self) -> bool {
        self.scope.replaying_for(&self.call)
    }

    async fn count_attempt(&self, limit: &str, key: &str) -> Result<Value, Error> {
        #[cfg(feature = "harness")]
        if madops_base_core::harness::RuntimeFault::active() == madops_base_core::harness::RuntimeFault::FirstAttempt {
            return Ok(serde_json::json!({ "n": 1 }));
        }
        let (own, hash) = self.attempt(limit, key)?;
        let rule = &own.rule;
        let number = |name: &str| rule.get(name).cloned().unwrap_or(Value::Null);
        let values = vec![Param::from(hash.as_str()), Param::from(own.per == "account"), Param::from_value(&number("slowAfter")), Param::from_value(&number("pauseAfter")), Param::from_value(&number("pauseMs")), Param::from_value(&number("quietMs"))];
        let tool = self.call.tool.name;
        let counted = self
            .in_own((true, 0, 0), move |db| async move {
                let row = db.query_opt("SELECT counted, n, wait FROM public.tool_attempt_count($1, $2, $3, $4, $5, $6)", &values).await?;
                let Some(row) = row else { return Err(Error::other(format!("{tool}: the attempt count of {} returned no row", own.name))) };
                Ok((row.bool("counted") == Some(true), row.i64("n").unwrap_or_default(), row.i64("wait").unwrap_or_default()))
            })
            .await?;
        let (true_count, n, wait) = counted;
        if true_count {
            return Ok(serde_json::json!({ "n": n }));
        }
        let wait = wait.max(1);
        match own.past {
            "refuse" => {
                let mut error = ToolError::new(ErrorCode::QuotaExceeded, own.message);
                error.retry_after_seconds = Some(wait as u64);
                Err(Error::Tool(error))
            }
            "skip" => Ok(serde_json::json!({ "skipped": true, "wait": wait })),
            _ => {
                lock(&self.call.live).held_by = Some(own.name.to_owned());
                Ok(serde_json::json!({ "held": true, "wait": wait }))
            }
        }
    }

    async fn passed_attempt(&self, limit: &str, key: &str) -> Result<(), Error> {
        let (own, hash) = self.attempt(limit, key)?;
        if own.on_pass == "none" {
            return Ok(());
        }
        let values = vec![Param::from(hash.as_str()), Param::from(own.per == "account"), Param::from(own.on_pass == "reset")];
        self.in_own((), move |db| async move {
            db.query("SELECT public.tool_attempt_pass($1, $2, $3)", &values).await?;
            Ok(())
        })
        .await
    }

    async fn tell_once(&self, limit: &str, key: &str, notify: Option<KeptWrite>) -> Result<bool, Error> {
        let (own, hash) = self.attempt(limit, key)?;
        let values = vec![Param::from(hash.as_str()), Param::from(own.per == "account")];
        self.in_own(false, move |db| async move {
            let row = db.query_opt("SELECT public.tool_attempt_tell($1, $2) AS told", &values).await?;
            let told = row.and_then(|r| r.bool("told")) == Some(true);
            if told {
                if let Some(notify) = notify {
                    notify(db).await?;
                }
            }
            Ok(told)
        })
        .await
    }
}

fn attempt_key_hash(name: &str, key: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(format!("{name}\n{key}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

struct RuntimeCaller {
    rt: Runtime,
    outer: Prepared,
    scope: Arc<Scope>,
    recorder: Option<Recorder>,
    counts: tokio::sync::Mutex<HashMap<String, u32>>,
}

#[async_trait]
impl ToolCaller for RuntimeCaller {
    async fn call(&self, name: &str, input: Value, options: NestedCallOptions) -> Result<CallResult, Error> {
        let mut stack = self.outer.via.clone();
        stack.push(self.outer.tool.name.to_owned());
        let Ok(mut counts) = self.counts.try_lock() else {
            return Err(Error::other(format!("{} called {name} while another of its nested calls was running; await each nested call before the next.", self.outer.tool.name)));
        };
        if stack.iter().any(|n| n == name) {
            return Err(Error::other(format!("{name} is already running in this call ({}), so calling it again would loop.", stack.join(" > "))));
        }
        if stack.len() > MAX_NESTED_DEPTH {
            let mut all = stack.clone();
            all.push(name.to_owned());
            return Err(Error::other(format!("Nested calls go at most {MAX_NESTED_DEPTH} deep: {}.", all.join(" > "))));
        }
        let count = counts.entry(name.to_owned()).or_insert(0);
        *count += 1;
        boxed(|| self.rt.nested(&self.outer, &self.scope, self.recorder.as_ref(), stack, name, input, options, *count)).await
    }
}
