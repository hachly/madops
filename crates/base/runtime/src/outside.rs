// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::future::BoxFuture;
use madops_base_core::context::{Activity, CallResult, NestedCallOptions, OutsideAgain, OutsideOptions, ToolCaller};
use madops_base_core::db::{Database, Db, TxOptions, enter, finish};
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::tenant::{PrincipalKind, TenantContext};
use madops_base_core::tool::{ActionClass, Calls, CostEstimate};
use serde_json::Value;
use tokio::sync::{Notify, mpsc, oneshot};

use crate::call::{BeforeRelease, CallOptions, CheckedAs, Fail, Kept, Operation, Outside, Prepared, Scope, held_inside, lock};
use crate::operations::{LeaseAgain, OperationRecord, OperationState};
use crate::places::may_enter;
use crate::runtime::{boxed, MAX_NESTED_DEPTH, Origin, Runtime, not_finished, still_running};
use crate::spending::{Tally, held_by};

const OUTSIDE_LIMIT_SECONDS: u64 = 120;
const OPERATION_LEASE_MARGIN_MS: i64 = 30_000;
const HEARTBEAT_MAX_MS: i64 = 30_000;
pub(crate) const RERUNS: u32 = 3;
pub(crate) const TAKEN_OVER: &str = "A retry with the same operation id took this operation over once this call's lease ran out, so this call changed nothing; the retry's answer is the operation's. Send it again with the same operation id to read it.";

pub(crate) type Work = Box<dyn FnOnce() -> BoxFuture<'static, Result<Value, Error>> + Send>;

type Again = Option<Result<OutsideAgain, String>>;

pub(crate) struct Asked {
    work: Work,
    lease_ms: i64,
    again: Again,
    resume: oneshot::Sender<Result<Value, Error>>,
}

enum Mode {
    First(Option<mpsc::UnboundedSender<Asked>>),
    Replay { outcome: Result<Value, Error>, from: Arc<Outside> },
}

pub(crate) struct Detacher {
    tool: &'static str,
    mode: Mutex<Mode>,
}

pub(crate) fn gives_way(error: &Fail) -> bool {
    match error {
        Fail::Error(Error::Tool(error)) => error.code == ErrorCode::OperationInProgress && error.stopped_outside.is_none() && error.message != TAKEN_OVER,
        Fail::Error(error) => error.may_go_again().is_some(),
        _ => false,
    }
}

impl Detacher {
    fn once(&self) -> Error {
        Error::other(format!("{} may work outside its transaction once per call", self.tool))
    }

    pub(crate) async fn ask(&self, scope: &Scope, work: Work, options: Option<OutsideOptions>) -> Result<Value, Error> {
        let replay = match &*lock(&self.mode) {
            Mode::Replay { outcome, from } => Some((outcome.clone(), from.clone())),
            Mode::First(sender) => {
                if sender.is_none() {
                    return Err(self.once());
                }
                None
            }
        };
        if let Some((outcome, from)) = replay {
            if !from.replaying.swap(false, Ordering::SeqCst) {
                return Err(self.once());
            }
            let from_work = lock(&from.from_work).clone();
            let running = lock(&scope.running).clone();
            if let Some(running) = running {
                running.recorder.held().refused.extend(from_work);
            }
            return outcome;
        }
        let limit = options.as_ref().and_then(|options| options.limit_seconds).unwrap_or(OUTSIDE_LIMIT_SECONDS);
        let again: Again = options.map(|options| options.again);
        if let Some(Err(never)) = &again {
            if madops_base_schema::js_trim(never).is_empty() {
                return Err(Error::other(format!("{} says its work outside may not run again but not why", self.tool)));
            }
        }
        if limit == 0 {
            return Err(Error::other(format!("{} gave its work outside a time limit of {limit} seconds, not a number of seconds above none", self.tool)));
        }
        let running = lock(&scope.running).clone();
        if let Some(live) = running {
            let (tally, grant_holds, held, reserved) = {
                let spending = live.recorder.spending();
                (spending.tally.clone(), spending.grant_holds.clone(), spending.held.clone(), spending.reserved.clone())
            };
            let refused_at = live.recorder.held().refused.len();
            *lock(&scope.outside) = Some(Arc::new(Outside {
                call: live.call,
                allowed: live.allowed,
                took_over: live.took_over,
                recorder: live.recorder,
                put_back: live.put_back,
                held,
                reserved,
                grant_holds,
                tally_then: tally.as_ref().map(Tally::at),
                tally,
                refused_at,
                from_work: Mutex::new(Vec::new()),
                rerun: Mutex::new(None),
                kept: Default::default(),
                replaying: Default::default(),
            }));
        }
        let sender = match &mut *lock(&self.mode) {
            Mode::First(sender) => sender.take(),
            Mode::Replay { .. } => None,
        };
        let Some(sender) = sender else { return Err(self.once()) };
        let (resume, resumed) = oneshot::channel();
        let lease_ms = i64::try_from(limit).unwrap_or(i64::MAX / 2).saturating_mul(1000).saturating_add(OPERATION_LEASE_MARGIN_MS);
        if sender.send(Asked { work, lease_ms, again, resume }).is_err() {
            return Err(self.once());
        }
        resumed.await.unwrap_or_else(|_| Err(Error::other(format!("{} lost its transaction while it worked outside", self.tool))))
    }
}

pub(crate) async fn open_transaction(database: &Database, tenant: &TenantContext, options: &TxOptions) -> Result<Db, Error> {
    let db = Database::borrow(if options.on_side { &database.side } else { &database.app }).await.map_err(Error::from)?;
    let begin = db.begin(if options.snapshot { "BEGIN ISOLATION LEVEL REPEATABLE READ" } else { "BEGIN" }).await;
    let entered = match begin {
        Ok(()) => enter(&db, tenant, options.request_host.as_deref()).await,
        Err(error) => Err(error),
    };
    #[cfg(feature = "harness")]
    let entered = if entered.is_ok() && madops_base_core::harness::RuntimeFault::active() == madops_base_core::harness::RuntimeFault::SessionTenant {
        db.batch("SELECT set_config('tenancy.account_id', current_setting('tenancy.account_id'), false),
                         set_config('tenancy.sub_account_ids', current_setting('tenancy.sub_account_ids'), false)").await
    } else {
        entered
    };
    if let Err(error) = entered {
        let _ = finish::<()>(db, Err(Error::Db(error.clone()))).await;
        return Err(Error::Db(error));
    }
    Ok(db)
}

async fn open_again(database: &Database, tenant: &TenantContext, options: &TxOptions) -> Result<Db, Error> {
    for _ in 0..RERUNS {
        match open_transaction(database, tenant, options).await {
            Err(error) if error.no_connection() => {}
            opened => return opened,
        }
    }
    open_transaction(database, tenant, options).await
}

pub(crate) async fn close<T>(db: Db, out: Result<T, Fail>) -> Result<T, Fail> {
    match out {
        Ok(value) => finish(db, Ok(value)).await.map_err(Fail::Error),
        Err(Fail::Error(error)) => finish::<T>(db, Err(error)).await.map_err(Fail::Error),
        Err(other) => {
            let _ = finish::<()>(db, Err(Error::other("rolled back"))).await;
            Err(other)
        }
    }
}

struct Beat {
    stopped: Arc<AtomicBool>,
    wake: Arc<Notify>,
}

impl Beat {
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }
}

struct Ended {
    result: CallResult,
    journaled: bool,
}

impl Runtime {
    pub async fn rehearse(&self, name: &str, input: Value, call: CallOptions) -> Result<Option<CostEstimate>, ToolError> {
        let Some(database) = self.0.database.clone() else { return Ok(None) };
        let work = {
            let (this, name) = (self.clone(), name.to_owned());
            async move {
                let mut call = this.prepare(&name, &input, &call, Origin::default())?;
                if call.tool.action_class != ActionClass::Reversible {
                    return Ok(None);
                }
                call.covered = true;
                let db = open_transaction(&database, &call.tenant(), &Self::transaction_of(&call, madops_base_core::db::request_host())).await?;
                let scope = Scope::new(Some(&db), Arc::default());
                let out = madops_base_core::outside::rehearsed(this.perform(call, &scope, None)).await;
                scope.db.unbind();
                close::<()>(db, Err(Fail::Error(Error::other("rolled back")))).await.ok();
                match out {
                    Some(Err(fail)) => Err(fail),
                    Some(Ok(CallResult::Err(error))) => Err(error.into()),
                    _ => Ok(lock(&scope.started).as_ref().and_then(|call| call.cost_estimate.clone())),
                }
            }
        };
        let done = tokio::spawn(madops_base_core::db::REQUEST_HOST.scope(madops_base_core::db::request_host(), work)).await;
        let error = match done {
            Ok(Ok(cost)) => return Ok(cost),
            Ok(Err(Fail::Error(error @ (Error::Tool(_) | Error::Db(_))))) => error,
            _ => return Ok(None),
        };
        match self.failure(Fail::Error(error), name) {
            CallResult::Err(error) if !matches!(error.code, ErrorCode::Internal | ErrorCode::OperationInProgress | ErrorCode::ApprovalRequired) => Err(error),
            _ => Ok(None),
        }
    }

    pub(crate) async fn detachable(
        &self,
        database: &Database,
        call: Prepared,
        kept: Arc<Mutex<Vec<Kept>>>,
        after: Option<BeforeRelease>,
        refused: Option<&(dyn Fn() -> CallResult + Send + Sync)>,
    ) -> Result<CallResult, Fail> {
        let claimed_as = call.tenant();
        let options = Self::transaction_of(&call, madops_base_core::db::request_host());
        let db = match open_transaction(database, &claimed_as, &options).await {
            Ok(db) => db,
            Err(error) => return boxed(|| self.not_entered(call, error, refused)).await,
        };
        let tool = call.tool.name;
        let scope = Scope::new(Some(&db), kept);
        scope.runs_again.store(call.runs_again, Ordering::SeqCst);
        let (asks, mut asked) = mpsc::unbounded_channel::<Asked>();
        *lock(&scope.detach) = Some(Arc::new(Detacher { tool, mode: Mutex::new(Mode::First(Some(asks))) }));
        let operation = call.operation.clone();
        let lease = operation.is_some() && self.0.operations.leases();
        let mut running = std::pin::pin!(async {
            let result = self.perform(call.clone(), &scope, None).await?;
            if let (CallResult::Ok { data, .. }, Some(after)) = (&result, &after) {
                if let Some(db) = scope.db() {
                    let counted = lock(&scope.counted).clone();
                    after(db.clone(), data.clone(), counted).await?;
                }
            }
            Ok::<CallResult, Fail>(result)
        });
        let first = tokio::select! {
            biased;
            out = &mut running => Ok(out),
            asked = asked.recv() => Err(asked),
        };
        let asked = match first {
            Ok(out) => {
                let out = match out {
                    Ok(result) if operation.is_some() => self.journaled_in(&db, &result).await.map(|journaled| Ended { result, journaled }),
                    Ok(result) => Ok(Ended { result, journaled: false }),
                    Err(error) => Err(error),
                };
                scope.db.unbind();
                let ended = close(db, out).await?;
                if ended.journaled {
                    self.flush_journal(&call).await;
                }
                return Ok(ended.result);
            }
            Err(None) => {
                scope.db.unbind();
                return close::<CallResult>(db, Err(Fail::Error(Error::other(format!("{tool} lost its transaction while it worked outside"))))).await;
            }
            Err(Some(asked)) => asked,
        };
        let Asked { work, lease_ms, again, resume } = asked;
        let lease_again = LeaseAgain::from(again.as_ref());
        let renewed = match (&operation, lease) {
            (Some(operation), true) => self.0.operations.lease(&operation.key, &operation.holder, self.now() + lease_ms, &lease_again, Some(&db)).await,
            _ => Ok(true),
        };
        let renewed = match renewed {
            Ok(true) => Ok(()),
            Ok(false) => Err(Fail::Error(Error::other(format!("{tool} lost its operation's claim inside its own transaction")))),
            Err(error) => Err(Fail::Error(error)),
        };
        *lock(&scope.rows) = None;
        scope.db.unbind();
        close(db, renewed).await?;
        let beat = match (&operation, lease) {
            (Some(operation), true) => Some(self.heartbeat(tool, claimed_as.clone(), operation.clone(), lease_ms, lease_again.clone())),
            _ => None,
        };
        let outcome = madops_base_core::outside::without_turn(madops_base_core::money::guarded(madops_base_core::outside::in_time(tool, work()))).await;
        if let Some(beat) = beat {
            beat.stop();
        }
        let out = lock(&scope.outside).clone();
        let reruns = Arc::new(AtomicU32::new(0));
        if let Some(out) = &out {
            let from_work = out.recorder.held().refused.get(out.refused_at..).map(<[_]>::to_vec).unwrap_or_default();
            *lock(&out.from_work) = from_work;
            let counted = reruns.clone();
            *lock(&out.rerun) = Some(Arc::new(move |error: &Fail| gives_way(error) && counted.load(Ordering::SeqCst) < RERUNS));
        }
        let kept_outcome = outcome.clone();
        let rest = async {
            let db = open_again(database, &call.tenant(), &options).await.map_err(Fail::Error)?;
            scope.db.bind(&db);
            let went_on = async {
                self.go_on(&db, &call, operation.as_ref()).await?;
                if call.operation.is_none() && call.tenant().principal.kind != PrincipalKind::Operator {
                    db.batch("SET TRANSACTION READ ONLY").await?;
                }
                Ok::<(), Fail>(())
            }
            .await;
            if let Err(error) = went_on {
                let told = match &error {
                    Fail::Error(error) => error.clone(),
                    Fail::ApprovalRequired(body) | Fail::Propagated(_, body) => Error::Tool(body.clone()),
                };
                let _ = resume.send(Err(told));
                let _ = (&mut running).await;
                scope.db.unbind();
                return close::<Ended>(db, Err(error)).await;
            }
            let _ = resume.send(outcome);
            let ended = match (&mut running).await {
                Ok(result) if operation.is_some() => self.journaled_in(&db, &result).await.map(|journaled| Ended { result, journaled }),
                Ok(result) => Ok(Ended { result, journaled: false }),
                Err(error) => Err(error),
            };
            scope.db.unbind();
            close(db, ended).await
        };
        let ended = match rest.await {
            Ok(ended) => ended,
            Err(first) => {
                let mut failed = first;
                loop {
                    let rerun = out.clone().filter(|out| out.kept.load(Ordering::SeqCst) && reruns.load(Ordering::SeqCst) < RERUNS);
                    let turn = rerun.is_none() || !failed.waits_turn() || madops_base_core::outside::wait_turn().await;
                    let Some(from) = rerun.filter(|_| turn) else {
                        return Err(boxed(|| self.stop(database, &call, operation.as_ref(), lease, &again, out.as_deref(), &claimed_as, failed)).await);
                    };
                    reruns.fetch_add(1, Ordering::SeqCst);
                    match boxed(|| self.run_again(database, &call, &options, &scope, from, &kept_outcome, operation.as_ref(), &after)).await {
                        Ok(ended) => break ended,
                        Err(error) => failed = error,
                    }
                }
            }
        };
        if let CallResult::Err(error) = &ended.result {
            if !matches!(again, Some(Err(_))) || error.not_delivered {
                self.abandon(database, operation.as_ref(), &claimed_as).await?;
            }
        } else if ended.journaled {
            self.flush_journal(&call).await;
        }
        Ok(ended.result)
    }

    fn heartbeat(&self, tool: &'static str, tenant: TenantContext, operation: Operation, lease_ms: i64, again: LeaseAgain) -> Beat {
        let this = self.clone();
        let every = std::time::Duration::from_millis(u64::try_from((lease_ms / 3).min(HEARTBEAT_MAX_MS)).unwrap_or(0));
        let beat = Beat { stopped: Arc::new(AtomicBool::new(false)), wake: Arc::new(Notify::new()) };
        let stopped = beat.stopped.clone();
        let wake = beat.wake.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = tokio::time::sleep(every) => {}
                    () = wake.notified() => return,
                }
                if stopped.load(Ordering::SeqCst) {
                    return;
                }
                let Some(database) = this.0.database.clone() else { return };
                let renewed = database
                    .with_side_tenant(&tenant, |db| {
                        let this = this.clone();
                        let operation = operation.clone();
                        let again = again.clone();
                        async move { this.0.operations.lease(&operation.key, &operation.holder, this.now() + lease_ms, &again, Some(&db)).await }
                    })
                    .await;
                match renewed {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(error) => this.report(&error.to_string(), &format!("{tool} (operation lease)")),
                }
                if stopped.load(Ordering::SeqCst) {
                    return;
                }
            }
        });
        beat
    }

    async fn go_on(&self, db: &Db, claimed: &Prepared, operation: Option<&Operation>) -> Result<(), Fail> {
        if let Some(operation) = operation {
            if !self.0.operations.hold(&operation.key, &operation.holder, Some(db)).await? {
                let mut error = ToolError::new(ErrorCode::OperationInProgress, TAKEN_OVER);
                error.retry_after_seconds = Some(1);
                return Err(error.into());
            }
        }
        let claims = lock(&claimed.live).claims.all();
        for claim in claims {
            claim.apply(db).await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_again(
        &self,
        database: &Database,
        call: &Prepared,
        options: &TxOptions,
        scope: &Arc<Scope>,
        from: Arc<Outside>,
        outcome: &Result<Value, Error>,
        operation: Option<&Operation>,
        after: &Option<BeforeRelease>,
    ) -> Result<Ended, Fail> {
        let db = open_again(database, &call.tenant(), options).await.map_err(Fail::Error)?;
        scope.db.bind(&db);
        let ran = async {
            self.go_on(&db, &from.call, operation).await?;
            from.replaying.store(true, Ordering::SeqCst);
            *lock(&scope.detach) = Some(Arc::new(Detacher { tool: call.tool.name, mode: Mutex::new(Mode::Replay { outcome: outcome.clone(), from: from.clone() }) }));
            let result = self.perform(from.call.clone(), scope, None).await?;
            if let (CallResult::Ok { data, .. }, Some(after)) = (&result, after) {
                after(db.clone(), data.clone(), BTreeMap::new()).await?;
            }
            let journaled = self.journaled_in(&db, &result).await?;
            Ok::<Ended, Fail>(Ended { result, journaled })
        }
        .await;
        from.replaying.store(false, Ordering::SeqCst);
        scope.db.unbind();
        close(db, ran).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn stop(
        &self,
        database: &Database,
        call: &Prepared,
        operation: Option<&Operation>,
        lease: bool,
        again: &Again,
        out: Option<&Outside>,
        claimed_as: &TenantContext,
        error: Fail,
    ) -> Fail {
        let tool = call.tool.name;
        if let Some(out) = out {
            if out.kept.swap(false, Ordering::SeqCst) {
                self.release_wallet_holds(held_by(&out.call.tenant(), out.held.as_ref(), &out.reserved), tool).await;
                self.release_grant_holds(out.grant_holds.clone(), tool).await;
                if let Some(put_back) = &out.put_back {
                    put_back.apply();
                }
            }
        }
        let stopped = async {
            if let (Some(operation), true, true, false) = (operation, lease, gives_way(&error), matches!(again, Some(Ok(_)))) {
                let at = self.now().max(operation.created_at + 1);
                let lease_again = LeaseAgain::from(again.as_ref());
                let leased = database
                    .with_tenant(claimed_as, &TxOptions::on_request(), |db| {
                        let this = self.clone();
                        let operation = operation.clone();
                        async move { this.0.operations.lease(&operation.key, &operation.holder, at, &lease_again, Some(&db)).await }
                    })
                    .await?;
                if !leased {
                    return Ok(None);
                }
                let never = match again {
                    Some(Err(never)) => Some(never.clone()),
                    _ => None,
                };
                let record = OperationRecord {
                    tool: tool.to_owned(),
                    input_hash: operation.input_hash.clone(),
                    state: OperationState::Running,
                    result: None,
                    entry_id: None,
                    created_at: operation.created_at,
                    expires_at: operation.expires_at,
                    lease_until: Some(at),
                    again: None,
                    never,
                };
                return Ok::<Option<ToolError>, Error>(Some(still_running(&record, at)));
            }
            if !matches!(again, Some(Err(_))) || error.tool().is_some_and(|e| e.not_delivered) {
                self.abandon(database, operation, claimed_as).await.map_err(Fail::into_error)?;
            }
            Ok(None)
        }
        .await;
        match stopped {
            Ok(Some(still)) => Fail::Error(Error::Tool(still)),
            Ok(None) => error,
            Err(cause) => {
                self.report(&cause.to_string(), tool);
                if operation.is_some() && lease && gives_way(&error) && !matches!(again, Some(Ok(_))) { Fail::Error(Error::Tool(not_finished())) } else { error }
            }
        }
    }

    async fn abandon(&self, database: &Database, operation: Option<&Operation>, claimed_as: &TenantContext) -> Result<(), Fail> {
        let Some(operation) = operation else { return Ok(()) };
        database
            .with_tenant(claimed_as, &TxOptions::on_request(), |db| {
                let this = self.clone();
                let operation = operation.clone();
                async move { this.0.operations.abandon(&operation.key, Some(&db), Some(&operation.holder)).await }
            })
            .await
            .map_err(Fail::Error)
    }

    pub(crate) fn detached_caller(&self, outer: Prepared, refused_to: Option<Activity>) -> madops_base_core::context::Caller {
        madops_base_core::context::Caller(Arc::new(DetachedCaller { rt: self.clone(), outer, refused_to, counts: Mutex::new(HashMap::new()), queue: tokio::sync::Mutex::new(()) }))
    }
}

pub(crate) fn part_of_call(outer: &Prepared, name: &str, as_own: bool) -> Origin {
    let tool = &outer.tool;
    let included = !as_own && (name == crate::LINKED_COPY_CHECK || tool.includes(name));
    if !included && (as_own || tool.calls_as_own(name)) {
        let listed = matches!(&tool.calls, Some(Calls::Only(names)) if names.contains(&name));
        return Origin { chosen: !listed, ..Origin::default() };
    }
    Origin {
        part_of: outer.part_of_inside(),
        checked_as: if included { Some(outer.checked_as.clone().unwrap_or_else(|| CheckedAs::of(tool))) } else { None },
        started_with: if included { outer.started_with.clone() } else { None },
        ..Origin::default()
    }
}

struct DetachedCaller {
    rt: Runtime,
    outer: Prepared,
    refused_to: Option<Activity>,
    counts: Mutex<HashMap<String, u32>>,
    queue: tokio::sync::Mutex<()>,
}

impl DetachedCaller {
    async fn run(&self, name: &str, input: Value, options: NestedCallOptions, stack: Vec<String>, count: u32) -> Result<CallResult, Error> {
        let rt = &self.rt;
        let outer = &self.outer;
        let forbidden = |message: String| rt.failure(Fail::Error(Error::Tool(ToolError::new(ErrorCode::Forbidden, message))), name);
        if stack.iter().any(|one| one == name) {
            return Ok(forbidden(format!("{name} is already running in this call ({}), so calling it again would loop.", stack.join(" > "))));
        }
        if stack.len() > MAX_NESTED_DEPTH {
            let mut all = stack.clone();
            all.push(name.to_owned());
            return Ok(forbidden(format!("Calls go at most {MAX_NESTED_DEPTH} deep: {}.", all.join(" > "))));
        }
        let changes = rt.registry().get(name).is_some_and(|tool| tool.changes());
        if changes && outer.operation.is_none() {
            return Err(Error::other(format!("{} is a read, so it may not call {name}, which changes something.", outer.tool.name)));
        }
        let place = options.key.as_ref().map_or_else(|| format!("#{count}"), |key| format!("key:{key}"));
        let operation_id = match (&outer.operation, changes) {
            (Some(operation), true) => Some(format!("nested:{}", &crate::operations::hash_input(&crate::operations::operation_token(&outer.tenant(), &operation.id), &serde_json::json!([name, place]))[..40])),
            _ => None,
        };
        let outer_tenant = outer.tenant();
        let elsewhere = options.sub_account_id.as_ref().is_some_and(|named| Some(named) != outer_tenant.sub_account_id.as_ref());
        if let (true, Some(named)) = (elsewhere, &options.sub_account_id) {
            if !may_enter(&outer_tenant, named) {
                return Ok(rt.failure(Fail::Error(Error::Tool(ToolError::not_found("Not found."))), name));
            }
        }
        let mut tenant = outer_tenant.clone();
        if elsewhere {
            tenant.sub_account_id = options.sub_account_id.clone();
        }
        let attempt = async {
            let under_grant = Runtime::grant_under(outer, &outer_tenant, &options)?;
            let code_scopes = Runtime::code_scopes_for(outer, &options)?;
            let guide = rt.guide_of(name, &tenant, outer.guide.as_ref()).await;
            let origin = Origin {
                via: stack.clone(),
                detached: true,
                guide,
                held_to_rights_now: outer.held_to_rights_now || options.rights_now,
                under_grant,
                through_code: outer.through_code.clone(),
                code_scopes,
                held_to: held_inside(outer, &options),
                ..part_of_call(outer, name, options.as_own_action)
            };
            let call_options = Runtime::call_options_for_nested(outer, tenant.clone(), operation_id.clone(), &options);
            let mut call = rt.prepare(name, &input, &call_options, origin)?;
            if matches!(outer.tool.calls, Some(Calls::Any)) && (outer.via.is_empty() || outer.answers_code || outer.hands_back) {
                call.hands_back = true;
            }
            if let Some(to) = &self.refused_to {
                call.refused_to = Some(to.clone());
            }
            if elsewhere && options.approval_id.is_none() {
                call.approval_id = None;
            }
            let missing = || rt.failure(Fail::Error(Error::Tool(ToolError::not_found("Not found."))), name);
            boxed(|| rt.in_transaction_or(call, None, if elsewhere { Some(&missing) } else { None })).await
        }
        .await;
        Ok(match attempt {
            Ok(result) => result,
            Err(fail) => rt.failure(fail, name),
        })
    }
}

#[async_trait]
impl ToolCaller for DetachedCaller {
    async fn call(&self, name: &str, input: Value, options: NestedCallOptions) -> Result<CallResult, Error> {
        let mut stack = self.outer.via.clone();
        stack.push(self.outer.tool.name.to_owned());
        let count = {
            let mut counts = lock(&self.counts);
            let count = counts.entry(name.to_owned()).or_insert(0);
            *count += 1;
            *count
        };
        let _turn = self.queue.lock().await;
        self.run(name, input, options, stack, count).await
    }
}
