// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::db::Db;
use crate::error::{Error, ErrorCode, ToolError};
use crate::json::JsonObject;
use crate::tenant::{Principal, TenantContext};
use crate::tool::{ActionClass, BoxFuture, CostEstimate, HeldReservation, ReserveRequest, RoleAction, SensitiveKind, Surface};
use crate::visibility::RecordVisibility;

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Unset,
    Account,
    SubAccount(String),
}

impl Place {
    pub fn of(sub_account_id: Option<String>) -> Self {
        sub_account_id.map_or(Self::Account, Self::SubAccount)
    }

    pub fn id(&self) -> Option<&str> {
        match self {
            Self::SubAccount(id) => Some(id),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChangeLine {
    pub record_kind: String,
    pub record_id: String,
    pub sub_account: Place,
    pub before: Option<JsonObject>,
    pub after: Option<JsonObject>,
    pub version_before: Option<i64>,
    pub version_after: i64,
    pub follow_on: Option<FollowOn>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FollowOn {
    pub followers: Vec<String>,
    pub owner_id: Option<String>,
}

impl ChangeLine {
    pub fn new(record_kind: impl Into<String>, record_id: impl Into<String>, before: Option<JsonObject>, after: Option<JsonObject>, version_before: Option<i64>, version_after: i64) -> Self {
        Self { record_kind: record_kind.into(), record_id: record_id.into(), sub_account: Place::Unset, before, after, version_before, version_after, follow_on: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BusinessEventInput {
    pub type_: String,
    pub schema_version: i64,
    pub sub_account: Place,
    pub record_kind: Option<String>,
    pub record_id: Option<String>,
    pub data: JsonObject,
}

impl BusinessEventInput {
    pub fn new(type_: impl Into<String>, data: JsonObject) -> Self {
        Self { type_: type_.into(), schema_version: 1, sub_account: Place::Unset, record_kind: None, record_id: None, data }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NeededRight {
    pub module: String,
    pub action: String,
    pub sub_account_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Standing {
    pub entry_id: String,
    pub lines: Vec<ChangeLine>,
    pub events: Vec<BusinessEventInput>,
}

#[derive(Debug, Default)]
pub struct Held {
    pub lines: Vec<ChangeLine>,
    pub events: Vec<BusinessEventInput>,
    pub undone: Option<String>,
    pub calls: Vec<String>,
    pub classes: Vec<(ActionClass, Vec<String>)>,
    pub needs: Vec<NeededRight>,
    pub kept: bool,
    pub nested_kept: bool,
    pub standing: Option<Standing>,
    pub refused: Vec<HeldReservation>,
}

impl Held {
    pub fn recorded(&self) -> bool {
        !self.lines.is_empty() || !self.events.is_empty() || self.undone.is_some()
    }
}

#[derive(Clone)]
pub struct Activity {
    entry_id: String,
    stands: Option<(String, String)>,
    held: Arc<Mutex<Held>>,
    reads: bool,
}

impl Activity {
    pub fn new(entry_id: String, tool: Option<(&str, Option<&str>)>) -> Self {
        Self {
            entry_id,
            stands: tool.map(|(name, kind)| (name.to_owned(), kind.unwrap_or("").to_owned())),
            held: Arc::new(Mutex::new(Held::default())),
            reads: false,
        }
    }

    pub fn reads_nothing() -> Self {
        Self { entry_id: String::new(), stands: None, held: Arc::new(Mutex::new(Held::default())), reads: true }
    }

    fn refuse_on_read(&self, what: &str) {
        if self.reads {
            panic!("{what}");
        }
    }

    pub fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn change(&self, line: ChangeLine) {
        self.refuse_on_read("A read changes nothing, so it records no change.");
        self.held().lines.push(line);
    }

    pub fn event(&self, event: BusinessEventInput) {
        self.refuse_on_read("A read changes nothing, so it raises no business event.");
        self.held().events.push(event);
    }

    pub fn entry_id(&self) -> String {
        self.refuse_on_read("A read writes no Activity log entry.");
        self.held().standing.as_ref().map_or_else(|| self.entry_id.clone(), |s| s.entry_id.clone())
    }

    pub fn own_entry_id(&self) -> &str {
        &self.entry_id
    }

    pub fn undo_of(&self, id: &str) -> Result<(), Error> {
        self.refuse_on_read("A read changes nothing, so it undoes nothing.");
        let mut held = self.held();
        if held.undone.as_deref().is_some_and(|undone| undone != id) {
            return Err(Error::other("A call undoes at most one Activity log entry."));
        }
        held.undone = Some(id.to_owned());
        Ok(())
    }

    pub fn needed(&self, module: &str, action: RoleAction, sub_account_id: Option<String>) {
        if self.reads {
            return;
        }
        self.held().needs.push(NeededRight { module: module.to_owned(), action: action.as_str().to_owned(), sub_account_id });
    }

    pub fn keep(&self) {
        self.refuse_on_read("A read changes nothing, so there is nothing to keep.");
        self.held().kept = true;
    }

    pub fn standing(&self, line: ChangeLine, entry_id: &str, events: Vec<BusinessEventInput>) -> Result<(), Error> {
        self.refuse_on_read("A read changes nothing, so nothing of it stands.");
        let Some((tool, kind)) = &self.stands else {
            return Err(Error::other("This tool logged a change that stands but declares no stands"));
        };
        if kind.is_empty() {
            return Err(Error::other(format!("{tool} logged a change that stands but declares no stands")));
        }
        if &line.record_kind != kind {
            return Err(Error::other(format!("{tool} logged a {} line as standing; its stands names {kind}", line.record_kind)));
        }
        let mut held = self.held();
        held.lines.push(line.clone());
        held.events.extend(events.iter().cloned());
        stand(&mut held, entry_id, vec![line], events)
    }

    pub fn recorded(&self) -> bool {
        !self.reads && self.held().recorded()
    }

    pub fn so_far(&self) -> [usize; 5] {
        let held = self.held();
        [held.lines.len(), held.events.len(), held.calls.len(), held.classes.len(), held.needs.len()]
    }

    pub fn back_to(&self, [lines, events, calls, classes, needs]: [usize; 5]) {
        let mut held = self.held();
        held.lines.truncate(lines);
        held.events.truncate(events);
        held.calls.truncate(calls);
        held.classes.truncate(classes);
        held.needs.truncate(needs);
    }
}

pub fn stand(held: &mut Held, entry_id: &str, lines: Vec<ChangeLine>, events: Vec<BusinessEventInput>) -> Result<(), Error> {
    if held.standing.as_ref().is_some_and(|s| s.entry_id != entry_id) {
        return Err(Error::other("What stands in one call has one entry."));
    }
    let standing = held.standing.get_or_insert_with(|| Standing { entry_id: entry_id.to_owned(), ..Standing::default() });
    standing.lines.extend(lines);
    standing.events.extend(events);
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationInfo {
    pub id: String,
    pub replayed: bool,
    pub derived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CallResult {
    Ok { data: Value, operation: Option<OperationInfo> },
    Err(ToolError),
}

impl CallResult {
    pub fn ok(&self) -> bool {
        matches!(self, Self::Ok { .. })
    }

    pub fn data(&self) -> Option<&Value> {
        match self {
            Self::Ok { data, .. } => Some(data),
            Self::Err(_) => None,
        }
    }

    pub fn into_result(self) -> Result<Value, ToolError> {
        match self {
            Self::Ok { data, .. } => Ok(data),
            Self::Err(error) => Err(error),
        }
    }

    pub fn answered(self) -> Result<Option<Value>, Error> {
        self.answered_or(&[])
    }

    pub fn answered_or(self, nothing: &[ErrorCode]) -> Result<Option<Value>, Error> {
        match self {
            Self::Ok { data, .. } => Ok(Some(data)),
            Self::Err(error) if error.code == ErrorCode::UnknownTool || nothing.contains(&error.code) => Ok(None),
            Self::Err(error) => Err(error.into()),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::Ok { data, operation } => {
                let mut out = Map::new();
                out.insert("ok".into(), Value::Bool(true));
                out.insert("data".into(), data.clone());
                out.insert("operation".into(), operation.as_ref().map_or(Value::Null, |o| serde_json::to_value(o).unwrap_or(Value::Null)));
                Value::Object(out)
            }
            Self::Err(error) => serde_json::json!({ "ok": false, "error": error.body() }),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NestedCallOptions {
    pub visitor_field_keys: Option<Vec<String>>,
    pub key: Option<String>,
    pub approval_id: Option<String>,
    pub sub_account_id: Option<String>,
    pub as_own_action: bool,
    pub sensitive: Option<(SensitiveKind, String)>,
    pub our_prices: bool,
    pub as_of: Option<i64>,
    pub own_right: bool,
    pub rights_now: bool,
    pub under_grant: Option<String>,
    pub code_scopes: Option<Vec<String>>,
    pub held_to: Option<HeldTo>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeldTo {
    pub tools: Option<Vec<String>>,
    pub live: Option<HeldLive>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeldLive {
    pub principal: Principal,
    pub step_tool: (&'static str, &'static str),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CheckFor {
    pub tool: Option<String>,
    pub permission: Option<(String, RoleAction)>,
    pub principal: Option<Principal>,
    pub sub_account_id: Option<Option<String>>,
    pub input: Option<Value>,
    pub surface: Option<Surface>,
    pub queued: bool,
    pub sight: bool,
    pub called: bool,
    pub started_with: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CheckedFor {
    Allow(RecordVisibility),
    Refused { approval_required: bool, reason: String },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ClientPlace {
    pub country: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VisitorPage {
    pub hostname: String,
    pub response: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutsideAgain {
    Reads,
    KeptAnswers,
    ChecksFirst,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutsideOptions {
    pub limit_seconds: Option<u64>,
    pub again: Result<OutsideAgain, String>,
}

pub type KeptWrite = Box<dyn FnOnce(Db) -> BoxFuture<Result<(), Error>> + Send>;
pub type OutsideWork = Box<dyn FnOnce(Caller) -> BoxFuture<Result<Value, Error>> + Send>;

#[async_trait]
pub trait ToolCaller: Send + Sync {
    async fn call(&self, name: &str, input: Value, options: NestedCallOptions) -> Result<CallResult, Error>;
}

#[derive(Clone)]
pub struct Caller(pub Arc<dyn ToolCaller>);

impl Caller {
    pub async fn call(&self, name: &str, input: Value) -> Result<CallResult, Error> {
        self.0.call(name, input, NestedCallOptions::default()).await
    }

    pub async fn call_with(&self, name: &str, input: Value, options: NestedCallOptions) -> Result<CallResult, Error> {
        self.0.call(name, input, options).await
    }
}

#[async_trait]
pub trait Services: Send + Sync {
    fn now(&self) -> i64;
    fn tenant(&self) -> TenantContext;
    fn seams(&self) -> crate::seams::Seams;
    async fn visibility_in(&self, sub_account_id: &str) -> Result<RecordVisibility, Error>;
    async fn visibility_across(&self, sub_account_ids: &[String]) -> Result<BTreeMap<String, RecordVisibility>, Error>;
    async fn sight_of(&self, principal: &Principal, tool: &str) -> Result<RecordVisibility, Error>;
    async fn check_for(&self, ask: CheckFor) -> Result<CheckedFor, Error>;
    async fn callable(&self, tools: &[String]) -> Result<Vec<String>, Error>;
    async fn reaches(&self, sub_account_id: &str) -> Result<bool, Error>;
    fn report(&self, problem: &str);
    async fn may_do(&self, module: &str, action: RoleAction) -> Result<bool, Error>;
    async fn may_do_to_record(&self, module: &str, action: RoleAction) -> Result<bool, Error> {
        self.may_do(module, action).await
    }
    async fn may_take(&self, module: &str, action: RoleAction) -> Result<bool, Error>;
    async fn may_do_all(&self, rights: &[(String, RoleAction)]) -> Result<Vec<bool>, Error>;
    fn keep(&self, write: KeptWrite);
    fn tools(&self) -> Caller;
    async fn enter_created_account(&self, account_id: &str) -> Result<(), Error>;
    async fn enter_signed_in_user(&self, ticket_sha256: &str) -> Result<Value, Error>;
    async fn authorize_as(&self, tool: &str) -> Result<(), Error>;
    async fn authorize_change(&self, tools: &[String]) -> Result<(), Error>;
    async fn claim_in(&self, db: &Db) -> Result<(), Error>;
    async fn outside(&self, work: OutsideWork, options: Option<OutsideOptions>) -> Result<Value, Error>;
    async fn reserve(&self, ask: ReserveRequest) -> Result<Option<HeldReservation>, Error>;
    async fn costs(&self, cost: CostEstimate) -> Result<(), Error>;
    async fn spends_on(&self, hold_id: &str, sub_account_id: Option<String>, so_far: CostEstimate, spent: bool, next: Option<CostEstimate>) -> Result<(), Error>;
    async fn shown_prices(&self, asks: &[(String, f64)], ours: Vec<Option<(i64, String)>>) -> Result<Option<Vec<Option<(i64, String)>>>, Error>;
    fn work_went_out(&self) -> bool;
    async fn count_attempt(&self, limit: &str, key: &str) -> Result<Value, Error>;
    async fn passed_attempt(&self, limit: &str, key: &str) -> Result<(), Error>;
    async fn tell_once(&self, limit: &str, key: &str, notify: Option<KeptWrite>) -> Result<bool, Error>;
}

#[derive(Clone)]
pub struct Ctx {
    pub tenant: TenantContext,
    pub surface: Surface,
    pub operation_id: Option<String>,
    pub cost_estimate: Option<CostEstimate>,
    pub db: Option<Db>,
    pub activity: Activity,
    pub visibility: RecordVisibility,
    pub grant_id: Option<String>,
    pub approved: bool,
    pub approved_by_person: bool,
    pub approval_id: Option<String>,
    pub run_approvals: Vec<String>,
    pub through_code: Option<String>,
    pub our_prices: bool,
    pub reservation: Option<HeldReservation>,
    pub via: Vec<String>,
    pub listed_as: String,
    pub chosen: bool,
    pub client_address: Option<String>,
    pub client_place: Option<ClientPlace>,
    pub visitor_page: Option<VisitorPage>,
    pub client_agent: Option<String>,
    pub visitor_field_keys: Option<Vec<String>>,
    pub runs_again: bool,
    pub services: Arc<dyn Services>,
}

const SENDS_CODE: &str = "live-ai-agents.verify.send-code";

impl Ctx {
    pub fn now(&self) -> i64 {
        self.services.now()
    }

    pub fn db(&self) -> Result<&Db, Error> {
        self.db.as_ref().ok_or_else(|| Error::other("This call has no database connection."))
    }

    pub fn tools(&self) -> Caller {
        self.services.tools()
    }

    pub async fn outside_result<T, E, F, Fut>(&self, work: F, options: Option<OutsideOptions>) -> Result<Result<T, E>, Error>
    where
        T: Serialize + serde::de::DeserializeOwned,
        E: Serialize + serde::de::DeserializeOwned,
        F: FnOnce(Caller) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, E>> + Send + 'static,
    {
        let run: OutsideWork = Box::new(move |caller| Box::pin(async move { Ok(serde_json::to_value(work(caller).await)?) }));
        let outcome = self.services.outside(run, options).await?;
        Ok(serde_json::from_value(outcome)?)
    }

    pub async fn read_outside<T, Fut>(&self, asked: Fut) -> Result<T, Error>
    where
        T: Serialize + serde::de::DeserializeOwned,
        Fut: Future<Output = Result<T, Error>> + Send + 'static,
    {
        let work: OutsideWork = Box::new(move |_| Box::pin(async move { Ok(serde_json::to_value(asked.await?)?) }));
        let answer = self.services.outside(work, Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) })).await?;
        Ok(serde_json::from_value(answer)?)
    }

    pub fn work_went_out(&self) -> bool {
        self.services.work_went_out()
    }

    pub fn keep(&self, write: KeptWrite) {
        self.services.keep(write);
    }

    pub async fn enter_created_account(&mut self, account_id: &str) -> Result<(), Error> {
        self.services.enter_created_account(account_id).await?;
        self.tenant = self.services.tenant();
        Ok(())
    }

    pub async fn enter_signed_in_user(&mut self, ticket_sha256: &str) -> Result<Value, Error> {
        let out = self.services.enter_signed_in_user(ticket_sha256).await?;
        self.tenant = self.services.tenant();
        Ok(out)
    }

    pub fn written_by_ai(&self) -> bool {
        crate::tenant::is_ai(self.tenant.principal.kind) && !self.approved_by_person && !self.via.iter().any(|v| v == SENDS_CODE)
    }

    pub fn yes_of_a_person(&self) -> bool {
        self.approved && self.approved_by_person
    }

    pub fn not_by_a_person(&self) -> bool {
        crate::tenant::is_internal_agent(self.tenant.principal.kind) || self.through_code.is_some() || self.grant_id.is_some()
    }
}

pub fn kept<T>(ctx: &Ctx, output: T) -> T {
    ctx.activity.keep();
    output
}
