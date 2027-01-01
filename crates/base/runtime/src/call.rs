// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use futures::future::BoxFuture;
use madops_base_core::context::{Activity, ChangeLine, ClientPlace, Held, HeldTo, NestedCallOptions, VisitorPage};
use madops_base_core::db::{Db, Param};
use madops_base_core::error::{Error, FieldProblem, NeedsPerson, ToolError};
use madops_base_core::json::same_value;
use madops_base_core::memo::Memo;
use madops_base_core::outbox::{ActionInput, called_reason};
use madops_base_core::params;
use madops_base_core::permission::{GrantSpend, RequestCovers};
use madops_base_core::tenant::TenantContext;
use madops_base_core::tool::{ActionClass, CostEstimate, GuidePrice, Permission, RoleAction, SensitiveKind, Surface, Tool, UndoRule};
use madops_base_core::visibility::RecordVisibility;
use serde_json::Value;

use crate::operations::{OperationKey, OperationRecord};

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub type BeforeRelease = Arc<dyn Fn(Db, Value, BTreeMap<String, i64>) -> BoxFuture<'static, Result<(), Error>> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub entry_id: String,
    pub started_by: String,
    pub approved: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartOf {
    pub tool: String,
    pub entry_id: String,
}

#[derive(Clone)]
pub struct CallOptions {
    pub tenant: TenantContext,
    pub surface: Surface,
    pub operation_id: Option<Value>,
    pub read_export_page: bool,
    pub our_prices: bool,
    pub as_of: Option<i64>,
    pub on_side: bool,
    pub approval_id: Option<String>,
    pub run_approvals: Vec<String>,
    pub auto: bool,
    pub confirmed: bool,
    pub client_address: Option<String>,
    pub client_place: Option<ClientPlace>,
    pub visitor_page: Option<VisitorPage>,
    pub client_agent: Option<String>,
    pub origin: Option<String>,
    pub before_release: Option<BeforeRelease>,
    pub job: Option<Job>,
    pub part_of: Option<PartOf>,
    pub started_with: Option<String>,
    pub sensitive: Option<(SensitiveKind, String)>,
    pub visitor_field_keys: Option<Vec<String>>,
}

impl CallOptions {
    pub fn new(tenant: TenantContext, surface: Surface) -> Self {
        Self {
            tenant,
            surface,
            operation_id: None,
            read_export_page: false,
            our_prices: false,
            as_of: None,
            on_side: false,
            approval_id: None,
            run_approvals: Vec::new(),
            auto: false,
            confirmed: false,
            client_address: None,
            client_place: None,
            visitor_page: None,
            client_agent: None,
            origin: None,
            before_release: None,
            job: None,
            part_of: None,
            started_with: None,
            sensitive: None,
            visitor_field_keys: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WalletRefusal {
    pub reason: String,
    pub message: String,
    pub item: String,
    pub units: f64,
    pub sub_account_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CheckedAs {
    pub name: String,
    pub permission: Permission,
    pub history: bool,
}

impl CheckedAs {
    pub fn of(tool: &Tool) -> Self {
        Self { name: tool.name.to_owned(), permission: tool.permission, history: tool.history }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Authority {
    pub tenant: TenantContext,
    pub permission: Permission,
}

#[derive(Clone)]
pub(crate) struct AccountGuide {
    pub account_id: String,
    pub price: GuidePrice,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Operation {
    pub id: String,
    pub derived: bool,
    pub key: OperationKey,
    pub input_hash: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub holder: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Claim {
    Grant { id: String, tools: Option<Vec<String>> },
    Included(String),
    Call(String),
}

impl Claim {
    pub async fn apply(&self, db: &Db) -> Result<(), Error> {
        match self {
            Claim::Grant { id, tools } => {
                let tools = tools.as_ref().map_or(Param::Null, |names| Param::array(names));
                db.query("SELECT tenancy.claim_grant($1, $2::text[])", &[Param::from(id.as_str()), tools]).await?;
            }
            Claim::Included(name) => {
                db.query("SELECT tenancy.claim_included($1) AS claimed", params![name.as_str()]).await?;
            }
            Claim::Call(name) => {
                db.query("SELECT tenancy.claim_call($1) AS claimed", params![name.as_str()]).await?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Claims {
    pub grant: Option<Claim>,
    pub included: Option<Claim>,
    pub call: Option<Claim>,
    pub held_to: Vec<Claim>,
}

impl Claims {
    pub fn all(&self) -> Vec<Claim> {
        let mut out: Vec<Claim> = [&self.grant, &self.included, &self.call].into_iter().flatten().cloned().collect();
        out.extend(self.held_to.iter().cloned());
        out
    }
}

pub(crate) fn held_inside(outer: &Prepared, options: &NestedCallOptions) -> Option<HeldTo> {
    outer.held_to.clone().or_else(|| options.held_to.clone())
}

#[derive(Clone, Debug)]
pub(crate) struct Live {
    pub tenant: TenantContext,
    pub took: Vec<(String, RoleAction)>,
    pub refused_by: Vec<(String, RoleAction, &'static str)>,
    pub claims: Claims,
    pub created_from: Option<TenantContext>,
    pub signed_in_from: Option<TenantContext>,
    pub held_by: Option<String>,
    pub at_once: bool,
}

#[derive(Clone)]
pub(crate) struct Prepared {
    pub tool: Arc<Tool>,
    pub live: Arc<Mutex<Live>>,
    pub visitor_field_keys: Option<Vec<String>>,
    pub our_prices: bool,
    pub as_of: Option<i64>,
    pub on_side: bool,
    pub retained_export: Option<Option<OperationRecord>>,
    pub detached: bool,
    pub surface: Surface,
    pub input: Value,
    pub sensitive: bool,
    pub sensitive_kind: Option<SensitiveKind>,
    pub sensitive_count: Option<u64>,
    pub sensitive_reason: Option<String>,
    pub sensitive_covers: Option<RequestCovers>,
    pub for_approval: Option<String>,
    pub cost_estimate: Option<CostEstimate>,
    pub guide: Option<AccountGuide>,
    pub cost_later: bool,
    pub approval_id: Option<String>,
    pub run_approvals: Vec<String>,
    pub client_address: Option<String>,
    pub client_place: Option<ClientPlace>,
    pub visitor_page: Option<VisitorPage>,
    pub client_agent: Option<String>,
    pub origin: Option<String>,
    pub operation: Option<Operation>,
    pub bad_operation_id: Option<ToolError>,
    pub via: Vec<String>,
    pub visitor_may_call: bool,
    pub platform: bool,
    pub performs: Vec<(Arc<Tool>, Value)>,
    pub needs: Vec<(String, RoleAction, String)>,
    pub internal: Option<FieldProblem>,
    pub checked_as: Option<CheckedAs>,
    pub part_of: Vec<String>,
    pub chosen: bool,
    pub authority: Option<Authority>,
    pub elsewhere: bool,
    pub covered: bool,
    pub auto: bool,
    pub in_auto_mode: bool,
    pub asks_person: bool,
    pub confirmed: bool,
    pub approved_with_outer: bool,
    pub job: Option<Job>,
    pub started_with: Option<String>,
    pub wallet_refused: Option<WalletRefusal>,
    pub held_to_rights_now: bool,
    pub under_grant: Option<String>,
    pub through_code: Option<String>,
    pub answers_code: bool,
    pub code_scopes: Option<Vec<String>>,
    pub held_to: Option<HeldTo>,
    pub hands_back: bool,
    pub in_created_account: bool,
    pub refused_to: Option<Activity>,
    pub runs_again: bool,
    pub copy: u64,
}

static COPIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(crate) fn next_copy() -> u64 {
    COPIES.fetch_add(1, Ordering::SeqCst)
}

impl Prepared {
    pub fn tenant(&self) -> TenantContext {
        lock(&self.live).tenant.clone()
    }

    pub fn anew(&self) -> Prepared {
        Prepared { live: Arc::new(Mutex::new(lock(&self.live).clone())), copy: next_copy(), ..self.clone() }
    }

    pub fn same(&self, other: &Prepared) -> bool {
        Arc::ptr_eq(&self.live, &other.live) && self.copy == other.copy
    }

    pub fn at_once(&self) -> bool {
        lock(&self.live).at_once
    }

    pub fn approved_by_person(&self) -> bool {
        self.confirmed || (self.sensitive && self.approval_id.is_some() && !self.in_auto_mode)
    }

    pub fn copied(&self) -> Prepared {
        Prepared { copy: next_copy(), ..self.clone() }
    }

    pub fn took(&self) -> Vec<(String, RoleAction)> {
        lock(&self.live).took.clone()
    }

    pub fn listed_as(&self) -> String {
        self.started_with.clone().or_else(|| self.checked_as.as_ref().map(|c| c.name.clone())).unwrap_or_else(|| self.tool.name.to_owned())
    }

    pub fn part_of_inside(&self) -> Vec<String> {
        let started_with = self.started_with.iter().filter(|_| self.via.is_empty());
        std::iter::once(self.tool.name.to_owned()).chain(self.part_of.iter().cloned()).chain(started_with.cloned()).collect()
    }

    pub fn own_permission(&self) -> Permission {
        self.authority.as_ref().map(|a| a.permission).or_else(|| self.checked_as.as_ref().map(|c| c.permission)).unwrap_or(self.tool.permission)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Allowed {
    pub visibility: RecordVisibility,
    pub replay_only: bool,
    pub grant_id: Option<String>,
    pub spends: Option<GrantSpend>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Asked {
    pub kind: Option<SensitiveKind>,
    pub reason: String,
    pub count: Option<u64>,
    pub cost: Option<CostEstimate>,
    pub rights: Vec<(String, RoleAction)>,
}

pub(crate) struct Kept {
    pub tenant: TenantContext,
    pub tool: String,
    pub claims: Vec<Claim>,
    pub write: madops_base_core::context::KeptWrite,
}

pub(crate) struct Scope {
    pub db: Db,
    pub savepoints: AtomicU32,
    pub filed: Mutex<HashMap<String, Prepared>>,
    pub kept: Arc<Mutex<Vec<Kept>>>,
    pub started: Mutex<Option<Prepared>>,
    pub asked: Mutex<Option<Asked>>,
    pub whole: AtomicBool,
    pub counted: Mutex<BTreeMap<String, i64>>,
    pub visibilities: Mutex<HashMap<String, RecordVisibility>>,
    pub rows: Mutex<Option<Arc<Memo>>>,
    pub serial: tokio::sync::Mutex<()>,
    pub detach: Mutex<Option<Arc<crate::outside::Detacher>>>,
    pub running: Mutex<Option<Running>>,
    pub outside: Mutex<Option<Arc<Outside>>>,
    pub past_holds: Mutex<Vec<Arc<crate::spending::PastHold>>>,
    pub runs_again: AtomicBool,
}

#[derive(Clone)]
pub(crate) struct Running {
    pub call: Prepared,
    pub allowed: Allowed,
    pub took_over: bool,
    pub recorder: Recorder,
    pub put_back: Option<Arc<crate::spending::PutBack>>,
}

pub(crate) struct Outside {
    pub call: Prepared,
    pub allowed: Allowed,
    pub took_over: bool,
    pub recorder: Recorder,
    pub put_back: Option<Arc<crate::spending::PutBack>>,
    pub held: Option<madops_base_core::tool::HeldReservation>,
    pub reserved: Vec<madops_base_core::tool::HeldReservation>,
    pub grant_holds: Vec<crate::spending::GrantHold>,
    pub tally: Option<crate::spending::Tally>,
    pub tally_then: Option<crate::spending::PutBack>,
    pub refused_at: usize,
    pub from_work: Mutex<Vec<madops_base_core::tool::HeldReservation>>,
    pub rerun: Mutex<Option<Arc<dyn Fn(&Fail) -> bool + Send + Sync>>>,
    pub kept: AtomicBool,
    pub replaying: AtomicBool,
}

impl Outside {
    pub fn reruns(&self, error: &Fail) -> bool {
        let rerun = lock(&self.rerun).clone();
        rerun.is_some_and(|rerun| rerun(error))
    }
}

impl Scope {
    pub fn new(db: Option<&Db>, kept: Arc<Mutex<Vec<Kept>>>) -> Arc<Self> {
        let slot = Db::unbound();
        if let Some(db) = db {
            slot.bind(db);
        }
        Arc::new(Self {
            db: slot,
            savepoints: AtomicU32::new(0),
            filed: Mutex::new(HashMap::new()),
            kept,
            started: Mutex::new(None),
            asked: Mutex::new(None),
            whole: AtomicBool::new(false),
            counted: Mutex::new(BTreeMap::new()),
            visibilities: Mutex::new(HashMap::new()),
            rows: Mutex::new(None),
            serial: tokio::sync::Mutex::new(()),
            detach: Mutex::new(None),
            running: Mutex::new(None),
            outside: Mutex::new(None),
            past_holds: Mutex::new(Vec::new()),
            runs_again: AtomicBool::new(false),
        })
    }

    pub fn db(&self) -> Option<&Db> {
        if self.db.is_bound() { Some(&self.db) } else { None }
    }

    pub fn rows(&self) -> Option<Arc<Memo>> {
        lock(&self.rows).clone()
    }

    pub fn next_savepoint(&self) -> u32 {
        self.savepoints.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn whole(&self) -> bool {
        self.whole.load(Ordering::SeqCst)
    }

    pub fn set_whole(&self, whole: bool) {
        self.whole.store(whole, Ordering::SeqCst);
    }

    pub fn again_for(&self, call: &Prepared) -> Option<Arc<Outside>> {
        lock(&self.outside).clone().filter(|out| out.replaying.load(Ordering::SeqCst) && out.call.same(call))
    }

    pub fn replaying_for(&self, call: &Prepared) -> bool {
        self.again_for(call).is_some()
    }

    pub fn detacher(&self) -> Option<Arc<crate::outside::Detacher>> {
        lock(&self.detach).clone()
    }
}

#[derive(Clone)]
pub(crate) enum Fail {
    Error(Error),
    ApprovalRequired(ToolError),
    Propagated(Box<Prepared>, ToolError),
}

impl From<Error> for Fail {
    fn from(error: Error) -> Self {
        Fail::Error(error)
    }
}

impl From<ToolError> for Fail {
    fn from(error: ToolError) -> Self {
        Fail::Error(Error::Tool(error))
    }
}

impl From<madops_base_core::db::DbError> for Fail {
    fn from(error: madops_base_core::db::DbError) -> Self {
        Fail::Error(Error::Db(error))
    }
}

impl From<NeedsPerson> for Fail {
    fn from(error: NeedsPerson) -> Self {
        Fail::Error(Error::NeedsPerson(error))
    }
}

impl Fail {
    pub fn tool(&self) -> Option<&ToolError> {
        match self {
            Fail::Error(Error::Tool(error)) | Fail::ApprovalRequired(error) | Fail::Propagated(_, error) => Some(error),
            _ => None,
        }
    }

    pub fn waits_turn(&self) -> bool {
        matches!(self, Fail::Error(error) if error.waits_turn())
    }

    pub fn into_error(self) -> Error {
        match self {
            Fail::Error(error) => error,
            Fail::ApprovalRequired(error) | Fail::Propagated(_, error) => Error::Tool(error),
        }
    }
}

const CLASS_ORDER: [ActionClass; 3] = [ActionClass::Reversible, ActionClass::Compensatable, ActionClass::Irreversible];

fn class_rank(class: ActionClass) -> usize {
    CLASS_ORDER.iter().position(|c| *c == class).map_or(0, |i| i + 1)
}

pub(crate) fn left_on_undo(tool: &Tool) -> Option<Vec<&'static str>> {
    match &tool.undo {
        UndoRule::None { leaves, .. } if !leaves.is_empty() => Some(leaves.clone()),
        _ => None,
    }
}

pub(crate) fn recorded_in(held: &Held) -> bool {
    held.recorded()
}

#[derive(Clone)]
pub(crate) struct Recorder {
    pub activity: Activity,
    spending: Arc<Mutex<crate::spending::Spending>>,
}

impl Recorder {
    pub fn new(entry_id: Option<String>, tool: &Tool) -> Self {
        let entry_id = entry_id.unwrap_or_else(madops_base_core::ids::new_id);
        Self { activity: Activity::new(entry_id, Some((tool.name, tool.stands.as_ref().map(|s| s.0)))), spending: Arc::default() }
    }

    pub fn spending(&self) -> MutexGuard<'_, crate::spending::Spending> {
        lock(&self.spending)
    }

    pub fn held(&self) -> MutexGuard<'_, Held> {
        self.activity.held()
    }

    pub fn entry_id(&self) -> String {
        self.activity.entry_id()
    }

    fn records_nothing(tool: &Tool, own: &Held) -> Result<(), Error> {
        if !recorded_in(own) {
            return Err(Error::other(format!("{} succeeded but recorded no change; a write records each Record it changed or refuses", tool.name)));
        }
        if tool.action_class == ActionClass::Read {
            return Err(Error::other(format!("{} is a read", tool.name)));
        }
        Ok(())
    }

    pub fn may_take(&self, child: &Recorder, tool: &Tool) -> Result<(), Error> {
        let child_held = child.held();
        if child_held.kept {
            return Ok(());
        }
        Self::records_nothing(tool, &child_held)?;
        if let Some(leaves) = left_on_undo(tool) {
            if let Some(other) = child_held.lines.iter().find(|line| !leaves.contains(&line.record_kind.as_str())) {
                return Err(Error::other(format!("{} logged a {} line, which its undo rule's leaves does not name", tool.name, other.record_kind)));
            }
        }
        let own = self.held();
        if let (Some(theirs), Some(ours)) = (&child_held.undone, &own.undone) {
            if theirs != ours {
                return Err(Error::other("A call undoes at most one Activity log entry, its nested calls included."));
            }
        }
        Ok(())
    }

    pub fn take(&self, child: &Recorder, tool: &Tool) -> Result<(), Error> {
        let (grant_holds, tallies) = {
            let spending = child.spending();
            (spending.grant_holds.clone(), spending.tallies.clone())
        };
        {
            let mut own = self.spending();
            own.grant_holds.extend(grant_holds);
            own.tallies.extend(tallies);
        }
        let theirs = std::mem::take(&mut *child.held());
        let wrote: Vec<String> = theirs.lines.iter().map(|line| line.record_kind.clone()).collect();
        let mut held = self.held();
        if let Some(standing) = theirs.standing {
            madops_base_core::context::stand(&mut held, &standing.entry_id, standing.lines, standing.events)?;
        }
        held.lines.extend(theirs.lines);
        held.events.extend(theirs.events);
        if let Some(undone) = theirs.undone {
            if held.undone.as_ref().is_some_and(|u| *u != undone) {
                return Err(Error::other("A call undoes at most one Activity log entry."));
            }
            held.undone = Some(undone);
        }
        held.calls.push(tool.name.to_owned());
        held.calls.extend(theirs.calls);
        if tool.action_class != ActionClass::Read && left_on_undo(tool).is_none() {
            held.classes.push((tool.action_class, wrote));
        }
        held.classes.extend(theirs.classes);
        held.needs.extend(theirs.needs);
        Ok(())
    }

    pub fn action(&self, tool: &Tool) -> Result<ActionInput, Error> {
        let held = self.held();
        Self::records_nothing(tool, &held)?;
        let changed: Vec<ChangeLine> = held
            .lines
            .iter()
            .filter(|line| joined_side(line) || !matches!((&line.before, &line.after), (Some(before), Some(after)) if same_value(&Value::Object(before.clone()), &Value::Object(after.clone()))))
            .cloned()
            .collect();
        let lines = if !changed.is_empty() || !held.events.is_empty() { changed } else { held.lines.clone() };
        let (UndoRule::None { leaves: left, .. } | UndoRule::Tool { leaves: left, .. }) = &tool.undo;
        let stays = |kind: &String| left.contains(&kind.as_str());
        let own = if !left.is_empty() && lines.iter().any(|line| !stays(&line.record_kind)) { ActionClass::Reversible } else { tool.action_class };
        let nested = held.classes.iter().filter(|(class, wrote)| left.is_empty() || !wrote.iter().all(stays) || wrote.is_empty() && *class != ActionClass::Compensatable);
        let action_class = nested.fold(own, |worst, (next, _)| if class_rank(*next) > class_rank(worst) { *next } else { worst });
        let mut calls: Vec<String> = Vec::new();
        for call in &held.calls {
            if !calls.contains(call) {
                calls.push(call.clone());
            }
        }
        Ok(ActionInput {
            action: tool.name.to_owned(),
            action_class: Some(action_class),
            lines,
            events: held.events.clone(),
            reason: called_reason(&calls),
            entry_id: Some(held.standing.as_ref().map_or_else(|| self.activity.own_entry_id().to_owned(), |s| s.entry_id.clone())),
            undo_of: held.undone.clone(),
            needs: held.needs.clone(),
        })
    }
}

fn joined_side(line: &ChangeLine) -> bool {
    [&line.before, &line.after].iter().all(|state| state.as_ref().is_some_and(|s| s.contains_key("attached")))
}

pub(crate) fn in_sub_account(held: &mut Held, sub_account_id: &str, tool: &str) -> Result<(), Error> {
    use madops_base_core::context::Place;
    for line in &mut held.lines {
        match &line.sub_account {
            Place::Unset => line.sub_account = Place::SubAccount(sub_account_id.to_owned()),
            Place::SubAccount(id) if id != sub_account_id => return Err(Error::other(format!("{tool} logged a change outside the Sub-account it ran in."))),
            _ => {}
        }
    }
    for event in &mut held.events {
        match &event.sub_account {
            Place::Unset => event.sub_account = Place::SubAccount(sub_account_id.to_owned()),
            Place::SubAccount(id) if id == sub_account_id => {}
            _ => return Err(Error::other(format!("{tool} logged a change outside the Sub-account it ran in."))),
        }
    }
    Ok(())
}

pub fn deleted_state(state: &Option<madops_base_core::json::JsonObject>) -> bool {
    match state {
        None => true,
        Some(state) => {
            let at = match state.get("deletedAt") {
                Some(Value::Null) | None => state.get("deleted_at"),
                found => found,
            };
            at.is_some_and(|v| !v.is_null())
        }
    }
}

pub fn deletes(line: &ChangeLine) -> bool {
    line.before.is_some() && !deleted_state(&line.before) && deleted_state(&line.after)
}

pub(crate) fn deletes_in(lines: &[ChangeLine]) -> usize {
    let mut seen = std::collections::HashSet::new();
    lines.iter().filter(|line| deletes(line) && seen.insert(format!("{}:{}", line.record_kind, line.record_id))).count()
}
